//! Bounded multipart reception, guest reservations and replay fingerprints.
use super::*;

use tempfile::{TempDir, TempPath};

pub struct Received {
    pub name: String,
    pub path: TempPath,
    pub mime: String,
    pub hash: String,
    pub size: i64,
    pub(super) relative: String,
    pub(super) stage: String,
    pub(super) local: String,
}
#[derive(Default)]
pub struct Batch {
    _permit: Option<tokio::sync::SemaphorePermit<'static>>,
    pub(super) fields: HashMap<String, Vec<String>>,
    pub files: Vec<Received>,
    pub(super) guest: Option<GuestReservation>,
    pub(super) total: i64,
}
impl Batch {
    pub fn val(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .and_then(|v| v.first())
            .map_or("", String::as_str)
    }
    pub(super) fn keep(&mut self) -> io::Result<Option<(PathBuf, std::fs::File)>> {
        let Some(GuestReservation { marker, dir }) = self.guest.take() else {
            return Ok(None);
        };
        // An interrupted COMMIT can close our handle before PostgreSQL has
        // settled the transaction. Start a fresh grace period for that case.
        marker.set_modified(std::time::SystemTime::now())?;
        for f in self.files.drain(..) {
            f.path.keep().map_err(|e| e.error)?;
        }
        Ok(Some((dir.keep().join(".receiving"), marker)))
    }
    fn metadata(&self, target: &str, new: bool) -> String {
        let files = self
            .files
            .iter()
            .map(|f| format!("[{}, {}, {}]", quoted(&f.relative), quoted(&f.name), f.size))
            .collect::<Vec<_>>()
            .join(", ");
        format!("[{}, {new}, [{files}]]", quoted(target))
    }
    pub(super) fn fingerprint(&self, target: &str, new: bool) -> String {
        // Each file digest is fixed width and already computed on receipt.
        // Versioned encoding fits the existing varchar(64) without truncation.
        use base64::Engine;
        let mut hash = Sha256::new();
        hash.update(self.metadata(target, new));
        for f in &self.files {
            hash.update(f.hash.as_bytes());
        }
        format!(
            "v2:{}",
            base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(hash.finalize())
        )
    }
    pub(super) async fn matches(
        &self,
        target: &str,
        new: bool,
        hash: &str,
        old: &str,
    ) -> Result<bool> {
        if !r2::valid_hex(old, 64) {
            return Ok(hash == old);
        }
        // Only a replay of an existing pre-migration request needs its
        // original SHA256(metadata || raw bytes) computed from the spool.
        let mut h = Sha256::new();
        h.update(self.metadata(target, new));
        let paths: Vec<_> = self.files.iter().map(|f| f.path.to_path_buf()).collect();
        let legacy = store::blocking(move || {
            for path in paths {
                io::copy(&mut std::fs::File::open(path)?, &mut h)?;
            }
            Ok(hex::encode(h.finalize()))
        })
        .await?;
        Ok(legacy == old)
    }
}
// Legacy submission hashes use JSON with ASCII escapes and UTF-16 surrogate pairs.
pub(super) fn quoted(s: &str) -> String {
    let mut out = String::from("\"");
    for u in s.encode_utf16() {
        match u {
            34 => out.push_str("\\\""),
            92 => out.push_str("\\\\"),
            8 => out.push_str("\\b"),
            9 => out.push_str("\\t"),
            10 => out.push_str("\\n"),
            12 => out.push_str("\\f"),
            13 => out.push_str("\\r"),
            32..=126 => out.push(u as u8 as char),
            _ => out.push_str(&format!("\\u{u:04x}")),
        }
    }
    out.push('"');
    out
}
pub(in crate::files) struct GuestReservation {
    marker: std::fs::File,
    dir: TempDir,
}

impl GuestReservation {
    pub(in crate::files) fn new(dir: TempDir) -> io::Result<Self> {
        let marker = std::fs::File::create_new(dir.path().join(".receiving"))?;
        marker.try_lock().map_err(io::Error::from)?;
        Ok(Self { marker, dir })
    }
}

pub(super) async fn reserve(
    app: &App,
    a: &Actor,
    h: &HeaderMap,
) -> Result<Option<(GuestReservation, i64)>> {
    let raw = header_value(h, "x-upload-bytes");
    if h.contains_key("x-upload-bytes") != (a.user == 0) {
        return Err(ApiError::new(
            409,
            "quota",
            "upload_session_changed",
            "登录状态已变化，请确认身份后重新提交。",
        ));
    }
    if a.user != 0 {
        return Ok(None);
    }
    let n = raw.parse::<i64>().unwrap_or_default();
    let length = header_value(h, "content-length")
        .parse::<i64>()
        .unwrap_or_default();
    if h.get_all("x-upload-bytes").iter().count() != 1
        || !raw.bytes().all(|c| c.is_ascii_digit())
        || !(1..=SINGLE).contains(&n)
        || length < n
        || length > n + (1 << 20)
    {
        return Err(ApiError::new(
            413,
            "quota",
            "guest_batch_limit",
            "匿名投稿每次最多 100 MiB，请注册或登录后继续。",
        ));
    }
    guest_key(app, a)?;
    auth::proof(app, a, "guest_upload", &a.proof).await?;
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(2084227,397002)")
        .execute(&mut *tx)
        .await?;
    let (_, room) = store::blocking(guest_quota).await.map_err(|_| full())?;
    if n > room {
        return Err(full());
    }
    let dir = tempfile::Builder::new()
        .prefix(&format!("{}-{n}", random()))
        .rand_bytes(0)
        .tempdir_in(guest_root())
        .map_err(|_| full())?;
    let reservation = GuestReservation::new(dir)?;
    tx.commit().await?;
    Ok(Some((reservation, n)))
}
// Re-check during the transfer. Concurrent uploads and PostgreSQL may share
// the same small volume. Keep this independent from per-user/guest quotas.
pub(super) fn spool_budget(free: u64, floor: u64, chunk: u64) -> Result<u64> {
    let available = free.saturating_sub(floor);
    if available < chunk {
        return Err(ApiError::new(
            507,
            "files",
            "upload_storage_full",
            "服务器暂存空间不足，请稍后重试。",
        ));
    }
    Ok(available.min(2 << 20).saturating_sub(chunk))
}

pub async fn receive(
    mut m: Multipart,
    field: &str,
    each: i64,
    count: usize,
    reservation: Option<(GuestReservation, i64)>,
) -> Result<Batch> {
    let (guest, limit) = reservation.map_or((None, each * count as i64), |(d, n)| (Some(d), n));
    let mut b = Batch {
        guest,
        ..Default::default()
    };
    let floor = number("SPOOL_MIN_FREE_BYTES", 0).max(0) as u64;
    let mut fields = 0;
    while let Some(mut part) = intake::read(m.next_field(), "body").await? {
        let key = part.name().ok_or_else(|| invalid("body"))?.to_owned();
        let Some(n) = part.file_name().map(str::to_owned) else {
            fields += 1;
            if fields > 100 || key.len() > 128 {
                return Err(invalid("body"));
            }
            let mut buf = Vec::new();
            while let Some(c) = intake::read(part.chunk(), "body").await? {
                if c.len() + buf.len() > 8192 || c.contains(&0) {
                    return Err(invalid("body"));
                }
                buf.extend_from_slice(&c);
            }
            b.fields
                .entry(key)
                .or_default()
                .push(String::from_utf8(buf).map_err(|_| invalid("body"))?);
            continue;
        };
        if key != field || b.files.len() >= count {
            if b.guest.is_some() {
                return Err(err(
                    "quota",
                    "guest_invalid_files",
                    "每次最多上传 20 个文件。",
                ));
            }
            return Err(too_many());
        }
        if n.is_empty() || n.chars().count() > 512 || n.contains(['\0', '/', '\\']) {
            return Err(invalid(field));
        }
        let mime = part.content_type().unwrap_or_default().to_string();
        let mut stage = String::new();
        let tmp = if let Some(GuestReservation { dir, .. }) = &b.guest {
            let nonce = random();
            let temp = tempfile::Builder::new()
                .prefix(&nonce)
                .rand_bytes(0)
                .tempfile_in(dir.path())?;
            stage = format!(
                "{}/{}",
                dir.path().file_name().ok_or_else(full)?.to_string_lossy(),
                nonce
            );
            temp
        } else {
            tempfile::NamedTempFile::new()?
        };
        let (fd, path) = tmp.into_parts();
        let mut writer = tokio::io::BufWriter::with_capacity(512 << 10, File::from_std(fd));
        let mut hash = Sha256::new();
        let mut size = 0i64;
        let mut budget = 0u64;
        while let Some(c) = intake::read(part.chunk(), field).await? {
            size += c.len() as i64;
            b.total += c.len() as i64;
            if size > each {
                return Err(err(
                    field,
                    "resource_upload_file_too_large",
                    "单个文件超过大小限制",
                ));
            }
            if b.total > limit {
                return Err(ApiError::new(
                    413,
                    "quota",
                    "guest_size_mismatch",
                    "匿名投稿文件超过声明大小。",
                ));
            }
            if floor > 0 {
                let bytes = c.len() as u64;
                budget = match budget.checked_sub(bytes) {
                    Some(rest) => rest,
                    None => spool_budget(fs2::available_space(&path)?, floor, bytes)?,
                };
            }
            hash.update(&c);
            writer.write_all(&c).await?;
        }
        writer.flush().await?;
        if b.guest.is_some() {
            writer.get_ref().sync_all().await?
        }
        b.files.push(Received {
            relative: n.clone(),
            name: n,
            path,
            size,
            mime,
            hash: hex::encode(hash.finalize()),
            stage,
            local: String::new(),
        })
    }
    if b.guest.is_some() && b.total != limit {
        return Err(mismatch());
    }
    b._permit = Some(intake::writer().await?);
    Ok(b)
}
