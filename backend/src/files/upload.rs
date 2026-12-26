//! Multipart upload endpoints and shared submission policies.
use super::*;
use status::{UploadEvent, UploadStatus};

mod form;
mod history;
mod moderation;
mod save;
mod source;
mod staging;
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(super) use form::GuestReservation;
use form::{Batch, reserve};
pub(super) use form::{Received, receive};
use history::one;
pub(super) use history::{all, mine, resource_url};
pub(crate) use moderation::review;
pub(super) use moderation::{lock_owner, review_http};
use save::save;
pub(crate) use source::Source;
pub(super) use source::{SOURCES, download, erase};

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
    Ok(sqlx::query_scalar(
        "SELECT (coalesce((SELECT sum(file_size) FROM common_uploadedfile WHERE created_by_id=$1),0)
         +coalesce((SELECT sum(total_size) FROM common_resourceuploadrequest
                    WHERE uploaded_by_id=$1 AND files_deleted_at IS NULL AND status<>$2),0))::bigint",
    )
    .bind(user)
    .bind(UploadStatus::Approved.as_str())
    .fetch_one(c)
    .await?)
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
