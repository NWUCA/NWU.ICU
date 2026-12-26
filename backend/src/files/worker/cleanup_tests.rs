use super::*;
use anyhow::{Context, Result};
use sqlx::{query, query_scalar};
use std::fs;

async fn fixture() -> Result<App> {
    crate::testing::with_temp_tables(&[
        "common_resourceuploadrequest",
        "common_resourceuploadfile",
        "pending_cleanup",
    ])
    .await
}

async fn pending(app: &App) -> Result<Vec<String>> {
    Ok(query_scalar("SELECT key FROM pending_cleanup ORDER BY key")
        .fetch_all(&app.db)
        .await?)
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

    query("ALTER TABLE common_resourceuploadrequest DROP CONSTRAINT fail_detach")
        .execute(&app.db)
        .await?;
    // A failed marker cleanup must not block the other deletions in this batch.
    fs::remove_file(&link)?;
    fs::create_dir(&link)?;
    assert!(clean(&app, 1).await.is_err());
    assert!(!source.exists());
    assert_eq!(pending(&app).await?.len(), 1);
    fs::remove_dir(&link)?;
    fs::hard_link(base.join("old/file.txt"), &link)?;
    fs::rename(base.join("old"), base.join("new"))?;
    query("UPDATE common_resourceuploadfile SET published_path=$1")
        .bind(format!("/{folder}/new/file.txt"))
        .execute(&app.db)
        .await?;
    sweep_pending(&app).await?;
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
