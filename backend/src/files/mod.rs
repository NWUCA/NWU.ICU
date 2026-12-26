//! File identity belongs to the catalog. The browser only ever supplies a logical path.
mod admin;
mod browse;
pub(crate) mod delivery;
mod document;
mod intake;
pub(crate) use intake::drained as uploads_drained;
mod media;
pub mod metrics;
mod notice;
pub mod r2;
pub(crate) mod status;
pub(crate) mod store;
mod upload;
pub(crate) use upload::Source;
pub(crate) use upload::review;
mod worker;
pub use browse::{reindex, search};
pub use media::{check_references, clean_media, lock_file_lifecycle};
pub(crate) use status::CLEAN;
pub use worker::{
    cleanup, notification_step, publication_step, publication_step_until,
    recover_publication_receipts, worker_step,
};
pub(crate) use worker::{cleanup_submissions, sweep_remote};

use crate::{Actor, ApiError, App, Input, Result, auth, env, flag, number, ok};
use axum::{
    Extension, Router,
    body::Body,
    extract::{DefaultBodyLimit, Multipart, OriginalUri, Path, Query, State},
    http::{HeaderMap, Method, StatusCode, header},
    response::{IntoResponse, Response},
    routing::{delete, get, post, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool, Row};
use std::{
    collections::{HashMap, HashSet},
    io,
    path::{Path as FsPath, PathBuf},
    sync::Arc,
    time::Duration,
};
use store::{Entry, list, stat};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt},
};
use tokio_util::io::ReaderStream;
use uuid::Uuid;

type Params = HashMap<String, String>;
const REVIEW: &str = "common.review_resource_uploads";
const MANAGE: &str = "common.manage_resource_files";
const SINGLE: i64 = 100 << 20;
const COUNT: usize = 20;
const TRASH: &str = "/.nwuicu-management";

pub fn routes() -> Router<App> {
    other_routes().merge(download_routes(std::convert::identity))
}

// Build this group only once. Tracking must wrap the server's entire request
// stack, including any wait for admission or a session lookup.
pub(crate) fn download_routes(wrap: impl FnOnce(Router<App>) -> Router<App>) -> Router<App> {
    let downloads = Router::new()
        .route("/api/resources/file/", get(delivery::serve))
        .route("/api/resources/file/legacy/", get(delivery::serve))
        // Legacy rich text contains both spellings, sometimes with a query.
        .route("/api/download/{id}", get(media::download))
        .route("/api/download/{id}/", get(media::download))
        .route(
            "/api/upload/request/file/{id}/download/",
            get(upload::download),
        )
        .route(
            "/api/management/uploads/files/{id}/download/",
            get(upload::download),
        );
    wrap(downloads).route_layer(axum::middleware::from_fn(intake::track_download))
}

pub(crate) fn other_routes() -> Router<App> {
    Router::new()
        .route("/api/resources/browse/", get(browse::browse))
        .route("/api/resources/search/", get(browse::query))
        .route("/api/resources/file/authorize/", post(delivery::authorize))
        .route("/api/resources/file/transfer/", post(delivery::authorize))
        .route(
            "/api/resources/file/report/",
            post(metrics::report).layer(DefaultBodyLimit::max(2048)),
        )
        .route(
            "/api/resources/delivery/",
            post(delivery::redeem).layer(DefaultBodyLimit::max(128)),
        )
        .route("/api/resources/legacy-redirect/", get(document::legacy))
        .route("/disk", get(document::page))
        .route("/disk/", get(document::page))
        .route("/disk/{*path}", get(document::page))
        .route("/robots.txt", get(document::robots))
        .route("/sitemap.xml", get(document::sitemap))
        .route(
            "/api/upload/",
            post(media::upload).layer(DefaultBodyLimit::max(26 << 20)),
        )
        .route("/api/delete/{id}/", delete(media::remove))
        .route("/api/upload/config/", get(upload::config))
        .route("/api/upload/directories/", get(upload::directories))
        .route(
            "/api/upload/request/",
            get(upload::mine).post(upload::submit).layer(batch_limit()),
        )
        .route(
            "/api/upload/request/{id}/",
            put(upload::edit).layer(batch_limit()),
        )
        .route("/api/management/uploads/", get(upload::all))
        .route(
            "/api/management/uploads/{id}/",
            get(upload::detail).post(upload::review_http),
        )
        .route(
            "/api/management/uploads/directories/",
            get(upload::directories),
        )
        .route(
            "/api/management/uploads/blacklist/",
            get(upload::blacklist).post(upload::block),
        )
        .route("/api/management/resources/", get(admin::directory))
        .route(
            "/api/management/resources/upload/",
            post(admin::upload).layer(batch_limit()),
        )
        .route("/api/management/resources/action/", post(admin::change))
        .route("/api/management/resources/operations/", post(admin::change))
        .route("/api/management/resources/trash/", get(admin::trash))
        .route(
            "/api/management/resources/access/",
            get(admin::access).post(admin::access_change),
        )
        .route(
            "/api/management/resources/readme/",
            get(admin::readme).post(admin::change),
        )
        .route(
            "/api/management/resources/index/",
            get(admin::index).post(admin::index),
        )
        .route("/api/management/resources/audit/", get(admin::report))
        .route("/api/management/resources/statistics/", get(admin::report))
        .route(
            "/api/management/resources/download-metrics/",
            get(metrics::dashboard),
        )
}
fn batch_limit() -> DefaultBodyLimit {
    DefaultBodyLimit::max(COUNT * (SINGLE as usize) + (1 << 20))
}
fn unavailable() -> ApiError {
    ApiError::body(503, json!({"detail":"资料目录暂时无法访问，请稍后重试。"}))
}
fn missing() -> ApiError {
    ApiError::missing()
}
fn invalid(key: &str) -> ApiError {
    ApiError::invalid(key)
}
fn digest(s: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(s.as_ref()))
}
fn random() -> String {
    Uuid::new_v4().simple().to_string()
}
fn storage_root() -> PathBuf {
    env("RESOURCE_STORAGE_ROOT", "/resource-storage").into()
}
pub(crate) fn guest_root() -> PathBuf {
    env("GUEST_UPLOAD_ROOT", "guest-uploads").into()
}
fn media_root() -> PathBuf {
    env("MEDIA_ROOT", "media").into()
}
fn remote() -> bool {
    env("FILE_STORAGE_MODE", "local") == "r2"
}
fn gate_enabled() -> bool {
    flag("RESOURCE_DOWNLOAD_GATE_ENABLED", false)
}
fn name(p: &str) -> &str {
    p.rsplit_once('/')
        .map_or(p, |(_, n)| if n.is_empty() { "/" } else { n })
}
fn parent(p: &str) -> &str {
    p.rsplit_once('/')
        .map_or("/", |(d, _)| if d.is_empty() { "/" } else { d })
}
fn join(d: &str, n: &str) -> String {
    format!("{}/{n}", d.trim_end_matches('/'))
}
fn ext(p: &str) -> String {
    name(p)
        .rsplit_once('.')
        .map_or_else(String::new, |(_, s)| s.to_ascii_lowercase())
}
fn text(v: &Value) -> &str {
    v.as_str().unwrap_or_default()
}
fn param<'a>(q: &'a Params, k: &str, default: &'a str) -> &'a str {
    q.get(k).map_or(default, String::as_str)
}
fn header_value<'a>(h: &'a HeaderMap, k: &str) -> &'a str {
    h.get(k).and_then(|v| v.to_str().ok()).unwrap_or_default()
}
fn page_number(q: &Params) -> Result<i64> {
    param(q, "page", "1")
        .parse::<i64>()
        .ok()
        .filter(|n| (1..=i64::MAX / 10000).contains(n))
        .ok_or_else(|| invalid("page"))
}
fn encoded(p: &str) -> String {
    url::form_urlencoded::byte_serialize(p.as_bytes())
        .collect::<String>()
        .replace('+', "%20")
}
fn disk_url(p: &str) -> String {
    format!(
        "/disk{}",
        encoded(p.trim_end_matches('/')).replace("%2F", "/")
    )
}
fn display_size(n: i64) -> String {
    if n < 1024 {
        return format!("{n} B");
    }
    let mut size = n as f64 / 1024.;
    for unit in ["KB", "MB", "GB"] {
        if size < 1024. {
            return format!("{size:.2} {unit}");
        }
        size /= 1024.;
    }
    format!("{size:.2} TB")
}
fn check_path(p: &str, allow_readme: bool) -> Result<()> {
    if p == "/" {
        return Ok(());
    }
    let bad = || ApiError::body(400, json!({"path":"资料路径不合法。"}));
    if p.len() > 16384
        || p.chars().count() > 4096
        || p.contains([':', '\\'])
        || p.chars().any(char::is_control)
    {
        return Err(bad());
    }
    for part in p.strip_prefix('/').ok_or_else(bad)?.split('/') {
        if part.is_empty() || part.ends_with(['.', ' ']) {
            return Err(bad());
        }
        if part.starts_with('.') || (!allow_readme && part.eq_ignore_ascii_case("readme.md")) {
            return Err(missing());
        }
    }
    Ok(())
}
pub(crate) fn fold(path: &str) -> String {
    use unicode_normalization::UnicodeNormalization;
    path.nfc()
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .replace('ß', "ss")
        .replace('ς', "σ")
}
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "lowercase")]
enum Access {
    Public,
    Login,
    Admin,
}
struct Rules {
    level: Access,
    permissions: HashMap<String, Access>,
    directory_revision: Uuid,
}
impl Rules {
    async fn load(app: &App, a: &Actor) -> Result<Self> {
        let records = sqlx::query_as::<_, (Uuid, Option<String>, Option<String>)>(
            "SELECT r.directory_revision,a.path,a.mode FROM resource_index_revision r
             LEFT JOIN common_resourceaccessrule a ON true WHERE r.id",
        )
        .fetch_all(&app.db)
        .await?;
        let revision = records.first().ok_or_else(unavailable)?.0;
        let rows: Vec<_> = records
            .into_iter()
            .filter_map(|(_, p, m)| p.zip(m))
            .collect();
        let level = if a.user == 0 {
            Access::Public
        } else if a.staff && !rows.is_empty() && auth::has_perm(app, a, MANAGE).await? {
            Access::Admin
        } else {
            Access::Login
        };
        let mut rules = Self::from_rows(level, rows);
        rules.directory_revision = revision;
        Ok(rules)
    }
    fn check_revision(&self, revision: Uuid) -> Result<()> {
        if self.directory_revision != revision {
            return Err(directory_changed());
        }
        Ok(())
    }
    async fn verify<'e>(
        &self,
        db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    ) -> Result<()> {
        // The short shared lock also detects an uncommitted local rename.
        let revision = sqlx::query_scalar(
            "SELECT directory_revision FROM resource_index_revision
            WHERE id AND pg_try_advisory_xact_lock_shared(854733163)",
        )
        .fetch_optional(db)
        .await?
        .ok_or_else(directory_changed)?;
        self.check_revision(revision)
    }
    fn from_rows(level: Access, rows: Vec<(String, String)>) -> Self {
        let mut permissions = HashMap::new();
        for (p, m) in rows {
            // Legacy ACLs may name a README.md directory. Public file access
            // still rejects that component independently of these rules.
            let (path, mode) = match (check_path(&p, true).is_ok(), m.as_str()) {
                (true, "admin") => (fold(&p), Access::Admin),
                (true, "login") => (fold(&p), Access::Login),
                _ => ("/".to_owned(), Access::Admin),
            };
            let slot = permissions.entry(path).or_insert(Access::Public);
            *slot = (*slot).max(mode);
        }
        Self {
            level,
            permissions,
            directory_revision: Uuid::nil(),
        }
    }
    fn mode(&self, p: &str) -> Access {
        if self.permissions.is_empty() {
            return Access::Public;
        }
        let path = fold(p);
        let mut dir = path.as_str();
        let mut m = Access::Public;
        loop {
            if let Some(&value) = self.permissions.get(dir) {
                m = m.max(value)
            }
            if dir == "/" || m == Access::Admin {
                return m;
            }
            dir = parent(dir);
        }
    }
    fn require(&self, p: &str) -> Result<()> {
        let mode = self.mode(p);
        if self.level >= mode {
            return Ok(());
        }
        if mode == Access::Login {
            return Err(ApiError::new(401, "auth", "not_login", "请先登录"));
        }
        Err(missing())
    }
}
fn directory_changed() -> ApiError {
    ApiError::new(
        409,
        "path",
        "resource_directory_changed",
        "目录已变更，请刷新后重试。",
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn legacy_readme_acl_is_scoped_and_invalid_rules_fail_closed() {
        let acl = |path: &str, mode: &str| {
            Rules::from_rows(Access::Public, vec![(path.into(), mode.into())])
        };
        let rules = acl("/旧课/README.md", "login");
        assert!(rules.require("/旧课/公开.pdf").is_ok());
        assert!(rules.mode("/旧课/readme.md/子目录") == Access::Login);
        for (path, mode) in [
            ("/.hidden/README.md", "login"),
            ("/README.md/../其他", "admin"),
            ("/README.md", "unknown"),
        ] {
            assert!(acl(path, mode).mode("/") == Access::Admin);
        }
    }
    #[test]
    fn logical_paths_and_inherited_permissions() {
        for p in [
            "",
            "foo",
            "//",
            "/.a",
            "/README.md",
            "/foo/../a",
            "/a:b",
            "/abc\\d",
            "/bad./ok",
            "/bad /ok",
            "/a//b",
            "/a\0b",
        ] {
            assert!(check_path(p, false).is_err(), "{p}")
        }
        let rules = Rules {
            directory_revision: Uuid::nil(),
            level: Access::Login,
            permissions: HashMap::from([
                ("/a".into(), Access::Admin),
                ("/a/b".into(), Access::Login),
            ]),
        };
        assert!(rules.require("/A/b/内容").is_err());
        assert!(rules.require("/ab").is_ok());
        assert_eq!(
            disk_url("/目录/# %.pdf"),
            "/disk/%E7%9B%AE%E5%BD%95/%23%20%25.pdf"
        );
    }
}

#[cfg(test)]
mod integration;
