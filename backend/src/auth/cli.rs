use super::*;

pub async fn cli(app: &App, args: &[String]) -> Result<()> {
    let usage = || {
        ApiError::new(
            400,
            "command",
            "usage",
            "passkey enroll USER | list USER | revoke USER (--credential-id ID | --all)",
        )
    };
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let (command, name, rest) = match args.as_slice() {
        ["clean-auth"] => {
            for table in [
                "nwu_sessions",
                "nwu_actions",
                "nwu_captcha",
                "nwu_proofs",
                "nwu_limit",
                "nwu_login_state",
                "nwu_ceremonies",
            ] {
                sqlx::query(&format!("DELETE FROM {table} WHERE expires_at<=now()"))
                    .execute(&app.db)
                    .await?;
            }
            return Ok(());
        }
        ["create-admin"] => {
            let name = env("DEFAULT_SUPER_USER_USERNAME", "");
            let password = env("DEFAULT_SUPER_USER_PASSWORD", "");
            let email = env("DEFAULT_SUPER_USER_EMAIL", "");
            if name.is_empty() || password.is_empty() || email.is_empty() {
                return Err(ApiError::invalid("DEFAULT_SUPER_USER"));
            }
            let id: i32 = number("DEFAULT_SUPER_USER_ID", 2147483000)
                .try_into()
                .map_err(|_| ApiError::invalid("DEFAULT_SUPER_USER_ID"))?;
            sqlx::query("INSERT INTO user_user(id,password,is_superuser,username,first_name,last_name,email,is_staff,
                is_active,date_joined,nickname,avatar_uuid,college_email_verified,private_reply,private_review,uuid)
                VALUES($1,$2,true,$3,'','',$4,true,true,now(),$3,$5,false,0,0,$6)")
                .bind(id).bind(hash_password(&password).await?).bind(name).bind(email).bind(app.default_avatar)
                .bind(Uuid::new_v4()).execute(&app.db).await?;
            println!("已创建管理员 #{id}");
            return Ok(());
        }
        ["passkey", command, name, rest @ ..] => (*command, *name, rest),
        _ => return Err(usage()),
    };
    let mut tx = app.db.begin().await?;
    let (id, eligible): (i32, bool) = sqlx::query_as(
        "SELECT id,is_staff AND is_active AND NOT suspended
        FROM user_user WHERE username=$1 FOR UPDATE",
    )
    .bind(name)
    .fetch_one(&mut *tx)
    .await?;
    let result = match (command, rest) {
        ("enroll", []) => {
            if !eligible {
                return Err(ApiError::new(
                    403,
                    "user",
                    "not_staff",
                    "仅支持已启用的管理员账号",
                ));
            }
            let code = token();
            sqlx::query(
                "UPDATE management_panel_adminpasskeyenrollment SET used_at=now()
                WHERE user_id=$1 AND used_at IS NULL",
            )
            .bind(id)
            .execute(&mut *tx)
            .await?;
            sqlx::query("INSERT INTO management_panel_adminpasskeyenrollment(user_id,token_digest,created_at,expires_at)
               VALUES($1,$2,now(),now()+interval '5 minutes')").bind(id).bind(digest(&code)).execute(&mut *tx).await?;
            format!("请登录并打开 /manage，在 5 分钟内输入以下一次性绑定码。\n{code}")
        }
        ("list", []) => {
            let records:Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(keys),'[]') FROM (
                SELECT id,name,created_at,last_used_at,revoked_at FROM management_panel_adminpasskeycredential
                WHERE user_id=$1 ORDER BY id) keys").bind(id).fetch_one(&mut *tx).await?;
            serde_json::to_string_pretty(&records)?
        }
        ("revoke", options) => {
            let key = match options {
                ["--all"] => 0,
                ["--credential-id", value] => value
                    .parse::<i32>()
                    .ok()
                    .filter(|n| *n > 0)
                    .ok_or_else(usage)?,
                _ => return Err(usage()),
            };
            let count = sqlx::query(
                "UPDATE management_panel_adminpasskeycredential SET revoked_at=now()
              WHERE user_id=$1 AND ($2::int=0 OR id=$2) AND revoked_at IS NULL",
            )
            .bind(id)
            .bind(key)
            .execute(&mut *tx)
            .await?
            .rows_affected();
            if count == 0 {
                return Err(ApiError::missing());
            }
            sqlx::query(passkey::BUMP)
                .bind(id)
                .execute(&mut *tx)
                .await?;
            format!("已撤销 {count} 个 Passkey。")
        }
        _ => return Err(usage()),
    };
    tx.commit().await?;
    println!("{result}");
    Ok(())
}
