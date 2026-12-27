use super::*;
use anyhow::Result;

const ACTION: &str = "/api/management/resources/action/";
const ACCESS: &str = "/api/management/resources/access/";
const BLACKLIST: &str = "/api/management/uploads/blacklist/";

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn directory_pages_and_document_share_visible_sorted_entries() -> Result<()> {
    let app = crate::testing::app().await?;
    let guest = router(&app, &Actor::default());
    let staff = router(&app, &admin(&app).await?);
    let base = tempfile::Builder::new()
        .prefix("pages-")
        .tempdir_in(storage_root())?;
    let root = format!(
        "/{}",
        base.path().file_name().context("folder")?.to_string_lossy()
    );
    let url = format!("/api/resources/browse/?path={}", encoded(&root));
    for dir in ["第10章", "第2章", "私有", ".internal"] {
        std::fs::create_dir(base.path().join(dir))?;
    }
    std::fs::write(base.path().join("README.md"), "说明")?;
    post(
        &staff,
        ACCESS,
        json!({"path":join(&root, "私有"),"mode":"admin"}),
        200,
    )
    .await?;
    let small = get(&guest, &format!("{url}&paged=1&direction=desc")).await?;
    assert!(small.get("total_count").is_none());
    assert_eq!(small["entries"][0]["name"], "第2章");

    for i in 1..=999 {
        std::fs::write(base.path().join(format!("doc{i}.txt")), vec![0; i])?;
    }
    let all = get(&guest, &url).await?;
    let first = get(&guest, &format!("{url}&paged=1")).await?;
    assert_eq!(all["entries"].as_array().context("full")?.len(), 1001);
    assert_eq!(first["total_count"], 1001);
    assert_eq!(first["directory_count"], 2);
    assert_eq!(first["entries"].as_array().context("page")?.len(), 100);
    assert_eq!(first["entries"][99]["name"], "doc98.txt");
    let full_bytes = serde_json::to_vec(&all)?.len();
    let page_bytes = serde_json::to_vec(&first)?.len();
    println!("directory JSON bytes: {full_bytes} full, {page_bytes} paged");
    assert!(page_bytes * 8 < full_bytes);
    let reverse = get(&guest, &format!("{url}&paged=1&direction=desc")).await?;
    assert_eq!(reverse["entries"][0]["name"], "第10章");
    assert_eq!(reverse["entries"][2]["name"], "doc999.txt");
    let query = "sort=size&page=999";
    let last = get(&guest, &format!("{url}&paged=1&{query}")).await?;
    assert_eq!(last["page"], 11);
    assert_eq!(last["entries"].as_array().context("last")?.len(), 1);
    assert_eq!(last["entries"][0]["name"], "doc1.txt");

    let req = request(&format!("{}?{query}", disk_url(&root))).body(Body::empty())?;
    let response = guest.oneshot(req).await?;
    assert_eq!(response.status(), 200);
    let html = String::from_utf8(to_bytes(response.into_body(), 1 << 20).await?.to_vec())?;
    assert!(html.contains("rel=\"prev\"") && !html.contains("rel=\"next\""));
    assert!(html.contains("doc1.txt") && !html.contains("doc2.txt"));
    let (_, script) = html
        .split_once(r#"id="resource-bootstrap" type="application/json">"#)
        .context("bootstrap")?;
    let (bootstrap, _) = script.split_once("</script>").context("script")?;
    assert_eq!(serde_json::from_str::<Value>(bootstrap)?, last);
    Ok(())
}

async fn listing(r: &Router, path: &str, admin: bool) -> Result<Vec<String>> {
    let url = if admin {
        "/api/management/uploads/directories/"
    } else {
        "/api/upload/directories/"
    };
    let data = get(r, &format!("{url}?path={}", encoded(path))).await?;
    assert_eq!(data["path"], path);
    assert!(data["updated_at"].is_null());
    Ok(data["directories"]
        .as_array()
        .context("directory list")?
        .iter()
        .map(|item| text(&item["name"]).to_string())
        .collect())
}

async fn rename(app: &App, staff: &Router, path: &str, to: &str, code: u16) -> Result<()> {
    let version = stat(&app.db, path).await?.version();
    post(
        staff,
        ACTION,
        json!({"action":"rename","path":path,"version":version,"name":to}),
        code,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn live_picker_and_directory_rename_preserve_boundaries() -> Result<()> {
    let app = crate::testing::app().await?;
    let staff = router(&app, &admin(&app).await?);
    let guest = router(&app, &Actor::default());
    let base = tempfile::Builder::new()
        .prefix("rename-")
        .tempdir_in(storage_root())?;
    let root = format!(
        "/{}",
        base.path().file_name().context("folder")?.to_string_lossy()
    );
    let src = join(&root, "课程%_");
    let dst = join(&root, "高等数学");
    let child = join(&src, "子目录");
    for dir in [
        "课程%_/子目录",
        "课程%_2",
        "课程xx",
        "登录",
        "禁止",
        "第10章",
        "第2章",
        ".internal",
        "README.md",
    ] {
        std::fs::create_dir_all(base.path().join(dir))?;
    }
    std::fs::write(base.path().join("课程%_/子目录/模拟.pdf"), "mock")?;
    std::fs::write(base.path().join("固定.txt"), "other")?;
    post(&staff, ACCESS, json!({"path":child,"mode":"admin"}), 200).await?;
    post(
        &staff,
        ACCESS,
        json!({"path":join(&root,"登录"),"mode":"login"}),
        200,
    )
    .await?;
    for path in [&src, &join(&root, "禁止"), &join(&root, "课程%_2")] {
        post(&staff, BLACKLIST, json!({"path":path,"action":"add"}), 200).await?;
    }
    let before = browse::snapshot(&app, true).await?;
    // A nested change outside the application leaves the search index untouched.
    std::fs::create_dir(base.path().join("第1章"))?;
    assert_eq!(
        listing(&guest, &root, false).await?,
        ["第1章", "第2章", "第10章", "课程xx"]
    );
    let all = listing(&staff, &root, true).await?;
    for entry in ["登录", "禁止", "课程%_"] {
        assert!(all.iter().any(|p| p == entry));
    }
    assert!(
        !all.iter()
            .any(|p| matches!(p.as_str(), "README.md" | ".internal" | "固定.txt"))
    );
    for path in [&child, &join(&root, "固定.txt"), &join(&root, "不存在")] {
        let url = format!("/api/upload/directories/?path={}", encoded(path));
        call(&guest, request(&url).body(Body::empty())?, 404).await?;
    }
    call(
        &guest,
        request("/api/management/uploads/directories/").body(Body::empty())?,
        404,
    )
    .await?;
    assert!(Arc::ptr_eq(&before, &browse::snapshot(&app, false).await?));

    for (to, status) in [
        ("课程%_2", 409),
        ("课程%_", 409),
        ("README.md", 400),
        ("../x", 400),
    ] {
        rename(&app, &staff, &src, to, status).await?;
    }
    post(
        &staff,
        ACTION,
        json!({"action":"rename","path":src,"name":"x","version":"stale"}),
        409,
    )
    .await?;
    for action in ["move", "delete"] {
        post(&staff, ACTION, json!({"action":action,"path":src}), 400).await?;
    }
    rename(&app, &staff, "/", "other", 400).await?;
    let previous_rules = Rules::load(&app, &Actor::default()).await?;
    rename(&app, &staff, &src, "高等数学", 200).await?;
    assert!(!base.path().join("课程%_").exists());
    assert_eq!(
        std::fs::read(base.path().join("高等数学/子目录/模拟.pdf"))?,
        b"mock"
    );
    let after = browse::snapshot(&app, false).await?;
    assert_eq!(
        previous_rules.verify(&app.db).await.unwrap_err().status,
        409
    );
    assert_eq!(after.verify(&previous_rules).unwrap_err().status, 409);
    assert_eq!(
        before
            .verify(&Rules::load(&app, &Actor::default()).await?)
            .unwrap_err()
            .status,
        409
    );
    assert!(before.shares_entry(&after, &join(&root, "固定.txt")));
    assert!(before.entries().any(|e| e.path == child));
    assert!(!after.entries().any(|e| e.path == child));
    assert!(
        after
            .entries()
            .any(|e| e.path == join(&dst, "子目录/模拟.pdf"))
    );
    assert!(
        !listing(&guest, &root, false)
            .await?
            .contains(&"高等数学".to_owned())
    );
    assert_eq!(listing(&staff, &dst, true).await?, ["子目录"]);
    let blocked = get(&staff, BLACKLIST).await?;
    assert!(blocked["paths"].as_array().unwrap().contains(&json!(dst)));
    assert!(
        blocked["paths"]
            .as_array()
            .unwrap()
            .contains(&json!(join(&root, "课程%_2")))
    );
    let url = format!(
        "/api/resources/browse/?path={}",
        encoded(&join(&dst, "子目录"))
    );
    call(&guest, request(&url).body(Body::empty())?, 404).await?;
    let hits = get(&guest, "/api/resources/search/?q=moni").await?;
    assert!(
        !hits["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == join(&dst, "子目录/模拟.pdf"))
    );
    let hits = get(&staff, "/api/resources/search/?q=gaodengshuxue").await?;
    assert!(
        hits["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|e| e["path"] == dst)
    );

    // A broken chain must not silently mark a stale snapshot current.
    rename(&app, &staff, &dst, "Math", 200).await?;
    sqlx::query("DELETE FROM nwu_resource_index_change WHERE revision=(SELECT revision FROM resource_index_revision WHERE id)")
        .execute(&app.db).await?;
    let rebuilt = browse::snapshot(&app, false).await?;
    assert!(!after.shares_entry(&rebuilt, &join(&root, "固定.txt")));
    assert!(rebuilt.entries().any(|e| e.path == join(&root, "第1章")));
    assert!(
        rebuilt
            .entries()
            .any(|e| e.path == join(&root, "Math/子目录/模拟.pdf"))
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn interrupted_rename_and_pending_review() -> Result<()> {
    let app = crate::testing::app().await?;
    let staff = router(&app, &admin(&app).await?);
    let base = tempfile::Builder::new()
        .prefix("rollback-")
        .tempdir_in(storage_root())?;
    let root = format!(
        "/{}",
        base.path().file_name().context("folder")?.to_string_lossy()
    );
    let src = join(&root, "old");
    let dst = join(&root, "new");
    std::fs::create_dir(base.path().join("old"))?;
    std::fs::write(base.path().join("old/file.txt"), "unchanged")?;
    let rules = Rules::load(&app, &Actor::default()).await?;
    let mut tx = admin::edit_tx(&app.db).await?;
    sqlx::query("SELECT pg_advisory_xact_lock(854733163)")
        .execute(&mut *tx)
        .await?;
    let mut changes = store::Changes::default();
    changes.rename_directory(&mut tx, &src, &dst).await?;
    assert_eq!(rules.verify(&app.db).await.unwrap_err().status, 409);
    assert!(base.path().join("new/file.txt").exists());
    drop(changes);
    tx.rollback().await?;
    rules.verify(&app.db).await?;
    assert_eq!(
        std::fs::read(base.path().join("old/file.txt"))?,
        b"unchanged"
    );
    let req = request("/api/upload/request/")
        .method(Method::POST)
        .header(
            "content-type",
            "multipart/form-data; boundary=test-boundary",
        )
        .body(Body::from(form(&src, "test.pdf", Uuid::new_v4(), "sample")))?;
    let row = call(&staff, req, 201).await?;
    let link = format!("/api/management/uploads/{}/", row["upload_request"]["id"]);
    rename(&app, &staff, &src, "new", 200).await?;
    let current = get(&staff, &link).await?;
    assert_eq!(current["upload_request"]["target_path"], dst);
    assert_eq!(current["upload_request"]["revision"], 2);
    post(
        &staff,
        &link,
        json!({"action":"approve","target_path":src,"expected_revision":1}),
        409,
    )
    .await?;
    post(
        &staff,
        &link,
        json!({"action":"approve","target_path":dst,"expected_revision":2}),
        200,
    )
    .await?;
    assert!(worker_step(&app).await?);
    assert!(!base.path().join("old").exists());
    assert!(base.path().join("new/test.pdf").exists());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn publication_and_multiple_edits_patch_one_snapshot() -> Result<()> {
    let app = crate::testing::app().await?;
    let staff = router(&app, &admin(&app).await?);
    let root = format!("/{}", random());
    let folder = join(&root, "math");
    std::fs::create_dir_all(storage_root().join(&folder[1..]))?;
    let before = browse::snapshot(&app, true).await?;
    let id = submit_for_review(
        &staff,
        &staff,
        &folder,
        form(&folder, "试卷.pdf", Uuid::new_v4(), "paper"),
    )
    .await?;
    rename(&app, &staff, &folder, "Math", 409).await?;
    assert!(worker_step(&app).await?);
    let published = browse::snapshot(&app, false).await?;
    assert!(before.shares_entry(&published, "/"));
    let path = join(&folder, "试卷.pdf");
    assert!(published.entries().any(|e| e.path == path));
    rename(&app, &staff, &path, "新试卷.pdf", 200).await?;
    rename(&app, &staff, &folder, "Math", 200).await?;
    rename(&app, &staff, &join(&root, "Math"), "数学", 200).await?;
    let moved = join(&root, "数学/新试卷.pdf");
    let latest = browse::snapshot(&app, false).await?;
    assert!(published.shares_entry(&latest, "/"));
    assert!(latest.entries().any(|e| e.path == moved));
    assert!(!latest.entries().any(|e| e.path == path));
    let review = get(&staff, &format!("/api/management/uploads/{id}/")).await?;
    assert_eq!(review["upload_request"]["target_path"], join(&root, "数学"));
    let version = stat(&app.db, &moved).await?.version();
    post(
        &staff,
        ACTION,
        json!({"action":"delete","path":moved,"version":version}),
        200,
    )
    .await?;
    assert!(
        !browse::snapshot(&app, false)
            .await?
            .entries()
            .any(|e| e.path == moved)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn r2_catalog_rename_and_media_isolation() -> Result<()> {
    let mirror = env("FILE_STORAGE_MODE", "local") == "mirror";
    if !remote() && !mirror {
        crate::testing::app().await?.db.close().await;
        for mode in ["r2", "mirror"] {
            let status = std::process::Command::new(std::env::current_exe()?)
                .args([
                    "--include-ignored",
                    "--exact",
                    "files::integration::directories::r2_catalog_rename_and_media_isolation",
                ])
                .env("FILE_STORAGE_MODE", mode)
                .env("R2_ACCOUNT_ID", "")
                .status()?;
            anyhow::ensure!(status.success(), "{mode} directory fixture failed");
        }
        return Ok(());
    }
    crate::testing::require_integration()?;
    let mut app = App::connect().await?;
    app.db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(app.db.connect_options().as_ref().clone())
        .await?;
    sqlx::raw_sql("SET search_path=pg_temp,public;
      CREATE TEMP TABLE common_storagestate (LIKE public.common_storagestate INCLUDING ALL);
      CREATE TEMP TABLE common_storageentry (LIKE public.common_storageentry INCLUDING ALL);
      CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING ALL);
      CREATE TEMP TABLE common_storagechange (LIKE public.common_storagechange INCLUDING ALL);
      ALTER TABLE common_storagepage ADD FOREIGN KEY (entry_id) REFERENCES common_storageentry(token) DEFERRABLE INITIALLY DEFERRED;
      CREATE TEMP TABLE resource_index_revision (LIKE public.resource_index_revision INCLUDING ALL);
      INSERT INTO resource_index_revision DEFAULT VALUES;
      CREATE TEMP TABLE nwu_resource_index_change (LIKE public.nwu_resource_index_change INCLUDING ALL);
      INSERT INTO common_storagestate(id,authority,mounts,epoch,revision) VALUES(1,'r2','{}',gen_random_uuid(),gen_random_uuid());")
        .execute(&app.db).await?;
    let staff = router(&app, &admin(&app).await?);
    let src = format!("/旧%_{}", random());
    let child = join(&src, "课件");
    let dst = format!("/新{}", random());
    let readme = join(&child, "README.md");
    for p in ["/", &src, &child, &readme, "/保留.pdf"] {
        let file = p.ends_with(".md") || p.ends_with(".pdf");
        sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
            VALUES($1,$2,$3,$4,$5,1,$6,'')")
            .bind(digest(store::key(p))).bind(store::key(p)).bind(if p=="/" {digest("")} else {digest(store::key(parent(p)))})
            .bind(!file).bind(if file { 4i64 } else { 0 }).bind(if file {digest("text")} else {String::new()})
            .execute(&app.db).await?;
    }
    sqlx::query(
        "INSERT INTO common_storagepage(entry_id,digest,kind,data) VALUES($1,$2,'readme',$3)",
    )
    .bind(digest(store::key(&readme)))
    .bind(digest("text"))
    .bind(b"text".as_slice())
    .execute(&app.db)
    .await?;
    if mirror {
        sqlx::query("UPDATE common_storagestate SET authority='local'")
            .execute(&app.db)
            .await?;
        std::fs::create_dir_all(storage_root().join(&child[1..]))?;
        std::fs::write(storage_root().join(&readme[1..]), "text")?;
        store::mark(&mut *app.db.acquire().await?, &store::key(&readme)).await?;
        rename(&app, &staff, &src, name(&dst), 200).await?;
        let new_key = store::key(&join(&dst, "课件/README.md"));
        let changed: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM common_storagechange c
             JOIN common_storageentry e USING(token,name) WHERE c.name=$1 AND e.token=$2)",
        )
        .bind(&new_key)
        .bind(digest(&new_key))
        .fetch_one(&app.db)
        .await?;
        assert!(changed);
        assert_eq!(listing(&staff, &dst, false).await?, ["课件"]);
        assert!(!storage_root().join(&src[1..]).exists());
        return Ok(());
    }
    let before = browse::snapshot(&app, true).await?;
    store::mark(&mut *app.db.acquire().await?, "media/uploads/avatar.jpg").await?;
    assert!(Arc::ptr_eq(&before, &browse::snapshot(&app, false).await?));
    assert_eq!(listing(&staff, &src, false).await?, ["课件"]);
    rename(&app, &staff, &src, name(&dst), 200).await?;
    assert_eq!(listing(&staff, &dst, false).await?, ["课件"]);
    let current = join(&dst, "课件");
    assert_eq!(
        browse::folder(&app, &Actor::default(), &current, &Params::new()).await?["readme"],
        "text"
    );
    let after = browse::snapshot(&app, false).await?;
    assert!(before.shares_entry(&after, "/保留.pdf"));
    assert!(after.entries().any(|e| e.path == current));
    assert!(!after.entries().any(|e| e.path == child));
    let mut tx = app.db.begin().await?;
    let file = join(&current, "2026.pdf");
    store::catalog(&mut tx, &store::key(&file), &digest("paper"), 5, 22, false).await?;
    tx.commit().await?;
    let result = browse::snapshot(&app, false).await?;
    assert!(after.shares_entry(&result, "/保留.pdf"));
    assert!(result.entries().any(|e| e.path == file));
    rename(&app, &staff, &file, "资料10.pdf", 200).await?;
    let mut tx = app.db.begin().await?;
    let other = join(&current, "资料2.pdf");
    store::catalog(&mut tx, &store::key(&other), &digest("paper"), 5, 23, false).await?;
    tx.commit().await?;
    for (sort, direction, first) in [
        ("name", "asc", "资料2.pdf"),
        ("name", "desc", "资料10.pdf"),
        ("size", "desc", "资料2.pdf"),
        ("modified", "asc", "资料10.pdf"),
    ] {
        let hits = get(
            &staff,
            &format!("/api/resources/search/?q=ziliao&sort={sort}&direction={direction}"),
        )
        .await?;
        assert_eq!(hits["total_count"], 2);
        assert_eq!(hits["entries"][0]["name"], first);
    }
    let renamed = browse::snapshot(&app, false).await?;
    assert!(result.shares_entry(&renamed, "/保留.pdf"));
    assert!(!renamed.entries().any(|e| e.path == file));
    // Make a metadata change with no journal row, as in a catalog repair.
    sqlx::query("UPDATE common_storageentry SET modified_ns=99 WHERE name=$1")
        .bind(store::key(&other))
        .execute(&app.db)
        .await?;
    let rebuilt = browse::snapshot(&app, true).await?;
    assert!(!renamed.shares_entry(&rebuilt, "/保留.pdf"));
    assert!(rebuilt.entries().any(|e| e.path == other && e.ns == 99));
    Ok(())
}
