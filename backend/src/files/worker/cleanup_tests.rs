use super::*;
use anyhow::{Context, Result};
use sqlx::{query, query_scalar};
use std::fs;

async fn fixture() -> Result<App> {
    crate::testing::with_temp_tables(&[
        "common_resourceuploadrequest",
        "common_resourceuploadfile",
        "pending_cleanup",
        "nwu_schedule",
    ])
    .await
}

async fn pending(app: &App) -> Result<Vec<String>> {
    Ok(query_scalar("SELECT key FROM pending_cleanup ORDER BY key")
        .fetch_all(&app.db)
        .await?)
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn orphan_scan_respects_active_guest_lock_and_reclaims_abandoned_batches() -> Result<()> {
    let app = fixture().await?;
    let root = guest_root();
    fs::create_dir_all(&root)?;
    let old = std::time::SystemTime::now() - Duration::from_secs(2 * 86400);
    let batch = format!("{}-1", random());
    let dir = tempfile::Builder::new()
        .prefix(&batch)
        .rand_bytes(0)
        .tempdir_in(&root)?;
    let path = dir.path().to_owned();
    let receiving = upload::GuestReservation::new(dir)?;
    let key = format!("{batch}/{}", random());
    fs::write(root.join(&key), b"x")?;
    let age = || -> io::Result<()> {
        fs::File::open(path.join(".receiving"))?.set_modified(old)?;
        fs::File::open(&path)?.set_modified(old)
    };
    age()?;
    // The directory and marker both look stale, and nothing is committed.
    // The sweeper opens its own file description just like a separate worker.
    orphans(&app).await?;
    assert_eq!(fs::read(root.join(&key))?, b"x");
    assert!(path.join(".receiving").exists());
    drop(receiving);

    // Crash after commit. Only the obsolete reservation flag can be removed.
    fs::create_dir(&path)?;
    fs::write(root.join(&key), b"x")?;
    fs::write(path.join(".receiving"), [])?;
    age()?;
    query(
        "INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,original_name,
           relative_path,size,content_hash,published_path) VALUES(1,'',$1,'a','a',1,$2,'')",
    )
    .bind(&key)
    .bind(digest("x"))
    .execute(&app.db)
    .await?;
    orphans(&app).await?;
    assert!(!path.join(".receiving").exists());
    assert_eq!(fs::read(root.join(&key))?, b"x");

    // Without a live reference or a receiving process the same files are garbage.
    query("DELETE FROM common_resourceuploadfile")
        .execute(&app.db)
        .await?;
    fs::write(path.join(".receiving"), [])?;
    age()?;
    orphans(&app).await?;
    assert!(!path.exists());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn slow_private_deletes_resume_after_the_last_attempt_and_wrap() -> Result<()> {
    use tokio::{sync::mpsc, time::timeout};
    let app = fixture().await?;
    let cursor = "SELECT slot FROM nwu_schedule WHERE name='upload-delete-cursor'";
    // No keys yet. No cursor or requests are needed.
    sweep_remote(&app).await?;
    assert!(
        query_scalar::<_, i64>(cursor)
            .fetch_optional(&app.db)
            .await?
            .is_none()
    );
    let ranks: Vec<i64> = query_scalar(
        "WITH keys AS (
           INSERT INTO pending_cleanup(key,created_at)
           SELECT 'pending/v1/'||md5(i::text),now()-interval '48 hours'
           FROM generate_series(1,3) i RETURNING key)
         SELECT hashtextextended(key,0) FROM keys ORDER BY 1",
    )
    .fetch_all(&app.db)
    .await?;
    // Each request remains blocked longer than an entire pass. Subsequent
    // invocations can only communicate through the persisted schedule row.
    for &expected in ranks.iter().chain(&ranks[..1]) {
        let (gate, mut requests) = mpsc::unbounded_channel();
        let exercise = async {
            let pass = remote_pass(&app, Duration::from_millis(700), Duration::from_millis(400));
            tokio::pin!(pass);
            let (method, blocked) = tokio::select! {
                result = &mut pass => panic!("no private delete: {result:?}"),
                request = requests.recv() => request.context("missing staging request")?,
            };
            assert_eq!(method, Method::DELETE);
            assert_eq!(pending(&app).await?.len(), 3);
            pass.await?;
            assert_eq!(
                query_scalar::<_, i64>(cursor).fetch_one(&app.db).await?,
                expected
            );
            assert!(requests.try_recv().is_err());
            drop(blocked);
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(3), r2::mock_paused(gate, exercise)).await???;
    }
    let fresh = format!("pending/v1/{}", random());
    query("INSERT INTO pending_cleanup(key) VALUES($1)")
        .bind(&fresh)
        .execute(&app.db)
        .await?;
    r2::mock(sweep_remote(&app)).await??;
    assert_eq!(pending(&app).await?, [fresh]);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn slow_predecessors_leave_the_healthy_key_first_for_the_next_pass() -> Result<()> {
    use tokio::{sync::mpsc, time::timeout};
    let app = fixture().await?;
    let keys: Vec<String> = query_scalar(
        "WITH keys AS (
           INSERT INTO pending_cleanup(key,created_at)
           SELECT 'pending/v1/'||md5(i::text),now()-interval '48 hours'
           FROM generate_series(1,3) i RETURNING key)
         SELECT key FROM keys ORDER BY hashtextextended(key,0),key",
    )
    .fetch_all(&app.db)
    .await?;
    // A and B time out. C must not get a partial attempt and be skipped
    // on the next lap. Release only the first request of that next lap.
    for (lap, millis) in [2000, 1200].into_iter().enumerate() {
        let (gate, mut requests) =
            mpsc::unbounded_channel::<(Method, tokio::sync::oneshot::Sender<()>)>();
        let exercise = async {
            let pass = remote_pass(
                &app,
                Duration::from_millis(millis),
                Duration::from_millis(750),
            );
            tokio::pin!(pass);
            let mut held = Vec::new();
            for index in 0..2 {
                let (method, resume) = tokio::select! {
                    result = &mut pass => panic!("missing private delete: {result:?}"),
                    request = requests.recv() => request.context("missing staging request")?,
                };
                assert_eq!(method, Method::DELETE);
                if lap == 1 && index == 0 {
                    assert!(resume.send(()).is_ok());
                } else {
                    held.push(resume);
                }
            }
            pass.await?;
            assert!(requests.try_recv().is_err());
            Ok::<_, anyhow::Error>(())
        };
        timeout(Duration::from_secs(4), r2::mock_paused(gate, exercise)).await???;
        let remaining = pending(&app).await?;
        assert_eq!(remaining.len(), 3 - lap);
        assert!(remaining.contains(&keys[0]) && remaining.contains(&keys[1]));
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn remote_cleanup_bounds_pool_wait_and_passes_a_fully_referenced_page() -> Result<()> {
    let app = fixture().await?;
    let held = app.db.acquire().await?;
    let short = remote_pass(&app, Duration::from_millis(100), Duration::from_millis(20));
    assert!(
        tokio::time::timeout(Duration::from_secs(2), short)
            .await?
            .is_err()
    );
    drop(held);
    let keys: Vec<String> = query_scalar(
        "WITH keys AS (
           INSERT INTO pending_cleanup(key,created_at)
           SELECT 'pending/v1/'||md5(i::text),now()-interval '48 hours'
           FROM generate_series(1,101) i RETURNING key)
         SELECT key FROM keys ORDER BY hashtextextended(key,0),key",
    )
    .fetch_all(&app.db)
    .await?;
    query(
        "INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,
             original_name,relative_path,size,content_hash,published_path)
         SELECT 1,CASE WHEN n%2=0 THEN key ELSE '' END,CASE WHEN n%2=1 THEN key END,
                'a',n::text,1,'','' FROM unnest($1::text[]) WITH ORDINALITY AS k(key,n)",
    )
    .bind(&keys[..100])
    .execute(&app.db)
    .await?;
    r2::mock(async {
        sweep_remote(&app).await?;
        assert_eq!(pending(&app).await?.len(), 101);
        sweep_remote(&app).await?;
        let remaining = pending(&app).await?;
        assert_eq!(remaining.len(), 100);
        assert!(!remaining.contains(&keys[100]));
        Ok::<_, anyhow::Error>(())
    })
    .await??;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn guest_cleanup_keeps_sources_until_commit_and_retries_partial_failure() -> Result<()> {
    let app = fixture().await?;
    let batch = format!("{}-2", random());
    let first = format!("{batch}/{}", random());
    let second = format!("{batch}/{}", random());
    let a = guest_root().join(&first);
    let b = guest_root().join(&second);
    fs::create_dir_all(guest_root().join(&batch))?;
    fs::write(&a, b"x")?;
    fs::write(&b, b"x")?;
    sqlx::raw_sql(
        "INSERT INTO common_resourceuploadrequest(id,target_path,status,total_size,
         created_at,updated_at,rejection_reason,publish_error,creates_new_folder,revision)
         VALUES(1,'/example','rejected',2,now(),now(),'reason','',false,1);
         ALTER TABLE common_resourceuploadrequest ADD CONSTRAINT fail_detach
         CHECK(files_deleted_at IS NULL)",
    )
    .execute(&app.db)
    .await?;
    query(
        "INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,original_name,
         relative_path,size,content_hash,published_path)
         VALUES(1,'',$1,'a','a',1,$3,''),(1,'',$2,'b','b',1,$3,'')",
    )
    .bind(&first)
    .bind(&second)
    .bind(digest("x"))
    .execute(&app.db)
    .await?;
    // Abort the last SQL write. A backup must still find every referenced file.
    assert!(clean(&app, 1).await.is_err());
    assert!(pending(&app).await?.is_empty());
    let files = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(1)
        .fetch_all(&app.db)
        .await?;
    assert_eq!(files.len(), 2);
    for file in files {
        file.local_source()?
            .context("guest source")?
            .copy_checked(&mut io::sink())?;
    }

    query("ALTER TABLE common_resourceuploadrequest DROP CONSTRAINT fail_detach")
        .execute(&app.db)
        .await?;
    // The second unlink fails after the first has succeeded.
    fs::remove_file(&b)?;
    fs::create_dir(&b)?;
    assert!(clean(&app, 1).await.is_err());
    assert!(!a.exists());
    assert_eq!(pending(&app).await?, [second]);
    let detached: i64 = query_scalar(
        "SELECT count(*) FROM common_resourceuploadfile f JOIN common_resourceuploadrequest r
         ON r.id=f.upload_request_id WHERE r.files_deleted_at IS NOT NULL
         AND f.staging_key IS NULL AND f.file=''",
    )
    .fetch_one(&app.db)
    .await?;
    assert_eq!(detached, 2);
    fs::remove_dir(&b)?;
    fs::write(&b, b"x")?;
    sweep_pending(&app).await?;
    assert!(pending(&app).await?.is_empty());
    assert!(!guest_root().join(batch).exists());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn approved_local_cleanup_preserves_links_on_rollback_and_follows_rename() -> Result<()> {
    let app = fixture().await?;
    let key = format!("resource_uploads/{}", random());
    let source = media_root().join(&key);
    fs::create_dir_all(media_root().join("resource_uploads"))?;
    fs::write(&source, b"approved")?;
    let scratch = tempfile::Builder::new()
        .prefix("cleanup-")
        .tempdir_in(storage_root())?;
    let base = scratch.path();
    let folder = base.file_name().context("folder")?.to_string_lossy();
    let path = format!("/{folder}/old/file.txt");
    fs::create_dir(base.join("old"))?;
    fs::write(base.join("old/file.txt"), b"approved")?;
    sqlx::raw_sql(
        "INSERT INTO common_resourceuploadrequest(id,uploaded_by_id,target_path,status,total_size,
         created_at,updated_at,rejection_reason,publish_error,creates_new_folder,revision)
         VALUES(1,1,'/example','approved',8,now(),now(),'','',false,1);
         ALTER TABLE common_resourceuploadrequest ADD CONSTRAINT fail_detach
         CHECK(files_deleted_at IS NULL)",
    )
    .execute(&app.db)
    .await?;
    query(
        "INSERT INTO common_resourceuploadfile(upload_request_id,file,original_name,
         relative_path,size,content_hash,published_path)
         VALUES(1,$1,'file.txt','file.txt',8,$2,$3)",
    )
    .bind(&key)
    .bind(digest("approved"))
    .bind(&path)
    .execute(&app.db)
    .await?;
    let item = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(1)
        .fetch_one(&app.db)
        .await?;
    let marker = receipt(1, 1, &item, &path);
    let link = base.join("old").join(name(&marker));
    fs::hard_link(base.join("old/file.txt"), &link)?;
    assert!(clean(&app, 1).await.is_err());
    assert_eq!(fs::read(&source)?, b"approved");
    assert_eq!(fs::read(&link)?, b"approved");
    assert!(pending(&app).await?.is_empty());
    let counts = crate::ops::cleanup_counts(&mut *app.db.acquire().await?).await?;
    assert_eq!(counts["requests_due"], 1);
    assert_eq!(counts["receipts_due"], 0);

    // A legacy worker stopped after approval and before detach. Recover
    // just the proven link, with no journal yet and without detaching bytes.
    let unknown = base
        .join("old")
        .join(format!(".nwu-publish-{}", digest("other")));
    fs::hard_link(base.join("old/file.txt"), &unknown)?;
    recover_publication_receipts(&app).await?;
    recover_publication_receipts(&app).await?;
    assert!(!link.exists());
    assert!(unknown.exists());
    assert_eq!(fs::read(&source)?, b"approved");
    assert!(pending(&app).await?.is_empty());
    let counts = crate::ops::cleanup_counts(&mut *app.db.acquire().await?).await?;
    assert_eq!(counts["requests_due"], 1);
    fs::remove_file(&unknown)?;

    query("ALTER TABLE common_resourceuploadrequest DROP CONSTRAINT fail_detach")
        .execute(&app.db)
        .await?;
    // A failed marker cleanup must not block the other deletions in this batch.
    fs::create_dir(&link)?;
    assert!(clean(&app, 1).await.is_err());
    assert!(!source.exists());
    assert_eq!(pending(&app).await?.len(), 1);
    let counts = crate::ops::cleanup_counts(&mut *app.db.acquire().await?).await?;
    assert_eq!(counts["requests_due"], 0);
    assert_eq!(counts["receipts_due"], 1);
    fs::remove_dir(&link)?;
    // Same path and bytes, different inode. Keep both it and the journal.
    fs::write(&link, b"approved")?;
    assert!(recover_publication_receipts(&app).await.is_err());
    assert_eq!(fs::read(&link)?, b"approved");
    assert_eq!(pending(&app).await?.len(), 1);
    fs::remove_file(&link)?;
    fs::hard_link(base.join("old/file.txt"), &link)?;
    fs::rename(base.join("old"), base.join("new"))?;
    query("UPDATE common_resourceuploadfile SET published_path=$1")
        .bind(format!("/{folder}/new/file.txt"))
        .execute(&app.db)
        .await?;
    recover_publication_receipts(&app).await?;
    assert!(pending(&app).await?.is_empty());
    assert!(!base.join("new").join(name(&marker)).exists());
    assert_eq!(fs::read(base.join("new/file.txt"))?, b"approved");
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn sweep_advances_past_stuck_page_and_reports_only_expired_keys() -> Result<()> {
    let app = fixture().await?;
    let last = format!("resource_uploads/z-{}", random());
    fs::create_dir_all(media_root().join("resource_uploads"))?;
    fs::write(media_root().join(&last), b"unused")?;
    sqlx::raw_sql(
        "INSERT INTO common_resourceuploadfile(upload_request_id,file,original_name,
         relative_path,size,content_hash,published_path)
         SELECT 1,'resource_uploads/a-'||i,'a','a'||i,1,'','' FROM generate_series(1,100) i;
         INSERT INTO pending_cleanup(key,created_at)
         SELECT file,now()-interval '48 hours' FROM common_resourceuploadfile;
         INSERT INTO pending_cleanup(key) VALUES('resource_uploads/fresh')",
    )
    .execute(&app.db)
    .await?;
    query("INSERT INTO pending_cleanup(key,created_at) VALUES($1,now()-interval '25 hours')")
        .bind(&last)
        .execute(&app.db)
        .await?;
    sweep_pending(&app).await?;
    assert!(!media_root().join(last).exists());
    assert_eq!(pending(&app).await?.len(), 101);
    let counts = crate::ops::cleanup_counts(&mut *app.db.acquire().await?).await?;
    assert_eq!(counts["due"], 100);
    assert_eq!(counts["referenced"], 100);
    assert!(counts["oldest_due"].is_string());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn legacy_queue_probe_allows_missing_cleanup_journal_before_migration() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    query("SET LOCAL search_path=pg_catalog")
        .execute(&mut *tx)
        .await?;
    assert!(crate::ops::cleanup_counts(&mut tx).await?.is_null());
    tx.rollback().await?;
    Ok(())
}
