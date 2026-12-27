//! Fixed, public sources only. The request path always has bundled rules and
//! never waits for GitHub. Each source keeps its own last good snapshot.
use super::crawlers::{replace_arcjet, replace_ipverse};
use crate::{env, flag};
use anyhow::{Result, ensure};
use reqwest::{Client, StatusCode, header};
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

const IPVERSE: &str =
    "https://raw.githubusercontent.com/ipverse/bot-ip-blocks/master/crawlers.json";
const ARCJET: &str =
    "https://raw.githubusercontent.com/arcjet/well-known-bots/main/well-known-bots.json";
const MAINLAND: &str =
    "https://raw.githubusercontent.com/gaoyifan/china-operator-ip/ip-lists/china46.txt";
const MAX_BYTES: usize = 1024 * 1024;

fn interval(value: &str) -> Option<Duration> {
    let seconds = value.parse::<u32>().unwrap_or(86400);
    (seconds != 0).then(|| Duration::from_secs(seconds.max(60).into()))
}

struct Feed {
    url: String,
    apply: fn(&[u8]) -> Result<()>,
    etag: Option<header::HeaderValue>,
    period: Duration,
    next: Instant,
}

impl Feed {
    fn new(url: &str, apply: fn(&[u8]) -> Result<()>, period: Duration) -> Self {
        Self {
            url: url.into(),
            apply,
            etag: None,
            period,
            next: Instant::now(),
        }
    }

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
        ensure!(size <= MAX_BYTES as u64, "routing feed too large");
        let mut data = Vec::with_capacity(size as usize);
        while let Some(chunk) = response.chunk().await? {
            ensure!(
                data.len() + chunk.len() <= MAX_BYTES,
                "routing feed too large"
            );
            data.extend_from_slice(&chunk);
        }
        let apply = self.apply;
        tokio::task::spawn_blocking(move || apply(&data)).await??;
        // A bad response must never prevent a retry on the next cycle.
        self.etag = response.headers().get(header::ETAG).cloned();
        tracing::info!(source = self.url, "routing rules refreshed");
        Ok(())
    }
}

fn feeds(
    account: &str,
    crawlers: bool,
    crawler_seconds: &str,
    mainland: bool,
    mainland_seconds: &str,
    networks: &str,
) -> Vec<Feed> {
    let mut feeds = Vec::new();
    if account == "local" {
        return feeds;
    }
    if crawlers && let Some(period) = interval(crawler_seconds) {
        feeds.push(Feed::new(IPVERSE, replace_ipverse, period));
        feeds.push(Feed::new(ARCJET, replace_arcjet, period));
    }
    // An explicit network file is maintained by the operator and reloaded
    // locally. Never fetch or replace the bundled list in that mode.
    if mainland
        && networks.is_empty()
        && let Some(period) = interval(mainland_seconds)
    {
        feeds.push(Feed::new(MAINLAND, super::replace_mainland, period));
    }
    feeds
}

pub fn start_routing_updates() {
    let mut feeds = feeds(
        &env("R2_ACCOUNT_ID", ""),
        flag("R2_CRAWLER_DIRECT_ONLY", true),
        &env("R2_CRAWLER_UPDATE_INTERVAL_SECONDS", "86400"),
        super::mainland_only(),
        &env("R2_MAINLAND_UPDATE_INTERVAL_SECONDS", "86400"),
        &env("DOWNLOAD_CN_NETWORKS", ""),
    );
    if feeds.is_empty() {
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
            tracing::warn!("cannot start routing updates, using bundled rules");
            return;
        };
        // Keep requests sequential on small nodes, but give every source its
        // own deadline so the shorter interval never re-fetches slower feeds.
        while let Some(feed) = feeds.iter_mut().min_by_key(|feed| feed.next) {
            sleep_until(feed.next).await;
            if let Err(error) = feed.update(&client).await {
                tracing::warn!(source = feed.url, %error, "routing update failed, keeping previous rules");
            }
            feed.next = Instant::now() + feed.period;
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

    #[test]
    fn mainland_refresh_is_independent_and_respects_local_configuration() {
        let sources = |feeds: Vec<Feed>| {
            feeds
                .into_iter()
                .map(|f| (f.url, f.period.as_secs()))
                .collect::<Vec<_>>()
        };
        let bots = [(IPVERSE.to_owned(), 600), (ARCJET.to_owned(), 600)];
        let cn = [(MAINLAND.to_owned(), 86400)];
        assert_eq!(
            sources(feeds("", true, "600", true, "86400", "")),
            [bots.as_slice(), cn.as_slice()].concat()
        );
        assert_eq!(sources(feeds("", false, "600", true, "86400", "")), cn);
        assert_eq!(sources(feeds("", true, "0", true, "86400", "")), cn);
        assert_eq!(sources(feeds("", true, "600", false, "86400", "")), bots);
        assert_eq!(sources(feeds("", true, "600", true, "0", "")), bots);
        assert_eq!(
            sources(feeds("", true, "600", true, "86400", "/networks")),
            bots
        );
        assert!(feeds("local", true, "600", true, "86400", "").is_empty());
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
        let mut feed = Feed::new(
            &format!("{base}/ok"),
            |data| {
                ensure!(data == b"valid", "invalid data");
                Ok(())
            },
            Duration::from_secs(86400),
        );
        feed.update(&client).await?;
        assert_eq!(feed.etag.as_ref().unwrap(), "\"v1\"");
        // The same HTTP client must not reuse another source's ETag or
        // accept a 200 response that is not a valid network list.
        let mut mainland = feeds("", false, "0", true, "86400", "").remove(0);
        mainland.url.clone_from(&feed.url);
        assert!(mainland.update(&client).await.is_err());
        assert!(mainland.etag.is_none());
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
