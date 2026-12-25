use super::*;
use anyhow::anyhow;
use argon2::{Argon2, PasswordHash, PasswordHasher, PasswordVerifier, password_hash::SaltString};
use axum::extract::OriginalUri;
use base64::engine::general_purpose::STANDARD;
use mail::Action;
use pbkdf2::pbkdf2_hmac;
use subtle::ConstantTimeEq;
use tokio::sync::Semaphore;

const POLICY: &str = "$argon2id$v=19$m=19456,t=2,p=1$";
static HASH_SLOTS: Semaphore = Semaphore::const_new(2);

async fn work<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Result<T> {
    let slot = HASH_SLOTS.acquire().await.map_err(anyhow::Error::from)?;
    // Keep the permit until the blocking operation completes, even on cancellation.
    Ok(tokio::task::spawn_blocking(move || {
        let _slot = slot;
        f()
    })
    .await
    .map_err(anyhow::Error::from)?)
}

pub async fn hash_password(password: &str) -> Result<String> {
    let password = password.to_owned();
    work(move || {
        Argon2::default()
            .hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng))
            .map(|h| h.to_string())
            .map_err(|_| ApiError::from(anyhow!("password derivation failed")))
    })
    .await?
}

fn imported(encoded: &str, password: &str) -> Option<bool> {
    let mut fields = encoded.strip_prefix("pbkdf2_sha256$")?.split('$');
    let iterations = fields
        .next()?
        .parse()
        .ok()
        .filter(|n| (1..=10_000_000).contains(n))?;
    let salt = fields.next()?.as_bytes();
    let hash = STANDARD.decode(fields.next()?).ok()?;
    if fields.next().is_some() || hash.len() != 32 || salt.is_empty() {
        return None;
    }
    let mut output = [0u8; 32];
    pbkdf2_hmac::<Sha256>(password.as_bytes(), salt, iterations, &mut output);
    Some(bool::from(output.ct_eq(&hash)))
}

async fn verify(encoded: &str, password: &str) -> Result<bool> {
    let password = password.to_owned();
    let encoded = encoded.to_owned();
    work(move || {
        if encoded.starts_with(POLICY)
            && let Ok(hash) = PasswordHash::new(&encoded)
        {
            return Argon2::default()
                .verify_password(password.as_bytes(), &hash)
                .is_ok();
        }
        if let Some(matches) = imported(&encoded, &password) {
            return matches;
        }
        let _ =
            Argon2::default().hash_password(password.as_bytes(), &SaltString::generate(&mut OsRng));
        false
    })
    .await
}

pub(super) fn rules(password: &str) -> Result<()> {
    if !(8..=30).contains(&password.chars().count()) {
        return Err(ApiError::new(
            400,
            "password",
            "password_not_match_length",
            "密码长度必须在8-30之间",
        ));
    }
    if !password.bytes().any(|b| b.is_ascii_uppercase())
        || !password.bytes().any(|b| b.is_ascii_lowercase())
        || !password.bytes().any(|b| b.is_ascii_digit())
    {
        return Err(ApiError::new(
            400,
            "password",
            "password_invalid_char",
            "密码必须同时包含大写字母, 小写字母, 数字",
        ));
    }
    Ok(())
}

pub(super) fn new_password<'a>(data: &'a Value, old: Option<&str>) -> Result<&'a str> {
    let password = field(data, "new_password");
    if password != field(data, "confirm_password") {
        return Err(ApiError::new(
            400,
            "password",
            "password_re_not_consistent",
            "两次输入的密码不一致",
        ));
    }
    // Imported passwords may predate the current complexity policy.
    if old == Some(password) {
        return Err(ApiError::new(
            400,
            "password",
            "password_re_equal_old",
            "新老密码不可以一致",
        ));
    }
    rules(password)?;
    Ok(password)
}

pub(super) fn incorrect() -> ApiError {
    ApiError::new(401, "credentials", "password_incorrect", "密码错误")
}

pub(super) async fn login(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Input(data): Input,
) -> Result {
    let resend = uri.path() == "/api/user/active/";
    limit(&app, &actor, "login").await?;
    if !resend && actor.user != 0 {
        return Err(ApiError::new(400, "login", "have_login", "已经登录"));
    }
    ApiError::require_fields(&data, &["username", "password"])?;
    let name = field(&data, "username");
    let password = field(&data, "password");
    if name.is_empty() || name.len() > 600 {
        return Err(ApiError::invalid("username"));
    }
    if password.is_empty() || password.len() > 4096 {
        return Err(ApiError::invalid("password"));
    }
    let attempt = rate::Attempt::begin(&app, &actor, name).await?;
    let row: Option<(i32, String, bool, String)> = sqlx::query_as(
        "SELECT id,password,is_active,email FROM user_user WHERE username=$1 AND NOT suspended",
    )
    .bind(name)
    .fetch_optional(&app.db)
    .await?;
    let valid = verify(
        row.as_ref().map(|v| v.1.as_str()).unwrap_or_default(),
        password,
    )
    .await?;
    let (id, current, active, email) = row.filter(|_| valid).ok_or_else(incorrect)?;
    attempt.accepted(&app).await?;
    if resend {
        if active {
            return Ok(StatusCode::NO_CONTENT.into_response());
        }
        rate::email(&app, &actor, &email).await?;
        return mail::send_action(&app, id, Action::Activate, &email, name).await;
    }
    if !active {
        return Err(ApiError::new(403, "user", "not_active", "用户尚未激活"));
    }
    let upgraded = if current.starts_with(POLICY) {
        None
    } else {
        Some(hash_password(password).await?)
    };
    let session = token();
    let mut tx = app.db.begin().await?;
    let result:Value=sqlx::query_scalar(
        "UPDATE user_user SET last_login=now(), password=coalesce($1,password)
         WHERE id=$2 AND username=$3 AND password=$4 AND is_active AND NOT suspended
         RETURNING jsonb_build_object('id',id,'username',username,'email',email,'date_joined',date_joined,
             'nickname',nickname,'bio',bio,'uuid',uuid,'avatar',avatar_uuid,'has_avatar',avatar_uuid<>$5)")
        .bind(upgraded).bind(id).bind(name).bind(current).bind(app.default_avatar)
        .fetch_optional(&mut *tx).await?.ok_or_else(incorrect)?;
    sqlx::query("DELETE FROM nwu_actions WHERE user_id=$1 AND purpose='password_reset'")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("INSERT INTO nwu_sessions(digest,user_id,expires_at) VALUES($1,$2,now()+interval '14 days')")
        .bind(digest(&session)).bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    session::rotate_session(ok(result), &session)
}

pub(super) async fn logout(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    actor.login()?;
    sqlx::query("DELETE FROM nwu_sessions WHERE digest=$1")
        .bind(&actor.session)
        .execute(&app.db)
        .await?;
    let url = field(&data, "currentUrl");
    let redirect = if url.starts_with('/') && !url.starts_with("//") && !url.contains('\\') {
        url
    } else {
        "/"
    };
    session::rotate_session(success(json!({"redirectUrl":redirect}), "成功登出"), "")
}

pub(super) async fn update(
    db: &mut PgConnection,
    id: i32,
    current: &str,
    next: &str,
) -> Result<()> {
    let updated=sqlx::query("UPDATE user_user SET password=$1 WHERE id=$2 AND password=$3 AND is_active AND NOT suspended")
        .bind(next).bind(id).bind(current).execute(&mut *db).await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError::new(401, "token", "invalid_token", "无效的token"));
    }
    sqlx::query("DELETE FROM nwu_sessions WHERE user_id=$1")
        .bind(id)
        .execute(&mut *db)
        .await?;
    sqlx::query("DELETE FROM nwu_actions WHERE user_id=$1 AND purpose='password_reset'")
        .bind(id)
        .execute(&mut *db)
        .await?;
    Ok(())
}

pub(super) async fn change(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let id = actor.login()?;
    limit(&app, &actor, "login").await?;
    let old = field(&data, "old_password");
    let current: String = sqlx::query_scalar("SELECT password FROM user_user WHERE id=$1")
        .bind(id)
        .fetch_one(&app.db)
        .await?;
    if old.is_empty() || !verify(&current, old).await? {
        return Err(ApiError::new(
            400,
            "password",
            "password_old_not_true",
            "旧密码不正确",
        ));
    }
    let next = new_password(&data, Some(old))?;
    let encoded = hash_password(next).await?;
    let mut tx = app.db.begin().await?;
    update(&mut tx, id, &current, &encoded).await?;
    tx.commit().await?;
    session::rotate_session(success(json!({}), "已成功重置密码, 即将登出"), "")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn password_formats() {
        let p = "Good9Word";
        for invalid in ["lower1234", "UPPERCASE9", "NoNumber", "Aa9"] {
            assert!(rules(invalid).is_err())
        }
        assert!(rules(p).is_ok());
        let Ok(encoded) = hash_password(p).await else {
            panic!("could not hash")
        };
        assert!(encoded.starts_with(POLICY) && encoded.len() <= 128);
        let mut buf = [0u8; 32];
        pbkdf2_hmac::<Sha256>(p.as_bytes(), b"fixture-salt", 10000, &mut buf);
        let legacy = "pbkdf2_sha256$10000$fixture-salt$".to_owned() + &STANDARD.encode(buf);
        for hash in [encoded, legacy] {
            assert!(matches!(verify(&hash, p).await, Ok(true)));
            assert!(matches!(verify(&hash, "wrong").await, Ok(false)));
        }
        assert!(matches!(verify("!", p).await, Ok(false)));
    }
}
