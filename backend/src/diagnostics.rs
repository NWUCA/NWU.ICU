//! Preserve machine-readable failure causes without formatting user-supplied data.
use crate::ApiError;
use std::{error::Error, fmt::Write};

pub(super) fn causes(error: &(dyn Error + 'static)) -> String {
    let mut summary = String::new();
    let mut source = Some(error);
    for _ in 0..12 {
        let Some(e) = source else { break };
        if !summary.is_empty() {
            summary.push_str(" -> ");
        }
        if let Some(io) = e.downcast_ref::<std::io::Error>() {
            let _ = write!(summary, "io({:?}, os={:?})", io.kind(), io.raw_os_error());
        } else if let Some(json) = e.downcast_ref::<serde_json::Error>() {
            let _ = write!(
                summary,
                "json({:?}, line={}, column={})",
                json.classify(),
                json.line(),
                json.column()
            );
        } else if let Some(http) = e.downcast_ref::<reqwest::Error>() {
            summary.push_str(if http.is_timeout() {
                "http timeout"
            } else if http.is_connect() {
                "http connect"
            } else if http.is_decode() {
                "http decode"
            } else if http.is_body() {
                "http body"
            } else if http.is_builder() {
                "http builder"
            } else {
                "http request"
            });
            if let Some(status) = http.status() {
                let _ = write!(summary, " ({})", status.as_u16());
            }
        } else if let Some(db) = e.downcast_ref::<sqlx::Error>() {
            summary.push_str(match db {
                sqlx::Error::PoolTimedOut => "pool timeout",
                sqlx::Error::PoolClosed => "pool closed",
                sqlx::Error::Io(_) => "database io",
                sqlx::Error::Protocol(_) => "database protocol",
                sqlx::Error::Tls(_) => "database tls",
                sqlx::Error::Decode(_) | sqlx::Error::ColumnDecode { .. } => "database decode",
                sqlx::Error::ColumnNotFound(_) => "missing column",
                _ => "database",
            });
        } else {
            summary.push_str("redacted");
        }
        source = e.source();
    }
    summary
}

#[track_caller]
pub(super) fn record(error: &(dyn Error + 'static)) {
    tracing::error!(cause=%causes(error), at=%std::panic::Location::caller(), "operation failed");
}

macro_rules! internal {
    ($($ty:ty),*) => {$(
        impl From<$ty> for ApiError {
            #[track_caller]
            fn from(error: $ty) -> Self {
                record(&error);
                Self::internal()
            }
        }
    )*}
}
internal!(std::io::Error, serde_json::Error, reqwest::Error);

impl From<anyhow::Error> for ApiError {
    #[track_caller]
    fn from(error: anyhow::Error) -> Self {
        record(error.as_ref());
        Self::internal()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn warn_filter_links_each_failure_to_its_own_response() -> anyhow::Result<()> {
        use axum::{Router, body::Body, extract::Path, http::Request, middleware, routing::get};
        use std::sync::{Arc, Mutex};
        use tower::ServiceExt;

        // Callsite interest is process-wide. Another test can first hit
        // record() without this thread's subscriber and disable the event
        // for both requests. Isolate the subscriber, not the requests.
        const CHILD: &str = "NWU_DIAGNOSTICS_TEST_CHILD";
        const TEST: &str = "diagnostics::tests::warn_filter_links_each_failure_to_its_own_response";
        if std::env::var_os(CHILD).is_none() {
            let result = std::process::Command::new(std::env::current_exe()?)
                .args(["--exact", TEST, "--format", "pretty"])
                .env(CHILD, "1")
                .output()?;
            // An outdated --exact filter also exits successfully with zero tests.
            let stdout = String::from_utf8_lossy(&result.stdout);
            anyhow::ensure!(
                result.status.success() && stdout.contains(TEST),
                "isolated diagnostics test did not pass: {stdout}{}",
                String::from_utf8_lossy(&result.stderr)
            );
            return Ok(());
        }

        #[derive(Clone, Default)]
        struct Log(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Log {
            fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
                self.0.lock().unwrap().extend_from_slice(bytes);
                Ok(bytes.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let log = Log::default();
        let sink = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .without_time()
            .with_ansi(false)
            .with_env_filter("warn")
            .with_writer(move || sink.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);
        let security = crate::Security {
            hosts: vec!["localhost".to_string()].into(),
            redirect: false,
            trust_proxy: false,
            hsts: None,
        };
        let router = Router::new()
            .route(
                "/test/{file}",
                get(|Path(file): Path<String>| async move {
                    tokio::task::yield_now().await;
                    let kind = if file == "private-a" {
                        std::io::ErrorKind::PermissionDenied
                    } else {
                        std::io::ErrorKind::BrokenPipe
                    };
                    ApiError::from(std::io::Error::new(kind, file))
                }),
            )
            .layer(middleware::from_fn_with_state(security, crate::protect));
        let request = |path: &str| {
            router.clone().oneshot(
                Request::get(path)
                    .header("host", "localhost")
                    .body(Body::empty())
                    .unwrap(),
            )
        };
        let (a, b) = tokio::join!(
            request("/test/private-a?token=hidden"),
            request("/test/private-b")
        );
        let text = String::from_utf8(log.0.lock().unwrap().clone())?;
        assert!(!text.contains("private-") && !text.contains("hidden"));
        let (a, b) = (a?, b?);
        assert_ne!(a.headers()["x-request-id"], b.headers()["x-request-id"]);
        for (response, kind) in [(a, "PermissionDenied"), (b, "BrokenPipe")] {
            assert_eq!(response.status(), 500);
            let id = response.headers()["x-request-id"].to_str()?;
            let lines: Vec<_> = text.lines().filter(|line| line.contains(id)).collect();
            assert_eq!(lines.len(), 2, "{text}");
            assert!(
                lines
                    .iter()
                    .all(|line| line.contains("/test/{file}") && line.contains("method=GET"))
            );
            assert!(lines[0].contains(kind) && lines[1].contains("status=500"));
        }
        Ok(())
    }

    #[test]
    fn diagnostics_do_not_echo_secrets_or_private_paths() {
        let error = anyhow::Error::new(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "/private/name.pdf",
        ))
        .context("https://host/?token=hidden");
        let summary = causes(error.as_ref());
        assert!(summary.contains("PermissionDenied"));
        assert!(!summary.contains("private") && !summary.contains("hidden"));
        assert_eq!(ApiError::from(error).body, ApiError::internal().body);
        let err = serde_json::from_str::<i32>(r#""secret""#).unwrap_err();
        assert!(causes(&err).starts_with("json(Data, line=1, column="));
        assert!(!causes(&err).contains("secret"));
        assert_eq!(causes(&sqlx::Error::PoolClosed), "pool closed");
    }
}
