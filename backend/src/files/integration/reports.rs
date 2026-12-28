use super::*;
use anyhow::Result;

#[derive(Deserialize)]
struct UrlSet {
    #[serde(default)]
    url: Vec<Location>,
}
#[derive(Deserialize)]
struct Location {
    loc: String,
}

async fn visible_urls(client: &Router) -> Result<Vec<String>> {
    let res = client
        .clone()
        .oneshot(request("/sitemap.xml?page=1").body(Body::empty())?)
        .await?;
    assert_eq!(res.status(), 200);
    assert_eq!(
        res.headers()[header::CONTENT_TYPE],
        "application/xml; charset=utf-8"
    );
    let body = to_bytes(res.into_body(), 4 << 20).await?;
    let urls: UrlSet = quick_xml::de::from_reader(body.as_ref())?;
    Ok(urls.url.into_iter().map(|u| u.loc).collect())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn sitemap_uses_live_parent_permissions_even_for_admins() -> Result<()> {
    let app = crate::testing::app().await?;
    let staff = router(&app, &admin(&app).await?);
    let guest = router(&app, &Actor::default());
    let dir = tempfile::Builder::new()
        .prefix("sitemap-")
        .tempdir_in(storage_root())?;
    let folder = format!(
        "/{}",
        dir.path()
            .file_name()
            .context("directory")?
            .to_string_lossy()
    );
    let child = "子目录/试卷 #1%.pdf";
    std::fs::create_dir(dir.path().join("子目录"))?;
    for name in [child, "README.md", ".hidden"] {
        std::fs::write(dir.path().join(name), b"data")?;
    }
    reindex(&app).await?;
    let file = disk_url(&join(&folder, child));
    let root = disk_url(&folder);
    let cached = browse::snapshot(&app, false).await?;
    for mode in ["public", "login", "admin", "public"] {
        post(
            &staff,
            "/api/management/resources/access/",
            json!({"path":folder,"mode":mode}),
            200,
        )
        .await?;
        for client in [&guest, &staff] {
            let urls = visible_urls(client).await?;
            let present = |path: &str| urls.iter().any(|url| url.ends_with(path));
            assert_eq!(present(&file), mode == "public", "{mode}");
            assert_eq!(present(&root), mode == "public", "{mode}");
            assert!(!present(&format!("{root}/README.md")) && !present(&format!("{root}/.hidden")));
        }
    }
    assert!(Arc::ptr_eq(&cached, &browse::snapshot(&app, false).await?));
    std::fs::remove_file(dir.path().join(child))?;
    reindex(&app).await?;
    assert!(
        !visible_urls(&guest)
            .await?
            .iter()
            .any(|url| url.ends_with(&file))
    );
    let res = guest
        .oneshot(request("/sitemap.xml?page=0").body(Body::empty())?)
        .await?;
    assert_eq!(res.status(), 404);
    Ok(())
}

const STATS: &str = "/api/management/resources/statistics/";
const METRICS: &str = "/api/management/resources/download-metrics/";

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn unavailable_metrics_still_require_management_access() -> Result<()> {
    let app = crate::testing::app().await?;
    assert_eq!(app.download_stats_retention_days, 30);
    let mut actor = admin(&app).await?;
    assert_eq!(
        get(&router(&app, &actor), METRICS).await?,
        json!({"enabled": false})
    );
    actor.session = random();
    for (user, code) in [(actor, 403), (Actor::default(), 404)] {
        call(
            &router(&app, &user),
            request(METRICS).body(Body::empty())?,
            code,
        )
        .await?;
    }
    Ok(())
}

// The isolated R2 test has two downloads and two previews, including a
// preview handoff. The CLI continues to count only downloads in its totals.
pub(super) async fn check_download_metrics(app: &App, path: &str) -> Result<()> {
    sqlx::raw_sql(
        "INSERT INTO user_user SELECT * FROM public.user_user WHERE is_superuser AND is_active LIMIT 1;
         CREATE TEMP TABLE management_panel_adminpasskeystate (LIKE public.management_panel_adminpasskeystate INCLUDING ALL);
         CREATE TEMP TABLE management_panel_adminpasskeycredential (LIKE public.management_panel_adminpasskeycredential INCLUDING ALL);
         CREATE TEMP TABLE nwu_sessions (LIKE public.nwu_sessions INCLUDING ALL);
         CREATE TEMP TABLE nwu_permissions (LIKE public.nwu_permissions INCLUDING ALL);",
    )
    .execute(&app.db)
    .await?;
    let mut actor = admin(app).await?;
    actor.superuser = false;
    let staff = router(app, &actor);
    let console = crate::console::routes()
        .layer(Extension(actor.clone()))
        .with_state(app.clone());
    let home = || async {
        let res = console
            .clone()
            .oneshot(request("/admin/").body(Body::empty())?)
            .await?;
        assert_eq!(res.status(), 200);
        Ok::<_, anyhow::Error>(String::from_utf8(
            to_bytes(res.into_body(), 1 << 20).await?.to_vec(),
        )?)
    };
    call(&staff, request(METRICS).body(Body::empty())?, 403).await?;
    assert!(!home().await?.contains("tool=metrics"));
    sqlx::query("INSERT INTO nwu_permissions(user_id,permission) VALUES($1,$2)")
        .bind(actor.user)
        .bind(MANAGE)
        .execute(&app.db)
        .await?;
    assert!(
        home()
            .await?
            .contains("/manage/files?view=maintenance&amp;tool=metrics")
    );
    for bad in [
        "hours=0",
        "hours=241",
        "network=bad",
        "network=::1/129",
        "page=0",
        "path=bad",
        "kind=relay",
        "kind=",
    ] {
        call(
            &staff,
            request(&format!("{METRICS}?{bad}")).body(Body::empty())?,
            400,
        )
        .await?;
    }
    let result = get(&staff, METRICS).await?;
    assert_eq!(result["enabled"], true);
    assert_eq!(result["retention_days"], 10);
    assert_eq!(result["hours"], 24);
    assert_eq!(result, get(&staff, &format!("{METRICS}?kind=all")).await?);
    assert_eq!(result["grants"], 4);
    assert_eq!(result["reports"], 4);
    assert_eq!(result["partial"], 0);
    assert_eq!(result["switched"], 3);
    assert_eq!(result["completed"], 4);
    assert_eq!(result["direct_bytes_per_sec"], 43);
    assert_eq!(result["relay_bytes_per_sec"], 400);
    assert_eq!(
        result["direct_stats"],
        json!({"samples":4, "p10":25, "p50":38, "p90":71})
    );
    assert_eq!(
        result["relay_stats"],
        json!({"samples":3, "p10":260, "p50":500, "p90":500})
    );

    let previews = get(&staff, &format!("{METRICS}?kind=preview")).await?;
    assert_eq!(previews["grants"], 2);
    assert_eq!(previews["reports"], 2);
    assert_eq!(previews["completed"], 2);
    assert_eq!(previews["switched"], 1);
    assert_eq!(previews["direct_bytes_per_sec"], 50);
    assert_eq!(previews["relay_bytes_per_sec"], 500);
    assert_eq!(
        previews["relay_stats"],
        json!({"samples":1, "p10":500, "p50":500, "p90":500})
    );
    assert_eq!(previews["ip_locations"]["127.0.0.1"]["region"], "本机回环");
    let direct = &previews["results"][0];
    assert_eq!(direct["kind"], "preview");
    assert_eq!(direct["initial"], "preview");
    assert_eq!(direct["direct_bytes_per_sec"], 80);
    assert!(direct["relay_bytes_per_sec"].is_null());
    let handoff = &previews["results"][1];
    assert_eq!(handoff["kind"], "preview");
    assert_eq!(handoff["path"], path);
    assert_eq!(handoff["reason"], "interrupted");
    assert_eq!(handoff["direct_bytes_per_sec"], 25);
    assert_eq!(handoff["relay_bytes_per_sec"], 500);

    let downloads = get(&staff, &format!("{METRICS}?kind=download")).await?;
    assert_eq!(downloads["grants"], 2);
    assert_eq!(downloads["switched"], 2);
    assert_eq!(downloads["completed"], 2);
    assert_eq!(downloads["direct_bytes_per_sec"], 38);
    assert_eq!(downloads["relay_bytes_per_sec"], 350);
    let row = &downloads["results"][1];
    assert_eq!(row["kind"], "download");
    assert_eq!(row["initial"], "r2");
    assert_eq!(row["client_ip"], "127.0.0.1");
    assert_eq!(downloads["ip_locations"]["127.0.0.1"]["region"], "本机回环");
    assert_eq!(row["path"], path);
    assert_eq!(row["direct_bytes_per_sec"], 25);
    assert_eq!(row["relay_bytes_per_sec"], 500);
    assert_eq!(row["reason"], "interrupted");
    assert!(row.get("id").is_none() && row.get("resource_key").is_none());

    // Keep both pending browser previews (direct and linked handoff), but
    // ignore server-only ranges, which cannot submit a browser report.
    sqlx::raw_sql(
        "INSERT INTO nwu_download_metrics(id,resource_key,size,initial,client_ip,started_at)
         SELECT gen_random_uuid(),resource_key,size,'relay','2001:db8::1',now()-interval '1 minute'
         FROM (SELECT resource_key,size FROM nwu_download_metrics LIMIT 1) s, generate_series(1,21);
         INSERT INTO nwu_download_metrics(id,resource_key,size,initial,client_ip,server_requests,reason)
         SELECT gen_random_uuid(),resource_key,size,route,'2001:db8::1',requests,why
         FROM (SELECT resource_key,size FROM nwu_download_metrics LIMIT 1) s,
              (VALUES ('preview',0,NULL), ('preview',1,'slow'), ('preview',1,NULL),
                      ('native',1,NULL), ('handoff',1,NULL)) AS v(route,requests,why);
         INSERT INTO nwu_download_metrics(id,resource_key,size,initial,client_ip,started_at)
         VALUES (gen_random_uuid(),sha256('missing'),12,'r2',NULL,now()-interval '2 hours');",
    )
    .execute(&app.db)
    .await?;
    let query = format!(
        "{METRICS}?hours=1&network=2001:db8::/32&path={}",
        encoded(path)
    );
    let pending = get(&staff, &format!("{query}&kind=preview")).await?;
    assert_eq!(pending["grants"], 2);
    assert_eq!(pending["reports"], 0);
    assert_eq!(pending["switched"], 0);
    assert!(pending["direct_bytes_per_sec"].is_null());
    assert!(pending["relay_bytes_per_sec"].is_null());
    let no_samples = json!({"samples":0, "p10":null, "p50":null, "p90":null});
    assert_eq!(pending["direct_stats"], no_samples);
    assert_eq!(pending["relay_stats"], no_samples);
    let pending_rows = pending["results"].as_array().context("preview grants")?;
    assert_eq!(pending_rows.len(), 2);
    assert!(pending_rows.iter().any(|row| row["reason"] == "slow"));
    assert!(pending_rows.iter().all(|row| {
        row["kind"] == "preview" && row["status"].is_null() && row["relay_bytes_per_sec"].is_null()
    }));
    let page = get(&staff, &format!("{query}&kind=download&page=2")).await?;
    assert_eq!(page["grants"], 21);
    assert_eq!(page["reports"], 0);
    assert_eq!(page["page_size"], 20);
    assert_eq!(page["results"].as_array().context("metrics")?.len(), 1);
    assert_eq!(page["results"][0]["kind"], "download");
    assert_eq!(page["results"][0]["initial"], "relay");
    assert_eq!(page["results"][0]["client_ip"], "2001:db8::1");
    assert_eq!(page["ip_locations"], json!({}));
    assert!(page["direct_bytes_per_sec"].is_null());
    assert!(page["results"][0]["relay_bytes_per_sec"].is_null());
    for (filter, expected) in [
        ("network=127.0.0.1", 4),
        ("network=2001:db8::2", 0),
        ("hours=1", 27),
        ("path=/unknown", 0),
        ("hours=240", 28),
        ("kind=preview&path=/unknown", 0),
    ] {
        assert_eq!(
            get(&staff, &format!("{METRICS}?{filter}")).await?["grants"],
            expected
        );
    }
    let last = get(&staff, &format!("{METRICS}?page=2&kind=download")).await?;
    let missing = &last["results"][3];
    assert!(missing["path"].is_null() && missing["client_ip"].is_null());
    assert_eq!(text(&missing["file_key"]).len(), 12);

    // Only the last page has a progress report. It contributes exactly
    // once to both pages, even with a timed wait and zero bytes.
    sqlx::query(
        "UPDATE nwu_download_metrics SET direct_ms=0,direct_bytes=0,relay_ms=15000,relay_bytes=0
         WHERE id=(SELECT id FROM nwu_download_metrics
                   WHERE initial='relay' AND client_ip='2001:db8::1'
                   ORDER BY started_at,id LIMIT 1)",
    )
    .execute(&app.db)
    .await?;
    for n in [1, 2] {
        let metrics = get(&staff, &format!("{query}&kind=download&page={n}")).await?;
        assert_eq!(metrics["grants"], 21);
        assert_eq!(metrics["reports"], 0);
        assert_eq!(metrics["partial"], 1);
        assert_eq!(metrics["direct_stats"], no_samples);
        assert_eq!(
            metrics["relay_stats"],
            json!({"samples":1, "p10":0, "p50":0, "p90":0})
        );
        assert_eq!(metrics["relay_bytes_per_sec"], 0);
        if n == 2 {
            assert_eq!(metrics["results"][0]["status"], "progress");
        }
    }

    // The R2 subprocess uses ten days. Both readers must exclude the old
    // grant even before the periodic cleanup runs.
    sqlx::query(
        "INSERT INTO nwu_download_metrics(id,resource_key,size,initial,started_at)
         SELECT gen_random_uuid(),sha256('boundary'),1,'r2',now()-make_interval(hours=>h)
         FROM unnest(ARRAY[239,241]) AS t(h)",
    )
    .execute(&app.db)
    .await?;
    let full = get(&staff, &format!("{METRICS}?hours=240&kind=download")).await?;
    assert_eq!(full["grants"], 25);
    let cli = metrics::stats(app, &["--hours".into(), "240".into()]).await?;
    assert_eq!(cli["grants"], full["grants"]);
    assert!(
        metrics::stats(app, &["--hours".into(), "241".into()])
            .await
            .is_err()
    );
    assert_eq!(metrics::prune_batch(app).await?, 1);
    let retained: bool = sqlx::query_scalar(
        "SELECT count(*)=1 AND min(started_at)>now()-interval '240 hours'
         FROM pg_temp.nwu_download_metrics WHERE resource_key=sha256('boundary')",
    )
    .fetch_one(&app.db)
    .await?;
    assert!(retained);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn statistics_require_elevation_and_valid_filters() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut actor = admin(&app).await?;
    let staff = router(&app, &actor);
    for invalid in ["ip=bad", "user_id=0", "page=0", "days=8", "user_id=abc"] {
        call(
            &staff,
            request(&format!("{STATS}?{invalid}")).body(Body::empty())?,
            400,
        )
        .await?;
    }
    actor.session = random();
    call(
        &router(&app, &actor),
        request(STATS).body(Body::empty())?,
        403,
    )
    .await?;
    call(
        &router(&app, &Actor::default()),
        request(STATS).body(Body::empty())?,
        404,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn download_statistics_filter_history_group_renames_and_paginate() -> Result<()> {
    let app = crate::testing::with_temp_tables(&["common_resourcedownloadevent"]).await?;
    let client = router(&app, &admin(&app).await?);
    sqlx::raw_sql(
        "INSERT INTO common_resourcedownloadevent
        (dedupe_key,path,authenticated,created_at,ip_address,user_agent,user_id,username)
        VALUES ('legacy','/旧资料',true,now(),NULL,'',NULL,''),
               ('expired','/过期',false,current_date-7,'203.0.113.8','Other',NULL,'');
        INSERT INTO common_resourcedownloadevent
        (dedupe_key,path,authenticated,created_at,ip_address,user_agent,user_id,username)
        SELECT 'event-'||i,'/课程/试卷.pdf',true,current_date-6,'203.0.113.7'::inet,
               'ExampleBrowser/1',42,CASE WHEN i=1 THEN '旧用户名' ELSE '新用户名' END
        FROM generate_series(1,51) i ORDER BY i",
    )
    .execute(&app.db)
    .await?;
    let report = get(&client, &format!("{STATS}?days=7")).await?;
    assert_eq!(report["ip_locations"], json!({}));
    let empty = get(&client, &format!("{STATS}?ip=10.0.0.2")).await?;
    assert_eq!(empty["total"], 0);
    assert_eq!(empty["ip_locations"]["10.0.0.2"]["region"], "内网");
    assert_eq!(report["total"], 52);
    for field in [
        "unknown_ip",
        "unknown_user",
        "unknown_ua",
        "unique_ips",
        "unique_users",
        "unique_uas",
    ] {
        assert_eq!(report[field], 1, "{field}");
    }
    assert_eq!(
        report["users"],
        json!([{"user_id":42,"username":"新用户名","count":51}])
    );
    assert_eq!(
        report["ips"],
        json!([{"ip_address":"203.0.113.7","count":51}])
    );
    assert_eq!(report["daily"][0]["count"], 51);
    assert_eq!(report["daily"][6]["count"], 1);
    assert_eq!(get(&client, &format!("{STATS}?days=30")).await?["guest"], 1);
    // Each decoy differs in just one dimension. Omitting any predicate
    // changes the total even if the remaining filters still work.
    sqlx::query(
        "INSERT INTO common_resourcedownloadevent
        (dedupe_key,path,authenticated,created_at,ip_address,user_agent,user_id,username)
        SELECT 'other-'||i,CASE WHEN i=1 THEN '/讲义' ELSE '/试卷' END,true,now(),
               CASE WHEN i=2 THEN '203.0.113.8' ELSE '203.0.113.7' END::inet,
               CASE WHEN i=3 THEN 'Other' ELSE 'ExampleBrowser/1' END,
               CASE WHEN i=4 THEN 43 ELSE 42 END,'other' FROM generate_series(1,4) i",
    )
    .execute(&app.db)
    .await?;
    let filter = format!(
        "{STATS}?days=7&ip=203.0.113.7&user_id=42&ua=examplebrowser&search={}",
        encoded("试卷")
    );
    let page = get(&client, &filter).await?;
    assert_eq!(page["total"], 51);
    assert_eq!(
        page["events"]["results"]
            .as_array()
            .context("results")?
            .len(),
        50
    );
    assert_eq!(page["events"]["page_size"], 50);
    let second = get(&client, &format!("{filter}&page=2")).await?;
    assert_eq!(second["events"]["page"], 2);
    assert_eq!(second["events"]["count"], 51);
    assert_eq!(
        second["events"]["results"]
            .as_array()
            .context("results")?
            .len(),
        1
    );
    assert_eq!(second["events"]["results"][0]["username"], "旧用户名");
    assert_eq!(
        second["daily"]
            .as_array()
            .context("daily")?
            .iter()
            .map(|d| d["count"].as_i64().unwrap_or_default())
            .sum::<i64>(),
        51
    );
    assert_eq!(
        get(&client, &format!("{filter}&page=3")).await?["events"]["results"],
        json!([])
    );
    Ok(())
}
