//! The outer permit bounds incomplete bodies and their spools. The smaller
//! inner pool bounds storage work after a client has finished sending data.
use super::*;
use std::sync::LazyLock;
use tokio::sync::{Semaphore, SemaphorePermit};

static RECEIVERS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(number("UPLOAD_RECEIVERS", 8).clamp(1, 32) as usize));
static WRITERS: LazyLock<Semaphore> =
    LazyLock::new(|| Semaphore::new(number("UPLOAD_CONCURRENCY", 3).clamp(1, 16) as usize));
static IDLE: LazyLock<Duration> =
    LazyLock::new(|| Duration::from_secs(number("UPLOAD_IDLE_SECONDS", 60).clamp(5, 600) as u64));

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
