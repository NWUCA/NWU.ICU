use super::*;
use crate::ip_location::xdb::fixture;
use axum::{Router, http::HeaderMap, routing::get};
use serde_json::json;

#[test]
fn only_the_failing_family_retries_with_backoff() {
    let mut ipv4 = Feed::new(Path::new("/cache"), false);
    let mut ipv6 = Feed::new(Path::new("/cache"), true);
    let now = Instant::now();
    let period = Duration::from_secs(3600);
    ipv4.schedule(now, period, false);
    for expected in [900, 1800, 3600, 3600] {
        ipv6.schedule(now, period, true);
        assert_eq!(ipv6.next - now, Duration::from_secs(expected));
        assert_eq!(ipv4.next, now + period);
    }
    ipv6.schedule(now, period, false);
    assert_eq!(ipv6.retry, FIRST_RETRY);
    assert_eq!(ipv6.next, now + period);
}

#[cfg(unix)]
#[test]
fn reject_shared_or_redirected_cache() -> Result<()> {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let tmp = tempfile::tempdir()?;
    let path = tmp.path();
    fs::set_permissions(path, fs::Permissions::from_mode(0o777))?;
    assert!(directory(path).is_err());
    fs::set_permissions(path, fs::Permissions::from_mode(0o700))?;
    symlink(path, path.join("nwuicu-ip2region"))?;
    assert!(directory(path).is_err());
    let other = tempfile::tempdir()?;
    fs::set_permissions(other.path(), fs::Permissions::from_mode(0o700))?;
    let dir = directory(other.path())?;
    assert_eq!(directory(other.path())?, dir);
    assert_eq!(dir.metadata()?.permissions().mode() & 0o077, 0);
    Ok(())
}

#[tokio::test]
async fn atomic_update_keeps_last_good_database_and_validator() -> Result<()> {
    let server = Router::new()
        .route(
            "/ok/ip2region_v4.xdb",
            get(|h: HeaderMap| async move {
                if h.get(header::IF_NONE_MATCH).is_some_and(|t| t == "\"v1\"") {
                    return (
                        StatusCode::NOT_MODIFIED,
                        [(header::ETAG, "\"v1\"")],
                        Vec::new(),
                    );
                }
                (StatusCode::OK, [(header::ETAG, "\"v1\"")], fixture(false))
            }),
        )
        .route(
            "/wrong/ip2region_v4.xdb",
            get(|| async { ([(header::ETAG, "\"v2\"")], fixture(true)) }),
        )
        .route("/bad/ip2region_v4.xdb", get(|| async { "corrupt" }))
        .route(
            "/new/ip2region_v4.xdb",
            get(|| async {
                let mut data = fixture(false);
                let offset = data
                    .windows(6)
                    .position(|s| s == "阿里".as_bytes())
                    .unwrap();
                data[offset..offset + 6].copy_from_slice("联通".as_bytes());
                ([(header::ETAG, "\"v3\"")], data)
            }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let base = format!("http://{}", listener.local_addr()?);
    let task = tokio::spawn(async move { axum::serve(listener, server).await });
    let client = Client::builder().no_proxy().build()?;
    let dir = tempfile::tempdir()?;
    let locations = Locations::default();
    let mut feed = Feed::new(dir.path(), false);
    assert!(feed.cached()?.is_none());
    let ok = format!("{base}/ok");
    feed.update(&client, &ok, &locations, 0).await?;
    let mut report = json!({});
    locations.annotate(&mut report, "223.5.5.5").await;
    assert_eq!(report["ip_locations"]["223.5.5.5"]["isp"], "阿里");

    let mut feed = Feed::new(dir.path(), false);
    let old = feed.cached()?.unwrap();
    assert_eq!(feed.etag.as_ref().unwrap(), "\"v1\"");
    // A 304 should not even require space for a new file.
    feed.update(&client, &ok, &locations, u64::MAX).await?;
    for (path, floor) in [("bad", 0), ("wrong", 0), ("missing", 0), ("new", u64::MAX)] {
        assert!(
            feed.update(&client, &format!("{base}/{path}"), &locations, floor)
                .await
                .is_err()
        );
        assert_eq!(feed.etag.as_ref().unwrap(), "\"v1\"");
        assert_eq!(fs::read(&feed.path)?, fixture(false));
        assert_eq!(fs::read_dir(dir.path())?.count(), 2);
        locations.annotate(&mut report, "223.5.5.5").await;
        assert_eq!(report["ip_locations"]["223.5.5.5"]["isp"], "阿里");
    }
    feed.update(&client, &format!("{base}/new"), &locations, 0)
        .await?;
    assert_eq!(feed.etag.as_ref().unwrap(), "\"v3\"");
    locations.annotate(&mut report, "223.5.5.5").await;
    assert_eq!(report["ip_locations"]["223.5.5.5"]["isp"], "联通");
    assert_eq!(old.lookup("223.5.5.5".parse()?)?.unwrap().isp, "阿里");
    task.abort();
    Ok(())
}
