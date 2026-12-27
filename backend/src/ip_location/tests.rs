use super::*;
use anyhow::Result;

#[tokio::test]
async fn only_enrich_visible_addresses_and_exact_filters() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let locations = Locations::default();
    let mut report = json!({
        "ips": [{"ip_address":"223.5.5.5"}],
        "events":{"results":[
            {"ip_address":null}, {"ip_address":"223.5.5.5"},
            {"ip_address":"223.5.255.255", "user_agent":"192.168.1.2"}
        ]},
        "files":[{"path":"/127.0.0.1"}]
    });
    locations.annotate(&mut report, "10.0.0.0/8").await;
    assert_eq!(report["ip_locations"], json!({}));
    for v6 in [false, true] {
        let path = dir.path().join(if v6 { "v6" } else { "v4" });
        std::fs::write(&path, xdb::fixture(v6))?;
        locations.install(v6, Database::open(&path, v6)?);
    }
    locations
        .annotate(&mut report, "2400:3200:0:0:0:0:0:1")
        .await;
    let ali = json!({"region":"中国 浙江省 杭州市", "isp":"阿里"});
    assert_eq!(
        report["ip_locations"],
        json!({
            "223.5.5.5":ali, "223.5.255.255":{"region":"Japan Tokyo","isp":""},
            "2400:3200:0:0:0:0:0:1":ali
        })
    );
    let mut metrics = json!({"results":[
        {"client_ip":"2400:3200::1"},{"client_ip":"::ffff:223.5.5.5"},
        {"client_ip":"::1"},{"client_ip":"fd00::1"},{"client_ip":null},
        {"client_ip":"unparseable"}
    ]});
    locations.annotate(&mut metrics, "2400::/16").await;
    assert_eq!(
        metrics["ip_locations"],
        json!({
            "2400:3200::1":ali, "::ffff:223.5.5.5":ali,
            "::1":{"region":"本机回环","isp":""}, "fd00::1":{"region":"内网","isp":""}
        })
    );
    Ok(())
}

// Optional compatibility check with operator-supplied upstream files. The
// standard test build never fetches live data or relies on specific locations.
#[test]
fn check_local_snapshots_if_supplied() -> Result<()> {
    let Some(dir) = std::env::var_os("IP2REGION_TEST_DIR") else {
        return Ok(());
    };
    for (v6, name, address) in [
        (false, "ip2region_v4.xdb", "223.5.5.5"),
        (true, "ip2region_v6.xdb", "2400:3200::1"),
    ] {
        let path = std::path::Path::new(&dir).join(name);
        let db = Database::open(&path, v6)?;
        let hit = db.lookup(address.parse()?)?.expect("known public resolver");
        assert!(!hit.region.is_empty() && !hit.isp.is_empty());
        println!("{name} {hit:?}");
    }
    Ok(())
}
