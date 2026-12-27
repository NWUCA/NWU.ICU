//! A forwarded address only participates in download routing after checking the
//! actual socket peer. Fixed-depth installations may still use it for quotas.
use crate::{env, flag};
use anyhow::{Context, Result, ensure};
use axum::{
    extract::{ConnectInfo, Request},
    http::{HeaderMap, HeaderValue, StatusCode, Uri, header},
    response::{IntoResponse, Response},
};
use ipnet::IpNet;
use std::{
    net::{IpAddr, SocketAddr},
    path::{Path, PathBuf},
    sync::{LazyLock, RwLock as SyncRwLock},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::RwLock;

mod crawlers;
pub(crate) mod refresh;
pub(crate) use crawlers::is_crawler;

// The local S3 rehearsal endpoint is not reachable from a client.
pub(crate) fn mainland_only() -> bool {
    flag("R2_MAINLAND_RELAY_ONLY", true) && env("R2_ACCOUNT_ID", "") != "local"
}

// An explicit operator-managed file always wins over the bundled BGP list.
static MAINLAND: LazyLock<SyncRwLock<Subnets>> = LazyLock::new(|| {
    SyncRwLock::new(
        mainland_snapshot(include_bytes!("../assets/mainland.txt"))
            .expect("invalid bundled mainland networks"),
    )
});

fn mainland_snapshot(data: &[u8]) -> Result<Subnets> {
    ensure!(data.len() <= 1024 * 1024, "mainland list too large");
    let list = Subnets::parse(std::str::from_utf8(data)?)?;
    let v4 = list.0.iter().filter(|n| n.addr().is_ipv4()).count();
    // Reject a truncated family or an accidentally published default route.
    ensure!(
        v4 >= 1000 && list.0.len() - v4 >= 100,
        "incomplete mainland networks"
    );
    ensure!(
        list.0
            .iter()
            .all(|n| n.prefix_len() >= if n.addr().is_ipv4() { 8 } else { 16 }),
        "overbroad mainland network"
    );
    Ok(list)
}

fn replace_mainland(data: &[u8]) -> Result<()> {
    let next = mainland_snapshot(data)?;
    *MAINLAND.write().unwrap_or_else(|e| e.into_inner()) = next;
    Ok(())
}

/// The caller supplies a freshly signed object URL, never a client parameter.
pub(crate) fn direct_redirect(url: &str) -> Response {
    let private = [
        (header::CACHE_CONTROL, "private, no-store"),
        (header::REFERRER_POLICY, "no-referrer"),
    ];
    let Some(mut location) = url
        .parse::<Uri>()
        .ok()
        .filter(|uri| matches!(uri.scheme_str(), Some("https" | "http")) && uri.host().is_some())
        .and_then(|_| HeaderValue::from_str(url).ok())
    else {
        return (StatusCode::BAD_GATEWAY, private).into_response();
    };
    location.set_sensitive(true);
    (
        StatusCode::TEMPORARY_REDIRECT,
        private,
        [(header::LOCATION, location)],
    )
        .into_response()
}

// Keep a campus IPv4 NAT on a generous shared budget. IPv6 clients can
// rotate the host part of their address without changing networks.
pub(crate) fn quota_address(ip: &str) -> String {
    match ip.parse::<IpAddr>().map(|addr| addr.to_canonical()) {
        Ok(IpAddr::V6(addr)) => format!("{:x}", u128::from(addr) >> 64),
        Ok(IpAddr::V4(addr)) => addr.to_string(),
        Err(_) => "unknown".to_string(),
    }
}

pub(crate) struct Network {
    trusted: Vec<IpNet>,
    depth: usize,
    mainland: PathBuf,
    cache: RwLock<Regions>,
}

fn network(raw: &str) -> Result<IpNet> {
    if let Ok(ip) = raw.parse::<IpAddr>() {
        return Ok(IpNet::from(ip));
    }
    let subnet = raw.parse::<IpNet>()?;
    ensure!(subnet.addr() == subnet.network(), "CIDR contains host bits");
    Ok(subnet)
}

impl Network {
    pub fn from_env() -> Result<Self> {
        let proxies = env("DOWNLOAD_TRUSTED_PROXIES", "");
        let depth = env("TRUSTED_PROXY_COUNT", "0")
            .parse()
            .context("invalid TRUSTED_PROXY_COUNT")?;
        Self::new(&proxies, depth, env("DOWNLOAD_CN_NETWORKS", "").into())
    }

    fn new(proxies: &str, depth: usize, mainland: PathBuf) -> Result<Self> {
        ensure!(depth <= 32, "invalid TRUSTED_PROXY_COUNT");
        let trusted = proxies
            .split(',')
            .map(str::trim)
            .filter(|v| !v.is_empty())
            .map(network)
            .collect::<Result<_>>()
            .context("invalid DOWNLOAD_TRUSTED_PROXIES")?;
        Ok(Self {
            trusted,
            depth,
            mainland,
            cache: RwLock::default(),
        })
    }

    pub fn addresses(&self, req: &Request) -> (String, Option<IpAddr>) {
        let Some(info) = req.extensions().get::<ConnectInfo<SocketAddr>>() else {
            return (String::new(), None);
        };
        let peer = info.0.ip().to_canonical();
        let trusted = |ip: IpAddr| self.trusted.iter().any(|net| net.contains(&ip));
        let use_headers = if self.trusted.is_empty() {
            self.depth > 0
        } else {
            trusted(peer)
        };
        if !use_headers {
            return (peer.to_string(), Some(peer));
        }
        let headers = req.headers();
        let key = if headers.contains_key("x-forwarded-for") {
            "x-forwarded-for"
        } else {
            "x-real-ip"
        };
        let mut values = headers.get_all(key).iter();
        let Some(line) = values
            .next()
            .and_then(|h| h.to_str().ok())
            .filter(|s| values.next().is_none() && (key == "x-forwarded-for" || !s.contains(',')))
        else {
            return (peer.to_string(), None);
        };
        let hops = line.rsplit(',').map(|hop| hop.trim().parse::<IpAddr>());
        for (index, hop) in hops.enumerate() {
            let Ok(ip) = hop else { break };
            let ip = ip.to_canonical();
            if self.trusted.is_empty() {
                if index + 1 == self.depth {
                    return (ip.to_string(), None);
                }
            } else if !trusted(ip) {
                return (ip.to_string(), Some(ip));
            }
        }
        // A short, malformed or entirely trusted chain cannot identify a client.
        (peer.to_string(), None)
    }

    pub async fn direct_only(&self, client: Option<IpAddr>, headers: &HeaderMap) -> bool {
        is_crawler(client, headers) || (mainland_only() && !self.in_mainland(client).await)
    }

    // When the geographic limit is disabled, only an explicit operator
    // configuration changes the historical origin-node selection.
    pub async fn mainland(&self, client: Option<IpAddr>) -> bool {
        (!self.mainland.as_os_str().is_empty() || mainland_only()) && self.in_mainland(client).await
    }

    pub async fn in_mainland(&self, client: Option<IpAddr>) -> bool {
        self.mainland_region(client).await == Some(true)
    }

    pub async fn mainland_region(&self, client: Option<IpAddr>) -> Option<bool> {
        let ip = client?;
        if self.mainland.as_os_str().is_empty() {
            return Some(
                MAINLAND
                    .read()
                    .unwrap_or_else(|e| e.into_inner())
                    .contains(ip),
            );
        }
        {
            let cache = self.cache.read().await;
            if cache.fresh() {
                return cache.stamp.map(|_| cache.subnets.contains(ip));
            }
        }
        let mut cache = self.cache.write().await;
        if !cache.fresh() {
            if cache.reload(&self.mainland).await.is_err() {
                tracing::warn!("cannot load DOWNLOAD_CN_NETWORKS, client region unknown");
                *cache = Regions::default();
            }
            cache.checked = Some(Instant::now());
        }
        cache.stamp.map(|_| cache.subnets.contains(ip))
    }
}

#[derive(Default)]
struct Regions {
    checked: Option<Instant>,
    stamp: Option<(SystemTime, u64)>,
    subnets: Subnets,
}
impl Regions {
    fn fresh(&self) -> bool {
        self.checked
            .is_some_and(|at| at.elapsed() < Duration::from_secs(10))
    }

    async fn reload(&mut self, path: &Path) -> Result<()> {
        let meta = tokio::fs::metadata(path).await?;
        ensure!(
            meta.is_file() && meta.len() <= 8 << 20,
            "invalid networks file"
        );
        let stamp = (meta.modified()?, meta.len());
        if self.stamp != Some(stamp) {
            let path = path.to_owned();
            self.subnets = tokio::task::spawn_blocking(move || {
                Subnets::parse(&std::fs::read_to_string(path)?)
            })
            .await??;
            ensure!(!self.subnets.0.is_empty(), "empty networks file");
            self.stamp = Some(stamp);
        }
        Ok(())
    }
}

#[derive(Default)]
struct Subnets(Vec<IpNet>);

impl Subnets {
    fn parse(input: &str) -> Result<Self> {
        let ranges = input
            .lines()
            .map(|line| line.split('#').next().unwrap_or("").trim())
            .filter(|s| !s.is_empty())
            .map(network)
            .collect::<Result<Vec<_>>>()?;
        Ok(Self::from_ranges(ranges))
    }

    fn from_ranges(ranges: Vec<IpNet>) -> Self {
        // Disjoint contiguous ranges allow a binary search on both address families.
        let mut subnets = IpNet::aggregate(&ranges);
        subnets.sort_unstable_by_key(IpNet::network);
        Self(subnets)
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let ip = ip.to_canonical();
        let i = self.0.partition_point(|net| net.network() <= ip);
        i > 0 && self.0[i - 1].contains(&ip)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{body::Body, http::HeaderValue};

    #[test]
    fn mainland_snapshot_includes_both_families_and_rejects_bad_updates() -> Result<()> {
        for bad in ["", "invalid", "202.112.0.0/13\n2001:da8::/32"] {
            assert!(mainland_snapshot(bad.as_bytes()).is_err());
        }
        let mut corrupted = include_str!("../assets/mainland.txt").to_string();
        corrupted.push_str("\n0.0.0.0/0\n");
        assert!(mainland_snapshot(corrupted.as_bytes()).is_err());
        let list = MAINLAND.read().unwrap();
        for ip in ["202.112.0.10", "::ffff:202.112.0.10", "2001:da8::1"] {
            assert!(list.contains(ip.parse()?));
        }
        for ip in ["192.0.2.11", "2001:db8::1", "127.0.0.1"] {
            assert!(!list.contains(ip.parse()?));
        }
        Ok(())
    }

    #[test]
    fn crawler_redirects_keep_the_signed_location_private() {
        let target = "https://bucket.invalid/object?X-Amz-Signature=test%2Bvalue";
        let response = direct_redirect(target);
        assert_eq!(response.status(), StatusCode::TEMPORARY_REDIRECT);
        assert_eq!(response.headers()[header::LOCATION], target);
        assert!(response.headers()[header::LOCATION].is_sensitive());
        assert_eq!(
            response.headers()[header::CACHE_CONTROL],
            "private, no-store"
        );
        assert_eq!(response.headers()[header::REFERRER_POLICY], "no-referrer");
        for invalid in ["", "/relative", "https://bucket.invalid/\r\nX-Test: 1"] {
            let response = direct_redirect(invalid);
            assert_eq!(response.status(), StatusCode::BAD_GATEWAY);
            assert!(!response.headers().contains_key(header::LOCATION));
        }
    }

    fn request(peer: &str, xff: &str) -> Result<Request> {
        let mut req = Request::new(Body::empty());
        req.extensions_mut()
            .insert(ConnectInfo(SocketAddr::new(peer.parse()?, 443)));
        if !xff.is_empty() {
            req.headers_mut()
                .insert("x-forwarded-for", HeaderValue::from_str(xff)?);
        }
        Ok(req)
    }

    #[test]
    fn trusted_chain_uses_first_untrusted_hop_and_canonical_addresses() -> Result<()> {
        let cfg = Network::new("127.0.0.1, 10.0.0.0/24, 2001:db8::/48", 1, PathBuf::new())?;
        let ip = "192.0.2.22";
        let expected = (ip.to_owned(), Some(ip.parse()?));
        for req in [
            request(ip, "192.0.2.23")?,
            request("::ffff:192.0.2.22", "192.0.2.23")?,
            request("::ffff:127.0.0.1", "192.0.2.23, 192.0.2.22")?,
            request("127.0.0.1", "192.0.2.23, ::ffff:192.0.2.22, 10.0.0.1")?,
            request("2001:db8::1", "192.0.2.22, 10.0.0.1")?,
        ] {
            assert_eq!(cfg.addresses(&req), expected);
        }
        let mut req = request("127.0.0.1", "")?;
        req.headers_mut()
            .insert("x-real-ip", HeaderValue::from_static("192.0.2.22"));
        assert_eq!(cfg.addresses(&req), expected);
        req.headers_mut()
            .insert("x-forwarded-for", HeaderValue::from_static("2001:db8:1::2"));
        assert_eq!(cfg.addresses(&req).0, "2001:db8:1::2");
        req.headers_mut()
            .append("x-forwarded-for", HeaderValue::from_static("192.0.2.23"));
        assert_eq!(cfg.addresses(&req), ("127.0.0.1".into(), None));
        assert!(Network::new("127.0.0.1/8", 0, PathBuf::new()).is_err());
        Ok(())
    }

    #[test]
    fn ambiguous_or_fixed_depth_addresses_are_never_used_for_routing() -> Result<()> {
        let peer = "127.0.0.1";
        for proxies in ["", "127.0.0.1,10.0.0.1"] {
            let cfg = Network::new(proxies, 2, PathBuf::new())?;
            for line in ["", "10.0.0.1", "192.0.2.22, invalid"] {
                assert_eq!(cfg.addresses(&request(peer, line)?), (peer.into(), None));
            }
        }
        let cfg = Network::new("", 2, PathBuf::new())?;
        let req = request(peer, "192.0.2.21, 192.0.2.22, 10.0.0.1")?;
        assert_eq!(cfg.addresses(&req), ("192.0.2.22".into(), None));
        let direct = Network::new("", 0, PathBuf::new())?;
        assert_eq!(direct.addresses(&req), (peer.into(), Some(peer.parse()?)));
        Ok(())
    }

    #[tokio::test]
    async fn mainland_ranges_are_cached_and_invalid_updates_use_origin() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("regions");
        std::fs::write(
            &file,
            "# routing\n2001:db8::/32\n192.0.2.0/24 # IPv4\n192.0.2.128/25\n",
        )?;
        let cfg = Network::new("127.0.0.1", 0, file.clone())?;
        let ip = cfg.addresses(&request("127.0.0.1", "192.0.2.1")?).1;
        assert!(cfg.mainland(ip).await);
        assert!(cfg.mainland(Some("2001:db8::1".parse()?)).await);
        assert!(!cfg.mainland(Some("192.0.3.1".parse()?)).await);
        assert_eq!(
            cfg.mainland_region(Some("192.0.3.1".parse()?)).await,
            Some(false)
        );
        assert_eq!(cfg.mainland_region(None).await, None);
        assert!(!cfg.mainland(None).await);
        std::fs::write(&file, "192.0.2.0/24\ninvalid")?;
        assert!(cfg.mainland(ip).await);
        cfg.cache.write().await.checked = None;
        assert!(!cfg.mainland(ip).await);
        assert_eq!(cfg.mainland_region(ip).await, None);
        std::fs::write(&file, "# empty")?;
        cfg.cache.write().await.checked = None;
        assert_eq!(cfg.mainland_region(ip).await, None);
        std::fs::write(&file, "192.0.2.0/24")?;
        cfg.cache.write().await.checked = None;
        assert!(cfg.mainland(ip).await);
        Ok(())
    }
}
