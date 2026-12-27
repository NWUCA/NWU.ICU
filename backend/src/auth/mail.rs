use super::*;
use lettre::{
    Address, AsyncSmtpTransport, AsyncTransport, Message, Tokio1Executor, message::MultiPart,
    transport::smtp::authentication::Credentials,
};
use std::time::Duration;
use tokio::sync::Semaphore;

const SENT: &str = "密码重置链接已经发送";
static OUTBOUND: Semaphore = Semaphore::const_new(3);

#[cfg(test)]
tokio::task_local! {
    pub(super) static FAIL_DELIVERY: ();
}

pub(crate) fn address(data: &Value, key: &str) -> Result<String> {
    let value = field(data, key).to_lowercase();
    let valid = value.len() <= 254
        && !value.chars().any(char::is_whitespace)
        && value
            .parse::<Address>()
            .is_ok_and(|a| a.domain().contains('.') && !a.domain().ends_with('.'));
    if !valid {
        return Err(ApiError::invalid(key));
    }
    Ok(value)
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&#39;")
}

fn payload(
    sender: &str,
    to: &str,
    subject: &str,
    text: &str,
    html: &str,
) -> anyhow::Result<Message> {
    anyhow::ensure!(!subject.contains(['\r', '\n']), "invalid email subject");
    let html = if html.is_empty() {
        escape(text).replace('\n', "<br>")
    } else {
        html.to_owned()
    };
    Ok(Message::builder()
        .from(sender.parse::<Address>()?.into())
        .to(to.parse::<Address>()?.into())
        .subject(subject)
        .multipart(MultiPart::alternative_plain_html(text.to_owned(), html))?)
}

pub async fn send_mail(to: &str, subject: &str, text: &str, html: &str) -> Result<()> {
    #[cfg(test)]
    if FAIL_DELIVERY.try_with(|_| ()).is_ok() {
        return Err(ApiError::internal());
    }
    if flag("DEBUG", false) {
        return Ok(());
    }
    let sender = env("EMAIL_HOST_USER", "");
    let message = payload(&sender, to, subject, text, html)?;
    let smtp = AsyncSmtpTransport::<Tokio1Executor>::relay(&env("EMAIL_HOST", ""))
        .map_err(anyhow::Error::from)?
        .port(
            env("EMAIL_PORT", "465")
                .parse()
                .map_err(anyhow::Error::from)?,
        )
        .credentials(Credentials::new(sender, env("EMAIL_HOST_PASSWORD", "")))
        .timeout(Some(Duration::from_secs(12)))
        .build();
    let _slot = OUTBOUND.acquire().await.map_err(anyhow::Error::from)?;
    tokio::time::timeout(Duration::from_secs(15), smtp.send(message))
        .await
        .map_err(anyhow::Error::from)?
        .map_err(anyhow::Error::from)?;
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Action {
    Activate,
    Reset,
    Bind,
}
impl Action {
    fn key(self) -> &'static str {
        match self {
            Self::Activate => "account_activation",
            Self::Reset => "password_reset",
            Self::Bind => "college_email_bind",
        }
    }
    fn message(self) -> (&'static str, String) {
        match self {
            Self::Activate => ("/user/activate", "激活邮箱".into()),
            Self::Reset => ("/user/forget-password", "Reset Password / 重置密码".into()),
            Self::Bind => (
                "/user/bind-college-email/",
                format!("绑定{}邮箱", env("UNIVERSITY_CHINESE_NAME", "西北大学")),
            ),
        }
    }
    fn invalid(self) -> ApiError {
        ApiError::new(
            if self == Self::Reset { 401 } else { 400 },
            "token",
            "invalid_token",
            "无效的token",
        )
    }
}

pub(super) async fn send_action(
    app: &App,
    id: i32,
    action: Action,
    email: &str,
    username: &str,
) -> Result {
    let (contents, message) = deliver_action(app, id, action, email, username).await?;
    Ok(success(contents, message))
}

pub(super) async fn deliver_action(
    app: &App,
    id: i32,
    action: Action,
    email: &str,
    username: &str,
) -> Result<(Value, &'static str)> {
    let (_, frontend) = crate::config::site_origins()?;
    let value = token();
    let ttl = number("USER_ACTION_TOKEN_TIMEOUT", 86400).clamp(1, 604800) as i32;
    let inserted=sqlx::query("INSERT INTO nwu_actions(user_id,purpose,digest,email,expires_at)
         (SELECT id,$2::text,$3,$4::text,now()+make_interval(secs=>$5::int)
          FROM user_user WHERE id=$1 AND NOT suspended AND
            CASE $2::text
             WHEN 'account_activation' THEN NOT is_active AND email=$4
             WHEN 'password_reset' THEN is_active AND email=$4
             WHEN 'college_email_bind' THEN is_active AND NOT college_email_verified AND college_email=$4
             ELSE false END FOR SHARE)
          ON CONFLICT(user_id,purpose) DO UPDATE SET digest=$3,email=$4,expires_at=excluded.expires_at")
        .bind(id).bind(action.key()).bind(digest(&value)).bind(email).bind(ttl).execute(&app.db).await?;
    if inserted.rows_affected() != 1 {
        return Err(password::incorrect());
    }
    let (path, label) = action.message();
    let link = format!("{frontend}{path}#token={value}");
    let title = format!("[{}] {label}", env("WEBSITE_NAME", "本站"));
    let greeting = format!("你好，{username}！请打开以下链接完成{label}。");
    let text = format!("{greeting}\n{link}\n若非本人操作，请忽略本邮件。");
    let html = format!(
        r#"<p>{1}</p><p><a href="{0}">打开验证页面</a></p><p>如无法打开，请复制以下地址到浏览器<br>{0}</p><p>若非本人操作，请忽略本邮件。</p>"#,
        escape(&link),
        escape(&greeting)
    );

    if send_mail(email, &title, &text, &html).await.is_err() {
        notify(
            app,
            "email_failure",
            &format!("{label} 邮件投递失败，用户 #{id}"),
        )
        .await;
        return Err(ApiError::new(
            503,
            "email",
            "send_reset_password_email_error",
            "邮件发送失败，请稍后重试。",
        ));
    }
    if flag("DEBUG", false) {
        let mut result = json!({"token":value,"link":link});
        if action != Action::Reset {
            result["email"] = json!(email)
        }
        return Ok((
            result,
            if action == Action::Activate {
                "已发送邮件"
            } else {
                "You are in debug mode, so do not send email"
            },
        ));
    }
    Ok((
        json!({}),
        if action == Action::Reset {
            SENT
        } else {
            "已发送邮件"
        },
    ))
}

// Account lock precedes action and session locks. Recheck the digest after
// waiting for a concurrent resend so an obsolete link cannot consume a new one.
async fn consume(
    db: &mut PgConnection,
    action: Action,
    value: &str,
    owner: i32,
) -> Result<(i32, String)> {
    let hash = digest(value);
    let id: i32 = sqlx::query_scalar(
        "SELECT u.id FROM user_user u JOIN nwu_actions a ON u.id=a.user_id
        WHERE a.digest=$1 AND a.purpose=$2 AND a.expires_at>now() AND NOT u.suspended
        AND ($3::int=0 OR u.id=$3) FOR UPDATE OF u",
    )
    .bind(&hash)
    .bind(action.key())
    .bind(owner)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| action.invalid())?;
    let email = sqlx::query_scalar(
        "DELETE FROM nwu_actions WHERE user_id=$1 AND purpose=$2 AND digest=$3
        AND expires_at>clock_timestamp() RETURNING email",
    )
    .bind(id)
    .bind(action.key())
    .bind(hash)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| action.invalid())?;
    Ok((id, email))
}

pub(super) async fn activate(State(app): State<App>, Input(data): Input) -> Result {
    let mut tx = app.db.begin().await?;
    let (id, email) = consume(&mut tx, Action::Activate, field(&data, "token"), 0).await?;
    let row=sqlx::query("UPDATE user_user SET is_active=true WHERE id=$1 AND email=$2 AND NOT is_active AND NOT suspended")
        .bind(id).bind(&email).execute(&mut *tx).await?;
    if row.rows_affected() != 1 {
        return Err(Action::Activate.invalid());
    }
    tx.commit().await?;
    Ok(success(json!({}), &email))
}

pub(super) async fn request_reset(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let email = address(&data, "email")?;
    rate::email(&app, &actor, &email).await?;
    captcha::check(&app, &data).await?;
    let user: Option<(i32, String, String)> = sqlx::query_as(
        "SELECT id,username,email FROM user_user
         WHERE lower(email)=$1 AND is_active AND NOT suspended ORDER BY id LIMIT 1",
    )
    .bind(email)
    .fetch_optional(&app.db)
    .await?;
    if let Some((id, name, recipient)) = user {
        return send_action(&app, id, Action::Reset, &recipient, &name).await;
    }
    Ok(success(json!({}), SENT))
}

async fn reset_target(app: &App, value: &str) -> Result<Option<(i32, String, String)>> {
    Ok(sqlx::query_as(
        "SELECT u.id,u.password,u.email FROM nwu_actions a JOIN user_user u ON u.id=a.user_id
        WHERE a.digest=$1 AND a.purpose='password_reset' AND a.expires_at>now()
        AND u.is_active AND NOT u.suspended AND a.email=u.email",
    )
    .bind(digest(value))
    .fetch_optional(&app.db)
    .await?)
}

pub(super) async fn verify_reset(State(app): State<App>, Input(data): Input) -> Result {
    if reset_target(&app, field(&data, "token")).await?.is_none() {
        return Ok((StatusCode::BAD_REQUEST, success(json!({}), "no")).into_response());
    }
    Ok(success(json!({}), "ok"))
}

pub(super) async fn reset(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    captcha::check(&app, &data).await?;
    let value = field(&data, "token");
    let next = password::new_password(&data, None)?;
    let (id, current, recipient) = reset_target(&app, value)
        .await?
        .ok_or_else(|| Action::Reset.invalid())?;
    let encoded = hash_password(next).await?;
    let mut tx = app.db.begin().await?;
    let (_, email) = consume(&mut tx, Action::Reset, value, id).await?;
    let actual: String = sqlx::query_scalar("SELECT email FROM user_user WHERE id=$1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    if email != recipient || actual != email {
        return Err(Action::Reset.invalid());
    }
    password::update(&mut tx, id, &current, &encoded).await?;
    tx.commit().await?;
    let result = success(json!({}), "已成功重置密码");
    if actor.user == id {
        session::rotate_session(result, "")
    } else {
        Ok(result)
    }
}

pub(super) async fn bind(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let id = actor.login()?;
    let email = address(&data, "college_email")?;
    rate::email(&app, &actor, &email).await?;
    let domain = email.rsplit('@').next().unwrap_or_default();
    if !domain.eq_ignore_ascii_case(&env("UNIVERSITY_TEACHER_MAIL_SUFFIX", "nwu.edu.cn"))
        && !domain
            .eq_ignore_ascii_case(&env("UNIVERSITY_STUDENT_MAIL_SUFFIX", "stumail.nwu.edu.cn"))
    {
        return Err(ApiError::new(
            400,
            "mail",
            "not_college_email",
            &format!("非{}邮箱", env("UNIVERSITY_CHINESE_NAME", "西北大学")),
        ));
    }
    let username: String = sqlx::query_scalar(
        "UPDATE user_user SET college_email=$1::text,college_email_verified=false
        WHERE id=$2 AND is_active AND NOT suspended AND NOT EXISTS(
        SELECT 1 FROM user_user WHERE id<>$2 AND college_email_verified AND lower(college_email)=$1)
        RETURNING username",
    )
    .bind(&email)
    .bind(id)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(|| account::duplicate_email("college_email"))?;
    send_action(&app, id, Action::Bind, &email, &username).await
}

pub(super) async fn verify_email(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let owner = actor.login()?;
    let mut tx = app.db.begin().await?;
    let (id, email) = consume(&mut tx, Action::Bind, field(&data, "token"), owner).await?;
    let row=sqlx::query("UPDATE user_user SET college_email_verified=true
        WHERE id=$1 AND college_email=$2 AND NOT college_email_verified AND is_active AND NOT suspended")
        .bind(id).bind(&email).execute(&mut *tx).await
        .map_err(|e|if unique(&e){account::duplicate_email("college_email")}else{e.into()})?;
    if row.rows_affected() != 1 {
        return Err(Action::Bind.invalid());
    }
    tx.commit().await?;
    Ok(ok(
        json!({"purpose":Action::Bind.key(),"email":email,"user_id":id}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn strict_addresses_and_subjects() {
        for value in [
            "sender <me@example.org>",
            "bad@example.org\r\nCc: other@example.org",
            "foo@localhost",
        ] {
            assert!(address(&json!({"email":value}), "email").is_err());
        }
        let sender = "noreply@example.org";
        let recipient = "user@example.org";
        assert!(payload(sender, recipient, "激活邮箱", "内容", "").is_ok());
        assert!(
            payload(
                sender,
                recipient,
                "subject\r\nBcc: bad@example.org",
                "内容",
                ""
            )
            .is_err()
        );
    }
}
