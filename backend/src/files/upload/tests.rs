use super::*;

use super::form::{quoted, spool_budget};
use super::staging::track_stage;

#[test]
fn quota_notice_contains_only_account_id_route_and_byte_counts() {
    let excess = QuotaExceeded {
        user: 42,
        used: 90,
        delta: 11,
        limit: 100,
    };
    assert_eq!(
        excess.notice("PUT /api/upload/request/{id}/"),
        "用户 ID 42 触发上传额度限制\n入口 PUT /api/upload/request/{id}/\n已用 90 字节，尝试新增 11 字节，额度 100 字节"
    );
}
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn failed_member_staging_reclaims_only_unreferenced_objects() -> anyhow::Result<()> {
    let mut app = crate::testing::app().await?;
    app.client = reqwest::Client::builder().no_proxy().build()?;
    r2::mock(async {
        let file = tempfile::NamedTempFile::new()?;
        std::fs::write(file.path(), b"part")?;
        let key = || format!("pending/v1/{}", random());
        let first = key();
        let failed = key();
        let committed = key();
        let live = key();
        for k in [&first, &failed, &live] {
            track_stage(&app.db, k).await?;
        }
        for k in [&first, &committed, &live] {
            r2::put(&app, k, 4, file.path()).await?;
        }
        // A failed second PUT leaves no reusable object. Also simulate a
        // lost commit response and a stale cleanup row on a live object.
        assert!(r2::put(&app, &failed, 5, file.path()).await.is_err());
        let id: i32 = sqlx::query_scalar(
            "WITH r AS (INSERT INTO common_resourceuploadrequest(target_path,status,total_size,
            created_at,updated_at,rejection_reason,publish_error,creates_new_folder,revision)
            VALUES('/sample','pending',4,now(),now(),'','',false,1) RETURNING id)
            INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,original_name,
            relative_path,size,content_hash,published_path)
            SELECT id,'',$1,'x.txt','x.txt',4,$2,'' FROM r RETURNING upload_request_id",
        )
        .bind(&live)
        .bind(digest("part"))
        .fetch_one(&app.db)
        .await?;
        worker::abandon(&app, &[&first, &failed, &committed, &live]).await?;
        assert!(r2::head(&app, &first).await?.is_none());
        assert_eq!(r2::head(&app, &committed).await?, Some(4));
        assert_eq!(r2::head(&app, &live).await?, Some(4));
        let journal: Vec<String> =
            sqlx::query_scalar("SELECT key FROM pending_cleanup WHERE key IN ($1,$2,$3)")
                .bind(&first)
                .bind(&failed)
                .bind(&live)
                .fetch_all(&app.db)
                .await?;
        assert_eq!(journal, [live.as_str()]);
        sqlx::query("DELETE FROM common_resourceuploadfile WHERE upload_request_id=$1")
            .bind(id)
            .execute(&app.db)
            .await?;
        sqlx::query("DELETE FROM common_resourceuploadrequest WHERE id=$1")
            .bind(id)
            .execute(&app.db)
            .await?;
        worker::abandon(&app, &[&live]).await?;
        assert!(r2::head(&app, &live).await?.is_none());
        Ok(())
    })
    .await?
}

#[tokio::test]
async fn old_submission_replay_and_new_digest_manifest() -> anyhow::Result<()> {
    let mut b = Batch::default();
    let path = tempfile::NamedTempFile::new()?.into_temp_path();
    std::fs::write(&path, b"abc")?;
    b.files.push(Received {
        name: "x.pdf".into(),
        relative: "x.pdf".into(),
        path,
        size: 3,
        hash: digest("abc"),
        stage: String::new(),
        local: String::new(),
        mime: String::new(),
    });
    let old = digest(r#"["/\u4e2d", false, [["x.pdf", "x.pdf", 3]]]abc"#);
    let current = b.fingerprint("/中", false);
    assert!(current.len() <= 64);
    assert!(b.matches("/中", false, &current, &old).await?);
    assert!(b.matches("/中", false, &current, &current).await?);
    std::fs::write(&b.files[0].path, b"xyz")?;
    b.files[0].hash = digest("xyz");
    let changed = b.fingerprint("/中", false);
    assert!(!b.matches("/中", false, &changed, &old).await?);
    assert!(!b.matches("/中", false, &changed, &current).await?);
    Ok(())
}
#[test]
fn reject_file_as_parent_in_both_orders() {
    let rules = Rules {
        directory_revision: Uuid::nil(),
        level: Access::Public,
        permissions: HashMap::new(),
    };
    for paths in [
        ["a.pdf", "A.pdf/b.pdf"],
        ["a.pdf/b.pdf", "a.pdf"],
        ["Docs/x.pdf", "docs/y.pdf"],
        ["x/É/a.pdf", "x/e\u{301}/b.pdf"],
        ["x/é.pdf", "x/e\u{301}.pdf"],
    ] {
        assert!(validate(&rules, &[], "/目录", &paths.map(str::to_owned)).is_err());
    }
    assert!(
        validate(
            &rules,
            &[],
            "/目录",
            &["Docs/x.pdf", "Docs/y.pdf"].map(str::to_owned)
        )
        .is_ok()
    );
}
#[test]
fn target_length_after_join() {
    let mut b = Batch::default();
    b.fields.insert(
        "target_path".to_owned(),
        vec![format!("/{}", "课".repeat(2046))],
    );
    b.fields
        .insert("new_folder_name".to_owned(), vec!["数".to_owned()]);
    assert!(check_target(&mut b).is_err());
}
#[test]
fn spool_guard_bounds_writes_and_rechecks_free_space() {
    let floor = 1 << 30;
    assert_eq!(
        spool_budget(floor, floor, 1).unwrap_err().status.as_u16(),
        507
    );
    assert!(spool_budget(0, floor, 1).is_err());
    assert_eq!(spool_budget(floor + 3, floor, 3).ok(), Some(0));
    assert_eq!(spool_budget(u64::MAX, floor, 4).ok(), Some((2 << 20) - 4));
}

#[test]
fn path_and_manifest() {
    assert_eq!(quoted("中😁\""), r#""\u4e2d\ud83d\ude01\"""#);
    assert!(valid_upload("/new", "资料/readme.md"));
    assert!(publishable("/new", "资料/readme.md"));
    for path in [
        "CON.txt",
        "COM1 .txt",
        "dir/Nul.txt",
        "aux/资料.pdf",
        "a?.txt",
    ] {
        assert!(!publishable("/new", path), "{path}");
    }
    for p in [
        "..",
        "/bad",
        "a//b",
        "a\\b",
        "readme.md/foo",
        "./some.zip",
        "a/../file",
    ] {
        assert!(!valid_upload("/dir", p))
    }
    assert!(!guest_file("pending/v1/x"));
    assert!(!guest_file("../x"));
    assert!(guest_file(&format!("{}-50/{}", random(), random())));
}
