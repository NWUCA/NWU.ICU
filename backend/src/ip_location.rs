//! Best-effort offline annotations for elevated reports only. Never used for routing.
use crate::App;
use serde::Serialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    net::IpAddr,
    sync::{Arc, RwLock},
};
use tokio::task::{JoinHandle, spawn_blocking};
use xdb::Database;

const LIMIT: u64 = 64 << 20;

mod refresh;
#[cfg(test)]
mod tests;
mod xdb;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
struct Location {
    region: String,
    isp: String,
}

#[derive(Default)]
pub(crate) struct Locations {
    databases: RwLock<[Option<Arc<Database>>; 2]>,
}

impl App {
    // Only web/serve own the cache. Workers, migration tools and the small
    // download node never start a second updater.
    pub fn start_ip_location_updates(&self) -> JoinHandle<()> {
        let locations = self.ip_locations.clone();
        tokio::spawn(async move {
            if let Err(error) = refresh::run(locations).await {
                tracing::warn!(%error, "ip2region updates unavailable");
            }
        })
    }
}

impl Locations {
    fn install(&self, v6: bool, database: Database) {
        self.databases.write().unwrap_or_else(|e| e.into_inner())[usize::from(v6)] =
            Some(Arc::new(database));
    }

    pub(crate) async fn annotate(&self, report: &mut Value, filter: &str) {
        // Collect only addresses already visible on this page and the explicit
        // single-host filter. Never expand CIDRs or inspect other string fields.
        let mut addresses = BTreeMap::new();
        for (rows, field) in [
            (&report["ips"], "ip_address"),
            (&report["events"]["results"], "ip_address"),
            (&report["results"], "client_ip"),
        ] {
            for row in rows.as_array().into_iter().flatten() {
                if let Some(text) = row[field].as_str()
                    && let Ok(ip) = text.parse::<IpAddr>()
                {
                    addresses.insert(text.to_owned(), ip.to_canonical());
                }
            }
        }
        if let Ok(ip) = filter.parse::<IpAddr>() {
            addresses.insert(filter.to_owned(), ip.to_canonical());
        }
        report["ip_locations"] = json!({});
        if addresses.is_empty() {
            return;
        }
        // Snapshot before disk I/O, so readers and updates don't block each other.
        let databases = self
            .databases
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Ok(map) = spawn_blocking(move || {
            let mut map = BTreeMap::new();
            for (text, ip) in addresses {
                if let Some(location) = lookup(&databases, ip) {
                    map.insert(text, location);
                }
            }
            map
        })
        .await
        {
            report["ip_locations"] = json!(map);
        }
    }
}

fn lookup(databases: &[Option<Arc<Database>>; 2], ip: IpAddr) -> Option<Location> {
    let private = match ip {
        IpAddr::V4(ip) => ip.is_private() || ip.is_link_local(),
        IpAddr::V6(ip) => ip.is_unique_local() || ip.is_unicast_link_local(),
    };
    if ip.is_loopback() || private {
        return Some(Location {
            region: if private { "内网" } else { "本机回环" }.into(),
            isp: String::new(),
        });
    }
    if ip.is_unspecified() || ip.is_multicast() {
        return None;
    }
    databases[usize::from(ip.is_ipv6())]
        .as_ref()?
        .lookup(ip)
        .ok()
        .flatten()
}
