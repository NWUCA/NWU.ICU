//! The outer permit bounds incomplete bodies and their spools. The smaller
//! inner pool bounds storage work after a client has finished sending data.
use super::*;
use std::sync::LazyLock;
use tokio::sync::{Semaphore, SemaphorePermit};

static RECEIVER_LIMIT: LazyLock<usize> =
    LazyLock::new(|| number("UPLOAD_RECEIVERS", 8).clamp(1, 32) as usize);
static RECEIVERS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(*RECEIVER_LIMIT));
static WRITERS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(number("UPLOAD_CONCURRENCY", 3).clamp(1, 16) as usize));
static IDLE: LazyLock<Duration> =
    LazyLock::new(|| Duration::from_secs(number("UPLOAD_IDLE_SECONDS", 60).clamp(5, 600) as u64));

// The native deployment tool checks this directly after closing the edge.
// Don't expose counts, affect admission or delay ordinary readiness checks.
pub(crate) async fn drained(req: axum::extract::Request) -> StatusCode {
    let peer = req
        .extensions()
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>();
    if !peer.is_some_and(|addr| addr.0.ip().is_loopback())
        || ["forwarded", "x-forwarded-for", "x-real-ip"]
            .iter()
            .any(|key| req.headers().contains_key(*key))
    {
        return StatusCode::NOT_FOUND;
    }
    if RECEIVERS.available_permits() == *RECEIVER_LIMIT {
        StatusCode::NO_CONTENT
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}

// Admit before spending a guest proof or reserving disk. Never hold a
// database connection waiting for a client or the storage queue.
pub(super) fn admit() -> Result<SemaphorePermit<'static>> {
    RECEIVERS.try_acquire().map_err(|_| {
        ApiError::new(429, "files", "throttled", "当前上传繁忙，请稍后重试").retry_after(5)
    })
}

pub(super) async fn writer() -> Result<SemaphorePermit<'static>> {
    WRITERS.acquire().await.map_err(|_| unavailable())
}

pub(super) async fn read<T, E>(
    next: impl Future<Output = std::result::Result<T, E>>,
    field: &str,
) -> Result<T> {
    tokio::time::timeout(*IDLE, next)
        .await
        .map_err(|_| {
            ApiError::new(
                408,
                "files",
                "upload_timeout",
                "等待上传数据超时，请重新提交。",
            )
        })?
        .map_err(|_| invalid(field))
}

#[cfg(test)]
#[tokio::test]
async fn drain_checks_only_direct_loopback_and_follows_the_receiver_permit() -> anyhow::Result<()> {
    use axum::extract::ConnectInfo;
    use std::net::SocketAddr;

    let request = |address: &str| -> anyhow::Result<_> {
        Ok(axum::http::Request::builder()
            .extension(ConnectInfo(address.parse::<SocketAddr>()?))
            .body(Body::empty())?)
    };
    let local = || request("127.0.0.1:80");
    let mut proxy = local()?;
    proxy
        .headers_mut()
        .insert("x-real-ip", "192.0.2.1".parse()?);
    assert_eq!(drained(proxy).await, StatusCode::NOT_FOUND);
    assert_eq!(
        drained(request("192.0.2.1:80")?).await,
        StatusCode::NOT_FOUND
    );
    let upload = admit()?;
    assert_eq!(drained(local()?).await, StatusCode::SERVICE_UNAVAILABLE);
    drop(upload);
    assert_eq!(drained(local()?).await, StatusCode::NO_CONTENT);
    Ok(())
}
