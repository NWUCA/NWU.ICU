//! Optional download node behind a loopback proxy. No database or long-lived R2 credentials.
use crate::{ApiError, Result, env, files::delivery::range, network};
use axum::{
    Router,
    body::Body,
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use std::{sync::Arc, time::Duration};

// Share one outbound budget across all proxied bodies. A short burst avoids
// rounding every small read up to a separate timer tick. No lock spans an await.
struct Pacer {
    mbps: u64,
    next: std::sync::Mutex<tokio::time::Instant>,
}

impl Pacer {
    fn reserve(&self, now: tokio::time::Instant, bytes: usize) -> tokio::time::Instant {
        let cost = Duration::from_nanos((bytes as u64 * 8000).div_ceil(self.mbps));
        let mut next = self.next.lock().unwrap_or_else(|e| e.into_inner());
        *next = (*next).max(now - Duration::from_millis(3)) + cost;
        *next
    }
}

async fn pace(bytes: usize) {
    use tokio::time::{Instant, sleep_until};
    static PACER: std::sync::LazyLock<Option<Pacer>> = std::sync::LazyLock::new(|| {
        let mbps = crate::number("NODE_MAX_MBPS", 0).clamp(0, 10_000) as u64;
        (mbps > 0).then(|| Pacer {
            mbps,
            next: std::sync::Mutex::new(Instant::now() - Duration::from_millis(3)),
        })
    });
    if let Some(pacer) = PACER.as_ref() {
        let now = Instant::now();
        let ready = pacer.reserve(now, bytes);
        if ready > now {
            sleep_until(ready).await;
        }
    }
}

fn fail(code: u16) -> ApiError {
    ApiError::body(code, serde_json::json!({"detail":"Transfer unavailable"}))
}
fn field<'a>(h: &'a HeaderMap, key: &str) -> &'a str {
    h.get(key).and_then(|s| s.to_str().ok()).unwrap_or("")
}
pub(crate) fn selected(
    h: &HeaderMap,
    tag: &str,
    date: &str,
    size: i64,
) -> Option<(i64, i64, bool)> {
    let ir = field(h, "if-range");
    if !h.contains_key("range") || (!ir.is_empty() && ir != tag && ir != date) {
        return Some((0, size, false));
    }
    if h.get_all("range").iter().count() != 1 {
        return None;
    }
    range(field(h, "range"), size).map(|(offset, length)| (offset, length, true))
}
fn invalid_range(size: i64) -> Response {
    (
        StatusCode::RANGE_NOT_SATISFIABLE,
        [(header::CONTENT_RANGE, format!("bytes */{size}"))],
    )
        .into_response()
}

async fn private(mut res: Response) -> Response {
    use axum::http::HeaderValue;
    res.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    res.headers_mut().insert(
        "x-content-type-options",
        HeaderValue::from_static("nosniff"),
    );
    res
}
#[derive(Clone)]
struct Node {
    client: reqwest::Client,
    network: Arc<network::Network>,
    endpoint: String,
    name: String,
    secret: String,
    host: String,
    bucket: String,
}
#[derive(Deserialize)]
struct Ticket {
    t: String,
}
#[derive(Deserialize)]
struct Grant {
    url: String,
    etag: String,
    size: i64,
    modified: String,
    disposition: String,
    r#type: String,
    track: bool,
    // A pre-upgrade origin only authorized this URL for internal reads.
    #[serde(default)]
    direct_allowed: bool,
    crawler_direct_only: Option<bool>,
    #[serde(default)]
    mainland_relay_only: bool,
    relay_region: Option<crate::files::delivery::Region>,
}
impl Node {
    fn authorize(&self, method: &Method, t: &str) -> reqwest::RequestBuilder {
        self.client
            .post(&self.endpoint)
            .bearer_auth(&self.secret)
            .header("X-Transfer-Node", &self.name)
            .header("X-Transfer-Method", method.as_str())
            .timeout(Duration::from_secs(10))
            .body(t.to_owned())
    }
    fn validate(&self, g: &Grant) -> Result<()> {
        let hash = g.etag.trim_matches('"');
        if hash.len() != 64
            || !hash.bytes().all(|c| c.is_ascii_hexdigit())
            || g.size < 0
            || g.disposition.is_empty()
        {
            return Err(fail(403));
        }
        if !g.url.is_empty() {
            let u = url::Url::parse(&g.url).map_err(|_| fail(403))?;
            if u.scheme() != "https"
                || u.host_str() != Some(&self.host)
                || u.port().is_some()
                || !u.username().is_empty()
                || u.password().is_some()
                || u.fragment().is_some()
                || u.as_str() != g.url
                || u.path() != format!("/{}/blobs/v1/{hash}", self.bucket)
                || !u
                    .query_pairs()
                    .any(|(k, v)| k == "X-Amz-Signature" && !v.is_empty())
            {
                return Err(fail(403));
            }
        }
        Ok(())
    }
}
fn acknowledge(req: reqwest::RequestBuilder) {
    tokio::spawn(async move {
        if !req.send().await.is_ok_and(|res| res.status() == 204) {
            tracing::warn!("transfer acknowledgement failed")
        }
    });
}
async fn fetch(
    State(n): State<Node>,
    Query(Ticket { t }): Query<Ticket>,
    request: Request,
) -> Result {
    let (_, route_ip) = n.network.addresses(&request);
    let (parts, _) = request.into_parts();
    let method = parts.method;
    let h = parts.headers;
    if t.is_empty() || t.len() > 16384 || h.get_all("range").iter().count() > 1 {
        return Err(fail(400));
    }
    static SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> = std::sync::LazyLock::new(|| {
        tokio::sync::Semaphore::new(crate::number("NODE_MAX_TRANSFERS", 4).clamp(1, 128) as usize)
    });
    let permit = SLOTS.try_acquire().map_err(|_| fail(429).retry_after(5))?;
    let mut req = n.authorize(&method, &t);
    for (from, to) in [
        ("if-range", "if-range"),
        ("if-none-match", "if-none-match"),
        ("if-modified-since", "if-modified-since"),
        ("range", "bytes"),
    ] {
        if let Some(value) = h.get(from) {
            req = req.header(format!("x-transfer-{to}"), value)
        }
    }
    if h.contains_key("range") {
        req = req.header("X-Transfer-Range", "1")
    }
    let mut res = req.send().await.map_err(|_| fail(502))?;
    match res.status().as_u16() {
        403 => return Err(fail(403)),
        429 => {
            return Err(fail(429).retry_after(
                field(res.headers(), "retry-after")
                    .parse::<i32>()
                    .unwrap_or(60)
                    .clamp(1, 60),
            ));
        }
        200 => {}
        _ => return Err(fail(502)),
    }
    let mut buffer = Vec::new();
    while let Some(data) = res.chunk().await? {
        if data.len() + buffer.len() > 32768 {
            return Err(fail(502));
        }
        buffer.extend_from_slice(&data);
    }
    let g: Grant = serde_json::from_slice(&buffer).map_err(|_| fail(502))?;
    n.validate(&g)?;
    let mut out = Response::builder()
        .header(header::ETAG, &g.etag)
        .header(header::LAST_MODIFIED, &g.modified)
        .header(header::ACCEPT_RANGES, "bytes")
        .header("content-security-policy", "sandbox; default-src 'none'")
        .header(header::REFERRER_POLICY, "no-referrer");
    if field(&h, "if-none-match") == g.etag
        || (!h.contains_key("if-none-match")
            && !g.modified.is_empty()
            && field(&h, "if-modified-since") == g.modified)
    {
        return out.status(304).body(Body::empty()).map_err(|_| fail(502));
    }
    let Some((off, len, partial)) = selected(&h, &g.etag, &g.modified, g.size) else {
        return Ok(invalid_range(g.size));
    };
    let end = off + len - 1;
    let span = format!("bytes {off}-{end}/{}", g.size);
    out = out
        .header(header::CONTENT_TYPE, g.r#type)
        .header(header::CONTENT_DISPOSITION, g.disposition)
        .header(header::CONTENT_LENGTH, len);
    if partial {
        out = out.status(206).header(header::CONTENT_RANGE, &span);
    }
    if method == Method::HEAD {
        return out.body(Body::empty()).map_err(|_| fail(502));
    }
    if g.url.is_empty() {
        return Err(fail(502));
    }
    let mut ack = (g.track && off == 0).then(|| {
        n.authorize(&method, &t)
            .header("x-transfer-event", "started")
    });
    // Tickets can outlive a routing change or be opened by a different agent.
    // Recheck at the last hop, after origin authorization and URL validation.
    let mainland_only = g.mainland_relay_only || network::mainland_only();
    let region = if mainland_only || g.relay_region.is_some() {
        n.network.mainland_region(route_ip).await
    } else {
        None
    };
    if (g.crawler_direct_only.unwrap_or(true) && network::is_crawler(route_ip, &h))
        || (mainland_only && region != Some(true))
        || g.relay_region
            .is_some_and(|expected| expected != region.into())
    {
        if !g.direct_allowed || !crate::flag("R2_BROWSER_DIRECT_ENABLED", true) {
            return Err(fail(403));
        }
        if let Some(req) = ack {
            acknowledge(req);
        }
        return Ok(network::direct_redirect(&g.url));
    }
    let mut req = n
        .client
        .get(g.url)
        .header(header::ACCEPT_ENCODING, "identity");
    if partial {
        req = req.header(header::RANGE, format!("bytes={off}-{end}"));
    }
    let res = req.send().await.map_err(|_| fail(502))?;
    if res.content_length() != Some(len as u64)
        || if partial {
            res.status() != 206 || field(res.headers(), "content-range") != span
        } else {
            res.status() != 200
        }
    {
        return Err(fail(502));
    }
    use futures_util::StreamExt;
    let stream = res
        .bytes_stream()
        .then(|chunk| async move {
            if let Ok(data) = &chunk {
                pace(data.len()).await;
            }
            chunk
        })
        .inspect(move |chunk| {
            // Keep the slot until EOF or disconnect, not just until response headers.
            let _guard = &permit;
            if chunk.is_ok()
                && let Some(req) = ack.take()
            {
                acknowledge(req);
            }
        });
    out.body(Body::from_stream(stream)).map_err(|_| fail(502))
}
pub fn node_routes() -> anyhow::Result<Router> {
    let host = env("AUTH_HOST", "");
    let account = env("R2_ACCOUNT_ID", "");
    let n = Node {
        network: Arc::new(network::Network::from_env()?),
        endpoint: format!("https://{host}/api/resources/delivery/"),
        name: env("NODE", ""),
        secret: env("NODE_TOKEN", ""),
        host: format!("{account}.r2.cloudflarestorage.com"),
        bucket: env("R2_BUCKET", ""),
        client: crate::outbound_http()?
            .connect_timeout(Duration::from_secs(5))
            .read_timeout(Duration::from_secs(30))
            .build()?,
    };
    anyhow::ensure!(
        !host.is_empty()
            && host
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            && account.len() == 32
            && account.bytes().all(|b| b.is_ascii_hexdigit())
            && n.secret.len() >= 32
            && matches!(n.name.as_str(), "hk" | "us" | "origin")
            && !n.bucket.is_empty(),
        "invalid download node configuration"
    );
    Ok(Router::new()
        .route("/fetch", get(fetch))
        .route("/healthz", get(async || StatusCode::OK))
        .with_state(n)
        .layer(axum::middleware::map_response(private)))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn crawler_node_rechecks_origin_grants_before_redirecting() -> anyhow::Result<()> {
        use axum::{Json, routing::post};
        use tower::ServiceExt;

        const HOST: &str = "fixture.r2.cloudflarestorage.com";
        let authorize = |key: String| async move {
            let hash = "a".repeat(64);
            let host = if key == "bad" { "other.invalid" } else { HOST };
            let mut grant = serde_json::json!({
                "url":format!("https://{host}/bucket/blobs/v1/{hash}?X-Amz-Signature=test"),
                "etag":format!("\"{hash}\""), "modified":"", "size":8,
                "type":"application/pdf", "disposition":"inline", "track":false
            });
            if key != "old" {
                grant["direct_allowed"] = (key != "blocked").into();
                grant["crawler_direct_only"] = true.into();
                grant["mainland_relay_only"] = (key == "regional").into();
                if key == "mobile" {
                    grant["relay_region"] = "Overseas".into();
                }
            }
            Json(grant)
        };
        let addr = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let endpoint = format!("http://{}/authorize", addr.local_addr()?);
        let server = tokio::spawn(async move {
            axum::serve(addr, Router::new().route("/authorize", post(authorize))).await
        });
        let node = Node {
            network: Arc::new(network::Network::from_env()?),
            client: reqwest::Client::builder()
                .no_proxy()
                .resolve(HOST, "127.0.0.1:1".parse()?)
                .resolve("other.invalid", "127.0.0.1:1".parse()?)
                .build()?,
            endpoint,
            name: "hk".into(),
            secret: "test".into(),
            host: HOST.into(),
            bucket: "bucket".into(),
        };
        let client = Router::new().route("/fetch", get(fetch)).with_state(node);
        let get = |key: &str| {
            Request::get(format!("/fetch?t={key}"))
                .header(header::USER_AGENT, "meta-externalagent/1.1")
        };
        for (req, status) in [
            (get("ok").method(Method::HEAD), 200),
            (get("ok").header(header::RANGE, "bytes=99-"), 416),
            (
                get("ok").header(header::IF_NONE_MATCH, format!("\"{}\"", "a".repeat(64))),
                304,
            ),
            (get("bad"), 403),
            (get("old"), 403),
            (get("blocked"), 403),
        ] {
            let res = client.clone().oneshot(req.body(Body::empty())?).await?;
            assert_eq!(res.status(), status);
            assert!(!res.headers().contains_key(header::LOCATION));
        }
        let regional = client
            .clone()
            .oneshot(
                Request::get("/fetch?t=regional")
                    .header("x-forwarded-for", "202.112.0.10")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            regional.status(),
            307,
            "an untrusted forwarding header must not enable relay"
        );
        let mobile = client
            .clone()
            .oneshot(
                Request::get("/fetch?t=mobile")
                    .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                        [202, 112, 0, 10],
                        8000,
                    ))))
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(
            mobile.status(),
            307,
            "a handoff is bound to its original region"
        );
        let res = client
            .oneshot(
                get("ok")
                    .header(header::RANGE, "bytes=2-")
                    .body(Body::empty())?,
            )
            .await?;
        server.abort();
        assert_eq!(res.status(), 307);
        assert!(res.headers()[header::LOCATION].is_sensitive());
        assert_eq!(res.headers()[header::CACHE_CONTROL], "private, no-store");
        assert_eq!(res.headers()[header::REFERRER_POLICY], "no-referrer");
        assert!(!res.headers().contains_key(header::CONTENT_RANGE));
        assert!(axum::body::to_bytes(res.into_body(), 0).await?.is_empty());
        Ok(())
    }

    #[test]
    fn proxy_budget_is_shared_and_idle_credit_is_bounded() {
        use tokio::time::Instant;
        let now = Instant::now();
        let p = Pacer {
            mbps: 80,
            next: std::sync::Mutex::new(now),
        };
        assert_eq!(p.reserve(now, 10_000) - now, Duration::from_millis(1));
        assert_eq!(p.reserve(now, 90_000) - now, Duration::from_millis(10));
        let later = now + Duration::from_secs(1);
        assert_eq!(p.reserve(later, 100_000) - later, Duration::from_millis(7));
    }

    #[test]
    fn conditional_range() {
        let mut h = HeaderMap::new();
        h.insert("range", header::HeaderValue::from_static("bytes=-4"));
        assert_eq!(selected(&h, "x", "y", 6), Some((2, 4, true)));
        h.insert("if-range", header::HeaderValue::from_static("z"));
        assert_eq!(selected(&h, "x", "y", 6), Some((0, 6, false)));
        h.remove("if-range");
        h.append("range", header::HeaderValue::from_static("bytes=0-"));
        assert_eq!(selected(&h, "x", "y", 6), None);
    }
}
