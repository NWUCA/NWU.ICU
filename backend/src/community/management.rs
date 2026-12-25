use super::*;
use board::{ANN, Draft};
const MODERATE: &str = "guestbook.moderate_reports";
const PUBLISH: &str = "guestbook.publish_announcements";
pub(super) async fn reports(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, MODERATE).await?;
    let status = param(&q, "status", "pending");
    let board = param(&q, "board", "");
    if !matches!(status, "pending" | "dismissed" | "removed") {
        return Err(err(400, "status", "invalid_status", "无效的举报状态"));
    }
    if !matches!(board, "" | "guestbook" | "announcement") {
        return Err(err(400, "board", "invalid_board", "无效的来源"));
    }
    let source =
        "FROM guestbook_guestbookreport g JOIN guestbook_guestbookentry e ON e.id=g.entry_id";
    let filter = "WHERE g.status=$1 AND ($2='' OR e.board=$2)";
    let count = query_scalar(&format!("SELECT count(*) {source} {filter}"))
        .bind(status)
        .bind(board)
        .fetch_one(&app.db)
        .await?;
    let p = Page::from(&q, count)?;
    let stmt=as_json(&format!("SELECT g.id,g.reason,g.detail,g.status,g.handling_note,g.created_at,g.handled_at,
        json_build_object('id',t.id,'username',t.username,'nickname',t.nickname) reporter,
        json_build_object('id',e.id,'board',e.board,'title',e.title,'is_deleted',e.is_deleted,'parent_id',e.parent_id,'root_id',e.root_id,
        'author',json_build_object('id',u.id,'username',u.username,'nickname',u.nickname),'content',e.content,'parent_content',p.content) entry
        {source} LEFT JOIN guestbook_guestbookentry p ON p.id=e.parent_id JOIN user_user u ON u.id=e.author_id JOIN user_user t ON t.id=g.reporter_id
        {filter} ORDER BY g.created_at DESC,g.id DESC LIMIT $3 OFFSET $4"));
    let mut rows: Vec<Value> = query_scalar(&stmt)
        .bind(status)
        .bind(board)
        .bind(p.size)
        .bind(p.offset())
        .fetch_all(&app.db)
        .await?;
    for item in &mut rows {
        for field in ["content", "parent_content"] {
            item["entry"][field] = json!(html::plain(
                item["entry"][field].as_str().unwrap_or_default()
            ))
        }
    }
    Ok(ok(p.contents(rows)))
}
pub(super) async fn resolve(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, MODERATE).await?;
    let mut tx = app.db.begin().await?;
    let ids = resolve_report(
        &mut tx,
        a.user,
        id,
        text(&data, "decision", 16)?,
        text(&data, "note", 500)?,
    )
    .await?;
    tx.commit().await?;
    Ok(ok(json!({"report_ids":ids})))
}
pub async fn resolve_report(
    conn: &mut PgConnection,
    user: i32,
    report_id: i64,
    decision: &str,
    note: &str,
) -> Result<Vec<i64>> {
    let note = note.trim();
    if note.is_empty() || note.chars().count() > 500 || note.contains('\0') {
        return Err(invalid("note"));
    }
    let status = match decision {
        "dismiss" => "dismissed",
        "remove" => "removed",
        _ => return Err(invalid("decision")),
    };
    let (id,board):(i64,String)=query_as("SELECT e.id,e.board FROM guestbook_guestbookentry e JOIN guestbook_guestbookreport g ON g.entry_id=e.id WHERE g.id=$1 FOR UPDATE OF e")
        .bind(report_id).fetch_optional(&mut *conn).await?.ok_or_else(||err(404,"report","report_conflict","举报不存在"))?;
    let title = if board == ANN {
        "公告栏举报处理结果"
    } else {
        "留言板举报处理结果"
    };
    let ids:Vec<i64>=query_scalar("WITH resolved AS (
        UPDATE guestbook_guestbookreport SET status=$1,handling_note=$2,handled_by_id=$3,handled_at=now()
        WHERE status='pending' AND entry_id=$4 AND (id=$5 OR $1='removed')
        AND EXISTS(SELECT FROM guestbook_guestbookreport WHERE id=$5 AND status='pending')
        RETURNING id,reporter_id,handling_note,handled_by_id,handled_at
        ), notices AS (
        INSERT INTO common_notification(dedupe_key,kind,recipient_id,actor_id,payload,created_at,updated_at)
        SELECT 'guestbook:report:'||id,'system',reporter_id,handled_by_id,
        jsonb_build_object('title',$6::text||' #'||id||CASE WHEN $1='removed' THEN ' · 已移除内容' ELSE ' · 已驳回' END,
            'content',handling_note,'datetime',handled_at),handled_at,handled_at FROM resolved
        ON CONFLICT(dedupe_key) DO UPDATE SET payload=excluded.payload,actor_id=excluded.actor_id,updated_at=excluded.updated_at,read_at=NULL
        ) SELECT id FROM resolved ORDER BY id")
        .bind(status).bind(note).bind(user).bind(id).bind(report_id).bind(title).fetch_all(&mut *conn).await?;
    if ids.is_empty() {
        return Err(err(409, "report", "report_conflict", "举报已经被处理"));
    }
    if status == "removed" {
        board::delete_entry(conn, id, false).await?;
    }
    Ok(ids)
}

const ROOTS: &str = "e.board=$1 AND e.parent_id IS NULL AND e.root_id IS NULL AND NOT e.is_deleted";
const ABOUT: &str = "SELECT id,content,update_time FROM common_about WHERE type='about' ORDER BY update_time DESC,id DESC LIMIT 1";
pub(super) async fn about(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    load_about(&mut *app.db.acquire().await?, "").await
}
async fn load_about(conn: &mut PgConnection, msg: &str) -> Result {
    let mut row = query_scalar::<_, Value>(&as_json(ABOUT))
        .fetch_optional(conn)
        .await?
        .unwrap_or_else(|| json!({"content":"","update_time":null}));
    extract(&mut row, "id");
    row["title"] = json!("关于本站");
    Ok(success(json!({"about":row}), msg))
}
pub(super) async fn edit_about(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let content = html::clean(&data, true)?;
    let mut tx = app.db.begin().await?;
    files::lock_file_lifecycle(&mut tx).await?;
    let previous = query_scalar::<_, Value>(&as_json(&format!("{ABOUT} FOR UPDATE")))
        .fetch_optional(&mut *tx)
        .await?
        .unwrap_or(Value::Null);
    if data.get("expected_update_time") != Some(&previous["update_time"]) {
        return Err(err(
            409,
            "about",
            "edit_conflict",
            "关于本站已被其他管理员修改，请核对最新内容后再保存。",
        ));
    }
    let before = previous["content"].as_str().unwrap_or_default();
    if before != content {
        files::check_references(&mut tx, &content, before, Some(a.user)).await?;
        if let Some(id) = previous["id"].as_i64() {
            query("UPDATE common_about SET content=$1,update_time=greatest(clock_timestamp(),update_time+interval '1 microsecond') WHERE id=$2")
                .bind(content)
                .bind(id)
                .execute(&mut *tx)
                .await?;
        } else {
            query("INSERT INTO common_about(title,type,weight,content,create_time,update_time) VALUES('关于本站','about',0,$1,now(),now())").bind(content).execute(&mut *tx).await?;
        }
    }
    let response = load_about(&mut tx, "关于本站已更新").await?;
    tx.commit().await?;
    Ok(response)
}
pub(super) async fn list(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let filter = match param(&q, "visibility", "") {
        "" => "",
        "hidden" => "AND NOT e.is_visible",
        "published" => "AND e.is_visible",
        _ => {
            return Err(err(
                400,
                "visibility",
                "invalid_visibility",
                "无效的公告可见性",
            ));
        }
    };
    // A concurrent edit can move the announcement to another page or hide it.
    // Let the editor retrieve that one current version with the same grants.
    let target = q
        .get("id")
        .map(|raw| {
            raw.parse::<i64>()
                .ok()
                .filter(|id| *id > 0)
                .ok_or_else(|| invalid("id"))
        })
        .transpose()?;
    let count = query_scalar(&format!(
        "SELECT count(*) FROM guestbook_guestbookentry e WHERE {ROOTS} {filter} AND ($2::bigint IS NULL OR e.id=$2)"
    ))
    .bind(ANN)
    .bind(target)
    .fetch_one(&app.db)
    .await?;
    let p = Page::from(&q, count)?;
    let stmt = as_json(&format!(
        "{} {ROOTS} {filter} AND ($5::bigint IS NULL OR e.id=$5) ORDER BY e.priority DESC,e.updated_at DESC,e.id DESC LIMIT $3 OFFSET $4",
        board::select()
    ));
    let mut rows: Vec<Value> = query_scalar(&stmt)
        .bind(ANN)
        .bind(a.user)
        .bind(p.size)
        .bind(p.offset())
        .bind(target)
        .fetch_all(&app.db)
        .await?;
    for row in &mut rows {
        board::serialize(&app, row)
    }
    Ok(ok(p.contents(rows)))
}

fn priority(data: &Value, allow_default: bool) -> Result<i16> {
    if allow_default && data.get("priority").is_none() {
        return Ok(0);
    }
    int(&data["priority"])
        .filter(|n| (-100..=100).contains(n))
        .map(|n| n as i16)
        .ok_or_else(|| invalid("priority"))
}
pub(super) async fn publish(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let content = html::clean(&data, true)?;
    let draft = Draft {
        board: ANN,
        title: text(&data, "title", 100)?,
        content: &content,
        priority: priority(&data, true)?,
        anonymous: false,
        submission: board::submission(&data)?,
        parent: None,
        root: None,
    };
    let mut tx = app.db.begin().await?;
    files::lock_file_lifecycle(&mut tx).await?;
    let (id, fresh) = board::insert(&mut tx, a.user, &draft, false).await?;
    if fresh {
        files::check_references(&mut tx, &content, "", Some(a.user)).await?;
        query("INSERT INTO common_notification(recipient_id,kind,dedupe_key,payload,created_at,updated_at)
            SELECT id,'system','announcement:publish:'||$1::bigint||':'||id,
            jsonb_build_object('source','announcement','guestbook',jsonb_build_object('root_id',$1::bigint),'datetime',now()),now(),now()
            FROM user_user ON CONFLICT DO NOTHING").bind(id).execute(&mut *tx).await?;
    }
    let entry = board::get_entry(&mut tx, &app, a.user, ANN, id).await?;
    tx.commit().await?;
    let output = json!({"entry":entry,"created":fresh});
    Ok(if fresh {
        created(output, "公告发布成功")
    } else {
        success(output, "公告发布成功")
    })
}

#[derive(sqlx::FromRow)]
struct Announcement {
    updated_at: Value,
    title: String,
    content: String,
    is_visible: bool,
    priority: i16,
}
async fn lock(conn: &mut PgConnection, id: i64, data: &Value) -> Result<Announcement> {
    let old: Announcement = query_as(&format!("SELECT title,content,is_visible,priority,to_jsonb(updated_at) AS updated_at FROM guestbook_guestbookentry e WHERE {ROOTS} AND id=$2 FOR UPDATE"))
        .bind(ANN).bind(id).fetch_optional(conn).await?.ok_or_else(||err(404,"announcement","not_found","公告不存在"))?;
    if data.get("expected_updated_at") != Some(&old.updated_at) {
        return Err(err(
            409,
            "announcement",
            "edit_conflict",
            "公告已被其他管理员修改，请核对最新公告后重试。",
        ));
    }
    Ok(old)
}
pub(super) async fn edit(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let title = text(&data, "title", 100)?;
    let content = html::clean(&data, true)?;
    let weight = priority(&data, false)?;
    let mut tx = app.db.begin().await?;
    files::lock_file_lifecycle(&mut tx).await?;
    let old = lock(&mut tx, id, &data).await?;
    if old.title != title || old.content != content || old.priority != weight {
        files::check_references(&mut tx, &content, &old.content, Some(a.user)).await?;
        query("UPDATE guestbook_guestbookentry SET title=$1,content=$2,priority=$3,updated_at=greatest(clock_timestamp(),updated_at+interval '1 microsecond') WHERE id=$4")
            .bind(title).bind(content).bind(weight).bind(id).execute(&mut *tx).await?;
    }
    let entry = board::get_entry(&mut tx, &app, a.user, ANN, id).await?;
    tx.commit().await?;
    Ok(success(json!({"entry":entry}), "公告已更新"))
}
pub(super) async fn visibility(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let visible = boolean(&data, "visible")?;
    let mut tx = app.db.begin().await?;
    if lock(&mut tx, id, &data).await?.is_visible != visible {
        query("UPDATE guestbook_guestbookentry SET is_visible=$1,updated_at=greatest(clock_timestamp(),updated_at+interval '1 microsecond') WHERE id=$2")
            .bind(visible)
            .bind(id)
            .execute(&mut *tx)
            .await?;
    }
    let entry = board::get_entry(&mut tx, &app, a.user, ANN, id).await?;
    tx.commit().await?;
    Ok(success(
        json!({"entry":entry}),
        if visible {
            "公告已显示"
        } else {
            "公告已隐藏"
        },
    ))
}
pub(super) async fn remove(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, PUBLISH).await?;
    let mut tx = app.db.begin().await?;
    if lock(&mut tx, id, &data).await?.is_visible {
        return Err(err(
            409,
            "announcement",
            "announcement_must_be_hidden",
            "请先隐藏公告再删除",
        ));
    }
    board::delete_entry(&mut tx, id, true).await?;
    tx.commit().await?;
    Ok(success(json!({"entry_id":id}), "公告已删除"))
}
