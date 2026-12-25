//! Public catalogue, discussions and private inbox.
use crate::{Actor, ApiError, App, Input, Result, auth, env, files, ok, success};
use axum::{
    Extension, Router,
    extract::{OriginalUri, Path, Query, State},
    http::{Method, StatusCode},
    routing::{get, post, put},
};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool, query, query_as, query_scalar};
use std::collections::HashMap;

mod board;
mod catalog;
mod html;
#[cfg(test)]
mod integration;
mod interaction;
mod management;
mod messages;
mod phonetic;
mod reviews;
mod search;
mod submission;
mod timeline;
pub use board::delete_entry;
pub use catalog::{category, ensure_semesters};
pub(crate) use catalog::{check_course_identity, course_name, ensure_semesters_in, lock_school};
pub use interaction::remove_reply_in;
pub use management::resolve_report;
pub(crate) use phonetic::mixed_match;
pub use phonetic::{highlight_ranges, pinyin};
pub use reviews::{
    edit_review_in, recalculate, recalculate_counts, recalculate_in, remove_review_in,
};
pub(crate) use search::backfill_reviews;
pub use search::reindex;

pub fn routes() -> Router<App> {
    let mut r = Router::new()
        .route("/api/blogs/", get(blogs))
        .route("/api/blogs/{id}", get(blog))
        .route("/api/about/", get(about))
        .route("/api/bulletins/", get(bulletins))
        .route("/api/search/", post(search::catalog))
        .route("/api/assessment/school/", get(catalog::schools))
        .route("/api/assessment/teacher_list/", get(catalog::schools))
        .route("/api/assessment/semester/", get(catalog::semesters))
        .route(
            "/api/assessment/teacher/",
            get(catalog::teachers).post(catalog::create),
        )
        .route("/api/assessment/teacher/{id}/", get(catalog::teacher))
        .route("/api/assessment/courselist/", get(catalog::courses))
        .route("/api/assessment/course/", post(catalog::create))
        .route("/api/assessment/course/matches/", get(catalog::matches))
        .route(
            "/api/assessment/course/{id}/classification-request/",
            post(catalog::request_classification),
        )
        .route("/api/assessment/course/{id}/", get(timeline::course))
        .route(
            "/api/assessment/course/like/",
            post(interaction::vote_course),
        )
        .route("/api/assessment/latest-review/", get(timeline::latest))
        .route(
            "/api/assessment/user/activities/review/{id}/",
            get(timeline::activities),
        )
        .route(
            "/api/assessment/user/activities/reply/{id}/",
            get(timeline::activities),
        )
        .route("/api/assessment/review/analysis/", get(timeline::analysis))
        .route(
            "/api/assessment/review/",
            post(reviews::save)
                .put(reviews::save)
                .delete(reviews::delete),
        )
        .route("/api/assessment/review/like/", post(interaction::vote))
        .route(
            "/api/assessment/reply/",
            post(interaction::reply).delete(interaction::delete),
        )
        .route("/api/assessment/reply/like/", post(interaction::vote))
        .route("/api/assessment/reply/{id}/", get(timeline::replies))
        .route("/api/message/", post(messages::send))
        .route("/api/guestbook/{id}/anonymous-replies/", post(board::reply))
        .route("/api/message/unread/", get(messages::unread))
        .route("/api/message/user/", get(messages::conversations))
        .route("/api/message/user/{id}", get(messages::chat))
        .route("/api/message/user/{id}/read/", post(messages::read_chat))
        .route(
            "/api/message/notifications/read/",
            post(messages::read_notices),
        )
        .route("/api/management/reports/", get(management::reports))
        .route(
            "/api/management/reports/{id}/resolve/",
            post(management::resolve),
        )
        .route(
            "/api/management/announcements/",
            get(management::list).post(management::publish),
        )
        .route(
            "/api/management/announcements/{id}/",
            put(management::edit).delete(management::remove),
        )
        .route(
            "/api/management/announcements/{id}/visibility/",
            post(management::visibility),
        )
        .route(
            "/api/management/about/",
            get(management::about).put(management::edit_about),
        );
    for kind in ["reply", "system", "like"] {
        r = r.route(&format!("/api/message/{kind}/"), get(messages::notices));
    }
    for name in ["guestbook", "announcements"] {
        let base = format!("/api/{name}/");
        let item = format!("{base}{{id}}/");
        r = r
            .route(&base, get(board::list).post(board::create))
            .route(&item, get(board::detail).delete(board::remove))
            .route(
                &format!("{item}replies/"),
                get(board::replies).post(board::reply),
            )
            .route(&format!("{item}like/"), put(board::like))
            .route(&format!("{item}reports/"), post(board::report))
            .route(&format!("{item}context/"), get(board::context));
    }
    r
}

type Params = HashMap<String, String>;
fn param<'a>(params: &'a Params, key: &str, default: &'a str) -> &'a str {
    params.get(key).map_or(default, String::as_str)
}
fn err(status: u16, field: &str, code: &str, message: &str) -> ApiError {
    ApiError::new(status, field, code, message)
}
fn invalid(key: &str) -> ApiError {
    ApiError::invalid(key)
}
fn created(value: Value, msg: &str) -> axum::response::Response {
    let mut res = success(value, msg);
    *res.status_mut() = StatusCode::CREATED;
    res
}
fn text<'a>(input: &'a Value, key: &str, max: usize) -> Result<&'a str> {
    let raw = input
        .get(key)
        .ok_or_else(|| err(400, key, "required", "该字段是必填项。"))?;
    let s = raw.as_str().unwrap_or_default().trim();
    if s.is_empty() {
        return Err(err(400, key, "blank", "该字段不能为空。"));
    }
    if s.contains('\0') {
        return Err(invalid(key));
    }
    if s.chars().count() > max {
        return Err(err(
            400,
            key,
            "max_length",
            &format!("请确保这个字段不能超过 {max} 个字符。"),
        ));
    }
    Ok(s)
}
fn int(v: &Value) -> Option<i32> {
    if let Some(s) = v.as_str() {
        s.trim().parse().ok()
    } else {
        v.as_i64().and_then(|n| i32::try_from(n).ok())
    }
}
fn id(input: &Value, key: &str, allow_zero: bool) -> Result<i32> {
    let v = input
        .get(key)
        .ok_or_else(|| err(400, key, "required", "该字段是必填项。"))?;
    int(v)
        .filter(|&n| n > 0 || (allow_zero && n == 0))
        .ok_or_else(|| invalid(key))
}
fn boolean(data: &Value, key: &str) -> Result<bool> {
    match &data[key] {
        Value::Bool(v) => Ok(*v),
        Value::String(s) if s.eq_ignore_ascii_case("true") || s == "1" => Ok(true),
        Value::String(s) if s.eq_ignore_ascii_case("false") || s == "0" => Ok(false),
        Value::Number(n) if n.as_u64() == Some(1) => Ok(true),
        Value::Number(n) if n.as_u64() == Some(0) => Ok(false),
        _ => Err(invalid(key)),
    }
}
struct Page {
    num: i64,
    size: i64,
    count: i64,
    pages: i64,
}
impl Page {
    fn from(q: &Params, count: i64) -> Result<Self> {
        let size = param(q, "pageSize", param(q, "page_size", "10"))
            .parse::<i64>()
            .unwrap_or(10)
            .clamp(1, 100);
        let pages = ((count - 1) / size + 1).max(1);
        let num = match param(q, "page", "1") {
            "last" => pages,
            "" => 1,
            n => n.parse().unwrap_or(0),
        };
        if num < 1 || num > pages {
            return Err(ApiError::body(404, json!({"detail":"无效页码。"})));
        }
        Ok(Self {
            num,
            size,
            count,
            pages,
        })
    }
    fn offset(&self) -> i64 {
        (self.num - 1) * self.size
    }
    fn contents(&self, results: impl Into<Value>) -> Value {
        let mut page = json!({"page":self.num,"max_page":self.pages,"count":self.count});
        page["results"] = results.into();
        page
    }
}

// Identity projections are explicit. No profile email, role or session data
// is present in the JSON produced for public content.
const AUTHOR: &str =
    "json_build_object('id',u.id,'nickname',u.nickname,'uuid',u.uuid,'avatar',u.avatar_uuid)";
fn author(app: &App, author: &mut Value) {
    author["has_avatar"] = json!(author["avatar"] != app.default_avatar.to_string())
}
fn extract(row: &mut Value, field: &str) -> Value {
    row.as_object_mut()
        .and_then(|obj| obj.remove(field))
        .unwrap_or_default()
}
fn as_json(statement: &str) -> String {
    format!("SELECT row_to_json(r) FROM ({statement}) r")
}

async fn about(State(app): State<App>) -> Result {
    let content:Option<String>=query_scalar("SELECT content FROM common_about WHERE type='about' ORDER BY update_time DESC,id DESC LIMIT 1").fetch_optional(&app.db).await?;
    Ok(ok(json!({"about":content.unwrap_or_default()})))
}
async fn bulletins(State(app): State<App>) -> Result {
    let stmt = as_json(&format!(
        "SELECT b.title,b.content,b.create_time,b.update_time,{AUTHOR} publisher FROM common_bulletin b JOIN user_user u ON u.id=b.publisher_id WHERE b.enabled ORDER BY b.update_time DESC,b.id DESC"
    ));
    let mut list: Vec<Value> = query_scalar(&stmt).fetch_all(&app.db).await?;
    for row in &mut list {
        author(&app, &mut row["publisher"])
    }
    Ok(ok(json!({"bulletin_list":list})))
}
async fn blogs(State(app): State<App>, Query(q): Query<Params>) -> Result {
    fetch_blogs(&app.db, &q, None).await
}
async fn blog(State(app): State<App>, Query(q): Query<Params>, Path(id): Path<i32>) -> Result {
    fetch_blogs(&app.db, &q, Some(id)).await
}
async fn fetch_blogs(db: &PgPool, q: &Params, id: Option<i32>) -> Result {
    let from = "FROM common_about WHERE type='blogs' AND ($1::int IS NULL OR id=$1)";
    let count = query_scalar(&format!("SELECT count(*) {from}"))
        .bind(id)
        .fetch_one(db)
        .await?;
    let p = Page::from(q, count)?;
    let rows:Vec<Value>=query_scalar(&as_json(&format!("SELECT id,title,content,create_time,update_time AS modify_time {from} ORDER BY weight,update_time DESC,id LIMIT $2 OFFSET $3"))).bind(id).bind(p.size).bind(p.offset()).fetch_all(db).await?;
    Ok(ok(p.contents(json!({"blogs":rows}))))
}

async fn notify_ops(
    app: &App,
    user: Option<i32>,
    event: &str,
    title: &str,
    detail: &str,
    content: &str,
    path: &str,
) {
    if env("TELEGRAM_CHAT_ID", "").is_empty() || env("TELEGRAM_BOT_API_TOKEN", "").is_empty() {
        return;
    }
    let sender = if let Some(id) = user {
        let Ok((name, nick)) =
            query_as::<_, (String, String)>("SELECT username,nickname FROM user_user WHERE id=$1")
                .bind(id)
                .fetch_one(&app.db)
                .await
        else {
            return;
        };
        format!("用户: {nick} (@{name}, ID {id})\n")
    } else {
        String::new()
    };
    let frontend = env("FRONTEND_URL", "");
    let site = env("SITE_ORIGIN", "");
    let origin = notification_origin(&frontend, &site);
    let summary: String = html::plain(content).chars().take(800).collect();
    crate::notify(
        app,
        event,
        &format!("{title}\n{sender}{detail}\n内容: {summary}\n链接: {origin}{path}"),
    )
    .await;
}

fn notification_origin<'a>(frontend: &'a str, site: &'a str) -> &'a str {
    [frontend, site, "http://localhost:5173"]
        .into_iter()
        .map(|s| s.trim().trim_end_matches('/'))
        .find(|s| !s.is_empty())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn links_follow_the_frontend_even_when_seo_has_another_origin() {
        let ui = "https://preview.example.org";
        assert_eq!(notification_origin(ui, ""), ui);
        assert_eq!(
            notification_origin(
                "https://preview.example.org/",
                "https://canonical.example.org"
            ),
            ui
        );
        assert_eq!(notification_origin("", ui), ui);
    }
    #[test]
    fn pagination() {
        let mut q = Params::new();
        q.insert("page".to_string(), "last".to_string());
        assert_eq!(Page::from(&q, 0).ok().map(|p| p.num), Some(1));
        assert_eq!(Page::from(&q, 41).ok().map(|p| p.offset()), Some(40));
        q.insert("page".to_string(), "0".to_string());
        assert!(Page::from(&q, 5).is_err());
    }
}
