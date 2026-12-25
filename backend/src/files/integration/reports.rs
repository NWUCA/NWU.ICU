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
async fn sitemap_uses_live_parent_permissions_even_for_admins() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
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

#[tokio::test]
async fn statistics_require_elevation_and_valid_filters() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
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
async fn download_statistics_filter_history_group_renames_and_paginate() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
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
