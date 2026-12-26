//! Server-rendered management console. Every query is selected from a fixed
//! table and column allowlist. Writes revalidate the account under a row lock.
mod catalog;
mod content;
mod sections;
mod users;

use crate::{Actor, ApiError, App, Input, Result, auth, community, files, ok};
use axum::{
    Extension, Router,
    extract::{OriginalUri, Query, State},
    http::{StatusCode, header},
    response::{Html, IntoResponse},
    routing::get,
};
use minijinja::{Environment, context};
use sections::*;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::{PgConnection, query, query_as, query_scalar};
use std::sync::LazyLock;
use uuid::Uuid;

const CSP: &str = "default-src 'none'; script-src 'self'; style-src 'self'; connect-src 'self'; form-action 'self'; frame-ancestors 'none'; base-uri 'none'";

pub fn routes() -> Router<App> {
    Router::new()
        .route("/admin", get(home))
        .route("/admin/login/", get(home))
        .route(
            "/admin/upload/",
            get(|| async {
                (
                    StatusCode::FOUND,
                    [(header::LOCATION, "/admin/common/resourceuploadrequest/")],
                )
            }),
        )
        .route(
            "/admin/console.css",
            get(|| async {
                (
                    [("content-type", "text/css; charset=utf-8")],
                    include_str!("console.css"),
                )
            }),
        )
        .route(
            "/admin/console.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("console.js"),
                )
            }),
        )
        .route("/admin/", get(page))
        .route("/admin/{*path}", get(page).post(save))
}

async fn home() -> impl IntoResponse {
    (StatusCode::FOUND, [(header::LOCATION, "/admin/")])
}

#[derive(Deserialize)]
struct Params {
    q: Option<String>,
    page: Option<i32>,
}

fn section(path: &str, access: &Access) -> Result<(&'static Section, Option<i64>)> {
    if path == "/admin/" {
        return SECTIONS
            .iter()
            .find(|s| access.allowed(s))
            .map(|s| (s, None))
            .ok_or_else(ApiError::missing);
    }
    let (s, tail) = SECTIONS
        .iter()
        .find_map(|s| path.strip_prefix(&s.path()).map(|tail| (s, tail)))
        .ok_or_else(ApiError::missing)?;
    if !access.allowed(s) {
        if s.table == UPLOADS && tail.ends_with("/review/") {
            return Err(ApiError::new(
                403,
                "auth",
                "admin_permission_denied",
                "没有执行此管理操作的权限",
            ));
        }
        return Err(ApiError::missing());
    }
    if tail.is_empty() {
        return Ok((s, None));
    }
    if tail == "add/" && s.create {
        return Ok((s, Some(0)));
    }
    let (id, method) = tail.split_once('/').ok_or_else(ApiError::missing)?;
    let id = id
        .parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(ApiError::missing)?;
    if !s.edit
        || (!matches!(s.table, REPORTS | POSTS) && id > i64::from(i32::MAX))
        || !(matches!(method, "change/" | "delete/") || s.table == UPLOADS && method == "review/")
    {
        return Err(ApiError::missing());
    }
    Ok((s, Some(id)))
}

static TEMPLATES: LazyLock<std::result::Result<Environment<'static>, minijinja::Error>> =
    LazyLock::new(|| {
        let mut engine = Environment::new();
        engine.add_template("console.html", include_str!("console.html"))?;
        Ok(engine)
    });

fn render(ctx: minijinja::Value) -> Result {
    let engine = TEMPLATES.as_ref().map_err(|_| ApiError::internal())?;
    let body = engine
        .get_template("console.html")
        .and_then(|tpl| tpl.render(ctx))
        .map_err(|error| {
            tracing::error!(kind=?error.kind(),line=?error.line(),"console template failed");
            ApiError::internal()
        })?;
    Ok((
        [
            ("content-security-policy", CSP),
            ("x-robots-tag", "noindex, nofollow"),
            ("cache-control", "private, no-store"),
        ],
        Html(body),
    )
        .into_response())
}

async fn page(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(params): Query<Params>,
) -> Result {
    if let Err(error) = auth::require_staff(&app, &actor).await {
        if error.status == StatusCode::FORBIDDEN || actor.user == 0 {
            let path = uri
                .path_and_query()
                .map_or("/admin/", |value| value.as_str());
            let escaped = url::form_urlencoded::byte_serialize(path.as_bytes()).collect::<String>();
            return Ok((
                StatusCode::FOUND,
                [(header::LOCATION, format!("/manage?next={escaped}"))],
            )
                .into_response());
        }
        return Err(error);
    }
    let mut db = app.db.acquire().await?;
    let access = Access::load(&mut db, &actor).await?;
    let nav: Vec<_> = SECTIONS.iter().filter(|s| access.allowed(s)).collect();
    let layout = context! {
        nav => nav, user => actor.user,
        metrics => access.manage_files && files::metrics::available(),
        notifications => access.manage_notifications,
    };
    if nav.is_empty() && uri.path() == "/admin/" {
        return render(layout);
    }
    let (s, id) = section(uri.path(), &access)?;
    let Some(id) = id else {
        let list = s
            .list(
                &mut db,
                &access,
                params.q.as_deref().unwrap_or_default().trim(),
                params.page.unwrap_or(1),
            )
            .await?;
        drop(db);
        return render(context! {s=>s,list=>list,..layout});
    };
    let item = s.record(&mut db, &access, id, false).await?;
    let options: Vec<(i32, String)> = match s.table {
        "course_assessment_course" | "course_assessment_teacher" => {
            query_as("SELECT id,name FROM course_assessment_school ORDER BY id")
                .fetch_all(&mut *db)
                .await?
        }
        "course_assessment_review" => {
            query_as("SELECT id,coalesce(name,'') FROM course_assessment_semeseter ORDER BY id")
                .fetch_all(&mut *db)
                .await?
        }
        _ => Vec::new(),
    };
    let files: Vec<Value> = if s.table == UPLOADS {
        query_scalar("SELECT jsonb_build_object('id',id,'relative_path',relative_path,'size',size,
            'available',file<>'' OR coalesce(staging_key,'')<>'') FROM common_resourceuploadfile WHERE upload_request_id=$1 ORDER BY id")
            .bind(id).fetch_all(&mut *db).await?
    } else {
        Vec::new()
    };
    drop(db);
    let permissions = auth::PERMISSIONS
        .into_iter()
        .zip([
            "审核留言和举报",
            "发布公告",
            "审核资源投稿",
            "管理资料文件",
            "管理通知设置和渠道测试",
        ])
        .collect::<Vec<_>>();
    render(
        context! {s=>s,item=>item,id=>id,options=>options,files=>files,permissions=>permissions,..layout},
    )
}

fn field<'a>(data: &'a Value, key: &str) -> &'a str {
    data[key].as_str().unwrap_or_default().trim()
}

fn required<'a>(data: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    let text = field(data, key);
    if text.is_empty() || text.chars().count() > max || text.contains('\0') {
        return Err(ApiError::invalid(key));
    }
    Ok(text)
}

fn integer(data: &Value, key: &str) -> Result<i32> {
    let v = &data[key];
    v.as_i64()
        .and_then(|n| n.try_into().ok())
        .or_else(|| field(data, key).parse().ok())
        .ok_or_else(|| ApiError::invalid(key))
}

fn checked(data: &Value, key: &str) -> Result<bool> {
    match data.get(key) {
        Some(Value::Bool(v)) => Ok(*v),
        None => Ok(false),
        _ => match field(data, key) {
            "true" | "on" | "1" => Ok(true),
            "false" | "off" | "0" => Ok(false),
            _ => Err(ApiError::invalid(key)),
        },
    }
}

fn conflict(msg: &str) -> ApiError {
    ApiError::new(409, "record", "conflict", msg)
}

async fn save(
    State(app): State<App>,
    Extension(actor): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Input(mut data): Input,
) -> Result {
    auth::require_staff(&app, &actor).await?;
    let mut tx = app.db.begin().await?;
    let path = uri.path();
    if path.starts_with("/admin/user/user/") {
        query("SELECT pg_advisory_xact_lock(4512207,7301)")
            .execute(&mut *tx)
            .await?;
    } else if path.starts_with("/admin/course_assessment/")
        || (path.starts_with("/admin/common/")
            && !path.starts_with("/admin/common/resourceuploadrequest/"))
    {
        // Profile and media writes also acquire this advisory lock before
        // locking a user. Inverting that order can deadlock the same admin's
        // concurrent avatar upload and content update.
        files::lock_file_lifecycle(&mut tx).await?;
    }
    let mut actor = actor;
    actor.superuser = query_scalar(
        "SELECT is_superuser FROM user_user WHERE id=$1 AND is_active AND is_staff
        AND NOT suspended FOR SHARE",
    )
    .bind(actor.user)
    .fetch_one(&mut *tx)
    .await?;
    let live:bool=query_scalar("SELECT EXISTS(SELECT 1 FROM nwu_sessions s JOIN management_panel_adminpasskeycredential c
        ON c.id=s.credential_id AND c.user_id=s.user_id JOIN management_panel_adminpasskeystate k ON k.user_id=c.user_id
        WHERE s.user_id=$1 AND s.digest=$2 AND s.expires_at>now() AND s.elevated_until>now()
        AND k.revision=s.revision AND c.revoked_at IS NULL FOR SHARE OF s,c,k)")
        .bind(actor.user).bind(&actor.session).fetch_one(&mut *tx).await?;
    if !live {
        return Err(ApiError::new(
            403,
            "auth",
            "admin_passkey_required",
            "请使用 Passkey 验证管理员身份",
        ));
    }
    let access = Access::load(&mut tx, &actor).await?;
    let (s, id) = section(path, &access)?;
    if id.is_none() && data.get("batch").is_some() && matches!(s.table, POSTS | UPLOADS) {
        let batch: Batch = serde_json::from_value(data).map_err(|_| ApiError::invalid("batch"))?;
        return batch.apply(tx, &app, &actor, s, &access).await;
    }
    let id = id.ok_or_else(|| ApiError::body(405, json!({"detail":"不允许的请求方法"})))?;
    let action = field(&data, "action").to_owned();
    if s.table == UPLOADS {
        tx.commit().await?;
        return upload(app, actor, id, data, s).await;
    }
    if s.table == "course_assessment_reviewreply" {
        query("SELECT id FROM course_assessment_review WHERE id=(SELECT review_id FROM course_assessment_reviewreply WHERE id=$1) FOR UPDATE")
            .bind(id).execute(&mut *tx).await?;
    }
    let old = s.record(&mut tx, &access, id, s.table != REPORTS).await?;
    if id != 0 && data["version"] != old["version"] {
        return Err(conflict("记录已更新，请刷新页面后重试。"));
    }
    let id = match s.table {
        USERS => i64::from(
            users::save(
                &mut tx,
                app.default_avatar,
                actor.user,
                id as i32,
                &action,
                &data,
                &old,
            )
            .await?,
        ),
        REPORTS => {
            if !matches!(action.as_str(), "dismiss" | "remove") {
                return Err(ApiError::invalid("action"));
            }
            community::resolve_report(
                &mut tx,
                actor.user,
                id,
                &action,
                required(&data, "note", 500)?,
            )
            .await?;
            id
        }
        POSTS => {
            content::post(&mut tx, id, &action, &old).await?;
            id
        }
        "common_about" | "common_announcement" | "common_bulletin" => {
            i64::from(content::save(&mut tx, s, actor.user, id as i32, &action, &data, &old).await?)
        }
        _ => {
            i64::from(catalog::save(&mut tx, s, &actor, id as i32, &action, &mut data, &old).await?)
        }
    };
    let audit = if s.table == USERS && action == "save" {
        format!("{}/{}", field(&data, "state"), field(&data, "role"))
    } else if s.table == CLASSIFICATION {
        format!(
            "{action} course #{} {} -> {}",
            old["course_id"],
            field(&old, "original"),
            field(&old, "proposed")
        )
    } else {
        action
    };
    query("INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES($1,$2,$3,$4)")
        .bind(actor.user)
        .bind(s.key)
        .bind(id)
        .bind(audit)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(ok(json!({"id":id,"redirect":s.path()})))
}

async fn upload(app: App, actor: Actor, id: i64, data: Value, s: &Section) -> Result {
    let response = files::review(
        State(app),
        Extension(actor),
        axum::extract::Path(id as i32),
        Input(data),
    )
    .await?;
    if !response.status().is_success() {
        return Ok(response);
    }
    Ok(ok(json!({"id":id,"redirect":s.path()})))
}

#[derive(Deserialize)]
struct BatchItem {
    id: i64,
    version: String,
    revision: i32,
}

#[derive(Deserialize)]
struct Batch {
    action: String,
    #[serde(default)]
    reason: String,
    batch: Vec<BatchItem>,
}

impl Batch {
    async fn apply(
        mut self,
        mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
        app: &App,
        actor: &Actor,
        s: &Section,
        access: &Access,
    ) -> Result {
        self.batch.sort_unstable_by_key(|item| item.id);
        self.batch.dedup_by_key(|item| item.id);
        if self.batch.is_empty() || self.batch.len() > 30 || self.batch.iter().any(|e| e.id <= 0) {
            return Err(ApiError::invalid("batch"));
        }
        if s.table == POSTS {
            if self.action != "remove" {
                return Err(ApiError::invalid("action"));
            }
            for item in self.batch {
                let old = s.record(&mut tx, access, item.id, true).await?;
                if old["version"] != item.version {
                    return Err(conflict("留言已更新，请刷新后重试。"));
                }
                content::post(&mut tx, item.id, "remove", &old).await?;
                query("INSERT INTO nwu_console_audit(actor_id,section,object_id,action) VALUES($1,$2,$3,'remove')")
                    .bind(actor.user).bind(s.key).bind(item.id).execute(&mut *tx).await?;
            }
            tx.commit().await?;
            return Ok(ok(json!({"redirect":s.path()})));
        }
        if !matches!(self.action.as_str(), "approve" | "reject") {
            return Err(ApiError::invalid("action"));
        }
        if self.action == "reject" && self.reason.trim().is_empty() {
            return Err(ApiError::new(400, "reason", "required", "请填写拒绝理由。"));
        }
        let ids = self
            .batch
            .iter()
            .map(|entry| i32::try_from(entry.id).map_err(|_| ApiError::invalid("batch")))
            .collect::<Result<Vec<_>>>()?;
        let records: Vec<(i32, String, i32)> = query_as(
            "SELECT id,target_path,revision FROM common_resourceuploadrequest
            WHERE id=ANY($1) AND status=$2 ORDER BY id",
        )
        .bind(&ids)
        .bind(files::status::UploadStatus::Pending.as_str())
        .fetch_all(&mut *tx)
        .await?;
        if records.len() != ids.len()
            || records
                .iter()
                .zip(&self.batch)
                .any(|((_, _, r), item)| *r != item.revision)
        {
            return Err(conflict("投稿已更新，请刷新后重试。"));
        }
        tx.commit().await?;
        // Each review owns its publish job and may clean guest files after commit.
        let mut failed = Vec::new();
        for (id, target, revision) in records {
            let input = Input(
                json!({"action":self.action,"expected_revision":revision,"reason":self.reason,"target_path":target}),
            );
            if !files::review(
                State(app.clone()),
                Extension(actor.clone()),
                axum::extract::Path(id),
                input,
            )
            .await
            .is_ok_and(|r| r.status().is_success())
            {
                failed.push(id.to_string())
            }
        }
        if !failed.is_empty() {
            return Err(conflict(&format!(
                "未能处理的投稿编号为 {}。其他投稿已提交，请刷新核对。",
                failed.join("、")
            )));
        }
        Ok(ok(json!({"redirect":s.path()})))
    }
}

#[cfg(test)]
mod tests;
