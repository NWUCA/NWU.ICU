//! Track each original before writing it. No remote I/O inside the save transaction.
use super::*;

pub(super) async fn track_stage(db: &PgPool, key: &str) -> Result<()> {
    sqlx::query("INSERT INTO pending_cleanup(key) VALUES($1)")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}
pub(super) async fn stage(app: &App, b: &mut Batch) -> Result<()> {
    if b.guest.is_some() {
        return Ok(());
    }
    for f in &mut b.files {
        if env("FILE_STORAGE_MODE", "local") != "local" {
            let key = format!("pending/v1/{}", random());
            track_stage(&app.db, &key).await?;
            f.stage = key;
            r2::put(app, &f.stage, f.size, &f.path).await.map_err(|_| {
                ApiError::new(
                    503,
                    "files",
                    "upload_storage_unavailable",
                    "投稿暂存服务暂时不可用，请稍后重试。",
                )
            })?;
        } else {
            let key = format!("resource_uploads/{}", random());
            track_stage(&app.db, &key).await?;
            f.local = key;
            let (src, p) = (f.path.to_path_buf(), format!("/{}", f.local));
            store::blocking(move || {
                let dir = media_root();
                std::fs::create_dir_all(dir.join("resource_uploads"))?;
                store::stage_local(&dir, &p, &src)
            })
            .await?;
        }
    }
    Ok(())
}

impl Received {
    fn key(&self) -> &str {
        if self.local.is_empty() {
            &self.stage
        } else {
            &self.local
        }
    }
}

// Transfer journal ownership to the new file rows inside the caller's
// transaction. Expired keys might already be undergoing remote deletion.
pub(super) async fn attach(c: &mut PgConnection, id: i32, b: &Batch, member: bool) -> Result<()> {
    for f in &b.files {
        sqlx::query(
            "INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,
             original_name,relative_path,size,content_hash,published_path)
             VALUES($1,$2,nullif($3,''),$4,$5,$6,$7,'')",
        )
        .bind(id)
        .bind(&f.local)
        .bind(&f.stage)
        .bind(&f.name)
        .bind(&f.relative)
        .bind(f.size)
        .bind(&f.hash)
        .execute(&mut *c)
        .await?;
        if member {
            let claimed = sqlx::query(
                "DELETE FROM pending_cleanup WHERE key=$1
                AND created_at>=clock_timestamp()-interval '24 hours'",
            )
            .bind(f.key())
            .execute(&mut *c)
            .await?;
            if claimed.rows_affected() != 1 {
                return Err(unavailable());
            }
        }
    }
    Ok(())
}

// A lost commit reply is ambiguous. Only abandon journaled keys after
// checking live references. Cron can finish a timed-out attempt.
pub(super) async fn abandon(app: &App, b: &Batch) {
    let keys: Vec<_> = b
        .files
        .iter()
        .map(Received::key)
        .filter(|k| !k.is_empty())
        .collect();
    if !keys.is_empty()
        && !matches!(
            tokio::time::timeout(Duration::from_secs(2), worker::abandon(app, &keys)).await,
            Ok(Ok(()))
        )
    {
        tracing::warn!("staging cleanup deferred to orphan sweep");
    }
}
