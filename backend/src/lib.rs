#![forbid(unsafe_code)]
use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, FromRequest, Multipart, Request, State},
    http::{HeaderValue, StatusCode, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::get,
};
use serde_json::{Value, json};
use sqlx::{
    PgPool,
    postgres::{PgConnectOptions, PgPoolOptions},
};
use std::{sync::Arc, time::Duration};
use tracing::Instrument;
use uuid::Uuid;

mod admin;
pub mod auth;
pub mod community;
mod config;
pub mod db;
mod diagnostics;
pub mod files;
pub mod import;
mod ip_location;
mod monitoring;
mod network;
pub use network::refresh::start_routing_updates;
pub mod ops;
pub mod storage;
pub mod traffic;
pub use admin::{notify, send_telegram};
pub use config::*;
mod console;

#[derive(Clone)]
pub struct App {
    pub db: PgPool,
    pub client: reqwest::Client,
    pub secret: Arc<str>,
    pub default_avatar: Uuid,
    pub anonymous_avatar: Uuid,
    download_stats_retention_days: i32,
    network: Arc<network::Network>,
    ip_locations: Arc<ip_location::Locations>,
    pub(crate) traffic: Arc<traffic::Guard>,
}
// Private object-store gateways and isolated HTTPS rehearsals can add their
// own issuer. Keep the public trust roots and normal hostname checks.
fn outbound_http() -> anyhow::Result<reqwest::ClientBuilder> {
    let mut builder = reqwest::Client::builder().redirect(reqwest::redirect::Policy::none());
    if let Some(path) = std::env::var_os("HTTP_EXTRA_CA_FILE").filter(|p| !p.is_empty()) {
        let pem = std::fs::read(path)?;
        let cert = reqwest::Certificate::from_pem(&pem)?;
        builder = builder.add_root_certificate(cert);
    }
    Ok(builder)
}
impl App {
    pub async fn connect() -> anyhow::Result<Self> {
        let network = Arc::new(network::Network::from_env()?);
        let secret = env("SECRET_KEY", "");
        anyhow::ensure!(
            !secret.is_empty() && !env("DB_USER", "").is_empty() && !env("DB_NAME", "").is_empty(),
            "SECRET_KEY, DB_USER and DB_NAME required"
        );
        anyhow::ensure!(
            matches!(
                env("FILE_STORAGE_MODE", "local").as_str(),
                "local" | "mirror" | "r2"
            ),
            "invalid storage mode"
        );
        let size = env("DB_POOL_SIZE", "8").parse::<u32>()?;
        anyhow::ensure!((4..=64).contains(&size), "DB_POOL_SIZE must be in 4..64");
        let download_stats_retention_days =
            files::metrics::retention_days(&env("DOWNLOAD_STATS_RETENTION_DAYS", "30"))?;
        let opts = PgConnectOptions::new()
            .host(&env("DB_HOST", "db"))
            .port(env("DB_PORT", "5432").parse()?)
            .database(&env("DB_NAME", ""))
            .username(&env("DB_USER", ""))
            .password(&env("DB_PASSWORD", ""))
            .ssl_mode(env("DB_SSLMODE", "disable").parse()?)
            .application_name("nwuicu-rust");
        let db=PgPoolOptions::new().max_connections(size).min_connections(1).test_before_acquire(false)
            .idle_timeout(Duration::from_secs(90)).acquire_timeout(Duration::from_secs(5))
            .after_connect(|c,_|Box::pin(async move {
                sqlx::Executor::execute(c,"SET TIME ZONE 'Asia/Shanghai'; SET lock_timeout='5s'; SET idle_in_transaction_session_timeout='60s'; SET search_path=public").await?;
                Ok(())
            })).connect_with(opts).await?;
        let client = outbound_http()?
            .connect_timeout(Duration::from_secs(8))
            .read_timeout(Duration::from_secs(60))
            .pool_max_idle_per_host(4)
            .build()?;
        Ok(Self {
            db,
            network,
            ip_locations: Arc::default(),
            traffic: Arc::new(traffic::Guard::default()),
            download_stats_retention_days,
            client,
            secret: secret.into(),
            default_avatar: env(
                "DEFAULT_USER_AVATAR_UUID",
                "c3fd49e2-87ce-4980-9719-ac745774b6d3",
            )
            .parse()?,
            anonymous_avatar: env(
                "ANONYMOUS_USER_AVATAR_UUID",
                "c3fd49e2-87ce-4980-9719-ac745774b6d2",
            )
            .parse()?,
        })
    }
}

#[derive(Default, Clone)]
pub struct Actor {
    pub user: i32,
    pub staff: bool,
    pub superuser: bool,
    pub browser: String,
    pub session: String,
    pub ip: String,
    route_ip: Option<std::net::IpAddr>,
    pub proof: String,
}
impl Actor {
    pub fn id(&self) -> String {
        if self.user > 0 {
            format!("user:{}", self.user)
        } else {
            format!("browser:{}", self.browser)
        }
    }
    pub fn login(&self) -> Result<i32> {
        (self.user > 0)
            .then_some(self.user)
            .ok_or_else(|| ApiError::new(401, "login", "not_login", "尚未登录"))
    }
}

pub type Result<T = Response> = std::result::Result<T, ApiError>;
pub fn ok(contents: Value) -> Response {
    success(contents, "")
}
pub fn success<T: serde::Serialize>(contents: T, message: &str) -> Response {
    #[derive(serde::Serialize)]
    struct Success<'a, T> {
        message: &'a str,
        contents: T,
        errors: [(); 0],
    }
    Json(Success {
        message,
        contents,
        errors: [],
    })
    .into_response()
}

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub body: Value,
    retry: Option<i32>,
}
impl ApiError {
    pub fn body(code: u16, body: Value) -> Self {
        Self {
            status: StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            body,
            retry: None,
        }
    }
    pub fn new(code: u16, field: &str, key: &str, message: &str) -> Self {
        Self::body(
            code,
            json!({"contents":{},"message":"","errors":[{"field":field,"err_code":key,"err_msg":message}]}),
        )
    }
    /// Report all absent fields together. Present but invalid values still
    /// go through the endpoint's own validation and length checks.
    pub(crate) fn require_fields(input: &Value, fields: &[&str]) -> Result<()> {
        let mut errors = Vec::new();
        for &field in fields {
            if input.get(field).is_none() {
                errors.push(
                    json!({"field":field, "err_code":"required", "err_msg":"这个字段是必须的"}),
                );
            }
        }
        if errors.is_empty() {
            Ok(())
        } else {
            Err(Self::body(
                400,
                json!({"contents":{}, "message":"", "errors":errors}),
            ))
        }
    }

    pub fn invalid(field: &str) -> Self {
        Self::new(400, field, "invalid", "参数无效")
    }
    pub fn missing() -> Self {
        Self::body(404, json!({"detail":"未找到。"}))
    }
    pub fn retry_after(mut self, secs: i32) -> Self {
        self.retry = Some(secs.max(1));
        self
    }
    fn busy() -> Self {
        Self::new(503, "server", "busy", "服务繁忙，请稍后重试").retry_after(2)
    }
    pub fn internal() -> Self {
        Self::body(500, json!({"detail":"Internal Server Error"}))
    }
}
impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} {}", self.status, self.body)
    }
}
impl std::error::Error for ApiError {}
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        let mut res = (self.status, Json(self.body)).into_response();
        if let Some(s) = self.retry {
            res.headers_mut().insert(header::RETRY_AFTER, s.into());
        }
        res
    }
}
impl From<sqlx::Error> for ApiError {
    #[track_caller]
    fn from(e: sqlx::Error) -> Self {
        match &e {
            sqlx::Error::RowNotFound => return Self::missing(),
            sqlx::Error::PoolTimedOut => {
                tracing::warn!(at=%std::panic::Location::caller(), "database pool timeout");
                return Self::busy();
            }
            sqlx::Error::Database(d) if d.code().as_deref() == Some("55P03") => {
                tracing::warn!(code = "55P03", "database lock unavailable");
                return Self::busy();
            }
            sqlx::Error::Database(d) => {
                tracing::error!(code=?d.code(),constraint=?d.constraint(),"database operation failed");
                if d.is_unique_violation() || d.is_foreign_key_violation() {
                    return Self::new(409, "data", "conflict", "数据已变化，请刷新后重试");
                }
            }
            sqlx::Error::ColumnDecode { index, .. } => {
                tracing::error!(index, "SQL column type mismatch")
            }
            _ => diagnostics::record(&e),
        }
        Self::internal()
    }
}

/// Small, non-file forms. File endpoints use streaming Multipart instead.
pub struct Input(pub Value);

fn add_field(fields: &mut serde_json::Map<String, Value>, key: String, raw: String) -> Result<()> {
    let bad = || ApiError::invalid("body");
    if key.len() > 256 {
        return Err(bad());
    }
    // Only list fields may be repeated. Even one selection must be an array.
    if matches!(key.as_str(), "teacher_ids" | "ids") {
        fields
            .entry(key)
            .or_insert_with(|| Value::Array(Vec::new()))
            .as_array_mut()
            .ok_or_else(bad)?
            .push(Value::String(raw));
    } else {
        let value = match (key.as_str(), raw.as_str()) {
            ("anonymous", "on") => Value::Bool(true),
            ("anonymous", "off") => Value::Bool(false),
            _ => Value::String(raw),
        };
        if fields.insert(key, value).is_some() {
            return Err(bad());
        }
    }
    Ok(())
}

impl<S: Send + Sync> FromRequest<S> for Input {
    type Rejection = ApiError;
    async fn from_request(req: Request, state: &S) -> Result<Self> {
        let bad = || ApiError::invalid("body");
        let ty = req
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if ty == "multipart/form-data" {
            // Count delimiters, names and duplicate fields against the same wire limit.
            let (parts, body) = req.into_parts();
            let bytes = axum::body::to_bytes(body, 2 << 20)
                .await
                .map_err(|_| bad())?;
            let req = Request::from_parts(parts, bytes.into());
            let mut m = Multipart::from_request(req, state)
                .await
                .map_err(|_| bad())?;
            let mut fields = serde_json::Map::new();
            let mut remaining = 2 << 20;
            let mut count = 0;
            while let Some(mut f) = m.next_field().await.map_err(|_| bad())? {
                count += 1;
                if f.file_name().is_some() || count > 256 {
                    return Err(bad());
                }
                let key = f.name().ok_or_else(bad)?.to_owned();
                let mut b = Vec::new();
                while let Some(c) = f.chunk().await.map_err(|_| bad())? {
                    if c.len() > remaining {
                        return Err(bad());
                    }
                    remaining -= c.len();
                    b.extend_from_slice(&c);
                }
                add_field(&mut fields, key, String::from_utf8(b).map_err(|_| bad())?)?;
            }
            return Ok(Self(fields.into()));
        }
        let b = axum::body::to_bytes(req.into_body(), 2 << 20)
            .await
            .map_err(|_| bad())?;
        if b.is_empty() {
            return Ok(Self(json!({})));
        }
        let data: Value = match ty.as_str() {
            "" | "application/json" => serde_json::from_slice(&b).map_err(|_| bad())?,
            "application/x-www-form-urlencoded" => {
                let mut fields = serde_json::Map::new();
                for (i, (key, value)) in url::form_urlencoded::parse(&b).enumerate() {
                    if i >= 256 {
                        return Err(bad());
                    }
                    add_field(&mut fields, key.into_owned(), value.into_owned())?;
                }
                Value::Object(fields)
            }
            _ => return Err(ApiError::body(415, json!({"detail":"不支持的媒体类型。"}))),
        };
        if !data.is_object() {
            return Err(bad());
        }
        Ok(Self(data))
    }
}

#[cfg(test)]
mod form_tests {
    use super::*;

    #[tokio::test]
    async fn repeated_selections_and_anonymous_checkbox() -> anyhow::Result<()> {
        let form = "application/x-www-form-urlencoded";
        let request = |ty: &str, body: &str| {
            Request::builder()
                .header(header::CONTENT_TYPE, ty)
                .body(axum::body::Body::from(body.to_owned()))
        };
        let req = request(form, "teacher_ids=2&teacher_ids=4&anonymous=on&ids=7")?;
        assert_eq!(
            Input::from_request(req, &()).await?.0,
            json!({"teacher_ids":["2","4"],"ids":["7"],"anonymous":true})
        );
        let req = request(
            "multipart/form-data; boundary=x",
            "--x\r\nContent-Disposition: form-data; name=\"ids\"\r\n\r\n1\r\n--x\r\nContent-Disposition: form-data; name=\"ids\"\r\n\r\n2\r\n--x--\r\n",
        )?;
        assert_eq!(
            Input::from_request(req, &()).await?.0,
            json!({"ids":["1","2"]})
        );
        for body in ["anonymous=on&anonymous=off", &"ids=1&".repeat(257)] {
            assert!(
                Input::from_request(request(form, body)?, &())
                    .await
                    .is_err()
            );
        }
        Ok(())
    }
}

#[derive(Clone)]
struct Security {
    hosts: Arc<[String]>,
    redirect: bool,
    trust_proxy: bool,
    hsts: Option<HeaderValue>,
}
async fn protect(State(cfg): State<Security>, req: Request, next: Next) -> Response {
    let host = req
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .unwrap_or("");
    let Ok(authority) = host.parse::<axum::http::uri::Authority>() else {
        return StatusCode::BAD_REQUEST.into_response();
    };
    let name = authority.host().trim_end_matches('.').to_ascii_lowercase();
    if host.contains('@')
        || !cfg.hosts.iter().any(|h| {
            h == "*" || h == &name || (h.starts_with('.') && (name.ends_with(h) || name == h[1..]))
        })
    {
        return StatusCode::BAD_REQUEST.into_response();
    }
    let tls = cfg.trust_proxy
        && req
            .headers()
            .get("x-forwarded-proto")
            .and_then(|s| s.to_str().ok())
            .and_then(|s| s.split(',').next())
            == Some("https");
    if cfg.redirect && !tls {
        return axum::response::Redirect::permanent(&format!(
            "https://{host}{}",
            req.uri().path_and_query().map_or("/", |p| p.as_str())
        ))
        .into_response();
    }
    // Use route templates only. Raw paths, query strings and error messages
    // can contain private filenames, action tokens or signed URLs.
    let id = Uuid::new_v4();
    let route = req
        .extensions()
        .get::<axum::extract::MatchedPath>()
        .map_or("unmatched", |p| p.as_str());
    // The native service runs with RUST_LOG=warn. Keep both the cause and
    // the final status inside the same span even at that filter level.
    let span = tracing::warn_span!("request", request_id=%id, method=%req.method(), route);
    let mut response = async {
        let mut response = next.run(req).await;
        if response.status().is_server_error() {
            tracing::warn!(status = response.status().as_u16(), "request failed");
            if let Ok(value) = id.to_string().parse() {
                response.headers_mut().insert("x-request-id", value);
            }
        }
        response
    }
    .instrument(span)
    .await;
    let h = response.headers_mut();
    h.insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    h.insert("referrer-policy", HeaderValue::from_static("no-referrer"));
    h.insert("x-frame-options", HeaderValue::from_static("DENY"));
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.append(header::VARY, HeaderValue::from_static("Cookie"));
    h.entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("private, no-store"));
    if tls && let Some(value) = cfg.hsts {
        h.insert(header::STRICT_TRANSPORT_SECURITY, value);
    }
    response
}
async fn ready(State(app): State<App>) -> StatusCode {
    let probe = sqlx::query_scalar::<_, i32>("SELECT 1").fetch_one(&app.db);
    match tokio::time::timeout(Duration::from_secs(2), probe).await {
        Ok(Ok(1)) => StatusCode::OK,
        Ok(Err(error)) => {
            diagnostics::record(&error);
            StatusCode::SERVICE_UNAVAILABLE
        }
        _ => {
            tracing::warn!("database readiness check timed out");
            StatusCode::SERVICE_UNAVAILABLE
        }
    }
}

async fn batch_limits() -> Result {
    if !flag("RESOURCE_ARCHIVE_ENABLED", true) {
        return Err(ApiError::new(
            503,
            "archive",
            "archive_unavailable",
            "批量打包暂时不可用。",
        ));
    }
    Ok(ok(
        json!({"max_files":number("RESOURCE_ARCHIVE_MAX_FILES",20).clamp(1,1000),
    "max_bytes":number("RESOURCE_ARCHIVE_MAX_BYTES",200<<20).max(1)}),
    ))
}

pub fn router(app: App) -> Router {
    let debug = flag("DEBUG", false);
    let seconds = number("SECURE_HSTS_SECONDS", if debug { 0 } else { 3600 });
    let mut hsts = format!("max-age={seconds}");
    if flag("SECURE_HSTS_INCLUDE_SUBDOMAINS", false) {
        hsts.push_str("; includeSubDomains")
    }
    if flag("SECURE_HSTS_PRELOAD", false) {
        hsts.push_str("; preload")
    }
    let security = Security {
        hosts: csv(&env("ALLOWED_HOSTS", "localhost,127.0.0.1").to_ascii_lowercase()).into(),
        redirect: flag("SECURE_SSL_REDIRECT", !debug),
        trust_proxy: flag("TRUST_X_FORWARDED_PROTO", !debug),
        hsts: if seconds > 0 { hsts.parse().ok() } else { None },
    };
    let limit = number("MAX_REQUEST_BYTES", 3 << 30).clamp(1 << 20, 16 << 30) as usize;
    let with_session = |routes: Router<App>| {
        routes
            .layer(DefaultBodyLimit::max(limit))
            .layer(tower_http::limit::RequestBodyLimitLayer::new(limit))
            .layer(middleware::from_fn_with_state(
                app.clone(),
                auth::middleware,
            ))
    };
    // All routes share one semaphore, including probes and downloads.
    let concurrency = tower::limit::GlobalConcurrencyLimitLayer::new(
        number("MAX_CONCURRENCY", 128).clamp(4, 1024) as usize,
    );
    let with_protection = |routes: Router<App>| {
        routes
            .layer(tower_http::catch_panic::CatchPanicLayer::custom(|_| {
                tracing::error!("request handler panicked");
                ApiError::internal().into_response()
            }))
            .layer(middleware::from_fn_with_state(security.clone(), protect))
            .layer(concurrency.clone())
    };
    let ordinary = Router::new()
        .merge(auth::routes())
        .merge(community::routes())
        .merge(files::other_routes())
        .route("/api/resources/archives/config/", get(batch_limits))
        .merge(admin::routes())
        .merge(monitoring::routes())
        .merge(console::routes())
        .route("/api/site-config/", get(|| async { Json(site_config()) }))
        .route(
            "/api/site-config/bootstrap/",
            get(|| async { axum::response::Html(bootstrap()) }),
        )
        .fallback(|| async { ApiError::missing() });
    let ordinary = with_session(ordinary)
        // Independent of cookies, session state, object storage and queue age.
        .route("/readyz", get(ready))
        .route("/readyz/uploads", get(files::uploads_drained));
    with_protection(ordinary)
        .merge(files::download_routes(|r| with_protection(with_session(r))))
        .with_state(app)
}

#[cfg(test)]
pub mod testing;
pub mod transfer;
