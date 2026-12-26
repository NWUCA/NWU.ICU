use super::*;
mod rename;
use cap_std::fs::Dir;
use std::time::{SystemTime, UNIX_EPOCH};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Entry {
    pub path: String,
    pub dir: bool,
    pub size: i64,
    pub ns: i64,
    pub hash: String,
    // Local files have no catalog digest. An inode replacement or in-place
    // write can preserve both the length and mtime seen by the user.
    #[serde(default)]
    pub(super) local_identity: Option<(u64, u64, i64, i64)>,
}

#[derive(Serialize)]
pub(super) struct FileView<'a> {
    name: &'a str,
    path: &'a str,
    r#type: &'static str,
    size: Option<i64>,
    modified_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    revision: Option<String>,
}

impl Entry {
    pub(super) fn view(&self) -> FileView<'_> {
        FileView {
            name: name(&self.path),
            path: &self.path,
            r#type: if self.dir { "directory" } else { "file" },
            size: (!self.dir).then_some(self.size),
            modified_at: DateTime::from_timestamp_nanos(self.ns)
                .to_rfc3339_opts(chrono::SecondsFormat::Micros, false),
            revision: (!self.dir).then(|| self.version()),
        }
    }
    pub fn file(&self) -> Value {
        json!(self.view())
    }
    pub fn version(&self) -> String {
        if let Some((dev, ino, sec, nanos)) = self.local_identity {
            return digest(format!(
                "{}:{}:{}:{dev}:{ino}:{sec}:{nanos}",
                self.path, self.size, self.ns
            ));
        }
        digest(format!(
            "{}:{}:{}:{}",
            self.path, self.hash, self.size, self.ns
        ))
    }
}
pub fn epoch_ns(t: SystemTime) -> i64 {
    t.duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos() as i64
}
pub fn key(path: &str) -> String {
    format!("resources{}", path.trim_end_matches('/'))
}
fn relative(path: &str) -> &str {
    if path == "/" { "." } else { &path[1..] }
}
pub fn root(dir: &FsPath) -> io::Result<Dir> {
    Dir::open_ambient_dir(dir, cap_std::ambient_authority())
}
pub fn safe(path: &str) -> bool {
    path == "/"
        || (path.starts_with('/')
            && !path.contains([':', '\\', '\0'])
            && path[1..].split('/').all(|n| !matches!(n, "" | "." | "..")))
}
pub fn check(dir: &Dir, path: &str) -> io::Result<()> {
    if !safe(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let mut p = path;
    while p != "/" {
        if dir.symlink_metadata(relative(p))?.is_symlink() {
            return Err(io::ErrorKind::NotFound.into());
        }
        p = parent(p);
    }
    Ok(())
}
pub fn open(base: &FsPath, path: &str) -> io::Result<std::fs::File> {
    let d = root(base)?;
    check(&d, path)?;
    if !d.symlink_metadata(relative(path))?.is_file() {
        return Err(io::ErrorKind::NotFound.into());
    }
    Ok(d.open(relative(path))?.into_std())
}
pub fn unlink(base: &FsPath, path: &str) -> io::Result<()> {
    let d = root(base)?;
    check(&d, path)?;
    d.remove_file(relative(path))
}
fn local(path: &str, m: cap_std::fs::Metadata) -> io::Result<Entry> {
    if !m.is_file() && !m.is_dir() {
        return Err(io::ErrorKind::NotFound.into());
    }
    #[cfg(unix)]
    let local_identity = {
        use cap_std::fs::MetadataExt;
        m.is_file()
            .then(|| (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()))
    };
    #[cfg(not(unix))]
    let local_identity = None;
    Ok(Entry {
        path: path.into(),
        local_identity,
        dir: m.is_dir(),
        size: if m.is_file() { m.len() as i64 } else { 0 },
        ns: epoch_ns(m.modified()?.into_std()),
        hash: String::new(),
    })
}
pub fn local_stat(path: &str) -> io::Result<Entry> {
    let dir = root(&storage_root())?;
    check(&dir, path)?;
    local(path, dir.symlink_metadata(relative(path))?)
}
pub fn local_list(path: &str) -> io::Result<Vec<Entry>> {
    local_children(path, false)
}
fn local_children(path: &str, directories_only: bool) -> io::Result<Vec<Entry>> {
    let dir = root(&storage_root())?;
    check(&dir, path)?;
    let mut out = Vec::new();
    for item in dir.read_dir(relative(path))? {
        let item = item?;
        let Some(n) = item.file_name().into_string().ok() else {
            continue;
        };
        let kind = item.file_type()?;
        if kind.is_dir() || (!directories_only && kind.is_file()) {
            out.push(local(&join(path, &n), item.metadata()?)?)
        }
    }
    Ok(out)
}
pub async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(f)
        .await
        .map_err(io::Error::other)?
}
const CATALOG: &str = "SELECT name,token,directory,size,modified_ns,digest FROM common_storageentry WHERE EXISTS(SELECT 1 FROM common_storagestate WHERE id=1 AND authority='r2') AND ";
fn from_record(row: sqlx::postgres::PgRow) -> Result<Entry> {
    let n: &str = row.try_get("name")?;
    let path = match n.strip_prefix("resources").ok_or_else(unavailable)? {
        "" => "/",
        p => p,
    };
    let e = Entry {
        path: path.into(),
        dir: row.try_get("directory")?,
        size: row.try_get("size")?,
        ns: row.try_get("modified_ns")?,
        hash: row.try_get("digest")?,
        local_identity: None,
    };
    if !safe(path)
        || digest(n) != row.try_get::<&str, _>("token")?
        || e.size < 0
        || (!e.dir && !r2::valid_hex(&e.hash, 64))
    {
        return Err(unavailable());
    }
    Ok(e)
}
pub async fn stat<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    p: &str,
) -> Result<Entry> {
    if !remote() {
        let path = p.to_owned();
        return blocking(move || local_stat(&path)).await.map_err(|_| {
            if p == "/" || !storage_root().is_dir() {
                unavailable()
            } else {
                missing()
            }
        });
    }
    let k = key(p);
    let row = sqlx::query(&format!("{CATALOG} token=$1 AND name=$2"))
        .bind(digest(&k))
        .bind(k)
        .fetch_optional(db)
        .await?;
    from_record(row.ok_or_else(|| if p == "/" { unavailable() } else { missing() })?)
}
pub async fn list<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    p: &str,
) -> Result<Vec<Entry>> {
    children(db, p, false).await
}
pub(super) async fn directories(db: &PgPool, p: &str) -> Result<Vec<Entry>> {
    if !stat(db, p).await?.dir {
        return Err(missing());
    }
    children(db, p, true).await
}
async fn children<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    p: &str,
    directories_only: bool,
) -> Result<Vec<Entry>> {
    if !remote() {
        let path = p.to_owned();
        return blocking(move || local_children(&path, directories_only))
            .await
            .map_err(|_| unavailable());
    }
    let filter = if directories_only {
        " AND directory"
    } else {
        ""
    };
    let rows = sqlx::query(&format!("{CATALOG} parent=$1{filter}"))
        .bind(digest(key(p)))
        .fetch_all(db)
        .await?;
    rows.into_iter()
        .map(|row| {
            let e = from_record(row)?;
            if parent(&e.path) != p || e.path == p {
                return Err(unavailable());
            }
            Ok(e)
        })
        .collect()
}
pub async fn all(db: &mut PgConnection) -> Result<Vec<Entry>> {
    if !remote() {
        return Ok(blocking(|| {
            let mut entries = vec![local_stat("/")?];
            let mut i = 0;
            while i < entries.len() {
                if entries[i].dir {
                    let items = local_list(&entries[i].path)?;
                    entries.extend(
                        items
                            .into_iter()
                            .filter(|e| check_path(&e.path, false).is_ok()),
                    );
                }
                i += 1;
            }
            Ok(entries)
        })
        .await?);
    }
    let mut parents = HashSet::new();
    let mut entries = Vec::new();
    use futures_util::TryStreamExt;
    let sql = format!(
        "{CATALOG}(name='resources' OR name LIKE 'resources/%') ORDER BY name COLLATE \"C\""
    );
    let mut rows = sqlx::query(&sql).fetch(db);
    while let Some(row) = rows.try_next().await? {
        let e = from_record(row)?;
        if check_path(&e.path, false).is_err()
            || (e.path != "/" && !parents.contains(parent(&e.path)))
        {
            continue;
        }
        if e.dir {
            parents.insert(e.path.clone());
        }
        entries.push(e);
    }
    if !parents.contains("/") {
        return Err(unavailable());
    }
    Ok(entries)
}
// A missing entry is a deletion. Other I/O failures must not silently evict it.
pub(super) async fn changed(db: &mut PgConnection, paths: HashSet<String>) -> Result<Vec<Entry>> {
    if !remote() {
        return Ok(blocking(move || {
            let mut entries = Vec::new();
            for path in paths {
                match local_stat(&path) {
                    Ok(e) => entries.push(e),
                    Err(e) if e.kind() == io::ErrorKind::NotFound && path != "/" => (),
                    Err(e) => return Err(e),
                }
            }
            Ok(entries)
        })
        .await?);
    }
    let tokens: Vec<_> = paths.iter().map(|p| digest(key(p))).collect();
    sqlx::query(&format!("{CATALOG} token=ANY($1::varchar[])"))
        .bind(tokens)
        .fetch_all(db)
        .await?
        .into_iter()
        .map(from_record)
        .collect()
}
pub async fn read_page(db: &PgPool, e: &Entry, kind: &str) -> Result<Vec<u8>> {
    let bytes: Vec<u8> = if remote() {
        sqlx::query_scalar(
            "SELECT data FROM common_storagepage WHERE entry_id=$1 AND digest=$2 AND kind=$3",
        )
        .bind(digest(key(&e.path)))
        .bind(&e.hash)
        .bind(kind)
        .fetch_optional(db)
        .await?
        .ok_or_else(missing)?
    } else {
        let path = e.path.clone();
        blocking(move || {
            let mut out = Vec::new();
            std::io::Read::read_to_end(
                &mut std::io::Read::take(open(&storage_root(), &path)?, (1 << 20) + 1),
                &mut out,
            )?;
            Ok(out)
        })
        .await?
    };
    if kind != "thumbnail"
        && (bytes.len() as i64 != e.size || (!e.hash.is_empty() && digest(&bytes) != e.hash))
    {
        return Err(unavailable());
    }
    Ok(bytes)
}
pub async fn readme(db: &PgPool, entries: &[Entry]) -> (String, &'static str) {
    let Some(e) = entries
        .iter()
        .filter(|e| !e.dir && name(&e.path).eq_ignore_ascii_case("readme.md"))
        .min_by_key(|e| (name(&e.path) != "readme.md", &e.path))
    else {
        return (String::new(), "");
    };
    if e.size > 1 << 20 {
        return (String::new(), "目录说明超过 1 MB，暂时无法显示。");
    }
    let Ok(bytes) = read_page(db, e, "readme").await else {
        return (String::new(), "目录说明暂时无法读取。");
    };
    let b = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes);
    (
        std::str::from_utf8(b)
            .map(str::to_owned)
            .unwrap_or_else(|_| encoding_rs::GB18030.decode(b).0.into_owned()),
        "",
    )
}
pub async fn touch_index(c: &mut PgConnection) -> Result<()> {
    sqlx::query("INSERT INTO resource_index_revision DEFAULT VALUES ON CONFLICT (id) DO UPDATE SET revision=excluded.revision")
        .execute(c).await?;
    Ok(())
}
// Serialize writers on the existing revision row. A transaction (including a
// multi-file publication) makes both the new head and all its links visible.
async fn record_change(c: &mut PgConnection, path: &str, destination: Option<&str>) -> Result<()> {
    sqlx::query(
        "WITH prior AS (SELECT revision FROM resource_index_revision WHERE id FOR UPDATE),
         bumped AS (UPDATE resource_index_revision r SET revision=gen_random_uuid() FROM prior
                    WHERE r.id RETURNING prior.revision AS previous,r.revision),
         added AS (INSERT INTO nwu_resource_index_change(previous,revision,path,destination)
                   SELECT previous,revision,$1,$2 FROM bumped RETURNING seq)
         DELETE FROM nwu_resource_index_change WHERE seq <= (SELECT seq-4096 FROM added)",
    )
    .bind(path)
    .bind(destination)
    .execute(c)
    .await?;
    Ok(())
}
pub async fn mark(c: &mut PgConnection, k: &str) -> Result<()> {
    if let Some(p) = k.strip_prefix("resources").filter(|p| p.starts_with('/')) {
        record_change(c, p, None).await?;
    }
    mark_storage(c, k).await
}
async fn mark_storage(c: &mut PgConnection, k: &str) -> Result<()> {
    if remote() {
        if sqlx::query("UPDATE common_storagestate SET revision=gen_random_uuid() WHERE id=1 AND authority='r2'").execute(c).await?.rows_affected()!=1{return Err(unavailable())}
    } else if env("FILE_STORAGE_MODE", "local") == "mirror" {
        sqlx::query("INSERT INTO common_storagechange(token,name,generation) VALUES($1,$2,gen_random_uuid()) ON CONFLICT(token) DO UPDATE SET generation=gen_random_uuid()")
            .bind(digest(k)).bind(k).execute(c).await?;
    }
    Ok(())
}
pub async fn catalog(
    c: &mut PgConnection,
    k: &str,
    hash: &str,
    size: i64,
    ns: i64,
    local_only: bool,
) -> Result<()> {
    insert_entry(c, k, hash, size, ns, local_only).await?;
    mark(c, k).await
}
async fn insert_entry(
    c: &mut PgConnection,
    k: &str,
    hash: &str,
    size: i64,
    ns: i64,
    local_only: bool,
) -> Result<()> {
    let n=sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source,local_only)
       SELECT $1,$2,$3::varchar,$4,$5,$6,$7,'',$8 WHERE EXISTS (SELECT 1 FROM common_storageentry WHERE token=$3::varchar AND directory) ON CONFLICT DO NOTHING")
        .bind(digest(k)).bind(k).bind(digest(parent(k))).bind(hash.is_empty()).bind(size).bind(ns).bind(hash).bind(local_only).execute(&mut *c).await?.rows_affected();
    if n != 1 {
        return Err(conflict());
    }
    Ok(())
}
fn conflict() -> ApiError {
    ApiError::new(
        409,
        "files",
        "resource_file_operation",
        "目标已存在或已被移动，请刷新后重试。",
    )
}
async fn save_page(
    c: &mut PgConnection,
    path: &str,
    hash: &str,
    source: &FsPath,
    size: i64,
) -> Result<()> {
    write_page(c, path, hash, r2::page(source, path, size).await?).await
}

pub(super) async fn write_page(
    c: &mut PgConnection,
    path: &str,
    hash: &str,
    page: Option<(&'static str, Vec<u8>)>,
) -> Result<()> {
    if let Some((kind, data)) = page {
        sqlx::query("INSERT INTO common_storagepage(entry_id,digest,kind,data)
            SELECT $1,$2,$3,$4 WHERE $3::text<>'thumbnail' OR
            (SELECT coalesce(sum(octet_length(data)),0) FROM common_storagepage WHERE kind='thumbnail')+octet_length($4::bytea)<=$5")
            .bind(digest(key(path))).bind(hash).bind(kind).bind(data)
            .bind(number("RESOURCE_THUMBNAIL_MAX_BYTES",256<<20)).execute(c).await?;
    }
    Ok(())
}
// Renaming an ordinary file to readme.md can create a required local page.
// Keep a valid page with a trashed object, including on undo. Rebuilding a
// missing page is an explicit management operation, never part of browsing.
pub(super) async fn move_page(
    c: &mut PgConnection,
    app: &App,
    e: &Entry,
    dest: &str,
) -> Result<()> {
    let source = digest(key(&e.path));
    let desired = r2::required_page(dest, e.size)
        .or_else(|| (r2::is_thumbnail(dest) && e.size <= 32 << 20).then_some("thumbnail"));
    let moved = sqlx::query("UPDATE common_storagepage SET entry_id=$1 WHERE entry_id=$2 AND digest=$3 AND ($4 OR kind=$5)")
        .bind(digest(key(dest))).bind(&source).bind(&e.hash).bind(parent(dest)==TRASH).bind(desired)
        .execute(&mut *c).await?.rows_affected();
    if moved == 1 {
        return Ok(());
    }
    sqlx::query("DELETE FROM common_storagepage WHERE entry_id=$1")
        .bind(&source)
        .execute(&mut *c)
        .await?;
    if desired.is_none() || desired == Some("thumbnail") && r2::is_thumbnail(&e.path) {
        return Ok(());
    }
    let mut resp = r2::get(
        app,
        &format!("blobs/v1/{}", e.hash),
        e.size,
        0,
        e.size,
        false,
    )
    .await?;
    let (fd, tmp) = tempfile::NamedTempFile::new()?.into_parts();
    let mut file = tokio::io::BufWriter::with_capacity(128 << 10, File::from_std(fd));
    let mut hash = Sha256::new();
    while let Some(part) = resp.chunk().await.map_err(|_| unavailable())? {
        hash.update(&part);
        file.write_all(&part).await?;
    }
    file.flush().await?;
    if hex::encode(hash.finalize()) != e.hash {
        return Err(unavailable());
    }
    save_page(c, dest, &e.hash, &tmp, e.size).await
}

pub fn write_local(base: &FsPath, path: &str, src: &FsPath) -> io::Result<()> {
    write_atomic(base, path, None, |out| {
        io::copy(&mut std::fs::File::open(src)?, out)?;
        Ok(())
    })
}

/// Upload spools are private, sealed and unlinked after the transaction.
/// If TMPDIR and media share a mount, retain the inode instead of copying it.
pub fn stage_local(base: &FsPath, path: &str, src: &FsPath) -> io::Result<()> {
    let d = root(base)?;
    if !safe(path) || parent(path) != "/resource_uploads" {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check(&d, parent(path))?;
    let spool = root(src.parent().ok_or(io::ErrorKind::InvalidInput)?)?;
    let name = src.file_name().ok_or(io::ErrorKind::InvalidInput)?;
    let file = spool.open(name)?;
    file.sync_all()?;
    match spool.hard_link(name, &d, relative(path)) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == io::ErrorKind::CrossesDevices => write_local(base, path, src),
        Err(e) => Err(e),
    }
}

/// The publication's hidden name and destination must still refer to the
/// same inode. Equal content alone cannot identify the submitting job.
pub(super) fn linked_receipt(path: &str, receipt: &str) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let root = storage_root();
        let file = open(&root, path)?;
        let marker = match open(&root, receipt) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let (a, b) = (file.metadata()?, marker.metadata()?);
        Ok(a.dev() == b.dev() && a.ino() == b.ino())
    }
    #[cfg(not(unix))]
    {
        let _ = (path, receipt);
        Ok(false)
    }
}

/// Always write in the destination directory so installation is a single
/// no-clobber link. A publish job keeps the hidden link until SQL commits.
fn write_atomic<T>(
    base: &FsPath,
    path: &str,
    receipt: Option<&str>,
    write: impl FnOnce(&mut std::fs::File) -> io::Result<T>,
) -> io::Result<T> {
    let d = root(base)?;
    if !safe(path) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    let dir = parent(path);
    check(&d, dir)?;
    let tmp = if let Some(marker) = receipt {
        if !safe(marker) || parent(marker) != dir || !name(marker).starts_with(".nwu-publish-") {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        // Interrupted before linking the destination. Never truncate the
        // inode in place, even when the incomplete marker is ours.
        match d.symlink_metadata(relative(path)) {
            Ok(_) => return Err(io::ErrorKind::AlreadyExists.into()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        if let Err(e) = d.remove_file(relative(marker))
            && e.kind() != io::ErrorKind::NotFound
        {
            return Err(e);
        }
        marker.to_owned()
    } else {
        join(dir, &format!(".writing-{}", random()))
    };
    let mut out = d
        .open_with(
            relative(&tmp),
            cap_std::fs::OpenOptions::new().write(true).create_new(true),
        )?
        .into_std();
    let result = (|| {
        let value = write(&mut out)?;
        out.sync_all()?;
        d.hard_link(relative(&tmp), &d, relative(path))?;
        #[cfg(unix)]
        if receipt.is_some()
            && let Err(error) = d.open(relative(dir)).and_then(|f| f.into_std().sync_all())
        {
            let _ = d.remove_file(relative(path));
            return Err(error);
        }
        Ok(value)
    })();
    drop(out);
    if receipt.is_none() || result.is_err() {
        let _ = d.remove_file(relative(&tmp));
    }
    result
}

pub(super) struct LocalSource {
    pub base: PathBuf,
    pub path: String,
    pub size: i64,
    pub expected: String,
}

impl LocalSource {
    /// Preserve the only intact copy if a crash also damaged private staging.
    /// Never replace a changed staged file. The recovery copy stays outside
    /// the public tree until the operator has reconciled the submission.
    pub(super) fn quarantine(&self) -> io::Result<()> {
        let media = media_root();
        std::fs::create_dir_all(media.join("resource_uploads"))?;
        let path = format!("/resource_uploads/recovered-{}", digest(&self.path));
        // A crash can leave a partial marker. Preserve the actual bytes,
        // regardless of whether they match the complete staged file.
        let mut snapshot = Self {
            base: self.base.clone(),
            path: self.path.clone(),
            size: local_stat(&self.path)?.size,
            expected: String::new(),
        };
        snapshot.expected = snapshot.copy_checked(&mut io::sink())?;
        match write_atomic(&media, &path, None, |out| snapshot.copy_checked(out)) {
            Ok(_) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
        let private = Self {
            base: media,
            path,
            size: snapshot.size,
            expected: snapshot.expected,
        };
        private.copy_checked(&mut io::sink())?;
        #[cfg(unix)]
        root(&private.base)?
            .open("resource_uploads")?
            .into_std()
            .sync_all()?;
        tracing::error!(recovery=%name(&private.path), "staged file unavailable, preserved private publication copy");
        Ok(())
    }

    /// Verify exactly the bytes being installed, without a second spool or
    /// hash pass. Legacy uploads may lack a digest, so also pin the source
    /// identity and change time across the copy and re-check the name.
    pub fn copy_checked(&self, out: &mut impl io::Write) -> io::Result<String> {
        let mut src = open(&self.base, &self.path)?;
        let stamp = |f: &std::fs::File| -> io::Result<_> {
            let meta = f.metadata()?;
            if i64::try_from(meta.len()) != Ok(self.size) {
                return Err(io::ErrorKind::InvalidData.into());
            }
            crate::storage::stamp(&meta).map_err(io::Error::other)
        };
        let initial = stamp(&src)?;
        let mut h = Sha256::new();
        let mut buf = vec![0; 256 << 10];
        let mut remaining = self.size;
        loop {
            let n = io::Read::read(&mut src, &mut buf)?;
            if n == 0 {
                break;
            }
            remaining -= n as i64;
            if remaining < 0 {
                return Err(io::ErrorKind::InvalidData.into());
            }
            h.update(&buf[..n]);
            out.write_all(&buf[..n])?;
        }
        let hash = hex::encode(h.finalize());
        if remaining != 0
            || (!self.expected.is_empty() && self.expected != hash)
            || initial != stamp(&src)?
            || initial != stamp(&open(&self.base, &self.path)?)?
        {
            return Err(io::ErrorKind::InvalidData.into());
        }
        Ok(hash)
    }
}

fn move_local(src: &str, dst: &str) -> io::Result<()> {
    let d = root(&storage_root())?;
    if !safe(dst) {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    check(&d, src)?;
    check(&d, parent(dst))?;
    d.hard_link(relative(src), &d, relative(dst))?;
    if let Err(e) = d.remove_file(relative(src)) {
        let _ = d.remove_file(relative(dst));
        return Err(e);
    }
    Ok(())
}

enum Undo {
    Created(String),
    Moved(String, String),
    RenamedDirectory(String, String),
    Directory(String),
}
/// Local filesystem compensation runs even if a client cancels mid-request.
/// A backup lives in the same mount until the corresponding SQL commit.
#[derive(Default)]
pub struct Changes {
    undo: Vec<Undo>,
    discard: Vec<String>,
}
impl Drop for Changes {
    fn drop(&mut self) {
        for op in self.undo.iter().rev() {
            let outcome = match op {
                Undo::Created(p) => unlink(&storage_root(), p),
                Undo::Moved(src, dst) => move_local(dst, src),
                Undo::RenamedDirectory(src, dst) => rename::local(dst, src),
                Undo::Directory(p) => root(&storage_root()).and_then(|d| d.remove_dir(relative(p))),
            };
            if let Err(error) = outcome {
                tracing::error!(%error,"local edit rollback needs inspection")
            }
        }
    }
}
impl Changes {
    pub fn commit(mut self) {
        self.undo.clear();
        for old in &self.discard {
            if let Err(error) = unlink(&storage_root(), old) {
                tracing::warn!(%error,"cannot remove retired file")
            }
        }
    }
    pub async fn mkdir(&mut self, c: &mut PgConnection, p: &str) -> Result<()> {
        if remote() {
            return catalog(c, &key(p), "", 0, epoch_ns(SystemTime::now()), false).await;
        }
        let d = root(&storage_root())?;
        check(&d, parent(p))?;
        d.create_dir(relative(p))?;
        self.undo.push(Undo::Directory(p.to_owned()));
        mark(c, &key(p)).await
    }
    pub async fn create(
        &mut self,
        c: &mut PgConnection,
        app: &App,
        p: &str,
        src: &FsPath,
        size: i64,
        hash: &str,
    ) -> Result<()> {
        if remote() {
            catalog(c, &key(p), hash, size, epoch_ns(SystemTime::now()), false).await?;
            r2::put(app, &format!("blobs/v1/{hash}"), size, src).await?;
            return save_page(c, p, hash, src, size).await;
        }
        let source = src.to_path_buf();
        self.install(c, p, None, move |out| {
            io::copy(&mut std::fs::File::open(source)?, out)?;
            Ok(())
        })
        .await
    }
    pub(super) async fn install<T: Send + 'static>(
        &mut self,
        c: &mut PgConnection,
        p: &str,
        receipt: Option<String>,
        write: impl FnOnce(&mut std::fs::File) -> io::Result<T> + Send + 'static,
    ) -> Result<T> {
        let path = p.to_owned();
        // A dropped join handle must not leave an untracked file behind.
        let (mut completed, value) = blocking(move || {
            let value = write_atomic(&storage_root(), &path, receipt.as_deref(), write)?;
            let mut undo = Vec::with_capacity(2);
            if let Some(marker) = receipt {
                undo.push(Undo::Created(marker));
            }
            undo.push(Undo::Created(path));
            Ok((
                Changes {
                    undo,
                    discard: vec![],
                },
                value,
            ))
        })
        .await?;
        self.undo.append(&mut completed.undo);
        mark(c, &key(p)).await?;
        Ok(value)
    }
    pub async fn remove(&mut self, c: &mut PgConnection, p: &str) -> Result<()> {
        let k = key(p);
        if remote() {
            sqlx::query("DELETE FROM common_storagepage WHERE entry_id=$1")
                .bind(digest(&k))
                .execute(&mut *c)
                .await?;
            if sqlx::query("DELETE FROM common_storageentry WHERE token=$1 AND NOT directory")
                .bind(digest(&k))
                .execute(&mut *c)
                .await?
                .rows_affected()
                != 1
            {
                return Err(missing());
            }
        } else {
            let tmp = join(parent(p), &format!(".retired-{}", random()));
            move_local(p, &tmp)?;
            self.undo.push(Undo::Moved(p.into(), tmp.clone()));
            self.discard.push(tmp);
        }
        mark(c, &k).await
    }
    pub async fn move_entry(
        &mut self,
        c: &mut PgConnection,
        app: &App,
        e: &Entry,
        dest: &str,
    ) -> Result<()> {
        let (src, dst) = (key(&e.path), key(dest));
        if remote() {
            insert_entry(c, &dst, &e.hash, e.size, e.ns, false).await?;
            move_page(c, app, e, dest).await?;
            if sqlx::query(
                "DELETE FROM common_storageentry WHERE token=$1 AND digest=$2 AND NOT directory",
            )
            .bind(digest(&src))
            .bind(&e.hash)
            .execute(&mut *c)
            .await?
            .rows_affected()
                != 1
            {
                return Err(conflict());
            }
        } else {
            match move_local(&e.path, dest) {
                Ok(()) => self.undo.push(Undo::Moved(e.path.clone(), dest.into())),
                // A case-insensitive mount may resolve both spellings to the
                // source. Keep both steps reversible and never replace a file.
                Err(err)
                    if err.kind() == io::ErrorKind::AlreadyExists
                        && e.path != dest
                        && fold(&e.path) == fold(dest) =>
                {
                    let tmp = join(parent(&e.path), &format!(".rename-{}", random()));
                    move_local(&e.path, &tmp)?;
                    self.undo.push(Undo::Moved(e.path.clone(), tmp.clone()));
                    move_local(&tmp, dest)?;
                    self.undo.push(Undo::Moved(tmp, dest.into()));
                }
                Err(err) => return Err(err.into()),
            }
            mark_storage(c, &src).await?;
        }
        mark_storage(c, &dst).await?;
        record_change(c, &e.path, Some(dest)).await
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn local_copy_rejects_source_replaced_during_read_without_digest() -> io::Result<()> {
        struct Replace(PathBuf);
        impl io::Write for Replace {
            fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
                std::fs::rename(&self.0, self.0.with_extension("original"))?;
                std::fs::write(&self.0, b"new")?;
                Ok(buf.len())
            }
            fn flush(&mut self) -> io::Result<()> {
                Ok(())
            }
        }
        let tmp = tempfile::tempdir()?;
        let mut out = Replace(tmp.path().join("file"));
        std::fs::write(&out.0, b"old")?;
        let source = LocalSource {
            base: tmp.path().to_owned(),
            path: "/file".into(),
            size: 3,
            expected: String::new(),
        };
        assert!(source.copy_checked(&mut out).is_err());
        Ok(())
    }
    #[test]
    fn local_create_never_overwrites_and_rejects_links() -> io::Result<()> {
        let tmp = tempfile::tempdir()?;
        let file = tmp.path().join("src");
        std::fs::write(&file, b"one")?;
        write_local(tmp.path(), "/dest", &file)?;
        std::fs::write(&file, b"two")?;
        assert!(write_local(tmp.path(), "/dest", &file).is_err());
        assert_eq!(std::fs::read(tmp.path().join("dest"))?, b"one");
        assert!(open(tmp.path(), "/../src").is_err());
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink("src", tmp.path().join("symlink"))?;
            assert!(open(tmp.path(), "/symlink").is_err());
        }
        Ok(())
    }
}
