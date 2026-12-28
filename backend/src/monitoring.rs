//! First-party diagnostics. Only bounded, allowlisted labels and numeric
//! coordinates reach the database, never raw errors, URLs or session details.
use crate::{Actor, ApiError, App, Result, auth, ok};
use axum::{
    Extension, Router,
    body::to_bytes,
    extract::{Request, State},
    http::header,
    routing::{get, post},
};
use chrono::{DateTime, TimeDelta, Utc};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

pub(crate) fn routes() -> Router<App> {
    Router::new()
        .route("/api/monitoring/", post(collect))
        .route("/api/management/monitoring/", get(dashboard))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    events: Vec<Event>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Event {
    id: Uuid,
    at: i64,
    release: String,
    page: String,
    browser: String,
    kind: String,
    error_type: Option<String>,
    chunk: Option<String>,
    line: Option<i32>,
    col: Option<i32>,
    ms: Option<i32>,
    context: Option<ErrorContext>,
}

// Re-serialize only validated fields. No client-supplied free-form JSON is stored.
#[derive(Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
struct ErrorContext {
    source: String,
    category: String,
    mounted: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    target_page: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    asset: Option<String>,
}

impl ErrorContext {
    fn valid(&self) -> bool {
        matches!(
            self.source.as_str(),
            "router" | "vue" | "window" | "rejection" | "preload"
        ) && matches!(
            self.category.as_str(),
            "module" | "style" | "preload" | "resize" | "analytics" | "other_script" | "runtime"
        ) && self
            .target_page
            .as_deref()
            .is_none_or(|target| self.source == "router" && page(target))
            && self.asset.as_deref().is_none_or(|asset| {
                matches!(self.category.as_str(), "module" | "style")
                    && asset != "unknown"
                    && chunk(asset)
            })
    }
}

fn browser(value: &str) -> bool {
    let family = if let Some((name, version)) = value.split_once('/') {
        if !(1..=3).contains(&version.len()) || !version.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        name
    } else {
        value
    };
    matches!(family, "Chrome" | "Firefox" | "Safari" | "Edge" | "Other")
}

fn page(value: &str) -> bool {
    matches!(
        value,
        "/" | "/review/course"
            | "/review/teacher"
            | "/review/timeline"
            | "/user/settings"
            | "/user"
            | "/login"
            | "/message"
            | "/disk"
            | "/upload"
            | "/guestbook"
            | "/announcements"
            | "/blog"
            | "/home"
            | "/about"
            | "/other"
    )
}

fn error_type(value: &str) -> bool {
    matches!(
        value,
        "TypeError"
            | "SyntaxError"
            | "ReferenceError"
            | "RangeError"
            | "URIError"
            | "EvalError"
            | "AggregateError"
            | "DOMException"
            | "AbortError"
            | "TimeoutError"
            | "NetworkError"
            | "SecurityError"
            | "NotAllowedError"
            | "QuotaExceededError"
            | "ChunkLoadError"
            | "UnhandledRejection"
            | "Error"
    )
}

fn chunk(value: &str) -> bool {
    value == "unknown"
        || (value.len() == 8
            && value
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
}

impl Event {
    fn valid(&self) -> bool {
        let release = self.release.as_str();
        let valid_release = release == "unknown"
            || ((7..=40).contains(&release.len())
                && release
                    .bytes()
                    .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));
        if !valid_release
            || !browser(&self.browser)
            || !page(&self.page)
            || self.id.get_version_num() != 4
            || self.id.get_variant() != uuid::Variant::RFC4122
        {
            return false;
        }
        match self.kind.as_str() {
            "error" => {
                self.ms.is_none()
                    && self.context.as_ref().is_none_or(ErrorContext::valid)
                    && self.error_type.as_deref().is_some_and(error_type)
                    && self.chunk.as_deref().is_some_and(chunk)
                    && matches!(self.line, Some(0..=10_000_000))
                    && matches!(self.col, Some(0..=10_000_000))
            }
            "load" | "route" | "directory" => {
                matches!(self.ms, Some(0..=600_000))
                    && self.context.is_none()
                    && self.error_type.is_none()
                    && self.chunk.is_none()
                    && self.line.is_none()
                    && self.col.is_none()
            }
            _ => false,
        }
    }
}

async fn collect(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    req: Request,
) -> Result {
    if !req
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ty| ty.split(';').next())
        .is_some_and(|ty| ty.trim().eq_ignore_ascii_case("application/json"))
    {
        return Err(ApiError::body(415, json!({"detail":"不支持的媒体类型。"})));
    }
    let body = to_bytes(req.into_body(), 16 << 10)
        .await
        .map_err(|_| ApiError::body(413, json!({"detail":"请求过大。"})))?;
    let Batch { events } =
        serde_json::from_slice(&body).map_err(|_| ApiError::invalid("events"))?;
    if !(1..=20).contains(&events.len()) || !events.iter().all(Event::valid) {
        return Err(ApiError::invalid("events"));
    }
    let now = Utc::now();
    let skew = TimeDelta::minutes(5);
    // Expired offline records should not prevent the rest of the queue draining.
    let mut fresh: Vec<_> = events
        .iter()
        .filter_map(|e| {
            let at = DateTime::from_timestamp_millis(e.at)?;
            (now - TimeDelta::days(1) - skew..=now + skew)
                .contains(&at)
                .then_some((e, at.min(now)))
        })
        .collect();
    if fresh.is_empty() {
        return Ok(ok(json!({"accepted":0})));
    }
    // Concurrent tabs may flush overlapping batches. Take locks in UUID order.
    fresh.sort_unstable_by_key(|(event, _)| event.id);
    let mut query = sqlx::QueryBuilder::new(
        "INSERT INTO nwu_frontend_events
          (id, occurred_at, release, page, browser, kind, error_type, chunk, line, col, ms, error_context) ",
    );
    query.push_values(fresh, |mut row, (e, at)| {
        row.push_bind(e.id)
            .push_bind(at)
            .push_bind(&e.release)
            .push_bind(&e.page)
            .push_bind(&e.browser)
            .push_bind(&e.kind)
            .push_bind(&e.error_type)
            .push_bind(&e.chunk)
            .push_bind(e.line)
            .push_bind(e.col)
            .push_bind(e.ms)
            .push_bind(e.context.as_ref().map(sqlx::types::Json));
    });
    query.push(" ON CONFLICT (id) DO NOTHING");
    let mut tx = app.db.begin().await?;
    let accepted = query.build().execute(&mut *tx).await?.rows_affected();
    if accepted > 0 {
        auth::limit_monitoring(&mut tx, &actor, accepted as i32).await?;
    }
    tx.commit().await?;
    Ok(ok(json!({"accepted":accepted})))
}

async fn dashboard(State(app): State<App>, Extension(actor): Extension<Actor>) -> Result {
    auth::require_admin(&app, &actor, "").await?;
    let value: Value = sqlx::query_scalar(include_str!("monitoring/dashboard.query"))
        .fetch_one(&app.db)
        .await?;
    Ok(ok(value))
}
