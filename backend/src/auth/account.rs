use super::*;
use rand::{
    distributions::{Alphanumeric, DistString},
    seq::SliceRandom,
};
use std::sync::LazyLock;

fn nickname() -> String {
    static ADJ: LazyLock<Vec<&'static str>> =
        LazyLock::new(|| words(include_str!("adjective.json")));
    static NOUN: LazyLock<Vec<&'static str>> = LazyLock::new(|| words(include_str!("noun.json")));
    fn words(raw: &'static str) -> Vec<&'static str> {
        serde_json::from_str::<Vec<&str>>(raw)
            .unwrap_or_default()
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect()
    }
    let adj = ADJ.choose(&mut OsRng).unwrap_or(&"快乐");
    let noun = NOUN.choose(&mut OsRng).unwrap_or(&"同学");
    format!("{adj}的{noun}{}", Alphanumeric.sample_string(&mut OsRng, 4))
}

pub(crate) fn duplicate_name() -> ApiError {
    ApiError::new(
        400,
        "username",
        "username_duplicate",
        "已存在一位使用该名字的用户",
    )
}

pub(crate) fn duplicate_email(key: &str) -> ApiError {
    ApiError::new(400, key, "email_duplicate", "此邮箱已被注册")
}

pub(crate) fn name_rules(name: &str) -> Result<()> {
    if !(8..=29).contains(&name.chars().count()) {
        return Err(ApiError::new(
            400,
            "username",
            "username_not_match_length",
            "用户名长度必须在8到29个字符之间",
        ));
    }
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        return Err(ApiError::new(
            400,
            "username",
            "username_invalid_char",
            "用户名只能包含字母、数字和下划线",
        ));
    }
    if !name.bytes().any(|b| b.is_ascii_alphabetic()) {
        return Err(ApiError::new(
            400,
            "username",
            "invalid",
            "用户名必须包含至少一个字母",
        ));
    }
    Ok(())
}

async fn available(app: &App, name: &str) -> Result<()> {
    name_rules(name)?;
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM user_user WHERE username=$1)")
        .bind(name)
        .fetch_one(&app.db)
        .await?
    {
        return Err(duplicate_name());
    }
    Ok(())
}

pub(super) async fn username(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    limit(&app, &actor, "search").await?;
    available(&app, field(&data, "username")).await?;
    Ok(success(json!({}), "用户名可用"))
}

pub(super) async fn register(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    limit(&app, &actor, "login").await?;
    limit(&app, &actor, "register_attempt").await?;
    let email = mail::address(&data, "email")?;
    captcha::check(&app, &data).await?;
    let name = field(&data, "username");
    available(&app, name).await?;
    let blocked = env("UNIVERSITY_MAIL_SUFFIX", "nwu.edu.cn").to_lowercase();
    if email.ends_with(&format!("@{blocked}")) || email.ends_with(&format!(".{blocked}")) {
        return Err(ApiError::new(
            400,
            "email",
            "invalid_college_email",
            &format!(
                "注册时不可使用{}邮箱",
                env("UNIVERSITY_CHINESE_NAME", "西北大学")
            ),
        ));
    }
    if sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM user_user WHERE lower(email)=$1)")
        .bind(&email)
        .fetch_one(&app.db)
        .await?
    {
        return Err(duplicate_email("email"));
    }
    let password = field(&data, "password");
    password::rules(password)?;
    rate::email(&app, &actor, &email).await?;
    rate::registration(&app, &actor, name, &email).await?;
    let encoded = hash_password(password).await?;
    let mut tx = app.db.begin().await?;
    // Historical addresses may be shared. Serialize new registrations for this
    // address without imposing a uniqueness constraint on imported records.
    sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,41))")
        .bind(&email)
        .execute(&mut *tx)
        .await?;
    let id:i32=sqlx::query_scalar("INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
        first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
        SELECT $1,$2::text,$3,$4,$5,$6,now(),'','',false,false,false,false,0,0
        WHERE NOT EXISTS(SELECT 1 FROM user_user WHERE lower(email)=$2) RETURNING id")
        .bind(name).bind(&email).bind(encoded).bind(nickname()).bind(app.default_avatar).bind(Uuid::new_v4())
        .fetch_optional(&mut *tx).await.map_err(|e|if unique(&e){duplicate_name()}else{e.into()})?
        .ok_or_else(||duplicate_email("email"))?;
    tx.commit().await?;
    notify(
        &app,
        "user_registration",
        &format!("新用户注册\n用户 {name} (#{id})\n邮箱 {email}"),
    )
    .await;
    // The account is durable. Only the activation email can be retried now.
    match mail::deliver_action(&app, id, mail::Action::Activate, &email, name).await {
        Ok((mut contents, message)) => {
            contents["activation_email_sent"] = json!(true);
            Ok(success(contents, message))
        }
        Err(error) => {
            tracing::warn!(user_id = id, status = %error.status, "registration activation email failed");
            Ok(success(
                json!({"activation_email_sent":false}),
                "账号已创建，激活邮件发送失败。请尝试登录后重新发送，无需重复注册。",
            ))
        }
    }
}

pub(super) async fn me(app: State<App>, actor: Extension<Actor>) -> Result {
    let id = actor.login()?;
    profile(app, actor, Path(id)).await
}

pub(super) async fn profile(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Path(id): Path<i32>,
) -> Result {
    let profile=sqlx::query_scalar("SELECT jsonb_build_object('id',id,'bio',bio,'nickname',nickname,
        'verified',college_email_verified,'date_joined',date_joined,'uuid',uuid,'avatar',avatar_uuid,
        'has_avatar',avatar_uuid<>$2,'is_me',id=$3)
        || CASE WHEN id=$3 THEN jsonb_build_object('email',email,'username',username,'college_email',college_email,
        'is_staff',is_staff) ELSE '{}'::jsonb END FROM user_user WHERE id=$1")
        .bind(id).bind(app.default_avatar).bind(actor.user).fetch_optional(&app.db).await?
        .ok_or_else(||ApiError::new(400,"user","user_not_exist","目标用户不存在"))?;
    Ok(ok(profile))
}

fn nickname_rules(name: &str) -> Result<()> {
    if !(2..=30).contains(&name.chars().count()) {
        return Err(ApiError::new(
            400,
            "nickname",
            "nickname_not_match_length",
            "昵称长度必须在2到30之间",
        ));
    }
    if !name.chars().all(|c| {
        ('一'..='龥').contains(&c) || c.is_ascii_alphanumeric() || "!@#$%^&*()_+~-={}".contains(c)
    }) {
        return Err(ApiError::new(
            400,
            "nickname",
            "nickname_invalid_char",
            "昵称只能包含汉字、英文字母、数字和!@#$%^&*()_+~-={}",
        ));
    }
    Ok(())
}

fn settings_changed() -> ApiError {
    ApiError::new(
        409,
        "settings",
        "settings_changed",
        "其他页面已修改同一项设置，请核对后再保存。",
    )
}

pub(super) async fn edit(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let id = actor.login()?;
    let nickname = data.get("nickname").map(|_| field(&data, "nickname"));
    let expected = |key: &str| {
        data.get(key)
            .map(|value| value.as_str().ok_or_else(|| ApiError::invalid(key)))
            .transpose()
    };
    if let Some(name) = nickname {
        nickname_rules(name)?
    }
    let bio = match data.get("bio") {
        None | Some(Value::Null) => None,
        Some(Value::String(text)) if text.trim().is_empty() => None,
        Some(Value::String(text)) if text.trim().chars().count() <= 255 => Some(text.trim()),
        _ => return Err(ApiError::invalid("bio")),
    };
    let mut tx = app.db.begin().await?;
    let avatar = if data.get("avatar_uuid").is_some() {
        let bad = || ApiError::new(400, "avatar_uuid", "avatar_uuid_error", "头像uuid错误");
        let avatar = Uuid::parse_str(field(&data, "avatar_uuid")).map_err(|_| bad())?;
        crate::files::lock_file_lifecycle(&mut tx).await?;
        let valid: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM common_uploadedfile WHERE id=$1 AND file_type='avatar'
          AND (created_by_id=$2 OR id IN ($3,$4)))",
        )
        .bind(avatar)
        .bind(id)
        .bind(app.default_avatar)
        .bind(app.anonymous_avatar)
        .fetch_one(&mut *tx)
        .await?;
        if !valid {
            return Err(bad());
        }
        Some(avatar)
    } else {
        None
    };
    // New clients only compare the fields being edited. Keep legacy partial
    // writes and perform the comparison under the UPDATE's row lock.
    let profile=sqlx::query_scalar("UPDATE user_user SET nickname=coalesce($2,nickname),
        avatar_uuid=coalesce($3,avatar_uuid),bio=CASE WHEN $4 THEN $5 ELSE bio END WHERE id=$1
        AND ($7::text IS NULL OR nickname=$7)
        AND ($8::text IS NULL OR coalesce(bio,'')=$8)
        RETURNING jsonb_build_object('id',id,'nickname',nickname,'bio',bio,'uuid',uuid,'avatar',avatar_uuid,
        'has_avatar',avatar_uuid<>$6)")
        .bind(id).bind(nickname).bind(avatar).bind(data.get("bio").is_some()).bind(bio).bind(app.default_avatar)
        .bind(expected("expected_nickname")?).bind(expected("expected_bio")?)
        .fetch_optional(&mut *tx).await?.ok_or_else(settings_changed)?;
    tx.commit().await?;
    Ok(ok(profile))
}

fn privacy_value(level: i32) -> Value {
    let explain = match level {
        0 => "允许所有人",
        1 => "允许登录用户",
        _ => "禁止所有人",
    };
    json!({"setting":level,"explain":explain})
}

fn privacy_result((review, reply): (i32, i32)) -> Value {
    json!({"review":privacy_value(review),"reply":privacy_value(reply)})
}

pub(super) async fn privacy(State(app): State<App>, Extension(actor): Extension<Actor>) -> Result {
    let pair = sqlx::query_as("SELECT private_review,private_reply FROM user_user WHERE id=$1")
        .bind(actor.login()?)
        .fetch_one(&app.db)
        .await?;
    Ok(ok(privacy_result(pair)))
}

pub(super) async fn edit_privacy(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let id = actor.login()?;
    let read = |key: &str, msg: &str| -> Result<Option<i32>> {
        let Some(v) = data.get(key) else {
            return Ok(None);
        };
        let level = v
            .as_i64()
            .or_else(|| v.as_str()?.parse().ok())
            .filter(|n| (0..=2).contains(n))
            .ok_or_else(|| ApiError::new(400, key, &format!("{key}_error"), msg))?;
        Ok(Some(level as i32))
    };
    let pair = sqlx::query_as(
        "UPDATE user_user SET private_review=coalesce($2,private_review),
        private_reply=coalesce($3,private_reply) WHERE id=$1
        AND ($4::int IS NULL OR private_review=$4)
        AND ($5::int IS NULL OR private_reply=$5)
        RETURNING private_review,private_reply",
    )
    .bind(id)
    .bind(read("private_review", "评价隐私错误")?)
    .bind(read("private_reply", "回复隐私错误")?)
    .bind(read("expected_private_review", "评价隐私错误")?)
    .bind(read("expected_private_reply", "回复隐私错误")?)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(settings_changed)?;
    Ok(success(privacy_result(pair), "设置成功"))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names_and_nicknames() {
        assert!(name_rules("USER_123").is_ok());
        assert!(name_rules("12345___").is_err());
        assert!(name_rules("用户_ADMIN").is_err());
        assert!(nickname_rules("新昵称123").is_ok());
        assert!(nickname_rules("<script>").is_err());
        for _ in 0..10 {
            assert!(nickname_rules(&nickname()).is_ok())
        }
    }
}
