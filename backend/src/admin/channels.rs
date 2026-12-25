//! Manual checks bypass event switches and the retry queue. Only the server
//! chooses the destination and the message.
use super::*;
use crate::flag;

enum Delivery {
    Telegram,
    Email,
}

#[derive(serde::Serialize)]
struct Channel {
    id: &'static str,
    label: &'static str,
    target: &'static str,
    unavailable: Option<&'static str>,
    #[serde(skip)]
    delivery: Delivery,
    #[serde(skip)]
    success: &'static str,
}

fn channels() -> [Channel; 2] {
    let missing = |key| env(key, "").trim().is_empty();
    [
        Channel {
            id: "telegram",
            label: "Telegram",
            target: "已配置的管理群组",
            unavailable: (missing("TELEGRAM_BOT_API_TOKEN") || missing("TELEGRAM_CHAT_ID"))
                .then_some("请先配置 Telegram 机器人和管理群组。"),
            delivery: Delivery::Telegram,
            success: "测试消息已发送，请查看 Telegram 管理群组。",
        },
        Channel {
            id: "email",
            label: "邮箱",
            target: "当前管理员的邮箱",
            unavailable: if flag("DEBUG", false) {
                Some("调试模式下不发送邮件。")
            } else if missing("EMAIL_HOST")
                || missing("EMAIL_HOST_USER")
                || missing("EMAIL_HOST_PASSWORD")
            {
                Some("请先配置邮件服务器和发件账号。")
            } else {
                None
            },
            delivery: Delivery::Email,
            success: "邮件服务器已接受测试邮件，请检查收件箱或垃圾邮件。",
        },
    ]
}

pub(super) async fn list(State(app): State<App>, Extension(actor): Extension<Actor>) -> Result {
    auth::require_admin(&app, &actor, PERM).await?;
    Ok(ok(json!({ "channels": channels() })))
}

async fn recipient(app: &App, user: i32) -> Result<String> {
    let email: Option<String> = sqlx::query_scalar(
        "SELECT coalesce(nullif(trim(email),''), CASE WHEN college_email_verified THEN trim(college_email) END)
         FROM user_user WHERE id=$1",
    )
    .bind(user)
    .fetch_one(&app.db)
    .await?;
    auth::address(&json!({"email":email}), "email").map_err(|_| {
        ApiError::new(
            400,
            "channel",
            "missing_email",
            "当前账号没有可用的邮箱，请先绑定并验证邮箱。",
        )
    })
}

pub(super) async fn test(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &actor, PERM).await?;
    if data.as_object().is_none_or(|obj| obj.len() != 1) {
        return Err(ApiError::invalid("channel"));
    }
    let channel = channels()
        .into_iter()
        .find(|c| data["channel"] == c.id)
        .ok_or_else(|| ApiError::invalid("channel"))?;
    if let Some(reason) = channel.unavailable {
        return Err(ApiError::new(409, "channel", "channel_unavailable", reason));
    }
    let subject = format!("[{}] 通知测试", env("WEBSITE_NAME", "本站"));
    let text = format!("{subject}\n这是一条来自管理员面板的测试通知，无需处理。");
    match channel.delivery {
        Delivery::Telegram => deliver(&app, &actor, &channel, send_telegram(&app, &text)).await,
        Delivery::Email => {
            let address = recipient(&app, actor.user).await?;
            deliver(
                &app,
                &actor,
                &channel,
                auth::send_mail(&address, &subject, &text, ""),
            )
            .await
        }
    }
}

async fn deliver(
    app: &App,
    actor: &Actor,
    channel: &Channel,
    send: impl Future<Output = Result<()>>,
) -> Result {
    auth::limit_notification_test(app, actor, channel.id).await?;
    sqlx::query(
        "INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES ($1,$2,1,'test')",
    )
    .bind(actor.user)
    .bind(channel.id)
    .execute(&app.db)
    .await?;
    // Leave time for the response within the browser's 15-second deadline.
    let sent = tokio::time::timeout(Duration::from_secs(12), send)
        .await
        .map_err(|_| {
            ApiError::new(
                504,
                "channel",
                "test_timeout",
                "发送超时，请先确认是否收到测试通知。",
            )
        })?;
    sent.map_err(|_| {
        ApiError::new(
            502,
            "channel",
            "test_failed",
            "测试通知发送失败，请检查渠道配置和网络连接。",
        )
    })?;
    Ok(success(json!({"channel": channel.id}), channel.success))
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::{query, query_scalar};

    #[tokio::test]
    async fn tests_use_the_operators_mailbox_and_never_queue_retries() -> anyhow::Result<()> {
        if std::env::var_os("NWU_INTEGRATION").is_none() {
            return Ok(());
        }
        let app = crate::testing::with_temp_tables(&[
            "user_user",
            "nwu_limit",
            "nwu_console_audit",
            "common_resourcenotificationoutbox",
        ])
        .await?;
        let user = query_scalar("INSERT INTO user_user SELECT * FROM public.user_user WHERE is_superuser LIMIT 1 RETURNING id")
            .fetch_one(&app.db).await?;
        let actor = Actor {
            user,
            ..Actor::default()
        };
        query("UPDATE user_user SET email='me@example.org',college_email='school@example.org',college_email_verified=false")
            .execute(&app.db).await?;
        assert_eq!(recipient(&app, user).await?, "me@example.org");
        query("UPDATE user_user SET email=''")
            .execute(&app.db)
            .await?;
        assert_eq!(recipient(&app, user).await.unwrap_err().status, 400);
        query("UPDATE user_user SET college_email_verified=true")
            .execute(&app.db)
            .await?;
        assert_eq!(recipient(&app, user).await?, "school@example.org");

        let [telegram, email] = channels();
        let failed = deliver(&app, &actor, &telegram, async {
            Err(ApiError::new(500, "internal", "private", "provider detail"))
        })
        .await
        .unwrap_err();
        assert_eq!(failed.status, 502);
        assert!(!failed.body.to_string().contains("provider detail"));
        for _ in 0..2 {
            let sent = deliver(&app, &actor, &telegram, async { Ok(()) }).await?;
            assert_eq!(sent.status(), 200);
        }
        let blocked = deliver(&app, &actor, &telegram, async { panic!("rate limited") })
            .await
            .unwrap_err();
        assert_eq!(blocked.status, 429);
        let sent = deliver(&app, &actor, &email, async { Ok(()) }).await?;
        let body = axum::body::to_bytes(sent.into_body(), 4096).await?;
        let response: Value = serde_json::from_slice(&body)?;
        assert_eq!(response["contents"]["channel"], "email");
        assert_eq!(response["message"], email.success);
        let attempts: i64 = query_scalar(
            "SELECT count(*) FROM nwu_console_audit WHERE actor_id=$1 AND action='test'",
        )
        .bind(user)
        .fetch_one(&app.db)
        .await?;
        assert_eq!(attempts, 4);
        let queued: i64 = query_scalar("SELECT count(*) FROM common_resourcenotificationoutbox")
            .fetch_one(&app.db)
            .await?;
        assert_eq!(queued, 0);
        Ok(())
    }
}
