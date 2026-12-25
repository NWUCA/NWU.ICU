use super::*;
use chrono::Utc;
use uuid::Uuid;

pub(super) const ANN: &str = "announcement";
const GUEST: &str = "guestbook";
fn board(uri: &axum::http::Uri) -> &'static str {
    if uri.path().starts_with("/api/announcements/") {
        ANN
    } else {
        GUEST
    }
}
fn missing() -> ApiError {
    err(404, "entry", "not_found", "留言不存在")
}

const VISIBLE:&str="e.board=$1 AND ($1='guestbook' OR
    (e.parent_id IS NULL AND e.root_id IS NULL AND e.is_visible AND NOT e.is_deleted) OR
    EXISTS(SELECT FROM guestbook_guestbookentry root WHERE root.id=e.root_id AND root.board='announcement'
    AND root.parent_id IS NULL AND root.root_id IS NULL AND root.is_visible AND NOT root.is_deleted))";
pub(super) fn select() -> String {
    format!("SELECT e.id,e.root_id,e.parent_id,e.title,CASE WHEN e.is_deleted THEN '[内容已删除]' ELSE e.content END content,
        e.anonymous,e.is_deleted,e.created_at,e.updated_at,e.priority,e.is_visible,e.like_count,
        e.author_id=$2 is_me,EXISTS(SELECT FROM guestbook_guestbooklike l WHERE l.entry_id=e.id AND l.user_id=$2) liked_by_me,
        e.board='guestbook' AND e.parent_id IS NULL AND e.root_id IS NULL AND e.anonymous
            AND NOT e.is_deleted AND e.author_id=$2 AS can_reply_anonymously,
        (SELECT count(*) FROM guestbook_guestbookentry c WHERE c.parent_id=e.id) children_count,
        CASE WHEN e.parent_id IS NULL AND e.root_id IS NULL THEN (SELECT count(*) FROM guestbook_guestbookentry c WHERE c.root_id=e.id) END reply_count,
        CASE WHEN NOT e.anonymous THEN {AUTHOR} END person FROM guestbook_guestbookentry e JOIN user_user u ON u.id=e.author_id WHERE")
}
pub(super) fn person(app: &App, row: &mut Value) -> Value {
    let mut person = extract(row, "person");
    if row["anonymous"] == true {
        return json!({"id":null,"nickname":"匿名楼主","avatar":app.anonymous_avatar,"has_avatar":true});
    }
    author(app, &mut person);
    person
}
pub(super) fn serialize(app: &App, row: &mut Value) {
    row["author"] = person(app, row);
    if row["reply_count"].is_null() {
        row["reply_count"] = row["children_count"].clone()
    }
}

async fn page(app: &App, user: i32, kind: &str, q: &Params, parent: Option<i64>) -> Result {
    let order = if parent.is_some() {
        "e.created_at,e.id"
    } else if kind == ANN {
        "e.priority DESC,e.updated_at DESC,e.id DESC"
    } else {
        "e.created_at DESC,e.id DESC"
    };
    // Keep the count, last-page offset and results on one MVCC snapshot.
    let requested = Page::from(q, i64::MAX)?;
    let offset = (param(q, "page", "1") != "last").then(|| requested.offset());
    let condition = if parent.is_some() {
        "e.parent_id=$3"
    } else {
        "e.parent_id IS NULL AND $3::bigint IS NULL"
    };
    let visible = if kind == GUEST { "e.board=$1" } else { VISIBLE };
    let sql = format!(
        "WITH total AS (
        SELECT count(*) n FROM guestbook_guestbookentry e WHERE {visible} AND {condition}
    ) SELECT n, (SELECT coalesce(json_agg(card),'[]'::json) FROM (
        {} {visible} AND {condition} ORDER BY {order} LIMIT $4
        OFFSET coalesce($5::bigint, (SELECT ((n-1)/$4)*$4 FROM total))
    ) card) FROM total WHERE $3::bigint IS NULL OR EXISTS(
        SELECT FROM guestbook_guestbookentry e WHERE {visible} AND e.id=$3
    )",
        select()
    );
    let (count, sqlx::types::Json(mut rows)): (i64, sqlx::types::Json<Vec<Value>>) = query_as(&sql)
        .bind(kind)
        .bind(user)
        .bind(parent)
        .bind(requested.size)
        .bind(offset)
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(missing)?;
    let p = Page::from(q, count)?;
    for row in &mut rows {
        serialize(app, row)
    }
    Ok(ok(p.contents(rows)))
}
pub(super) async fn list(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
) -> Result {
    page(&app, a.user, board(&uri), &q, None).await
}
pub(super) async fn replies(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
    Path(id): Path<i64>,
) -> Result {
    page(&app, a.user, board(&uri), &q, Some(id)).await
}
pub(super) async fn detail(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
) -> Result {
    let stmt = as_json(&format!(
        "{} {VISIBLE} AND e.id=(SELECT coalesce(e.root_id,e.id) FROM guestbook_guestbookentry e WHERE {VISIBLE} AND e.id=$3)",
        select()
    ));
    let mut row = query_scalar(&stmt)
        .bind(board(&uri))
        .bind(a.user)
        .bind(id)
        .fetch_optional(&app.db)
        .await?
        .ok_or_else(missing)?;
    serialize(&app, &mut row);
    Ok(ok(json!({"entry":row})))
}
pub(super) async fn context(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
) -> Result {
    let stmt=as_json(&format!("WITH RECURSIVE chain AS (
        SELECT id,parent_id FROM guestbook_guestbookentry WHERE id=$3
        UNION SELECT e.id,e.parent_id FROM guestbook_guestbookentry e JOIN chain ON chain.parent_id=e.id)
        {} {VISIBLE} AND e.id IN (SELECT id FROM chain)",select()));
    let rows: Vec<Value> = query_scalar(&stmt)
        .bind(board(&uri))
        .bind(a.user)
        .bind(id)
        .fetch_all(&app.db)
        .await?;
    let mut map: HashMap<_, _> = rows
        .into_iter()
        .filter_map(|v| Some((v["id"].as_i64()?, v)))
        .collect();
    let mut path = Vec::new();
    let mut entries = Vec::new();
    let mut next = Some(id);
    while let Some(key) = next {
        let mut row = map.remove(&key).ok_or_else(missing)?;
        serialize(&app, &mut row);
        next = row["parent_id"].as_i64();
        path.push(key);
        entries.push(row);
    }
    path.reverse();
    entries.reverse();
    Ok(ok(
        json!({"root_id":path.first(),"path":path,"entries":entries}),
    ))
}
#[derive(sqlx::FromRow)]
struct Entry {
    id: i64,
    author_id: i32,
    anonymous: bool,
    root_id: Option<i64>,
    parent_id: Option<i64>,
    is_deleted: bool,
    like_count: i32,
}
impl Entry {
    fn root(&self) -> i64 {
        self.root_id.unwrap_or(self.id)
    }
    fn announcement(&self, kind: &str) -> bool {
        kind == ANN && self.parent_id.is_none() && self.root_id.is_none()
    }
}
async fn lock(conn: &mut PgConnection, kind: &str, id: i64) -> Result<Entry> {
    if kind == ANN {
        // The root lock synchronizes all descendant writes with visibility.
        query("SELECT id FROM guestbook_guestbookentry WHERE id=(SELECT coalesce(root_id,id) FROM guestbook_guestbookentry WHERE id=$1) FOR UPDATE")
            .bind(id).execute(&mut *conn).await?;
    }
    query_as(&format!("SELECT e.id,e.author_id,e.anonymous,e.root_id,e.parent_id,e.is_deleted,e.like_count FROM guestbook_guestbookentry e WHERE {VISIBLE} AND e.id=$2 FOR UPDATE"))
        .bind(kind).bind(id).fetch_optional(conn).await?.ok_or_else(missing)
}

// The parent is already locked. A nested reply needs a stable view of the
// original poster's anonymity until commit, even if the root is being removed.
async fn reply_visibility(
    conn: &mut PgConnection,
    parent: &Entry,
    kind: &str,
    user: i32,
    requested: Option<bool>,
) -> Result<(bool, bool)> {
    if requested == Some(false) {
        return Ok((false, parent.is_deleted));
    }
    let (owner, removed) = if kind != GUEST {
        (false, false)
    } else if let Some(root) = parent.root_id {
        query_as(
            "SELECT anonymous AND author_id=$2, is_deleted FROM guestbook_guestbookentry
            WHERE id=$1 AND board='guestbook' AND parent_id IS NULL AND root_id IS NULL FOR SHARE",
        )
        .bind(root)
        .bind(user)
        .fetch_optional(conn)
        .await?
        .ok_or_else(missing)?
    } else {
        (
            parent.parent_id.is_none() && parent.anonymous && parent.author_id == user,
            parent.is_deleted,
        )
    };
    if requested == Some(true) && !owner {
        return Err(err(
            400,
            "anonymous",
            "anonymous_reply_forbidden",
            "只有匿名留言的楼主可以在本帖匿名回复。",
        ));
    }
    // Never fall back to a public reply if the root was removed while the
    // editor was open. The insert path can still replay a successful request.
    Ok((owner, parent.is_deleted || (owner && removed)))
}

pub(super) struct Draft<'a> {
    pub board: &'a str,
    pub title: &'a str,
    pub content: &'a str,
    pub anonymous: bool,
    pub priority: i16,
    pub submission: Option<Uuid>,
    pub parent: Option<i64>,
    pub root: Option<i64>,
}
pub(super) fn submission(data: &Value) -> Result<Option<Uuid>> {
    data.get("submission_id")
        .map(|v| {
            v.as_str()
                .filter(|v| v.len() == 36)
                .and_then(|s| Uuid::parse_str(s).ok())
                .ok_or_else(|| invalid("submission_id"))
        })
        .transpose()
}
pub(super) async fn insert(
    conn: &mut PgConnection,
    user: i32,
    draft: &Draft<'_>,
    deleted: bool,
) -> Result<(i64, bool)> {
    if let Some(token) = draft.submission {
        query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))")
            .bind(token.to_string())
            .execute(&mut *conn)
            .await?;
        let prev:Option<(i64,bool,String)>=query_as("SELECT id,(parent_id IS NOT DISTINCT FROM $3 AND board=$4 AND title=$5 AND anonymous=$6 AND priority=$7),content
            FROM guestbook_guestbookentry WHERE author_id=$1 AND submission_id=$2")
            .bind(user).bind(token).bind(draft.parent).bind(draft.board).bind(draft.title).bind(draft.anonymous).bind(draft.priority).fetch_optional(&mut *conn).await?;
        if let Some((id, same, stored)) = prev {
            // Django left quotes unescaped in text nodes. Only reparse the
            // existing HTML for a retry whose other fields already match.
            if !same
                || (stored != draft.content
                    && !html::clean(
                        &json!({"content":stored}),
                        draft.board == ANN && draft.parent.is_none(),
                    )
                    .is_ok_and(|canonical| canonical == draft.content))
            {
                return Err(ApiError::body(
                    409,
                    json!({"detail":"这次提交已经发布，请刷新后再发布新内容。"}),
                ));
            }
            return Ok((id, false));
        }
    }
    if deleted {
        return Err(err(400, "entry", "deleted", "已删除内容不能继续回复"));
    }
    let id=query_scalar("INSERT INTO guestbook_guestbookentry(author_id,board,title,content,parent_id,root_id,anonymous,priority,submission_id,
        is_deleted,is_visible,like_count,created_at,updated_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,false,true,0,now(),now()) RETURNING id")
        .bind(user).bind(draft.board).bind(draft.title).bind(draft.content).bind(draft.parent).bind(draft.root).bind(draft.anonymous).bind(draft.priority).bind(draft.submission)
        .fetch_one(conn).await?;
    Ok((id, true))
}
pub(super) async fn get_entry(
    conn: &mut PgConnection,
    app: &App,
    user: i32,
    kind: &str,
    id: i64,
) -> Result<Value> {
    let mut row = query_scalar(&as_json(&format!("{} e.board=$1 AND e.id=$3", select())))
        .bind(kind)
        .bind(user)
        .bind(id)
        .fetch_one(conn)
        .await?;
    serialize(app, &mut row);
    Ok(row)
}
pub(super) async fn create(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Input(data): Input,
) -> Result {
    if board(&uri) == ANN {
        return Err(err(
            405,
            "auth",
            "management_required",
            "请通过管理员面板发布公告",
        ));
    }
    post_entry(&app, &a, GUEST, None, data).await
}
pub(super) async fn reply(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    // A stale browser must fail closed if the server rolls back to a version
    // that ignores the anonymous field on the regular replies endpoint.
    if uri.path().ends_with("/anonymous-replies/") && data["anonymous"] != true {
        return Err(invalid("anonymous"));
    }
    post_entry(&app, &a, board(&uri), Some(id), data).await
}
async fn post_entry(
    app: &App,
    a: &Actor,
    kind: &str,
    parent_id: Option<i64>,
    data: Value,
) -> Result {
    let user = a.login()?;
    auth::limit(
        app,
        a,
        if parent_id.is_some() {
            "reply_write"
        } else {
            "guestbook_write"
        },
    )
    .await?;
    let content = html::clean(&data, false)?;
    let requested = data
        .get("anonymous")
        .map(|_| boolean(&data, "anonymous"))
        .transpose()?;
    let mut tx = app.db.begin().await?;
    let parent = if let Some(id) = parent_id {
        Some(lock(&mut tx, kind, id).await?)
    } else {
        None
    };
    let (anonymous, deleted) = match &parent {
        Some(entry) => reply_visibility(&mut tx, entry, kind, user, requested).await?,
        None => (requested.unwrap_or(false), false),
    };
    let actor = (!anonymous).then_some(user);
    let draft = Draft {
        board: kind,
        title: "",
        content: &content,
        anonymous,
        priority: 0,
        submission: submission(&data)?,
        parent: parent_id,
        root: parent.as_ref().map(Entry::root),
    };
    let (id, fresh) = insert(&mut tx, user, &draft, deleted).await?;
    let mut entry = get_entry(&mut tx, app, user, kind, id).await?;
    let (event, title, path, message) = if let Some(p) = parent {
        extract(&mut entry, "reply_count");
        if fresh && p.author_id != user {
            interaction::notice(&mut tx,&format!("guestbook:reply:{id}:{}",p.author_id),"reply",p.author_id,actor,
                json!({"source":kind,"guestbook":{"root_id":p.root(),"entry_id":id,"target_id":p.id},
                  "reply":{"id":id},"created_by":entry["author"],"datetime":entry["created_at"]})).await?;
        }
        let (name, slug) = if kind == ANN {
            ("新公告回复", "announcements")
        } else {
            ("新留言回复", GUEST)
        };
        (
            "reply",
            name,
            format!("/{slug}/{}?focus={id}", p.root()),
            "回复发布成功",
        )
    } else {
        (
            "guestbook_entry",
            "新留言",
            format!("/guestbook/{id}"),
            "留言发布成功",
        )
    };
    tx.commit().await?;
    if fresh {
        notify_ops(
            app,
            actor,
            event,
            &format!("{title} #{id}"),
            if anonymous {
                "匿名发布: 是"
            } else {
                "匿名发布: 否"
            },
            &content,
            &path,
        )
        .await;
    }
    Ok(created(json!({"entry":entry}), message))
}

pub async fn delete_entry(conn: &mut PgConnection, id: i64, announcement_root: bool) -> Result<()> {
    query("UPDATE guestbook_guestbookentry SET is_deleted=true,deleted_at=coalesce(deleted_at,now()) WHERE id=$1").bind(id).execute(&mut *conn).await?;
    let sql = if announcement_root {
        "DELETE FROM common_notification WHERE payload->>'source'='announcement' AND payload#>>'{guestbook,root_id}'=$1"
    } else {
        "DELETE FROM common_notification WHERE payload->>'source' IN ('guestbook','announcement')
        AND (payload#>>'{guestbook,entry_id}'=$1 OR payload#>>'{guestbook,target_id}'=$1)"
    };
    query(sql).bind(id.to_string()).execute(conn).await?;
    Ok(())
}
pub(super) async fn remove(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
) -> Result {
    let user = a.login()?;
    let kind = board(&uri);
    let mut tx = app.db.begin().await?;
    let entry = lock(&mut tx, kind, id).await?;
    if entry.announcement(kind) {
        return Err(err(
            403,
            "auth",
            "management_required",
            "公告只能通过管理员后台删除",
        ));
    }
    if entry.author_id != user {
        return Err(err(403, "auth", "auth_error", "无权删除此内容"));
    }
    delete_entry(&mut tx, id, false).await?;
    tx.commit().await?;
    Ok(success(
        json!({"entry_id":id}),
        if kind == ANN {
            "公告已删除"
        } else {
            "留言已删除"
        },
    ))
}
pub(super) async fn like(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "interaction").await?;
    let kind = board(&uri);
    let mut tx = app.db.begin().await?;
    let entry = lock(&mut tx, kind, id).await?;
    if entry.is_deleted {
        return Err(err(400, "entry", "deleted", "已删除内容不能点赞"));
    }
    let liked = boolean(&data, "liked")?;
    let sql = if liked {
        "INSERT INTO guestbook_guestbooklike(entry_id,user_id,created_at) VALUES($1,$2,now()) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM guestbook_guestbooklike WHERE entry_id=$1 AND user_id=$2"
    };
    let mut count = entry.like_count;
    if query(sql)
        .bind(id)
        .bind(user)
        .execute(&mut *tx)
        .await?
        .rows_affected()
        > 0
    {
        count=query_scalar("UPDATE guestbook_guestbookentry SET like_count=greatest(0,like_count+$2) WHERE id=$1 RETURNING like_count")
            .bind(id).bind(if liked{1i32}else{-1}).fetch_one(&mut *tx).await?;
        let owner = entry.author_id;
        let key = format!("guestbook:like:{id}:{owner}");
        let payload = json!({"source":kind,"guestbook":{"root_id":entry.root(),"entry_id":id},"like":{"like":count,"dislike":0},
            "datetime":(Utc::now()+chrono::Duration::hours(8)).naive_utc()});
        if liked && user != owner {
            interaction::notice(&mut tx, &key, "like", owner, None, payload).await?;
        } else if query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM guestbook_guestbooklike WHERE entry_id=$1 AND user_id<>$2)",
        )
        .bind(id)
        .bind(owner)
        .fetch_one(&mut *tx)
        .await?
        {
            query("UPDATE common_notification SET payload=$2 WHERE dedupe_key=$1")
                .bind(key)
                .bind(payload)
                .execute(&mut *tx)
                .await?;
        } else {
            query("DELETE FROM common_notification WHERE dedupe_key=$1")
                .bind(key)
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(ok(json!({"liked":liked,"like_count":count})))
}

pub(super) async fn report(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Path(id): Path<i64>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "interaction").await?;
    let kind = board(&uri);
    let mut tx = app.db.begin().await?;
    let entry = lock(&mut tx, kind, id).await?;
    if entry.announcement(kind) {
        return Err(err(403, "auth", "auth_error", "公告不能被举报"));
    }
    if entry.is_deleted {
        return Err(missing());
    }
    let reason = data["reason"]
        .as_str()
        .filter(|s| matches!(*s, "spam" | "abuse" | "privacy" | "other"))
        .ok_or_else(|| invalid("reason"))?;
    let detail = data["detail"].as_str().unwrap_or_default().trim();
    if detail.chars().count() > 500 || detail.contains('\0') {
        return Err(invalid("detail"));
    }
    let report:Option<i64>=query_scalar("INSERT INTO guestbook_guestbookreport(entry_id,reporter_id,reason,detail,status,handling_note,created_at)
        VALUES($1,$2,$3,$4,'pending','',now()) ON CONFLICT DO NOTHING RETURNING id").bind(id).bind(user).bind(reason).bind(detail).fetch_optional(&mut *tx).await?;
    let response = if let Some(report) = report {
        created(json!({"created":true,"report_id":report}), "举报已提交")
    } else {
        let prior: i64 = query_scalar(
            "SELECT id FROM guestbook_guestbookreport WHERE entry_id=$1 AND reporter_id=$2",
        )
        .bind(id)
        .bind(user)
        .fetch_one(&mut *tx)
        .await?;
        success(
            json!({"created":false,"report_id":prior}),
            "你已经举报过此内容",
        )
    };
    tx.commit().await?;
    Ok(response)
}
