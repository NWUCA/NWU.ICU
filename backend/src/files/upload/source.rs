//! Reads and cleanup for guest, local, staged R2 and legacy originals.
use super::*;

use tempfile::TempPath;

#[derive(sqlx::FromRow, PartialEq)]
pub struct Source {
    pub id: i32,
    pub file: String,
    pub staging_key: String,
    pub original_name: String,
    pub relative_path: String,
    pub content_hash: String,
    pub size: i64,
    pub published_path: String,
}
pub const SOURCES: &str = "SELECT id,file,coalesce(staging_key,'') AS staging_key,original_name,relative_path,content_hash,size,published_path FROM common_resourceuploadfile WHERE upload_request_id=$1 ORDER BY id FOR UPDATE";
impl Source {
    pub fn key(&self) -> &str {
        if self.staging_key.is_empty() {
            &self.file
        } else {
            &self.staging_key
        }
    }
    pub(in crate::files) fn local_source(&self) -> Result<Option<store::LocalSource>> {
        let stage = &self.staging_key;
        if self.size < 0 || !stage.is_empty() && !r2::valid_hex(&self.content_hash, 64) {
            return Err(unavailable());
        }
        let base = if guest_file(stage) {
            guest_root()
        } else if stage.is_empty() && self.file.starts_with("resource_uploads/") && !remote() {
            media_root()
        } else {
            return Ok(None);
        };
        Ok(Some(store::LocalSource {
            base,
            path: format!("/{}", self.key()),
            size: self.size,
            expected: self.content_hash.clone(),
        }))
    }
    pub(in crate::files) async fn legacy_digest<'c>(
        &self,
        c: impl sqlx::PgExecutor<'c>,
    ) -> Result<String> {
        let k = format!("media/{}", self.file);
        Ok(sqlx::query_scalar("SELECT digest FROM common_storageentry WHERE token=$1 AND name=$2 AND size=$3 AND NOT directory AND NOT local_only")
            .bind(digest(&k)).bind(k).bind(self.size).fetch_one(c).await?)
    }
    pub async fn verified<'c>(
        &self,
        app: &App,
        c: impl sqlx::PgExecutor<'c>,
    ) -> Result<(TempPath, String)> {
        if let Some(local) = self.local_source()? {
            return store::blocking(move || {
                let (mut fd, path) = tempfile::NamedTempFile::new()?.into_parts();
                let sum = local.copy_checked(&mut fd)?;
                Ok((path, sum))
            })
            .await
            .map_err(|e| {
                if e.kind() == io::ErrorKind::NotFound {
                    missing()
                } else {
                    unavailable()
                }
            });
        }
        let mut expected = self.content_hash.clone();
        let key = if r2::pending(&self.staging_key) {
            self.staging_key.clone()
        } else if self.staging_key.is_empty() && self.file.starts_with("resource_uploads/") {
            let hash = self.legacy_digest(c).await?;
            if !expected.is_empty() && expected != hash {
                return Err(unavailable());
            }
            expected = hash;
            format!("blobs/v1/{expected}")
        } else {
            return Err(missing());
        };
        let (fd, path) = tempfile::NamedTempFile::new()?.into_parts();
        let mut resp = r2::get(app, &key, self.size, 0, self.size, false).await?;
        let mut writer = tokio::io::BufWriter::with_capacity(512 << 10, File::from_std(fd));
        let mut hash = Sha256::new();
        let mut remaining = self.size;
        while let Some(chunk) = resp.chunk().await.map_err(|_| unavailable())? {
            remaining -= chunk.len() as i64;
            if remaining < 0 {
                return Err(unavailable());
            }
            hash.update(&chunk);
            writer.write_all(&chunk).await?;
        }
        writer.flush().await?;
        let sum = hex::encode(hash.finalize());
        if remaining != 0 || sum != expected {
            return Err(unavailable());
        }
        Ok((path, sum))
    }
}
pub async fn download(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    path: UploadId,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let Path(id) = path.map_err(|_| missing())?;
    let item=sqlx::query_as::<_,Source>("SELECT id,file,coalesce(staging_key,'') AS staging_key,original_name,relative_path,content_hash,size,published_path FROM common_resourceuploadfile WHERE id=$1")
        .bind(id).fetch_one(&app.db).await?;
    let (temp, _) = item.verified(&app, &app.db).await?;
    let fd = File::open(&temp).await?;
    delivery::media_response(
        Body::from_stream(ReaderStream::with_capacity(fd, 64 << 10)),
        &item.original_name,
        item.size,
    )
}
pub async fn erase(c: &mut PgConnection, key: &str) -> Result<()> {
    if key.is_empty() {
        return Ok(());
    }
    let base = if guest_file(key) {
        guest_root()
    } else if key.starts_with("resource_uploads/") {
        let k = format!("media/{key}");
        if remote() {
            sqlx::query("DELETE FROM common_storageentry WHERE token=$1 AND name=$2")
                .bind(digest(&k))
                .bind(&k)
                .execute(&mut *c)
                .await?;
            store::mark(c, &k).await?;
            return Ok(());
        }
        store::mark(c, &k).await?;
        media_root()
    } else {
        return Err(invalid("staging_key"));
    };
    if let Err(e) = store::unlink(&base, &format!("/{key}"))
        && e.kind() != io::ErrorKind::NotFound
    {
        return Err(e.into());
    }
    if guest_file(key) {
        let _ = std::fs::remove_dir(base.join(parent(key)));
    }
    Ok(())
}
