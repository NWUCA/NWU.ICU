//! The outer permit bounds incomplete bodies and their spools. The smaller
//! inner pool bounds storage work after a client has finished sending data.
use super::*;
use axum::{body::HttpBody, extract::Request, middleware::Next};
use futures_util::{StreamExt, stream};
use std::{
    sync::{
        LazyLock,
        atomic::{AtomicUsize, Ordering},
    },
    task::Poll,
};
use tokio::sync::{Semaphore, SemaphorePermit};

static RECEIVER_LIMIT: LazyLock<usize> =
    LazyLock::new(|| number("UPLOAD_RECEIVERS", 8).clamp(1, 32) as usize);
static RECEIVERS: LazyLock<Semaphore> = LazyLock::new(|| Semaphore::new(*RECEIVER_LIMIT));
static WRITERS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(number("UPLOAD_CONCURRENCY", 3).clamp(1, 16) as usize));
static IDLE: LazyLock<Duration> =
    LazyLock::new(|| Duration::from_secs(number("UPLOAD_IDLE_SECONDS", 60).clamp(5, 600) as u64));
static DOWNLOADS: AtomicUsize = AtomicUsize::new(0);

struct Download;

impl Drop for Download {
    fn drop(&mut self) {
        DOWNLOADS.fetch_sub(1, Ordering::Relaxed);
    }
}

// Cover opening the file or fetching upstream headers as well as streaming
// the bytes. The handler returns long before a slow client finishes reading.
pub(super) async fn track_download(req: Request, next: Next) -> Response {
    if req.method() != Method::GET {
        return next.run(req).await;
    }
    DOWNLOADS.fetch_add(1, Ordering::Relaxed);
    let mut guard = Some(Download);
    let response = next.run(req).await;
    if !response.status().is_success() || response.body().is_end_stream() {
        return response;
    }
    // These file routes only emit data frames. Keep their status and headers
    // intact, including Content-Length and Content-Range on partial responses.
    response.map(|body| {
        let mut bytes = body.into_data_stream();
        Body::from_stream(stream::poll_fn(move |cx| {
            let next = bytes.poll_next_unpin(cx);
            if matches!(next, Poll::Ready(None | Some(Err(_)))) {
                drop(guard.take());
            }
            next
        }))
    })
}

// The native deployment tool checks this directly after closing the edge.
// Don't expose counts, affect admission or delay ordinary readiness checks.
pub(crate) async fn drained(req: Request) -> StatusCode {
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
    if RECEIVERS.available_permits() == *RECEIVER_LIMIT && DOWNLOADS.load(Ordering::Relaxed) == 0 {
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
async fn drain_checks_direct_loopback_and_tracks_live_transfers() -> anyhow::Result<()> {
    use axum::extract::ConnectInfo;
    use bytes::Bytes;
    use std::net::SocketAddr;
    use tower::ServiceExt;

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

    let routes = Router::new()
        .route(
            "/",
            get(|| async {
                assert!(DOWNLOADS.load(Ordering::Relaxed) > 0);
                let data = stream::iter([Ok::<_, io::Error>(Bytes::from_static(b"part"))]);
                (
                    StatusCode::PARTIAL_CONTENT,
                    [(header::CONTENT_RANGE, "bytes 2-5/6")],
                    Body::from_stream(data),
                )
            }),
        )
        .route(
            "/failed",
            get(|| async {
                Body::from_stream(stream::iter([Err::<Bytes, io::Error>(
                    io::ErrorKind::BrokenPipe.into(),
                )]))
            }),
        )
        .route_layer(axum::middleware::from_fn(track_download));
    let first = routes.clone().oneshot(local()?).await?;
    assert_eq!(first.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(first.headers()[header::CONTENT_RANGE], "bytes 2-5/6");
    let mut body = first.into_body().into_data_stream();
    assert_eq!(body.next().await.transpose()?.unwrap(), "part");
    assert_eq!(drained(local()?).await, StatusCode::SERVICE_UNAVAILABLE);
    let interrupted = routes.clone().oneshot(local()?).await?;
    assert!(body.next().await.is_none());
    assert_eq!(DOWNLOADS.load(Ordering::Relaxed), 1);
    drop(interrupted);
    assert_eq!(drained(local()?).await, StatusCode::NO_CONTENT);
    let failed = routes
        .oneshot(axum::http::Request::get("/failed").body(Body::empty())?)
        .await?;
    let mut data = failed.into_body().into_data_stream();
    assert!(matches!(data.next().await, Some(Err(_))));
    assert_eq!(drained(local()?).await, StatusCode::NO_CONTENT);
    Ok(())
}
