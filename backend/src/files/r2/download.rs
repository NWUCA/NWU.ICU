//! Public immutable downloads only. Background verification, writes and
//! private staged objects keep the bounded request path in the parent module.
use super::*;
use bytes::Bytes;
use futures_util::{Stream, stream};
use header::HeaderValue;
use std::time::Instant;

type ReadResult<T> = std::result::Result<T, &'static str>;

// Bound time to headers separately. RequestBuilder::timeout also limits the
// whole body, including time spent waiting for a slow downstream consumer.
// App::client retains its connection and per-read inactivity timeouts.
fn request(req: reqwest::RequestBuilder, tag: Option<&HeaderValue>) -> reqwest::RequestBuilder {
    let req = req.header(header::ACCEPT_ENCODING, "identity");
    match tag {
        Some(etag) => req.header(header::IF_MATCH, etag),
        None => req,
    }
}

async fn open(
    app: &App,
    key: &str,
    size: i64,
    start: i64,
    len: i64,
    ranged: bool,
    tag: Option<&HeaderValue>,
) -> ReadResult<reqwest::Response> {
    let req = get_request(app, key, size, start, len, ranged).map_err(|_| "invalid_request")?;
    usage(app, 0, 1, 0).await;
    let response = tokio::time::timeout(Duration::from_secs(60), request(req, tag).send())
        .await
        .map_err(|_| "headers_timeout")?
        .map_err(|err| {
            if err.is_timeout() {
                "connect_timeout"
            } else {
                "request_error"
            }
        })?;
    checked_get(response, size, start, len, ranged).map_err(|_| "invalid_response")
}

pub(in crate::files) async fn stream_download(
    app: &App,
    client: String,
    hash: &str,
    size: i64,
    start: i64,
    len: i64,
    ranged: bool,
) -> Result<impl Stream<Item = io::Result<Bytes>> + Send + 'static + use<>> {
    let key = format!("blobs/v1/{hash}");
    let response = open(app, &key, size, start, len, ranged, None)
        .await
        .map_err(|cause| {
            tracing::warn!(cause, "R2 download open failed");
            unavailable()
        })?;
    let app = app.clone();
    let end = start + len;
    Ok(resumable(response, start, end, move |at, tag| async move {
        delivery::limit(&app, &client, end - at)
            .await
            .map_err(|_| "retry_not_admitted")?;
        open(&app, &key, size, at, end - at, true, Some(&tag)).await
    }))
}

struct Progress {
    at: i64,
    end: i64,
    since: Instant,
    span: tracing::Span,
    failed: bool,
}

impl Drop for Progress {
    fn drop(&mut self) {
        if !self.failed && self.at < self.end {
            // Quick aborts are common during preview and competing reads.
            let elapsed = self.since.elapsed().as_secs();
            if elapsed >= 60 {
                tracing::warn!(parent: &self.span, elapsed, cause = "consumer_dropped", "download stopped");
            } else {
                tracing::debug!(parent: &self.span, elapsed, cause = "consumer_dropped", "download stopped");
            }
        }
    }
}

fn strong_tag(response: &reqwest::Response) -> Option<HeaderValue> {
    let tag = response.headers().get(header::ETAG)?;
    let opaque = tag.to_str().ok()?.strip_prefix('"')?.strip_suffix('"')?;
    (!opaque.is_empty() && !opaque.contains('"')).then(|| tag.clone())
}

// No detached pump: retries are cancelled with the downstream body. A
// single fresh, conditional GET can only fill the unsent part of this span.
fn resumable<F, Fut>(
    response: reqwest::Response,
    start: i64,
    end: i64,
    retry: F,
) -> impl Stream<Item = io::Result<Bytes>>
where
    F: FnOnce(i64, HeaderValue) -> Fut,
    Fut: Future<Output = ReadResult<reqwest::Response>>,
{
    let progress = Progress {
        at: start,
        end,
        since: Instant::now(),
        span: tracing::Span::current(),
        failed: false,
    };
    let retry = strong_tag(&response).map(|tag| (retry, tag));
    stream::try_unfold(
        (response, progress, retry),
        |(mut response, mut progress, mut retry)| async move {
            while progress.at < progress.end {
                let cause = match response.chunk().await {
                    Ok(Some(bytes)) => {
                        progress.at += bytes.len() as i64;
                        if progress.at > progress.end {
                            progress.failed = true;
                            return Err(io::Error::other("unexpected download length"));
                        }
                        return Ok(Some((bytes, (response, progress, retry))));
                    }
                    Ok(None) => "upstream_eof",
                    Err(e) if e.is_timeout() => "upstream_timeout",
                    Err(_) => "upstream_read",
                };
                let outcome = if let Some((resume, tag)) = retry.take() {
                    match resume(progress.at, tag.clone()).await {
                        Ok(next) if next.headers().get(header::ETAG) == Some(&tag) => {
                            tracing::warn!(parent: &progress.span, cause, "R2 download resumed");
                            response = next;
                            continue;
                        }
                        Ok(_) => "etag_changed",
                        Err(reason) => reason,
                    }
                } else {
                    "no_retry"
                };
                tracing::warn!(parent: &progress.span, cause, outcome, "R2 download failed");
                progress.failed = true;
                return Err(io::Error::other("upstream download interrupted"));
            }
            Ok(None)
        },
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures_util::StreamExt;

    fn body(data: &'static str, tag: &str) -> reqwest::Response {
        axum::http::Response::builder()
            .header(header::ETAG, tag)
            .body(reqwest::Body::from(data))
            .unwrap()
            .into()
    }

    #[test]
    fn conditional_get_has_no_body_deadline() -> anyhow::Result<()> {
        let tag = HeaderValue::from_static("\"multipart-2\"");
        let client = crate::outbound_http()?.build()?;
        let req = request(client.get("https://example.invalid/"), Some(&tag)).build()?;
        assert!(req.timeout().is_none());
        assert_eq!(req.headers()[header::IF_MATCH], tag);
        assert_eq!(req.headers()[header::ACCEPT_ENCODING], "identity");
        Ok(())
    }

    #[tokio::test]
    async fn partial_object_resumes_at_the_first_missing_byte_only_once() -> anyhow::Result<()> {
        let first = body("bc", "\"part-2\"");
        let stream = resumable(first, 1, 6, |at, tag| async move {
            assert_eq!(at, 3);
            assert_eq!(tag, "\"part-2\"");
            Ok(body("def", "\"part-2\""))
        });
        assert_eq!(
            axum::body::to_bytes(Body::from_stream(stream), 5).await?,
            "bcdef"
        );
        let first = body("bc", "\"part-2\"");
        let stream = resumable(first, 1, 6, |_, _| async { Ok(body("d", "\"part-2\"")) });
        assert!(
            axum::body::to_bytes(Body::from_stream(stream), 5)
                .await
                .is_err()
        );
        Ok(())
    }

    #[tokio::test]
    async fn cannot_splice_changed_or_unvalidated_bytes() {
        for old in ["W/\"weak\"", "\"first\"", ""] {
            let stream = resumable(body("ab", old), 0, 4, |_, _| async move {
                assert_eq!(old, "\"first\"");
                Ok(body("cd", "\"different\""))
            });
            tokio::pin!(stream);
            assert_eq!(stream.next().await.unwrap().unwrap(), "ab");
            assert!(stream.next().await.unwrap().is_err());
        }
    }

    #[tokio::test]
    async fn dropping_the_response_never_starts_a_background_read() {
        let stream = resumable(body("ab", "\"source\""), 0, 4, |_, _| async {
            panic!("unexpected retry");
        });
        tokio::pin!(stream);
        assert_eq!(stream.next().await.unwrap().unwrap(), "ab");
    }
}
