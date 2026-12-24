//! Optional download node behind a loopback proxy. No database or long-lived R2 credentials.
use crate::{ApiError, Result, env, files::delivery::range};
use axum::{
    Router,
    body::Body,
    extract::{Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::get,
};
use serde::Deserialize;
use std::time::Duration;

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
                || u.path() != format!("/{}/blobs/v1/{hash}", self.bucket)
                || !u.query_pairs().any(|(k, _)| k == "X-Amz-Signature")
            {
                return Err(fail(403));
            }
        }
        Ok(())
    }
}
async fn fetch(
    State(n): State<Node>,
    method: Method,
    h: HeaderMap,
    Query(Ticket { t }): Query<Ticket>,
) -> Result {
    if t.is_empty() || t.len() > 16384 || h.get_all("range").iter().count() > 1 {
        return Err(fail(400));
    }
    static SLOTS: std::sync::LazyLock<tokio::sync::Semaphore> = std::sync::LazyLock::new(|| {
        tokio::sync::Semaphore::new(crate::number("NODE_MAX_TRANSFERS", 16).clamp(1, 128) as usize)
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
    let mut ack = (g.track && off == 0).then(|| {
        n.authorize(&method, &t)
            .header("x-transfer-event", "started")
    });
    use futures_util::StreamExt;
    let stream = res.bytes_stream().inspect(move |chunk| {
        // Keep the slot until EOF or disconnect, not just until response headers.
        let _guard = &permit;
        if chunk.is_ok()
            && let Some(req) = ack.take()
        {
            tokio::spawn(async move {
                if !req.send().await.is_ok_and(|res| res.status() == 204) {
                    tracing::warn!("transfer acknowledgement failed")
                }
            });
        }
    });
    out.body(Body::from_stream(stream)).map_err(|_| fail(502))
}
pub fn node_routes() -> anyhow::Result<Router> {
    let host = env("AUTH_HOST", "");
    let account = env("R2_ACCOUNT_ID", "");
    let n = Node {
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
