use crate::{Actor, ApiError, App, Input, Result, auth, env, ok, success};
use axum::{
    Extension, Router,
    extract::State,
    routing::{get, post},
};
use serde_json::{Value, json};
use std::time::Duration;

mod channels;

pub(crate) const PERM: &str = "management_panel.change_telegramnotificationsettings";
const FIELDS: [&str; 4] = [
    "user_registration_enabled",
    "guestbook_entry_enabled",
    "course_review_enabled",
    "reply_enabled",
];
const SELECT: &str = "SELECT to_jsonb(t)-'id'-'updated_at' FROM management_panel_telegramnotificationsettings t WHERE id=1";
pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/api/management/notifications/telegram/",
            get(read).post(update),
        )
        .route(
            "/api/management/notifications/channels/",
            get(channels::list),
        )
        .route("/api/management/notifications/test/", post(channels::test))
}
async fn settings(app: &App) -> Result<Value> {
    Ok(sqlx::query_scalar(SELECT)
        .fetch_optional(&app.db)
        .await?
        .unwrap_or_else(|| {
            Value::Object(
                FIELDS
                    .iter()
                    .map(|f| (f.to_string(), json!(true)))
                    .collect(),
            )
        }))
}
async fn read(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    auth::require_admin(&app, &a, PERM).await?;
    Ok(ok(settings(&app).await?))
}
async fn update(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PERM).await?;
    if data.as_object().is_none_or(|obj| obj.len() != FIELDS.len()) {
        return Err(ApiError::invalid("settings"));
    }
    let mut query=sqlx::query_scalar("INSERT INTO management_panel_telegramnotificationsettings AS t(id,user_registration_enabled,guestbook_entry_enabled,course_review_enabled,reply_enabled,updated_at)
    VALUES(1,$1,$2,$3,$4,now()) ON CONFLICT(id) DO UPDATE SET (user_registration_enabled,guestbook_entry_enabled,course_review_enabled,reply_enabled,updated_at)=($1,$2,$3,$4,now())
    RETURNING to_jsonb(t)-'id'-'updated_at'");
    for key in FIELDS {
        let value = data[key]
            .as_bool()
            .or_else(|| data[key].as_str()?.parse().ok())
            .ok_or_else(|| ApiError::invalid(key))?;
        query = query.bind(value);
    }
    let mut tx = app.db.begin().await?;
    let settings: Value = query.fetch_one(&mut *tx).await?;
    sqlx::query("INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES ($1,'telegram',1,'update')")
        .bind(a.user).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(success(settings, "Telegram 通知设置已保存"))
}
pub async fn send_telegram(app: &App, content: &str) -> Result<()> {
    let token = env("TELEGRAM_BOT_API_TOKEN", "");
    let chat = env("TELEGRAM_CHAT_ID", "");
    if token.trim().is_empty() || chat.trim().is_empty() {
        return Err(ApiError::internal());
    }
    let response = app
        .client
        .post(format!("https://api.telegram.org/bot{token}/sendMessage"))
        .timeout(Duration::from_secs(8))
        .form(&[("chat_id", chat.as_str()), ("text", content)])
        .send()
        .await?;
    if !response.status().is_success() {
        return Err(ApiError::internal());
    }
    Ok(())
}
pub async fn notify(app: &App, kind: &str, content: &str) {
    if env("TELEGRAM_BOT_API_TOKEN", "").is_empty() || env("TELEGRAM_CHAT_ID", "").is_empty() {
        return;
    }
    if let Err(err) = enqueue(app, kind, content).await {
        tracing::error!(kind,status=%err.status,"could not persist operator notification");
    }
}
async fn enqueue(app: &App, kind: &str, content: &str) -> Result<()> {
    let key = format!("{kind}_enabled");
    if settings(app).await?[&key] == false {
        return Ok(());
    }
    enqueue_operator(
        app,
        &format!("operator:{}", uuid::Uuid::new_v4()),
        kind,
        content,
    )
    .await?;
    Ok(())
}

pub(crate) async fn enqueue_operator(
    app: &App,
    key: &str,
    kind: &str,
    content: &str,
) -> sqlx::Result<()> {
    let msg: String = content.chars().take(4000).collect();
    sqlx::query("INSERT INTO common_resourcenotificationoutbox(event_key,channel,subject,body,status,attempts,available_at,last_error,created_at,updated_at,aggregation_key,result_snapshot)
          VALUES($1,'telegram',$2,$3,$4,0,now(),'',now(),now(),'','{}') ON CONFLICT (event_key) DO NOTHING")
        .bind(key).bind(kind).bind(msg).bind(crate::files::status::NoticeStatus::Pending.as_str()).execute(&app.db).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn notices_follow_settings_and_are_durable() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        assert!(
            read(State(app.clone()), Extension(Actor::default()))
                .await
                .is_err()
        );
        let text = uuid::Uuid::new_v4().to_string();
        enqueue(&app, "reply", &text).await?;
        let pending:bool=sqlx::query_scalar("SELECT EXISTS(SELECT FROM common_resourcenotificationoutbox WHERE event_key LIKE 'operator:%' AND status='pending' AND body=$1)").bind(&text).fetch_one(&app.db).await?;
        assert!(pending);
        crate::files::worker_step(&app).await?;
        let retrying: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM common_resourcenotificationoutbox WHERE body=$1 AND status='retry' AND attempts=1 AND sent_at IS NULL AND available_at>now())",
        )
        .bind(text)
        .fetch_one(&app.db)
        .await?;
        assert!(retrying);
        Ok(())
    }
}
