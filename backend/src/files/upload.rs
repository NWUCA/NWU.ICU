use super::*;
use tempfile::{TempDir, TempPath};

const EXT: &str = ".7z .avif .bmp .bz2 .csv .doc .docx .gif .gz .heic .heif .ico .jfif .jpeg .jpg .md .odp .ods .odt .pdf .png .ppt .pptx .rar .svg .tar .tif .tiff .txt .webp .xls .xlsx .xz .zip";
fn err(field: &str, code: &str, msg: &str) -> ApiError {
    ApiError::new(400, field, code, msg)
}
fn bad_revision() -> ApiError {
    ApiError::new(
        409,
        "upload_request",
        "resource_upload_invalid_revision",
        "投稿内容已更新，请刷新后重试",
    )
}
fn bad_path() -> ApiError {
    err(
        "relative_paths",
        "resource_upload_invalid_relative_path",
        "文件相对路径不合法",
    )
}
fn full() -> ApiError {
    ApiError::new(
        413,
        "quota",
        "guest_upload_full",
        "匿名投稿空间不足，请注册或登录后使用个人额度。",
    )
}
fn too_many() -> ApiError {
    err(
        "files",
        "resource_upload_too_many_files",
        "一次最多上传20个文件",
    )
}
fn mismatch() -> ApiError {
    err(
        "quota",
        "guest_size_mismatch",
        "匿名投稿编号或文件大小无效。",
    )
}
fn guest_key(app: &App, a: &Actor) -> Result<String> {
    if a.browser.is_empty() {
        return Err(err(
            "quota",
            "guest_cookie_required",
            "请启用 Cookie 后重试。",
        ));
    }
    delivery::mac(app, "resource-guest-upload", &a.browser)
}
pub fn batch_size(s: &str) -> Option<i64> {
    let (id, n) = s.split_once('-')?;
    if !r2::valid_hex(id, 32) || n.len() > 10 || !n.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    n.parse().ok()
}
fn guest_file(key: &str) -> bool {
    key.split_once('/')
        .is_some_and(|(batch, n)| batch_size(batch).is_some() && r2::valid_hex(n, 32))
}
fn guest_quota() -> io::Result<(i64, i64)> {
    let base = guest_root();
    std::fs::create_dir_all(&base)?;
    let mut used = 0;
    let mut pending = 0;
    for item in std::fs::read_dir(&base)? {
        let item = item?;
        if let Some(size) = batch_size(&item.file_name().to_string_lossy()) {
            used += size;
            if item.path().join(".receiving").exists() {
                pending += size
            }
        }
    }
    let free = fs2::available_space(base)? as i64
        - number("GUEST_UPLOAD_MIN_FREE_BYTES", 1 << 30)
        - pending;
    Ok((
        used,
        free.min(number("GUEST_UPLOAD_MAX_BYTES", 3 << 30) - used)
            .max(0),
    ))
}
pub async fn lock_user(c: &mut PgConnection, user: i32) -> Result<()> {
    sqlx::query("SELECT id FROM user_user WHERE id=$1 FOR NO KEY UPDATE")
        .bind(user)
        .fetch_one(c)
        .await?;
    Ok(())
}
async fn used_bytes(c: &mut PgConnection, user: i32) -> Result<i64> {
    Ok(sqlx::query_scalar("SELECT (coalesce((SELECT sum(file_size) FROM common_uploadedfile WHERE created_by_id=$1),0)
      +coalesce((SELECT sum(total_size) FROM common_resourceuploadrequest WHERE uploaded_by_id=$1 AND files_deleted_at IS NULL AND status<>'approved'),0))::bigint").bind(user).fetch_one(c).await?)
}
pub(super) struct QuotaExceeded {
    user: i32,
    used: i64,
    delta: i64,
    limit: i64,
}
impl QuotaExceeded {
    fn notice(&self, endpoint: &'static str) -> String {
        let Self {
            user,
            used,
            delta,
            limit,
        } = self;
        format!(
            "用户 ID {user} 触发上传额度限制\n入口 {endpoint}\n已用 {used} 字节，尝试新增 {delta} 字节，额度 {limit} 字节"
        )
    }
    // Only report a final rejection, after releasing the quota connection:
    // notify uses the same pool to persist an operator outbox entry.
    pub(super) async fn reject(self, app: &App, endpoint: &'static str) -> ApiError {
        tracing::warn!(
            user_id = self.user,
            endpoint,
            used = self.used,
            attempted = self.delta,
            limit = self.limit,
            "upload_quota_exceeded"
        );
        crate::notify(app, "upload_quota_exceeded", &self.notice(endpoint)).await;
        ApiError::new(
            413,
            "quota",
            "upload_quota_exceeded",
            "上传内容将超过个人上传额度",
        )
    }
}
pub(super) async fn quota_exceeded(
    c: &mut PgConnection,
    user: i32,
    delta: i64,
) -> Result<Option<QuotaExceeded>> {
    if user <= 0 || delta <= 0 {
        return Ok(None);
    }
    let used = used_bytes(c, user).await?;
    let limit = number("USER_UPLOAD_QUOTA_BYTES", 1 << 30);
    Ok(
        (delta > limit.saturating_sub(used)).then_some(QuotaExceeded {
            user,
            used,
            delta,
            limit,
        }),
    )
}
pub async fn config(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    let anon = a.user == 0;
    let (limit, used, remaining) = if anon {
        let (u, r) = store::blocking(guest_quota).await.unwrap_or_default();
        (number("GUEST_UPLOAD_MAX_BYTES", 3 << 30), u, r)
    } else {
        let limit = number("USER_UPLOAD_QUOTA_BYTES", 1 << 30);
        let used = used_bytes(&mut *app.db.acquire().await?, a.user).await?;
        (limit, used, (limit - used).max(0))
    };
    Ok(ok(
        json!({"anonymous":anon,"max_batch_size":anon.then_some(SINGLE),"max_file_size":SINGLE,"max_file_count":COUNT,
        "allowed_extensions":EXT.split_whitespace().collect::<Vec<_>>(),"quota":{"limit":limit,"used":used,"remaining":remaining}}),
    ))
}
pub struct Received {
    pub name: String,
    pub path: TempPath,
    pub mime: String,
    pub hash: String,
    pub size: i64,
    relative: String,
    stage: String,
    local: String,
}
#[derive(Default)]
pub struct Batch {
    _permit: Option<tokio::sync::SemaphorePermit<'static>>,
    fields: HashMap<String, Vec<String>>,
    pub files: Vec<Received>,
    guest: Option<GuestReservation>,
    total: i64,
}
impl Batch {
    pub fn val(&self, key: &str) -> &str {
        self.fields
            .get(key)
            .and_then(|v| v.first())
            .map_or("", String::as_str)
    }
    fn keep(&mut self) -> io::Result<Option<(PathBuf, std::fs::File)>> {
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
    fn fingerprint(&self, target: &str, new: bool) -> String {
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
    async fn matches(&self, target: &str, new: bool, hash: &str, old: &str) -> Result<bool> {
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
fn quoted(s: &str) -> String {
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
pub(super) struct GuestReservation {
    marker: std::fs::File,
    dir: TempDir,
}

impl GuestReservation {
    pub(super) fn new(dir: TempDir) -> io::Result<Self> {
        let marker = std::fs::File::create_new(dir.path().join(".receiving"))?;
        marker.try_lock().map_err(io::Error::from)?;
        Ok(Self { marker, dir })
    }
}

async fn reserve(app: &App, a: &Actor, h: &HeaderMap) -> Result<Option<(GuestReservation, i64)>> {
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
fn spool_budget(free: u64, floor: u64, chunk: u64) -> Result<u64> {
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
pub fn valid_upload(dir: &str, relative: &str) -> bool {
    if dir == "/"
        || relative.is_empty()
        || relative.trim() != relative
        || check_path(dir, false).is_err()
    {
        return false;
    }
    let p = join(dir, relative);
    check_path(&p, true).is_ok() && check_path(parent(&p), false).is_ok()
}
// Cleanup workers must still recognize old submissions with nonportable names.
fn publishable(dir: &str, relative: &str) -> bool {
    valid_upload(dir, relative)
        && relative
            .split('/')
            .all(|part| admin::filename(part).is_ok())
}
fn check_target(b: &mut Batch) -> Result<(String, bool, Option<Uuid>)> {
    let mut target = b.val("target_path").to_owned();
    if target.chars().count() > 2048 || check_path(&target, false).is_err() {
        return Err(invalid("target_path"));
    }
    let folder = b.val("new_folder_name");
    let new = !folder.is_empty();
    if new {
        target = join(&target, folder);
        if admin::filename(folder).is_err()
            || target.chars().count() > 2048
            || check_path(&target, false).is_err()
        {
            return Err(invalid("new_folder_name"));
        }
    }
    if target == "/" {
        return Err(err(
            "target_path",
            "invalid",
            "禁止直接投稿到根目录，请选择子目录或新建文件夹",
        ));
    }
    let id = match b.val("client_request_id") {
        "" => None,
        s => Some(
            s.parse::<Uuid>()
                .map_err(|_| invalid("client_request_id"))?,
        ),
    };
    if b.guest.is_some() && id.is_none() {
        return Err(mismatch());
    }
    if let Some(paths) = b.fields.remove("relative_paths") {
        if paths.len() != b.files.len() {
            return Err(err(
                "relative_paths",
                "resource_upload_path_count_mismatch",
                "文件路径数量不匹配",
            ));
        }
        for (f, p) in b.files.iter_mut().zip(paths) {
            f.relative = p;
        }
    }
    for f in &b.files {
        if !publishable(&target, &f.relative) || admin::filename(&f.name).is_err() {
            return Err(bad_path());
        }
        if !EXT.split_whitespace().any(|e| e[1..] == ext(&f.name))
            || ext(&f.name) != ext(&f.relative)
        {
            return Err(err(
                "files",
                "resource_upload_file_type_not_allowed",
                "包含不支持的文件格式",
            ));
        }
    }
    Ok((target, new, id))
}
fn blocked(rules: &[String], p: &str) -> bool {
    rules
        .iter()
        .any(|r| p == r || p.strip_prefix(r).is_some_and(|s| s.starts_with('/')))
}
async fn blocked_paths(db: &PgPool) -> Result<Vec<String>> {
    Ok(
        sqlx::query_scalar(
            "SELECT path FROM common_resourceuploaddirectoryblacklist ORDER BY path",
        )
        .fetch_all(db)
        .await?,
    )
}
pub async fn blacklist(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    Ok(ok(json!({"paths":blocked_paths(&app.db).await?})))
}
pub async fn block(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let p = text(&data["path"]);
    if p == "/" || p.chars().count() > 2048 || check_path(p, false).is_err() {
        return Err(invalid("path"));
    }
    let query = match text(&data["action"]) {
        "add" => {
            "INSERT INTO common_resourceuploaddirectoryblacklist(path,created_at) VALUES($1,now()) ON CONFLICT DO NOTHING"
        }
        "remove" => "DELETE FROM common_resourceuploaddirectoryblacklist WHERE path=$1",
        _ => return Err(invalid("action")),
    };
    let mut tx = admin::edit_tx(&app.db).await?;
    sqlx::query(query).bind(p).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(ok(json!({"paths":blocked_paths(&app.db).await?})))
}
pub async fn directories(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
) -> Result {
    let p = param(&q, "path", "/");
    check_path(p, false)?;
    let admin = uri.path().starts_with("/api/management/");
    let limits = if admin {
        auth::require_admin(&app, &a, REVIEW).await?;
        None
    } else {
        let rules = Rules::load(&app, &a).await?;
        rules.require(p)?;
        let blocked_dirs = blocked_paths(&app.db).await?;
        if blocked(&blocked_dirs, p) {
            return Err(missing());
        }
        Some((rules, blocked_dirs))
    };
    let mut entries = store::directories(&app.db, p).await?;
    if let Some((rules, _)) = &limits {
        rules.verify(&app.db).await?;
    }
    entries.retain(|e| {
        check_path(&e.path, false).is_ok()
            && limits.as_ref().is_none_or(|(rules, blocked_dirs)| {
                !blocked(blocked_dirs, &e.path) && rules.mode(&e.path) <= rules.level
            })
    });
    browse::order(&mut entries);
    let dirs: Vec<_> = entries
        .iter()
        .map(|e| json!({"name":name(&e.path),"path":e.path,"modified":null}))
        .collect();
    Ok(ok(json!({"directories":dirs,"path":p,"updated_at":null})))
}

const HISTORY: &str = r"SELECT to_jsonb(q) FROM (
  SELECT u.id,u.target_path,u.creates_new_folder,u.status,u.total_size,u.created_at,u.updated_at,
   u.revision,u.reviewed_at,u.rejection_reason,u.publish_error,u.files_deleted_at,
   CASE WHEN a.id IS NOT NULL AND u.status='rejected' AND u.files_deleted_at IS NULL THEN u.reviewed_at+interval '30 days' END AS files_expires_at,
   a.id IS NOT NULL AND u.status IN ('pending','rejected') AND u.files_deleted_at IS NULL AS can_edit,
   CASE WHEN a.id IS NOT NULL THEN json_build_object('id',a.id,'username',a.username,'nickname',a.nickname) END AS uploaded_by,
   CASE WHEN b.id IS NOT NULL THEN json_build_object('id',b.id,'username',b.username,'nickname',b.nickname) END AS reviewed_by,
   s.client_request_id,
   coalesce((SELECT json_agg(json_build_object('id',f.id,'original_name',f.original_name,'relative_path',f.relative_path,'size',f.size,
     'published_path',f.published_path,'published_at',f.published_at) ORDER BY f.id)
     FROM common_resourceuploadfile f WHERE f.upload_request_id=u.id),'[]') AS files
   FROM common_resourceuploadrequest u LEFT JOIN common_resourceuploadsubmission s ON u.id=s.upload_request_id
   LEFT JOIN user_user a ON a.id=u.uploaded_by_id LEFT JOIN user_user b ON b.id=u.reviewed_by_id
   WHERE ($1::int IS NULL OR u.id=$1) AND ($2::int IS NULL OR u.uploaded_by_id=nullif($2,0) OR (u.uploaded_by_id IS NULL AND s.guest_key=$3))
     AND ($4='' OR u.status=$4)
   ORDER BY CASE WHEN $2::int IS NOT NULL THEN CASE u.status WHEN 'rejected' THEN 0 WHEN 'pending' THEN 1 ELSE 2 END ELSE 0 END,
     u.created_at DESC,u.id DESC LIMIT $5 OFFSET $6
) q";
pub fn resource_url(path: &str) -> String {
    format!(
        "{}{}",
        env("FRONTEND_URL", "http://localhost:5173").trim_end_matches('/'),
        disk_url(path)
    )
}
async fn history(
    app: &App,
    owner: Option<&Actor>,
    id: Option<i32>,
    status: &str,
    limit: Option<i64>,
    offset: i64,
) -> Result<Vec<Value>> {
    let guest = if let Some(a) = owner
        && a.user == 0
    {
        Some(guest_key(app, a)?)
    } else {
        None
    };
    let mut result: Vec<Value> = sqlx::query_scalar(HISTORY)
        .bind(id)
        .bind(owner.map(|a| a.user))
        .bind(guest)
        .bind(status)
        .bind(limit)
        .bind(offset)
        .fetch_all(&app.db)
        .await?;
    for r in &mut result {
        if owner.is_none() {
            if let Some(obj) = r.as_object_mut() {
                obj.remove("client_request_id");
            }
        } else if r["uploaded_by"].is_null() {
            r["reviewed_by"] = Value::Null;
            r["publish_error"] = json!("");
        }
        r["resource_url"] =
            json!((r["status"] == "approved").then(|| resource_url(text(&r["target_path"]))));
        r["total_size_display"] = json!(display_size(r["total_size"].as_i64().unwrap_or_default()));
        if let Some(files) = r["files"].as_array_mut() {
            for f in files {
                f["size_display"] = json!(display_size(f["size"].as_i64().unwrap_or_default()))
            }
        }
    }
    Ok(result)
}
async fn one(app: &App, owner: Option<&Actor>, id: i32) -> Result {
    let r = history(app, owner, Some(id), "", Some(1), 0)
        .await?
        .pop()
        .ok_or_else(missing)?;
    Ok(ok(json!({"upload_request":r})))
}
pub async fn mine(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    // Read the receipt first so the returned history includes at least the
    // committed revision. Later edits may already have superseded it.
    let mut result = json!({});
    if let Some(raw) = q.get("edit_request_id") {
        let token = raw
            .parse::<Uuid>()
            .map_err(|_| invalid("edit_request_id"))?;
        let receipt: Option<Value> = sqlx::query_scalar(
            "SELECT jsonb_build_object('edit_request_id',edit_request_id,
                    'upload_request_id',upload_request_id,'revision',revision)
             FROM nwu_upload_edit_receipts WHERE user_id=$1 AND edit_request_id=$2",
        )
        .bind(a.login()?)
        .bind(token)
        .fetch_optional(&app.db)
        .await?;
        result["confirmed_edit"] = json!(receipt);
    }
    let rows = history(&app, Some(&a), None, "", None, 0).await?;
    result["upload_requests"] = Value::Array(rows);
    Ok(ok(result))
}
pub async fn all(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let status = param(&q, "status", "");
    if !matches!(
        status,
        "" | "pending" | "approved" | "publishing" | "publish_failed" | "rejected"
    ) {
        return Err(invalid("status"));
    }
    let count: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM common_resourceuploadrequest WHERE $1='' OR status=$1",
    )
    .bind(status)
    .fetch_one(&app.db)
    .await?;
    let size = param(&q, "pageSize", param(&q, "page_size", "10"))
        .parse::<i64>()
        .unwrap_or(10)
        .clamp(1, 100);
    let pages = ((count + size - 1) / size).max(1);
    let page = if param(&q, "page", "") == "last" {
        pages
    } else {
        // A concurrent decision can remove the last item on this page.
        page_number(&q)?.min(pages)
    };
    let rows = history(&app, None, None, status, Some(size), (page - 1) * size).await?;
    Ok(ok(
        json!({"page":page,"count":count,"max_page":pages,"results":rows}),
    ))
}
// Keep invalid identifiers and multipart headers on the JSON error path. The
// default Axum rejections are plain text and run before the login checks.
type UploadId = std::result::Result<Path<i32>, axum::extract::rejection::PathRejection>;
type UploadForm =
    std::result::Result<Multipart, <Multipart as axum::extract::FromRequest<App>>::Rejection>;

pub async fn detail(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    path: UploadId,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let Path(id) = path.map_err(|_| missing())?;
    one(&app, None, id).await
}
pub async fn submit(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    h: HeaderMap,
    form: UploadForm,
) -> Result {
    let m = form.map_err(|_| {
        if a.user == 0 {
            err("quota", "guest_invalid_files", "请选择要上传的文件。")
        } else {
            invalid("body")
        }
    })?;
    let _receiver = intake::admit()?;
    let reservation = reserve(&app, &a, &h).await?;
    let b = receive(m, "files", SINGLE, COUNT, reservation).await?;
    let response = save(&app, &a, None, b).await?;
    Ok((StatusCode::CREATED, response).into_response())
}
pub async fn edit(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    path: UploadId,
    h: HeaderMap,
    form: UploadForm,
) -> Result {
    a.login()?;
    let Path(id) = path.map_err(|_| missing())?;
    let m = form.map_err(|_| invalid("body"))?;
    let _receiver = intake::admit()?;
    reserve(&app, &a, &h).await?;
    let b = receive(m, "files", SINGLE, COUNT, None).await?;
    save(&app, &a, Some(id), b).await
}
async fn track_stage(db: &PgPool, key: &str) -> Result<()> {
    sqlx::query("INSERT INTO pending_cleanup(key) VALUES($1)")
        .bind(key)
        .execute(db)
        .await?;
    Ok(())
}
async fn stage(app: &App, b: &mut Batch) -> Result<()> {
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
async fn edit_delta(
    c: &mut PgConnection,
    id: i32,
    user: i32,
    b: &Batch,
    paths: &mut Vec<String>,
    apply: bool,
) -> Result<(i64, i64)> {
    let revision = b
        .val("expected_revision")
        .parse::<i32>()
        .map_err(|_| invalid("expected_revision"))?;
    const CURRENT: &str = "SELECT revision,status,files_deleted_at IS NOT NULL,total_size FROM common_resourceuploadrequest WHERE id=$1 AND uploaded_by_id=$2";
    let lock = if apply { " FOR UPDATE" } else { "" };
    let (rev, status, gone, old): (i32, String, bool, i64) =
        sqlx::query_as(&format!("{CURRENT}{lock}"))
            .bind(id)
            .bind(user)
            .fetch_one(&mut *c)
            .await?;
    if gone {
        return Err(ApiError::new(
            409,
            "upload_request",
            "resource_upload_staging_expired",
            "投稿暂存文件已清理，无法继续编辑",
        ));
    }
    if !matches!(status.as_str(), "pending" | "rejected") {
        return Err(ApiError::new(
            409,
            "upload_request",
            "resource_upload_not_editable",
            "只有待审核或已退回的投稿可以编辑",
        ));
    }
    // A rejection changes state without changing the submitted revision.
    // An old pending editor must not silently resubmit a rejected version.
    let expected_status = b
        .fields
        .get("expected_status")
        .map_or("pending", |_| b.val("expected_status"));
    if rev != revision || status != expected_status {
        return Err(bad_revision());
    }
    let mut remove = HashSet::new();
    let bad = || {
        err(
            "remove_file_ids",
            "resource_upload_invalid_file_ids",
            "投稿文件编号无效",
        )
    };
    if let Some(ids) = b.fields.get("remove_file_ids") {
        for raw in ids {
            remove.insert(raw.parse::<i32>().map_err(|_| bad())?);
        }
    }
    let rows = sqlx::query_as::<_, Source>(if apply {
        SOURCES
    } else {
        SOURCES.trim_end_matches(" FOR UPDATE")
    })
    .bind(id)
    .fetch_all(&mut *c)
    .await?;
    let mut kept = 0;
    for item in rows {
        if remove.remove(&item.id) {
            if !apply {
                continue;
            }
            let key = if item.staging_key.is_empty() {
                &item.file
            } else {
                &item.staging_key
            };
            sqlx::query("INSERT INTO pending_cleanup(key,created_at) VALUES($1,now()-interval '25 hours') ON CONFLICT DO NOTHING").bind(key).execute(&mut *c).await?;
            sqlx::query("DELETE FROM common_resourceuploadfile WHERE id=$1")
                .bind(item.id)
                .execute(&mut *c)
                .await?;
        } else {
            paths.push(item.relative_path);
            kept += item.size;
        }
    }
    if !remove.is_empty() {
        return Err(bad());
    }
    if paths.is_empty() {
        return Err(err(
            "files",
            "resource_upload_files_required",
            "请至少保留一个文件",
        ));
    }
    Ok((kept, kept - old))
}
// An exact directory can be shared. A different spelling of the same
// directory, two equal leaves and a file used as a parent cannot.
pub(super) fn collides(a: &str, b: &str) -> bool {
    for (left, right) in a.split('/').zip(b.split('/')) {
        if left != right {
            return fold(left) == fold(right);
        }
    }
    true
}

fn validate(rules: &Rules, black: &[String], target: &str, paths: &[String]) -> Result<()> {
    if paths.len() > COUNT {
        return Err(too_many());
    }
    rules.require(target)?;
    for (i, relative) in paths.iter().enumerate() {
        if !publishable(target, relative) {
            return Err(bad_path());
        }
        if paths[..i].iter().any(|other| collides(relative, other)) {
            return Err(err(
                "relative_paths",
                "resource_upload_duplicate_path",
                "包含重复或冲突的文件路径",
            ));
        }
        let p = join(target, relative);
        rules.require(&p)?;
        if blocked(black, &p) {
            return Err(err(
                "target_path",
                "resource_upload_directory_blocked",
                "所选目录不允许投稿，请选择其他文件夹",
            ));
        }
    }
    Ok(())
}
async fn save(app: &App, a: &Actor, editing: Option<i32>, mut b: Batch) -> Result {
    let (target, new, client) = check_target(&mut b)?;
    let mut paths = b
        .files
        .iter()
        .map(|f| f.relative.clone())
        .collect::<Vec<_>>();
    if editing.is_none() && paths.is_empty() {
        return Err(err(
            "files",
            "resource_upload_files_required",
            "请至少上传一个文件",
        ));
    }
    let rules = Rules::load(app, a).await?;
    let black = blocked_paths(&app.db).await?;
    validate(&rules, &black, &target, &paths)?;
    let owner = (a.user != 0).then_some(a.user);
    let guest = if owner.is_none() {
        Some(guest_key(app, a)?)
    } else {
        None
    };
    let edit_token = match (editing, b.val("edit_request_id")) {
        (None, _) | (_, "") => None,
        (Some(_), raw) => Some(
            raw.parse::<Uuid>()
                .map_err(|_| invalid("edit_request_id"))?,
        ),
    };
    let hash = if edit_token.is_some() {
        let payload = json!([
            editing,
            b.val("expected_revision"),
            b.val("expected_status"),
            b.fields.get("remove_file_ids"),
            b.fingerprint(&target, new),
        ]);
        format!("edit:{}", digest(payload.to_string()))
    } else if client.is_some() && editing.is_none() {
        b.fingerprint(&target, new)
    } else {
        String::new()
    };
    // Fast replay does not copy any original to R2. Repeat inside the lock to
    // serialize in-flight first submissions with the same client request id.
    const RETRY: &str = "SELECT upload_request_id,fingerprint FROM common_resourceuploadsubmission
        WHERE client_request_id=$1 AND (uploaded_by_id=$2 OR guest_key=$3)";
    let replay = || {
        if let Some(token) = edit_token {
            sqlx::query_as::<_, (i32, String)>(
                "SELECT upload_request_id,fingerprint FROM nwu_upload_edit_receipts
                 WHERE edit_request_id=$1 AND user_id=$2",
            )
            .bind(token)
            .bind(owner)
        } else {
            sqlx::query_as::<_, (i32, String)>(RETRY)
                .bind(client)
                .bind(owner)
                .bind(&guest)
        }
    };
    let duplicate = || {
        ApiError::new(
            409,
            if edit_token.is_some() {
                "edit_request_id"
            } else {
                "client_request_id"
            },
            "upload_submission_conflict",
            "该投稿编号已用于其他内容",
        )
    };
    if !hash.is_empty()
        && let Some((id, old)) = replay().fetch_optional(&app.db).await?
    {
        if !b.matches(&target, new, &hash, &old).await? {
            return Err(duplicate());
        }
        return one(app, Some(a), id).await;
    }
    // Reject stale or unauthorized edits and over-quota submissions before
    // spending a PUT. The transaction repeats these checks after owner lock.
    let endpoint = if editing.is_some() {
        "PUT /api/upload/request/{id}/"
    } else {
        "POST /api/upload/request/"
    };
    if let Some(user) = owner {
        let mut c = app.db.acquire().await?;
        let mut delta = b.total;
        if let Some(id) = editing {
            let mut all = paths.clone();
            let preflight = edit_delta(&mut c, id, user, &b, &mut all, false)
                .await
                .and_then(|(_, change)| {
                    validate(&rules, &black, &target, &all)?;
                    Ok(change)
                });
            // The first editor can commit between the optimistic receipt
            // lookup and the revision check, or while we read its files.
            if preflight.is_err()
                && edit_token.is_some()
                && let Some((saved, old)) = replay().fetch_optional(&mut *c).await?
            {
                if hash != old {
                    return Err(duplicate());
                }
                drop(c);
                return one(app, Some(a), saved).await;
            }
            delta += preflight?;
        }
        if let Some(excess) = quota_exceeded(&mut c, user, delta).await? {
            // The first submission may have committed after our optimistic
            // lookup and consumed exactly the last bytes of the quota.
            if !hash.is_empty()
                && let Some((id, old)) = replay().fetch_optional(&mut *c).await?
            {
                if !b.matches(&target, new, &hash, &old).await? {
                    return Err(duplicate());
                }
                drop(c);
                return one(app, Some(a), id).await;
            }
            drop(c);
            return Err(excess.reject(app, endpoint).await);
        }
    }
    let result = async {
        stage(app, &mut b).await?;
        let mut tx = app.db.begin().await?;
        rules.verify(&mut *tx).await?;
        if let Some(guest) = guest.as_deref() {
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,2))")
                .bind(guest)
                .execute(&mut *tx)
                .await?;
        } else {
            lock_user(&mut tx, a.user).await?
        }
        if !hash.is_empty()
            && let Some((id, old)) = replay().fetch_optional(&mut *tx).await?
        {
            if !b.matches(&target, new, &hash, &old).await? {
                return Err(duplicate());
            }
            tx.rollback().await?;
            return Ok((id, false));
        }
        let mut delta = b.total;
        if let Some(id) = editing {
            let (retained, change) = edit_delta(&mut tx, id, a.user, &b, &mut paths, true).await?;
            b.total += retained;
            delta += change;
            validate(&rules, &black, &target, &paths)?;
        }
        if let Some(excess) = quota_exceeded(&mut tx, a.user, delta).await? {
            tx.rollback().await?;
            return Err(excess.reject(app, endpoint).await);
        }
        let id = if let Some(id) = editing {
            // edit_delta has locked and checked the revision and status. Only a
            // rejected submission can be resubmitted without changing anything.
            let changed = sqlx::query("UPDATE common_resourceuploadrequest SET target_path=$2,creates_new_folder=$3,total_size=$4,status='pending',reviewed_at=NULL,reviewed_by_id=NULL,rejection_reason='',publish_error='',revision=revision+1,updated_at=now()
                WHERE id=$1 AND ($5 OR status<>'pending' OR target_path<>$2 OR creates_new_folder<>$3)")
                .bind(id).bind(&target).bind(new).bind(b.total)
                .bind(!b.files.is_empty() || b.fields.contains_key("remove_file_ids"))
                .execute(&mut *tx).await?;
            if let Some(token) = edit_token {
                sqlx::query("INSERT INTO nwu_upload_edit_receipts(user_id,edit_request_id,upload_request_id,revision,fingerprint)
                    SELECT uploaded_by_id,$2,id,revision,$3 FROM common_resourceuploadrequest WHERE id=$1")
                    .bind(id).bind(token).bind(&hash).execute(&mut *tx).await?;
            }
            if changed.rows_affected() == 0 {
                tx.commit().await?;
                return Ok((id, false));
            }
            id
        } else {
            let id:i32=sqlx::query_scalar("INSERT INTO common_resourceuploadrequest(uploaded_by_id,target_path,creates_new_folder,status,total_size,created_at,updated_at,revision,publish_error,rejection_reason) VALUES($1,$2,$3,'pending',$4,now(),now(),1,'','') RETURNING id")
                .bind(owner).bind(&target).bind(new).bind(b.total).fetch_one(&mut *tx).await?;
            if let Some(uuid) = client {
                sqlx::query("INSERT INTO common_resourceuploadsubmission(upload_request_id,uploaded_by_id,guest_key,client_request_id,fingerprint) VALUES($1,$2,$3,$4,$5)")
                    .bind(id).bind(owner).bind(&guest).bind(uuid).bind(&hash).execute(&mut *tx).await?;
            }
            id
        };
        for f in &b.files {
            sqlx::query("INSERT INTO common_resourceuploadfile(upload_request_id,file,staging_key,original_name,relative_path,size,content_hash,published_path)
                VALUES($1,$2,nullif($3,''),$4,$5,$6,$7,'')")
                .bind(id).bind(&f.local).bind(&f.stage).bind(&f.name).bind(&f.relative).bind(f.size).bind(&f.hash).execute(&mut *tx).await?;
            if owner.is_some() {
                // Expired journal entries may already be undergoing remote
                // deletion. Never accept such a key, even on a delayed commit.
                let claimed = sqlx::query("DELETE FROM pending_cleanup WHERE key=$1
                    AND created_at>=clock_timestamp()-interval '24 hours'")
                    .bind(if f.local.is_empty() {
                        &f.stage
                    } else {
                        &f.local
                    })
                    .execute(&mut *tx)
                    .await?;
                if claimed.rows_affected() != 1 {
                    return Err(unavailable());
                }
            }
        }
        worker::enqueue(
            &mut tx,
            id,
            if editing.is_some() {
                "updated"
            } else {
                "created"
            },
        )
        .await?;
        let receiving = b.keep()?;
        tx.commit().await?;
        if let Some((path, marker)) = receiving {
            drop(marker);
            let _ = std::fs::remove_file(path);
        }
        Ok((id, true))
    }.await;
    if owner.is_some() && !matches!(result, Ok((_, true))) {
        // Only abandoned keys still have a cleanup record. Committed or
        // ambiguous writes are always checked against the live file table.
        let keys = b
            .files
            .iter()
            .map(|f| {
                if f.local.is_empty() {
                    f.stage.as_str()
                } else {
                    f.local.as_str()
                }
            })
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>();
        if !keys.is_empty()
            && !matches!(
                tokio::time::timeout(Duration::from_secs(2), worker::abandon(app, &keys)).await,
                Ok(Ok(()))
            )
        {
            tracing::warn!("staging cleanup deferred to orphan sweep");
        }
    }
    let (id, _) = result?;
    one(app, Some(a), id).await
}

pub async fn lock_owner(c: &mut PgConnection, id: i32) -> Result<()> {
    sqlx::query("SELECT id FROM user_user WHERE id=(SELECT uploaded_by_id FROM common_resourceuploadrequest WHERE id=$1) FOR NO KEY UPDATE").bind(id).execute(c).await?;
    Ok(())
}
pub async fn review_http(
    state: State<App>,
    actor: Extension<Actor>,
    path: UploadId,
    input: Input,
) -> Result {
    review(state, actor, path.map_err(|_| missing())?, input).await
}
pub async fn review(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i32>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, REVIEW).await?;
    let revision = data["expected_revision"]
        .as_i64()
        .or_else(|| text(&data["expected_revision"]).parse().ok())
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("expected_revision"))?;
    let action = text(&data["action"]);
    let reason = text(&data["reason"]).trim();
    let target = text(&data["target_path"]);
    let conflict = || {
        ApiError::new(
            409,
            "upload_request",
            "resource_review_conflict",
            "投稿内容或状态已更新，请刷新后重新审核",
        )
    };
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(854733163)")
        .execute(&mut *tx)
        .await?;
    lock_owner(&mut tx, id).await?;
    let (status,rev,guest):(String,i32,bool)=sqlx::query_as("SELECT status,revision,uploaded_by_id IS NULL FROM common_resourceuploadrequest WHERE id=$1 FOR UPDATE")
        .bind(id).fetch_one(&mut *tx).await?;
    if rev as i64 != revision {
        return Err(conflict());
    }
    match action {
        "reject" => {
            if !matches!(status.as_str(), "pending" | "publish_failed") {
                return Err(conflict());
            }
            if reason.is_empty() || reason.chars().count() > 2000 {
                return Err(invalid("reason"));
            }
            sqlx::query("UPDATE common_resourceuploadrequest SET status='rejected',reviewed_by_id=$2,reviewed_at=now(),updated_at=now(),rejection_reason=$3,publish_error='' WHERE id=$1")
                .bind(id).bind(a.user).bind(reason).execute(&mut *tx).await?;
            worker::enqueue(&mut tx, id, "rejected").await?;
        }
        "approve" | "retry" => {
            if (action == "approve" && status != "pending")
                || (action == "retry" && status != "publish_failed")
            {
                return Err(conflict());
            }
            if target == "/" || target.chars().count() > 2048 || check_path(target, false).is_err()
            {
                return Err(invalid("target_path"));
            }
            let paths: Vec<String> = sqlx::query_scalar(
                "SELECT relative_path FROM common_resourceuploadfile WHERE upload_request_id=$1",
            )
            .bind(id)
            .fetch_all(&mut *tx)
            .await?;
            if paths.is_empty() || !paths.iter().all(|p| publishable(target, p)) {
                return Err(bad_path());
            }
            sqlx::query("UPDATE common_resourceuploadrequest SET status='publishing',reviewed_by_id=$2,reviewed_at=greatest(now(),reviewed_at+interval '1 microsecond'),updated_at=now(),target_path=$3,creates_new_folder=false,rejection_reason='',publish_error='' WHERE id=$1")
                .bind(id).bind(a.user).bind(target).execute(&mut *tx).await?;
            sqlx::query("INSERT INTO common_resourcepublishjob(upload_request_id,revision,target_path,status,attempts,available_at,last_error,created_at,updated_at)
                VALUES($1,$2,$3,'pending',0,now(),'',now(),now()) ON CONFLICT(upload_request_id,revision) DO UPDATE SET target_path=excluded.target_path,status='pending',attempts=0,available_at=now(),last_error='',locked_at=NULL,updated_at=now()")
                .bind(id).bind(rev).bind(target).execute(&mut *tx).await?;
        }
        _ => return Err(invalid("action")),
    }
    sqlx::query("INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES($1,'common/resourceuploadrequest',$2,$3)")
        .bind(a.user).bind(i64::from(id)).bind(action).execute(&mut *tx).await?;
    tx.commit().await?;
    if guest && action == "reject" && worker::clean(&app, id).await.is_err() {
        tracing::warn!("guest cleanup pending")
    }
    one(&app, None, id).await
}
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
    pub(super) fn local_source(&self) -> Result<Option<store::LocalSource>> {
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
    pub(super) async fn legacy_digest<'c>(&self, c: impl sqlx::PgExecutor<'c>) -> Result<String> {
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
#[cfg(test)]
mod tests {
    use super::*;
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
            worker::abandon(&app, &[&first,&failed,&committed,&live]).await?;
            assert!(r2::head(&app,&first).await?.is_none());
            assert_eq!(r2::head(&app,&committed).await?,Some(4));
            assert_eq!(r2::head(&app,&live).await?,Some(4));
            let journal: Vec<String> = sqlx::query_scalar(
                "SELECT key FROM pending_cleanup WHERE key IN ($1,$2,$3)",
            ).bind(&first).bind(&failed).bind(&live).fetch_all(&app.db).await?;
            assert_eq!(journal, [live.as_str()]);
            sqlx::query("DELETE FROM common_resourceuploadfile WHERE upload_request_id=$1")
                .bind(id).execute(&app.db).await?;
            sqlx::query("DELETE FROM common_resourceuploadrequest WHERE id=$1")
                .bind(id).execute(&app.db).await?;
            worker::abandon(&app,&[&live]).await?;
            assert!(r2::head(&app,&live).await?.is_none());
            Ok(())
        }).await?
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
}
