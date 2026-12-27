//! Fixed, public sources only. The request path always has bundled rules and
//! never waits for GitHub. Each source keeps its own last good snapshot.
use super::crawlers::{replace_arcjet, replace_ipverse};
use crate::{env, flag};
use anyhow::{Result, ensure};
use reqwest::{Client, StatusCode, header};
use std::time::Duration;

const IPVERSE: &str =
    "https://raw.githubusercontent.com/ipverse/bot-ip-blocks/master/crawlers.json";
const ARCJET: &str =
    "https://raw.githubusercontent.com/arcjet/well-known-bots/main/well-known-bots.json";
const MAX_BYTES: usize = 1024 * 1024;

fn interval(value: &str) -> Option<Duration> {
    let seconds = value.parse::<u32>().unwrap_or(86400);
    (seconds != 0).then(|| Duration::from_secs(seconds.max(60).into()))
}

struct Feed {
    url: String,
    apply: fn(&[u8]) -> Result<()>,
    etag: Option<header::HeaderValue>,
}

impl Feed {
    async fn update(&mut self, client: &Client) -> Result<()> {
        let mut request = client.get(&self.url);
        if let Some(etag) = &self.etag {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        let mut response = request.send().await?;
        if response.status() == StatusCode::NOT_MODIFIED && self.etag.is_some() {
            return Ok(());
        }
        ensure!(
            response.status() == StatusCode::OK,
            "HTTP {}",
            response.status()
        );
        let size = response.content_length().unwrap_or(0);
        ensure!(size <= MAX_BYTES as u64, "crawler feed too large");
        let mut data = Vec::with_capacity(size as usize);
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                data.len() + chunk.len() <= MAX_BYTES,
                "crawler feed too large"
            );
            data.extend_from_slice(&chunk);
        }
        let apply = self.apply;
        tokio::task::spawn_blocking(move || apply(&data)).await??;
        // A bad response must never prevent a retry on the next cycle.
        self.etag = response.headers().get(header::ETAG).cloned();
        tracing::info!(source = self.url, "crawler rules refreshed");
        Ok(())
    }
}

pub fn start_crawler_updates() {
    let Some(period) = interval(&env("R2_CRAWLER_UPDATE_INTERVAL_SECONDS", "86400")) else {
        return;
    };
    if !flag("R2_CRAWLER_DIRECT_ONLY", true) || env("R2_ACCOUNT_ID", "") == "local" {
        return;
    }
    tokio::spawn(async move {
        let Ok(client) = Client::builder()
            .https_only(true)
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .connect_timeout(Duration::from_secs(5))
            .build()
        else {
            tracing::warn!("cannot start crawler updates, using bundled rules");
            return;
        };
        // Fetch sequentially to bound peak memory on small download nodes.
        let mut feeds = [
            Feed {
                url: IPVERSE.into(),
                apply: replace_ipverse,
                etag: None,
            },
            Feed {
                url: ARCJET.into(),
                apply: replace_arcjet,
                etag: None,
            },
        ];
        loop {
            for feed in &mut feeds {
                if let Err(error) = feed.update(&client).await {
                    tracing::warn!(source = feed.url, %error, "crawler update failed, keeping previous rules");
                }
            }
            tokio::time::sleep(period).await;
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refresh_interval_can_be_disabled_or_adjusted() {
        assert_eq!(interval("0"), None);
        assert_eq!(interval("15"), Some(Duration::from_secs(60)));
        assert_eq!(interval("21600"), Some(Duration::from_secs(21600)));
        assert_eq!(interval("bad"), Some(Duration::from_secs(86400)));
    }

    #[tokio::test]
    async fn refresh_reuses_only_validated_etags() -> Result<()> {
        use axum::{Router, http::HeaderMap, routing::get};
        let server = Router::new()
            .route(
                "/ok",
                get(|h: HeaderMap| async move {
                    if h.get(header::IF_NONE_MATCH).is_some_and(|t| t == "\"v1\"") {
                        return (StatusCode::NOT_MODIFIED, [(header::ETAG, "\"v1\"")], "");
                    }
                    (StatusCode::OK, [(header::ETAG, "\"v1\"")], "valid")
                }),
            )
            .route(
                "/bad",
                get(|| async { ([(header::ETAG, "\"v2\"")], "invalid") }),
            )
            .route("/large", get(|| async { "x".repeat(MAX_BYTES + 1) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let task = tokio::spawn(async move { axum::serve(listener, server).await });
        let client = Client::builder().no_proxy().build()?;
        let mut feed = Feed {
            url: format!("{base}/ok"),
            apply: |data| {
                ensure!(data == b"valid", "invalid data");
                Ok(())
            },
            etag: None,
        };
        feed.update(&client).await?;
        assert_eq!(feed.etag.as_ref().unwrap(), "\"v1\"");
        feed.apply = |_| anyhow::bail!("304 should skip parsing");
        feed.update(&client).await?;
        for path in ["bad", "large", "missing"] {
            feed.url = format!("{base}/{path}");
            if path != "bad" {
                feed.apply = |_| Ok(());
            }
            assert!(feed.update(&client).await.is_err());
            assert_eq!(feed.etag.as_ref().unwrap(), "\"v1\"");
        }
        task.abort();
        Ok(())
    }
}
