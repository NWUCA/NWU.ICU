//! Offline recovery of committed local publication links. Never sweep arbitrary
//! hidden files or call general upload cleanup while preparing a release.
use super::*;

pub(super) fn unlink_linked(path: &str, marker: &str) -> Result<()> {
    if !store::safe(path) || path == "/" {
        return Err(unavailable());
    }
    let link = join(parent(path), marker);
    match store::local_stat(&link) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(e.into()),
        Ok(_) => {}
    }
    // Matching bytes or a familiar filename alone are not proof of ownership.
    if !store::linked_receipt(path, &link)? {
        return Err(unavailable());
    }
    store::unlink(&storage_root(), &link)?;
    Ok(())
}

pub async fn recover_publication_receipts(app: &App) -> Result<()> {
    if remote() {
        return Err(unavailable());
    }
    // Reuse normal journal processing, including its reference checks and
    // transaction per key. A timeout or lost reply can safely be retried.
    let mut cursor = String::new();
    loop {
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT key FROM pending_cleanup WHERE key LIKE 'receipt/%' AND key>$1
             AND created_at<now()-interval '24 hours' ORDER BY key LIMIT 100",
        )
        .bind(&cursor)
        .fetch_all(&app.db)
        .await?;
        let Some(last) = keys.last() else { break };
        cursor.clone_from(last);
        discard_batch(app, keys).await?;
    }
    // Earlier releases committed approval before creating the journal. The
    // original source key, revision and destination still identify the link.
    // Leave those rows and all staged originals for ordinary scheduled cleanup.
    let mut after = 0;
    loop {
        let mut tx = app.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock_shared(854733162)")
            .execute(&mut *tx)
            .await?;
        let requests: Vec<(i32, i32)> = sqlx::query_as(
            "SELECT id,revision FROM common_resourceuploadrequest
             WHERE id>$1 AND status=$2 AND files_deleted_at IS NULL
             ORDER BY id LIMIT 100",
        )
        .bind(after)
        .bind(UploadStatus::Approved.as_str())
        .fetch_all(&mut *tx)
        .await?;
        if requests.is_empty() {
            return Ok(());
        }
        for (id, revision) in requests {
            let items =
                sqlx::query_as::<_, Source>(upload::SOURCES.trim_end_matches(" FOR UPDATE"))
                    .bind(id)
                    .fetch_all(&mut *tx)
                    .await?;
            for item in items {
                let path = &item.published_path;
                if !item.key().is_empty() && !path.is_empty() && store::safe(path) {
                    unlink_linked(path, name(&receipt(id, revision, &item, path)))?;
                }
            }
            after = id;
        }
        tx.commit().await?;
    }
}
