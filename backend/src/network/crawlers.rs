use super::Subnets;
use crate::config::flag;
use anyhow::{Context, Result, ensure};
use axum::http::{HeaderMap, header};
use regex::{
    Regex,
    bytes::{RegexSet, RegexSetBuilder},
};
use serde::Deserialize;
use std::{
    collections::{BTreeMap, BTreeSet},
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
    "Mozilla/5.0 (Linux; Android 15) AppleWebKit/537.36 MicroMessenger/8.0 WeChat/8.0",
    "Mozilla/5.0 (iPhone) AppleWebKit/605.1.15 WhatsApp/2.23 Instagram/367.0",
    "Mozilla/5.0 (Linux; Android 14) QQBrowser/16.2 Weibo/14.3",
    "Mozilla/5.0 (Linux; Android 15) YaBrowser/24.1 YandexSearch/1.0",
    "Wget/1.21.4",
    "aria2/1.37.0",
    "IDM/6.42",
    "okhttp/4.12.0",
    "ReaderBot/1.0 CampusCrawler/1.0 ExampleSpider/1.0",
    "mybot/1.0 mycrawler/1.0 myspider/1.0",
    "Mozilla/5.0 (Linux; Android 14) AppleWebKit/537.36 SogouMobileBrowser/6.4",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) Chrome/126.0 SogouMSE/1.0",
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36 Edg/131.0.0.0",
    "Mozilla/5.0 (Linux; Android 13; CUBOT KingKong) Chrome/131.0",
    "Mozilla/5.0 (iPhone; CPU iPhone OS 17_6 like Mac OS X) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.6 Mobile/15E148 Safari/604.1",
    "Mozilla/5.0 (X11; Linux x86_64; rv:135.0) Gecko/20100101 Firefox/135.0",
];

// Exact products, including variants seen in the wild but missing from the
// feeds. Neither a brand name nor an arbitrary "...bot" suffix is enough.
static CRAWLER_PRODUCT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?ix-u)(?:^|[\s(;,])(?:
        meta-webindexer|meta-externalagent|claudebot|claude-searchbot|
        googlebot(?:-image|-video|-news|-mobile)?|googleother(?:-image|-video)?|
        storebot-google|adsbot-google(?:-mobile)?|bingbot|adidxbot|
        gptbot|oai-searchbot|oai-adsbot|perplexitybot|amazonbot|amzn-searchbot|
        baiduspider(?:-image|-video|-news|-render|-ads|-favo|-cpro)?|bytespider|
        sogou\s+(?:web|news|pic)\s+spider|petalbot|applebot|duckduckbot|ccbot|
        ahrefsbot|semrushbot|kagibot|mojeekbot|sebot-wa|serankingbacklinksbot
    )(?:$|[\s/);,])",
    )
    .expect("invalid crawler product list")
});

struct SharedService {
    addresses: Subnets,
    products: BTreeSet<String>,
}

struct Ipverse {
    addresses: Subnets,
    shared: Vec<SharedService>,
}
impl Ipverse {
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
        ensure!(
            source.services.len() <= 512
                && source
                    .services
                    .values()
                    .map(|s| s.user_agent_patterns.len())
                    .sum::<usize>()
                    <= 2048,
            "too many ipverse services or products"
        );
        let mut ranges = Vec::with_capacity(count);
        let mut shared = Vec::new();
        let mut have_v4 = false;
        let mut have_v6 = false;
        for (name, s) in &source.services {
            let mut products = BTreeSet::new();
            for pattern in &s.user_agent_patterns {
                let product = pattern
                    .strip_prefix('*')
                    .and_then(|p| p.strip_suffix('*'))
                    .context("unsupported ipverse pattern")?;
                ensure!(
                    (3..=96).contains(&product.len())
                        && product
                            .bytes()
                            .all(|c| c.is_ascii_alphanumeric() || b"_.-".contains(&c))
                        && !ORDINARY.iter().any(|ua| ua
                            .split([' ', '/', '(', ')', ';', ','])
                            .any(|p| p.eq_ignore_ascii_case(product))),
                    "invalid crawler product"
                );
                products.insert(product.to_ascii_lowercase());
            }
            ensure!(!products.is_empty(), "missing crawler products");
            let mut service_ranges = Vec::new();
            for (ipv4, nets) in [(true, &s.ipv4), (false, &s.ipv6)] {
                for cidr in nets {
                    let network = super::network(cidr)?;
                    ensure!(
                        network.addr().is_ipv4() == ipv4,
                        "wrong crawler address family"
                    );
                    ensure!(
                        network.prefix_len() >= if ipv4 { 12 } else { 24 },
                        "overbroad crawler network"
                    );
                    have_v4 |= ipv4;
                    have_v6 |= !ipv4;
                    service_ranges.push(network);
                }
            }
            // Some official lists cover user-triggered fetchers, including
            // cloud services. Their addresses alone do not identify a bot.
            let dedicated = s.ip_list_authoritative
                && !matches!(
                    name.as_str(),
                    "Amzn-User"
                        | "ChatGPT-User"
                        | "Google (user-triggered)"
                        | "Google-Agent"
                        | "MistralAI"
                )
                && products.iter().any(|p| CRAWLER_PRODUCT.is_match(p))
                && service_ranges
                    .iter()
                    .all(|n| n.prefix_len() >= if n.addr().is_ipv4() { 20 } else { 48 });
            if dedicated {
                ranges.extend(service_ranges);
            } else {
                shared.push(SharedService {
                    addresses: Subnets::from_ranges(service_ranges),
                    products,
                });
            }
        }
        ensure!(
            have_v4 && have_v6 && !ranges.is_empty(),
            "missing crawler networks"
        );
        Ok(Self {
            addresses: Subnets::from_ranges(ranges),
            shared,
        })
    }

    fn matches(&self, ip: Option<IpAddr>, ua: &str) -> bool {
        if CRAWLER_PRODUCT.is_match(ua) {
            return true;
        }
        let Some(ip) = ip else {
            return false;
        };
        self.shared.iter().any(|service| {
            service.addresses.contains(ip)
                && ua.split([' ', '\t', '(', ')', ';', ',']).any(|word| {
                    let product = word.split('/').next().unwrap_or_default();
                    service.products.contains(&product.to_ascii_lowercase())
                })
        })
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
    fn crawler_tool(&self) -> bool {
        matches!(
            self.id.as_str(),
            "python-scrapy"
                | "php-phpcrawl"
                | "go-colly"
                | "php-simple-scraper"
                | "java-crawler4j"
                | "gigablast-crawler-oss"
                | "nutch"
                | "ia-archiver"
                | "trafilatura"
                | "dcrawl"
        )
    }

    fn selected(&self) -> bool {
        if self.crawler_tool() {
            return true;
        }
        !self.categories.iter().any(|c| {
            matches!(
                c.as_str(),
                "programmatic" | "ai-agent" | "social" | "preview"
            )
        }) && (self.id.contains("crawler")
            || self.categories.iter().any(|c| {
                matches!(
                    c.as_str(),
                    "academic" | "advertising" | "ai" | "archive" | "search-engine"
                )
            }))
    }

    fn explicit_pattern(pattern: &str) -> bool {
        let name = pattern
            .strip_suffix(r"\/")
            .or_else(|| pattern.strip_suffix(r"\s"))
            .unwrap_or(pattern)
            .to_ascii_lowercase();
        ["bot", "crawler", "spider"]
            .iter()
            .any(|suffix| name.len() > suffix.len() && name.ends_with(suffix))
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
            // Only listed crawler products, never an arbitrary UA with a
            // crawler-like suffix. Drop bare brands and link-preview apps.
            if !bot.crawler_tool() {
                bot.pattern.accepted.retain(|p| Bot::explicit_pattern(p));
            }
            if bot.pattern.accepted.is_empty() {
                continue;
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
            for pattern in bot.pattern.accepted {
                let end = if pattern.ends_with(r"\/") || pattern.ends_with(r"\s") {
                    ""
                } else {
                    r"(?:$|[\s/);,])"
                };
                accepted.push(format!(r"(?:^|[\s(;,])(?:{pattern}){end}"));
            }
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
        .any(|ua| {
            arcjet
                .verdict(ua)
                .unwrap_or_else(|| ipverse.matches(route_ip, ua))
        })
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
            "Mozilla/5.0 (compatible; Googlebot/2.1)",
            "Sogou web spider/4.0",
            "Sogou News Spider/4.0",
            "Sogou Pic Spider/3.0",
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
            "Yeti/1.0",
            "Mozilla/5.0 (Linux; Android 13; Yeti; Sonic) AppleWebKit/537.36",
            "Mozilla/5.0 (iPhone; WhatsApp/2.23; Pinterest/1.2)",
            "ExampleCrawler/1.0",
            "OtherSpider/1.0",
            "CampusBot/1.0",
            "Viewer-Googlebot/1.0",
            "Googlebot-Library/1.0",
            "Mozilla/5.0 (+https://example.org/ClaudeBot/)",
            "ScrapyReader/2.0",
            "meta-externalfetcher/1.0",
            "facebookexternalhit/1.1",
            "YandexImages/3.0",
            "ChatGPT-User/1.0",
            "Mozilla/5.0 (compatible; NotebookLM/1.0)",
            "Google-Agent/1.0",
        ] {
            headers.insert(header::USER_AGENT, HeaderValue::from_static(ua));
            assert!(!matches_crawler(None, &headers), "{ua}");
        }
    }

    #[test]
    fn shared_networks_only_match_products_of_the_same_service() -> Result<()> {
        let snapshot: serde_json::Value =
            serde_json::from_slice(include_bytes!("../../assets/crawlers.json"))?;
        let mut headers = HeaderMap::new();
        for (service, ua) in [
            ("Meta-ExternalAgent", "meta-externalfetcher/1.1"),
            ("Meta-ExternalAgent", "facebookexternalhit/1.1"),
            ("Yandex", "Mozilla/5.0 (compatible; YandexImages/3.0)"),
            ("Google (user-triggered)", "Google-Apps-Script/1.0"),
            ("ChatGPT-User", "ChatGPT-User/1.0"),
            ("Amzn-User", "Amzn-User/1.0"),
        ] {
            for family in ["ipv4", "ipv6"] {
                let Some(cidr) = snapshot["services"][service][family][0].as_str() else {
                    continue;
                };
                let ip = Some(cidr.parse::<ipnet::IpNet>()?.network());
                assert!(!matches_crawler(ip, &HeaderMap::new()), "{service}");
                for normal in ORDINARY {
                    headers.insert(header::USER_AGENT, HeaderValue::from_static(normal));
                    assert!(!matches_crawler(ip, &headers), "{service}: {normal}");
                }
                let other = if service == "Meta-ExternalAgent" {
                    "YandexImages/3.0"
                } else {
                    "facebookexternalhit/1.1"
                };
                headers.insert(header::USER_AGENT, HeaderValue::from_static(other));
                assert!(!matches_crawler(ip, &headers), "{service}: {other}");
                headers.insert(header::USER_AGENT, HeaderValue::from_static(ua));
                assert!(matches_crawler(ip, &headers), "{service}: {ua}");
                assert!(!matches_crawler(None, &headers), "{service}: {ua}");
            }
        }
        Ok(())
    }

    #[test]
    fn ipverse_updates_preserve_per_service_boundaries() -> Result<()> {
        let data = r#"{"services":{
            "verified":{"user_agent_patterns":["*Googlebot*"],"ip_list_authoritative":true,
                "ipv4":["192.0.2.0/24"],"ipv6":["2001:db8::/48"]},
            "ChatGPT-User":{"user_agent_patterns":["*ChatGPT-User*"],"ip_list_authoritative":true,
                "ipv4":["203.0.113.0/24"],"ipv6":[]},
            "shared":{"user_agent_patterns":["*SharedIndex*"],"ip_list_authoritative":false,
                "ipv4":["198.51.100.0/24"],"ipv6":["2001:db8:1::/48"]}
        }}"#;
        let feed = Feed::new(Ipverse::parse(data.as_bytes())?);
        let first = feed.snapshot();
        let shared = Some("198.51.100.1".parse()?);
        let user = "203.0.113.11".parse()?;
        assert!(first.matches(shared, "sharedindex/2.0"));
        assert!(first.matches(Some("2001:db8:1::1".parse()?), "SharedIndex"));
        assert!(!first.matches(shared, "NotSharedIndex/1.0"));
        assert!(!first.matches(None, "sharedindex/2.0"));
        assert!(!first.matches(Some(user), "sharedindex/2.0"));
        assert!(!first.matches(shared, "ChatGPT-User/1.0"));
        assert!(first.matches(Some(user), "ChatGPT-User/1.0"));
        assert!(!first.addresses.contains(user));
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
                data.replace("*SharedIndex*", "*curl*").as_bytes()
            ))
            .is_err()
        );
        assert!(Arc::ptr_eq(&first, &feed.snapshot()));
        feed.replace(Ipverse::parse(
            data.replace("SharedIndex", "NextIndex").as_bytes(),
        ))?;
        assert!(
            first.matches(shared, "SharedIndex") && !feed.snapshot().matches(shared, "SharedIndex")
        );
        assert!(feed.snapshot().matches(shared, "NextIndex"));
        Ok(())
    }

    #[test]
    fn arcjet_updates_match_case_and_exclude_forbidden_patterns_per_service() -> Result<()> {
        let data=br#"[
          {"id":"example","categories":["ai"],"pattern":{"accepted":["Index[0-9]Bot","MirrorCrawler"],"forbidden":["Desktop"]}},
          {"id":"test-crawler","categories":[],"pattern":{"accepted":["OtherBot","Brand"],"forbidden":[]}},
          {"id":"test-crawler-client","categories":["ai","programmatic"],"pattern":{"accepted":["CurlBot"],"forbidden":[]}},
          {"id":"other","categories":["monitor"],"pattern":{"accepted":["ping-tool"],"forbidden":[]}}
        ]"#;
        let feed = Feed::new(Arcjet::parse(data)?);
        let first = feed.snapshot();
        assert_eq!(first.verdict("Index1Bot"), Some(true));
        assert_eq!(first.verdict("index1Bot"), None);
        assert_eq!(first.verdict("MirrorCrawler Desktop"), Some(false));
        assert_eq!(first.verdict("MirrorCrawler Desktop OtherBot"), Some(true));
        assert_eq!(first.verdict("CurlBot/8"), None);
        assert_eq!(first.verdict("Brand/8"), None);
        assert_eq!(first.verdict("ReaderOtherBot/1.0"), None);
        assert_eq!(first.verdict("OtherBotApp/1.0"), None);
        assert_eq!(first.verdict("ping-tool"), None);
        let fixture = |pattern: &str| {
            serde_json::to_vec(&serde_json::json!([{
                "id":"test","categories":["academic"],"pattern":{"accepted":[pattern],"forbidden":[]}
            }]))
            .unwrap()
        };
        for bad in [
            "foo(Bot",
            ".*|Bot",
            ".*bot",
            "Mozilla|TestBot",
            "python-requests",
            "(abc){9999999}Bot",
        ] {
            assert!(feed.replace(Arcjet::parse(&fixture(bad))).is_err(), "{bad}");
        }
        assert!(Arc::ptr_eq(&first, &feed.snapshot()));
        feed.replace(Arcjet::parse(&fixture("NewIndexBot")))?;
        assert_eq!(feed.snapshot().verdict("NewIndexBot/1.0"), Some(true));
        assert_eq!(feed.snapshot().verdict("MirrorCrawler"), None);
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
