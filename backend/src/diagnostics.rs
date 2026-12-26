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
