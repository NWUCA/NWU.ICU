use super::Subnets;
use crate::config::flag;
use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, header};
use regex::{
    Regex, RegexBuilder,
    bytes::{RegexSet, RegexSetBuilder},
};
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    net::IpAddr,
    ops::Range,
    sync::{Arc, LazyLock, RwLock},
};

// Only swap fully parsed, compiled and checked snapshots. Request handlers
// release the read lock before running any patterns.
struct Feed<T>(RwLock<Arc<T>>);
impl<T> Feed<T> {
    fn new(initial: T) -> Self {
        Self(RwLock::new(Arc::new(initial)))
    }

    fn snapshot(&self) -> Arc<T> {
        self.0.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn replace(&self, parsed: Result<T>) -> Result<()> {
        let next = Arc::new(parsed?);
        let mut current = self.0.write().unwrap_or_else(|e| e.into_inner());
        let previous = std::mem::replace(&mut *current, next);
        drop(current);
        drop(previous);
        Ok(())
    }
}

static IPVERSE: LazyLock<Feed<Ipverse>> = LazyLock::new(|| {
    let data = include_bytes!("../../assets/crawlers.json");
    Feed::new(Ipverse::parse(data).expect("invalid bundled ipverse rules"))
});

static ARCJET: LazyLock<Feed<Arcjet>> = LazyLock::new(|| {
    let data = include_bytes!("../../assets/crawler-patterns.json");
    Feed::new(Arcjet::parse(data).expect("invalid bundled Arcjet rules"))
});

pub(super) fn replace_ipverse(data: &[u8]) -> Result<()> {
    IPVERSE.replace(Ipverse::parse(data))
}

pub(super) fn replace_arcjet(data: &[u8]) -> Result<()> {
    ARCJET.replace(Arcjet::parse(data))
}

const ORDINARY: &[&str] = &[
    "",
    "unknown",
    "Browser/1.0",
    "curl",
    "curl/8.1.2",
    "python-requests",
    "python-requests/2.32.0",
    "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 SogouMobileBrowser/6.4",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/126.0 SogouMSE/1.0",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
    "Mozilla/5.0 (Linux; Android 13; CUBOT KingKong) Chrome/131.0",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (X11; Linux x86_64; rv:135.0) Gecko/20100101 Firefox/135.0",
];

struct Ipverse {
    addresses: Subnets,
    agents: Regex,
}
impl Ipverse {
    fn new<'a>(addresses: Subnets, agents: impl Iterator<Item = &'a str>) -> Result<Self> {
        ensure!(
            addresses.0.iter().any(|n| n.addr().is_ipv4())
                && addresses.0.iter().any(|n| n.addr().is_ipv6()),
            "missing crawler network family"
        );
        ensure!(
            addresses
                .0
                .iter()
                .all(|n| n.prefix_len() >= if n.addr().is_ipv4() { 12 } else { 32 }),
            "overbroad crawler network"
        );
        let mut products = Vec::new();
        for marker in agents {
            ensure!(
                (3..=96).contains(&marker.len())
                    && products.len() < 2048
                    && marker
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c)),
                "invalid crawler product"
            );
            products.push(regex::escape(marker));
        }
        ensure!(!products.is_empty(), "missing crawler products");
        let markers = products.join("|");
        // Delimit products and allow named variants such as GoogleOther-Image.
        let pattern = format!(
            r"(?i-u)(?:^|[\s(;,])({markers}|meta-webindexer|[a-z0-9_.-]*(?:bot|spider|crawler))(?:$|[\s/);,-])"
        );
        let agents = RegexBuilder::new(&pattern)
            .size_limit(1 << 20)
            .dfa_size_limit(256 << 10)
            .build()?;
        let rules = Self { addresses, agents };
        ensure!(
            !ORDINARY.iter().any(|ua| rules.matches(ua)),
            "overbroad crawler product"
        );
        Ok(rules)
    }

    fn parse(data: &[u8]) -> Result<Self> {
        #[derive(Deserialize)]
        struct Source {
            services: BTreeMap<String, Service>,
        }
        #[derive(Deserialize)]
        struct Service {
            user_agent_patterns: Vec<String>,
            ip_list_authoritative: bool,
            ipv4: Vec<String>,
            ipv6: Vec<String>,
        }
        ensure!(data.len() <= 1 << 20, "ipverse input too large");
        let source: Source = serde_json::from_slice(data)?;
        let count: usize = source
            .services
            .values()
            .map(|s| s.ipv4.len() + s.ipv6.len())
            .sum();
        ensure!(count <= 32_768, "too many ipverse addresses");
        let mut ranges = Vec::with_capacity(count);
        let mut products = Vec::new();
        for s in source.services.values() {
            for pattern in &s.user_agent_patterns {
                let product = pattern
                    .strip_prefix('*')
                    .and_then(|p| p.strip_suffix('*'))
                    .context("unsupported ipverse pattern")?;
                products.push(product);
            }
            if !s.ip_list_authoritative {
                continue;
            }
            for (ipv4, nets) in [(true, &s.ipv4), (false, &s.ipv6)] {
                for cidr in nets {
                    let network = super::network(cidr)?;
                    ensure!(
                        network.addr().is_ipv4() == ipv4,
                        "wrong crawler address family"
                    );
                    ranges.push(network);
                }
            }
        }
        Self::new(Subnets::from_ranges(ranges), products.into_iter())
    }

    fn matches(&self, ua: &str) -> bool {
        // CUBOT is an Android handset brand.
        self.agents
            .captures_iter(ua)
            .any(|m| !m[1].eq_ignore_ascii_case("cubot"))
    }
}

#[derive(Deserialize)]
struct Bot {
    id: String,
    categories: Vec<String>,
    pattern: Patterns,
}
#[derive(Deserialize)]
struct Patterns {
    accepted: Vec<String>,
    forbidden: Vec<String>,
}
impl Bot {
    fn selected(&self) -> bool {
        // Keep dedicated crawling tools but exclude generic HTTP libraries.
        if matches!(
            self.id.as_str(),
            "python-scrapy"
                | "php-phpcrawl"
                | "go-colly"
                | "php-simple-scraper"
                | "java-crawler4j"
                | "gigablast-crawler-oss"
                | "httrack"
                | "nutch"
                | "ia-archiver"
                | "trafilatura"
                | "dcrawl"
        ) {
            return true;
        }
        !self.categories.iter().any(|c| c == "programmatic")
            && (self.id.contains("crawler")
                || self.categories.iter().any(|c| {
                    matches!(
                        c.as_str(),
                        "academic"
                            | "advertising"
                            | "ai"
                            | "archive"
                            | "feedfetcher"
                            | "optimizer"
                            | "preview"
                            | "search-engine"
                            | "social"
                            | "meta"
                            | "yahoo"
                    )
                }))
    }
}

struct Arcjet {
    accepted: RegexSet,
    forbidden: RegexSet,
    // Each accepted pattern points to the exceptions for its own service.
    exceptions: Vec<Range<usize>>,
}
impl Arcjet {
    fn compile(patterns: &[String]) -> Result<RegexSet> {
        ensure!(
            patterns.iter().map(String::len).sum::<usize>() <= 64 << 10
                && patterns
                    .iter()
                    .all(|p| (3..=256).contains(&p.len()) && p.is_ascii()),
            "invalid Arcjet pattern size"
        );
        Ok(RegexSetBuilder::new(patterns)
            .unicode(false)
            .nest_limit(32)
            .size_limit(2 << 20)
            .dfa_size_limit(256 << 10)
            .build()?)
    }

    fn parse(data: &[u8]) -> Result<Self> {
        ensure!(data.len() <= 1 << 20, "Arcjet input too large");
        let rules: Vec<Bot> = serde_json::from_slice(data)?;
        ensure!(rules.len() <= 4096, "too many Arcjet services");
        let mut accepted = vec![];
        let mut forbidden = vec![];
        let mut exceptions = vec![];
        for mut bot in rules.into_iter().filter(Bot::selected) {
            // Arcjet's bare vendor name also matches Sogou's browsers. The
            // product matcher already covers its Web, News and Pic spiders.
            if bot.id == "sogou-crawler" {
                bot.pattern.accepted.retain(|p| p != "Sogou");
            }
            ensure!(
                accepted.len()
                    + forbidden.len()
                    + bot.pattern.accepted.len()
                    + bot.pattern.forbidden.len()
                    <= 4096,
                "too many Arcjet patterns"
            );
            let start = forbidden.len();
            forbidden.extend(bot.pattern.forbidden);
            exceptions.extend(std::iter::repeat_n(
                start..forbidden.len(),
                bot.pattern.accepted.len(),
            ));
            accepted.extend(bot.pattern.accepted);
        }
        ensure!(!accepted.is_empty(), "missing Arcjet patterns");
        let accepted = Self::compile(&accepted)?;
        let forbidden = Self::compile(&forbidden)?;
        for rules in [&accepted, &forbidden] {
            ensure!(
                !ORDINARY.iter().any(|ua| rules.is_match(ua.as_bytes())),
                "overbroad Arcjet pattern"
            );
        }
        Ok(Self {
            accepted,
            forbidden,
            exceptions,
        })
    }

    fn verdict(&self, ua: &str) -> Option<bool> {
        let hits = self.accepted.matches(ua.as_bytes());
        if !hits.matched_any() {
            return None;
        }
        let excluded = self.forbidden.matches(ua.as_bytes());
        Some(
            hits.iter()
                .any(|i| !self.exceptions[i].clone().any(|j| excluded.matched(j))),
        )
    }
}

/// Routing hint only. Never grant access based on a user agent or read
/// forwarded IP headers here. Network::addresses validates the proxy chain.
pub(crate) fn is_crawler(route_ip: Option<IpAddr>, headers: &HeaderMap) -> bool {
    flag("R2_CRAWLER_DIRECT_ONLY", true) && matches_crawler(route_ip, headers)
}

fn matches_crawler(route_ip: Option<IpAddr>, headers: &HeaderMap) -> bool {
    let ipverse = IPVERSE.snapshot();
    if route_ip.is_some_and(|ip| ipverse.addresses.contains(ip)) {
        return true;
    }
    let arcjet = ARCJET.snapshot();
    headers
        .get_all(header::USER_AGENT)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .any(|ua| arcjet.verdict(ua).unwrap_or_else(|| ipverse.matches(ua)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    #[test]
    fn user_agent_products_are_case_insensitive_and_specific() {
        let mut headers = HeaderMap::new();
        assert!(!matches_crawler(None, &headers));
        for ua in [
            "meta-externalagent/1.1",
            "Mozilla/5.0 (compatible; Meta-WebIndexer/1.1; +https://example.org)",
            "ClaudeBot/1.0",
            "Mozilla/5.0 (compatible; GoogleOther)",
            "GoogleOther-Image/1.0",
            "GPTBot",
            "Baiduspider/2.0",
            "ExampleCrawler/1.0",
            "Sogou web spider/4.0",
            "Sogou News Spider/4.0",
            "Sogou Pic Spider/3.0",
            "Yeti/1.0",
            "Scrapy/2.12.0",
        ] {
            headers.insert(header::USER_AGENT, HeaderValue::from_static(ua));
            assert!(matches_crawler(None, &headers), "{ua}");
        }
        for ua in [
            "Mozilla/5.0 (Linux; Android 13; CUBOT KingKong) Chrome/131.0",
            "SpiderMan/1.0",
            "Mozilla/5.0 (Linux; Android 14) SogouMobileBrowser/6.4",
            "Mozilla/5.0 (Windows NT 10.0) SogouMSE/1.0",
            "Mozilla/5.0 (compatible; BothMobile) Safari/604.1",
            "Reader/3.0 (+https://example.org/bot)",
            "curl/8.1.2",
            "python-requests/2.32.0",
            "yeti/1.0",
        ] {
            headers.insert(header::USER_AGENT, HeaderValue::from_static(ua));
            assert!(!matches_crawler(None, &headers), "{ua}");
        }
    }

    #[test]
    fn ipverse_replaces_verified_ranges_and_keeps_non_authoritative_agent_names() -> Result<()> {
        let data = r#"{"services":{
            "verified":{"user_agent_patterns":["*VerifiedIndex*"],"ip_list_authoritative":true,
                "ipv4":["192.0.2.0/24"],"ipv6":["2001:db8::/48"]},
            "shared":{"user_agent_patterns":["*SharedIndex*"],"ip_list_authoritative":false,
                "ipv4":["198.51.100.0/24"],"ipv6":["2001:db8:1::/48"]}
        }}"#;
        let feed = Feed::new(Ipverse::parse(data.as_bytes())?);
        let first = feed.snapshot();
        assert!(first.matches("sharedindex/2.0"));
        assert!(first.addresses.contains("192.0.2.99".parse()?));
        assert!(first.addresses.contains("2001:db8::2".parse()?));
        assert!(!first.addresses.contains("198.51.100.1".parse()?));
        assert!(!first.addresses.contains("2001:db8:1::1".parse()?));
        for bad in ["0.0.0.0/0", "192.0.2.3/24", "2001:db8::/48"] {
            assert!(
                feed.replace(Ipverse::parse(data.replace("192.0.2.0/24", bad).as_bytes()))
                    .is_err()
            );
        }
        assert!(
            feed.replace(Ipverse::parse(
                data.replace("*VerifiedIndex*", "*curl*").as_bytes()
            ))
            .is_err()
        );
        assert!(Arc::ptr_eq(&first, &feed.snapshot()));
        feed.replace(Ipverse::parse(
            data.replace("VerifiedIndex", "NextIndex").as_bytes(),
        ))?;
        assert!(first.matches("VerifiedIndex") && !feed.snapshot().matches("VerifiedIndex"));
        assert!(feed.snapshot().matches("NextIndex"));
        Ok(())
    }

    #[test]
    fn arcjet_updates_match_case_and_exclude_forbidden_patterns_per_service() -> Result<()> {
        let data=br#"[
          {"id":"example","categories":["ai"],"pattern":{"accepted":["Index[0-9]","Mirror"],"forbidden":["Desktop"]}},
          {"id":"test-crawler","categories":[],"pattern":{"accepted":["OtherIndex"],"forbidden":[]}},
          {"id":"test-crawler-client","categories":["ai","programmatic"],"pattern":{"accepted":["curl"],"forbidden":[]}},
          {"id":"other","categories":["monitor"],"pattern":{"accepted":["ping-tool"],"forbidden":[]}}
        ]"#;
        let feed = Feed::new(Arcjet::parse(data)?);
        let first = feed.snapshot();
        assert_eq!(first.verdict("Index1"), Some(true));
        assert_eq!(first.verdict("index1"), None);
        assert_eq!(first.verdict("Mirror Desktop"), Some(false));
        assert_eq!(first.verdict("Mirror Desktop OtherIndex"), Some(true));
        assert_eq!(first.verdict("curl/8"), None);
        assert_eq!(first.verdict("ping-tool"), None);
        let fixture = |pattern: &str| {
            serde_json::to_vec(&serde_json::json!([{
                "id":"test","categories":["social"],"pattern":{"accepted":[pattern],"forbidden":[]}
            }]))
            .unwrap()
        };
        for bad in [
            "foo(",
            "^.*$",
            "Mozilla",
            "python-requests",
            "(abc){9999999}",
        ] {
            assert!(feed.replace(Arcjet::parse(&fixture(bad))).is_err(), "{bad}");
        }
        assert!(Arc::ptr_eq(&first, &feed.snapshot()));
        feed.replace(Arcjet::parse(&fixture("NewIndex")))?;
        assert_eq!(feed.snapshot().verdict("NewIndex/1.0"), Some(true));
        assert_eq!(feed.snapshot().verdict("Mirror"), None);
        Ok(())
    }

    #[test]
    fn only_verified_client_addresses_in_crawler_ranges_match() -> Result<()> {
        let mut headers = HeaderMap::new();
        let rules = IPVERSE.snapshot();
        let v4 = rules
            .addresses
            .0
            .iter()
            .map(ipnet::IpNet::network)
            .find(IpAddr::is_ipv4)
            .unwrap();
        let v6 = rules
            .addresses
            .0
            .iter()
            .map(ipnet::IpNet::network)
            .find(IpAddr::is_ipv6)
            .unwrap();
        headers.insert("x-forwarded-for", HeaderValue::from_str(&v4.to_string())?);
        headers.insert("x-real-ip", HeaderValue::from_str(&v6.to_string())?);
        assert!(!matches_crawler(None, &headers));
        for ip in [v4, v6, format!("::ffff:{v4}").parse()?] {
            assert!(matches_crawler(Some(ip), &headers));
        }
        for ip in ["192.0.2.11", "2001:db8::1"] {
            assert!(!matches_crawler(Some(ip.parse()?), &headers));
        }
        Ok(())
    }
}
