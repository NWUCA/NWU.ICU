//! Validate each address family independently. No IP or request data ever
//! enters an update URL or header.
use super::{Database, LIMIT, Locations};
use crate::{env, number};
use anyhow::{Result, ensure};
use reqwest::{Client, StatusCode, header};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tempfile::NamedTempFile;
use tokio::{
    io::AsyncWriteExt,
    task::spawn_blocking,
    time::{Instant, sleep_until},
};

const SOURCE: &str = "https://raw.githubusercontent.com/lionsoul2014/ip2region/master/data";
const FIRST_RETRY: Duration = Duration::from_secs(900);

fn directory(tmp: &Path) -> Result<PathBuf> {
    #[cfg(unix)]
    use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
    ensure!(
        tmp.is_absolute() && tmp.is_dir() && !tmp.is_symlink(),
        "invalid TMPDIR"
    );
    #[cfg(unix)]
    ensure!(
        tmp.canonicalize()? == tmp && tmp.metadata()?.permissions().mode() & 0o022 == 0,
        "expected private TMPDIR"
    );
    let path = tmp.join("nwuicu-ip2region");
    if !path.try_exists()? {
        let mut builder = fs::DirBuilder::new();
        #[cfg(unix)]
        builder.mode(0o700);
        builder.create(&path)?;
    }
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "invalid cache directory");
    #[cfg(unix)]
    ensure!(
        meta.permissions().mode() & 0o077 == 0,
        "unsafe cache directory"
    );
    Ok(path)
}

fn reserve() -> u64 {
    // Leave the entire guest quota intact even while a batch is in flight.
    let floor = [
        "GUEST_UPLOAD_MIN_FREE_BYTES",
        "SPOOL_MIN_FREE_BYTES",
        "MEDIA_MIN_FREE_BYTES",
    ]
    .map(|key| number(key, 1 << 30))
    .into_iter()
    .max()
    .unwrap_or_default();
    floor.max(0) as u64 + number("GUEST_UPLOAD_MAX_BYTES", 3 << 30).max(0) as u64
}

struct Feed {
    path: PathBuf,
    v6: bool,
    etag: Option<header::HeaderValue>,
    next: Instant,
    retry: Duration,
}

impl Feed {
    fn new(dir: &Path, v6: bool) -> Self {
        let name = if v6 {
            "ip2region_v6.xdb"
        } else {
            "ip2region_v4.xdb"
        };
        Self {
            path: dir.join(name),
            v6,
            etag: None,
            next: Instant::now(),
            retry: FIRST_RETRY,
        }
    }

    // Retry transient HTTP failures independently. Invalid downloads and
    // storage shortages wait a full interval to avoid repeated large GETs.
    fn schedule(&mut self, now: Instant, period: Duration, transient: bool) {
        if transient {
            self.next = now + self.retry;
            self.retry = (self.retry * 2).min(period);
        } else {
            self.next = now + period;
            self.retry = FIRST_RETRY;
        }
    }

    // A crash between the two atomic renames must never associate a stale
    // validator with another database. A missing receipt just means a full GET.
    fn cached(&mut self) -> Result<Option<Database>> {
        if !self.path.try_exists()? {
            return Ok(None);
        }
        let meta = self.path.symlink_metadata()?;
        ensure!(meta.is_file() && meta.len() <= LIMIT, "invalid cache file");
        let db = Database::open(&self.path, self.v6)?;
        let receipt = self.path.with_extension("etag");
        if fs::symlink_metadata(&receipt).is_ok_and(|m| m.is_file() && m.len() <= 512)
            && let Ok(text) = fs::read_to_string(receipt)
            && let Some((digest, tag)) = text.split_once('\n')
        {
            let mut hash = Sha256::new();
            io::copy(&mut fs::File::open(&self.path)?, &mut hash)?;
            if digest == hex::encode(hash.finalize()) {
                self.etag = header::HeaderValue::from_str(tag).ok();
            }
        }
        Ok(Some(db))
    }

    async fn update(
        &mut self,
        client: &Client,
        source: &str,
        locations: &Locations,
        floor: u64,
    ) -> Result<()> {
        let dir = self.path.parent().unwrap();
        let name = self.path.file_name().unwrap().to_string_lossy();
        let mut request = client.get(format!("{source}/{name}"));
        if let Some(tag) = &self.etag {
            request = request.header(header::IF_NONE_MATCH, tag);
        }
        let mut response = request.send().await?.error_for_status()?;
        if response.status() == StatusCode::NOT_MODIFIED && self.etag.is_some() {
            return Ok(());
        }
        ensure!(
            response.status() == StatusCode::OK,
            "HTTP {}",
            response.status()
        );
        let tag = response
            .headers()
            .get(header::ETAG)
            .cloned()
            .filter(|t| t.len() <= 400);
        let expected = response.content_length();
        ensure!(
            expected.unwrap_or(0) <= LIMIT,
            "oversized ip2region database"
        );
        let (file, temp) = tempfile::Builder::new()
            .prefix("refresh-")
            .suffix(".part")
            .tempfile_in(dir)?
            .into_parts();
        let mut file =
            tokio::io::BufWriter::with_capacity(256 << 10, tokio::fs::File::from_std(file));
        let mut hash = Sha256::new();
        let mut total = 0u64;
        let mut budget = 0u64;
        while let Some(chunk) = response.chunk().await? {
            let n = chunk.len() as u64;
            ensure!(n <= LIMIT - total, "oversized ip2region database");
            if n > budget {
                file.flush().await?;
                let room = fs2::available_space(dir)?.saturating_sub(floor);
                ensure!(
                    room >= expected.unwrap_or(total + n).saturating_sub(total).max(n),
                    "insufficient disk space"
                );
                budget = room.min(1 << 20).max(n);
            }
            budget -= n;
            file.write_all(&chunk).await?;
            hash.update(&chunk);
            total += n;
        }
        ensure!(
            expected.is_none_or(|size| size == total),
            "incomplete ip2region download"
        );
        file.flush().await?;
        file.get_ref().sync_all().await?;
        drop(file);

        let v6 = self.v6;
        let dest = self.path.clone();
        let db = spawn_blocking(move || -> Result<_> {
            let db = Database::open(&temp, v6)?;
            temp.persist(dest)?;
            Ok(db)
        })
        .await??;
        locations.install(v6, db);
        self.etag = tag;
        if let Some(tag) = &self.etag
            && let Err(error) = self.save_receipt(tag, hash)
        {
            tracing::warn!(%name, %error, "ip2region updated without cached ETag");
        }
        tracing::info!(%name, total, "ip2region updated");
        Ok(())
    }

    fn save_receipt(&self, tag: &header::HeaderValue, hash: Sha256) -> Result<()> {
        let mut receipt = NamedTempFile::new_in(self.path.parent().unwrap())?;
        write!(
            receipt,
            "{}\n{}",
            hex::encode(hash.finalize()),
            tag.to_str()?
        )?;
        receipt.persist(self.path.with_extension("etag"))?;
        Ok(())
    }
}

pub(super) async fn run(locations: Arc<Locations>) -> Result<()> {
    let dir = directory(Path::new(&env("TMPDIR", "")))?;
    let mut feeds = [Feed::new(&dir, false), Feed::new(&dir, true)];
    feeds = spawn_blocking({
        let locations = locations.clone();
        move || {
            for feed in &mut feeds {
                match feed.cached() {
                    Ok(Some(db)) => locations.install(feed.v6, db),
                    Ok(None) => (),
                    Err(error) => tracing::warn!(v6=feed.v6, %error, "invalid ip2region cache"),
                }
            }
            feeds
        }
    })
    .await?;

    let seconds = number("IP2REGION_UPDATE_INTERVAL_SECONDS", 86400);
    if seconds <= 0 || env("R2_ACCOUNT_ID", "") == "local" {
        return Ok(());
    }
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join("update.lock"))?;
    lock.try_lock().map_err(io::Error::from)?;
    // A killed updater cannot run TempPath's destructor. Only clean our own
    // unfinished transfers, while holding the single-writer lock.
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("refresh-") && name.ends_with(".part") && entry.file_type()?.is_file() {
            fs::remove_file(entry.path())?;
        }
    }
    let client = Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(180))
        .build()?;
    let period = Duration::from_secs(seconds.clamp(3600, 31_536_000) as u64);
    while let Some(feed) = feeds.iter_mut().min_by_key(|f| f.next) {
        sleep_until(feed.next).await;
        let result = feed.update(&client, SOURCE, &locations, reserve()).await;
        let transient = result
            .as_ref()
            .is_err_and(|error| error.is::<reqwest::Error>());
        feed.schedule(Instant::now(), period, transient);
        if let Err(error) = result {
            tracing::warn!(v6=feed.v6, %error, "ip2region update failed, keeping previous database");
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests;
