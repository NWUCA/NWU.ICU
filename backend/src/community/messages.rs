use super::*;

pub(super) async fn unread(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    let (direct,system,likes,replies):(i64,i64,i64,i64)=query_as(
        "SELECT (SELECT count(*) FROM common_directmessage m JOIN common_conversationparticipant p ON p.conversation_id=m.conversation_id
        WHERE p.user_id=$1 AND m.sender_id<>$1 AND m.id>p.last_read_message_id),
        count(*) FILTER(WHERE kind='system'),count(*) FILTER(WHERE kind='like'),count(*) FILTER(WHERE kind='reply')
        FROM common_notification WHERE recipient_id=$1 AND read_at IS NULL").bind(a.login()?).fetch_one(&app.db).await?;
    Ok(ok(
        json!({"unread":{"user":direct,"system":system,"like":likes,"reply":replies},"total":direct+system+likes+replies}),
    ))
}
pub(super) async fn conversations(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    let user = a.login()?;
    let count =
        query_scalar("SELECT count(*) FROM common_conversationparticipant WHERE user_id=$1")
            .bind(user)
            .fetch_one(&app.db)
            .await?;
    let p = Page::from(&q, count)?;
    let stmt=as_json(&format!("SELECT c.id conversation_id,{AUTHOR} chatter,
        json_build_object('id',d.id,'content',coalesce(d.content,''),'datetime',d.created_at) last_message,
        (SELECT count(*) FROM common_directmessage m WHERE m.conversation_id=c.id AND m.sender_id<>$1 AND m.id>p.last_read_message_id) unread_count
        FROM common_conversationparticipant p JOIN common_conversation c ON p.conversation_id=c.id
        JOIN user_user u ON u.id=CASE WHEN c.user_low_id=$1 THEN c.user_high_id ELSE c.user_low_id END
        LEFT JOIN common_directmessage d ON d.id=c.last_message_id WHERE p.user_id=$1 ORDER BY c.last_message_id DESC,c.id DESC LIMIT $2 OFFSET $3"));
    let mut rows: Vec<Value> = query_scalar(&stmt)
        .bind(user)
        .bind(p.size)
        .bind(p.offset())
        .fetch_all(&app.db)
        .await?;
    for row in &mut rows {
        author(&app, &mut row["chatter"])
    }
    Ok(ok(p.contents(rows)))
}
fn missing() -> ApiError {
    err(404, "chat", "chat_not_exist", "站内信不存在")
}

struct Cursor {
    size: i64,
    after: bool,
    bound: i32,
    start_unread: bool,
    include_count: bool,
}
impl Cursor {
    fn parse(q: &Params) -> Result<Self> {
        let parse = |key: &str| {
            q.get(key)
                .map(|v| {
                    v.parse::<i32>()
                        .ok()
                        .filter(|&x| x > 0)
                        .ok_or_else(|| invalid(key))
                })
                .transpose()
        };
        let size = parse("page_size")?.unwrap_or(10);
        if size > 100 {
            return Err(invalid("page_size"));
        }
        let before = parse("before_id")?;
        let after = parse("after_id")?;
        let last = parse("last_message_id")?;
        let order = param(q, "order", "before");
        if !matches!(order, "before" | "after") {
            return Err(invalid("order"));
        }
        if before.is_some() && after.is_some() {
            return Err(err(
                400,
                "non_field_errors",
                "invalid",
                "before_id and after_id are mutually exclusive.",
            ));
        }
        let forward = after.is_some() || (before.is_none() && order == "after" && last.is_some());
        let bound = after.or(before).or(last).unwrap_or(0);
        let start_unread = match q.get("start").map(String::as_str) {
            None => false,
            Some("unread") if bound == 0 && !q.contains_key("order") => true,
            _ => return Err(invalid("start")),
        };
        let include_count = match param(q, "include_count", "true") {
            "true" => true,
            "false" if after.is_some() => false,
            _ => return Err(invalid("include_count")),
        };
        Ok(Self {
            size: i64::from(size),
            after: forward,
            bound,
            start_unread,
            include_count,
        })
    }
}

#[derive(sqlx::FromRow)]
struct ChatState {
    id: i32,
    earliest: Option<i32>,
    latest: i32,
    count: Option<i64>,
    last_read: i64,
    first_unread: Option<i32>,
    unread_count: i64,
}

// Read both ends and the participant's progress in one snapshot. Polls can
// skip counting the entire history while still detecting reads on other devices.
async fn chat_state<'e>(
    db: impl sqlx::Executor<'e, Database = sqlx::Postgres>,
    user: i32,
    other: i32,
    include_count: bool,
) -> Result<Option<ChatState>> {
    Ok(query_as(
        "SELECT c.id, coalesce(c.last_message_id,0) AS latest,
            (SELECT min(id) FROM common_directmessage WHERE conversation_id=c.id) AS earliest,
            CASE WHEN $3 THEN (SELECT count(*) FROM common_directmessage WHERE conversation_id=c.id) END AS count,
            coalesce(p.last_read_message_id,0) AS last_read, unread.first_unread, unread.unread_count
        FROM common_conversation c
        LEFT JOIN common_conversationparticipant p ON p.conversation_id=c.id AND p.user_id=$1
        CROSS JOIN LATERAL (
            SELECT min(m.id) AS first_unread, count(*) AS unread_count
            FROM common_directmessage m
            WHERE m.conversation_id=c.id AND m.sender_id=$2
                AND m.id>coalesce(p.last_read_message_id,0) AND m.id<=c.last_message_id
        ) unread
        WHERE c.user_low_id=least($1,$2) AND c.user_high_id=greatest($1,$2)",
    )
    .bind(user)
    .bind(other)
    .bind(include_count)
    .fetch_optional(db)
    .await?)
}

pub(super) async fn chat(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(other): Path<i32>,
    Query(q): Query<Params>,
) -> Result {
    let user = a.login()?;
    let cursor = Cursor::parse(&q)?;
    let Some(state) = chat_state(&app.db, user, other, cursor.include_count).await? else {
        if !query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM user_user WHERE id=$1)")
            .bind(other)
            .fetch_one(&app.db)
            .await?
        {
            return Err(err(404, "user", "user_not_exist", "目标用户不存在"));
        }
        return Err(missing());
    };
    let start = state.first_unread.filter(|_| cursor.start_unread);
    // Find at most one page from the first unread, then read backwards from
    // its end. A short unread tail gets older context without a second page.
    let (bound, clause) = if let Some(first) = start {
        (
            first,
            "m.id <= (SELECT max(id) FROM (
            SELECT id FROM common_directmessage
            WHERE conversation_id=$1 AND id BETWEEN $3 AND $2 ORDER BY id LIMIT $4
        ) page) ORDER BY m.id DESC",
        )
    } else if cursor.after {
        (cursor.bound, "m.id>$3 ORDER BY m.id")
    } else {
        // Keep a plain index range even when PostgreSQL reuses a generic
        // plan. An absent cursor starts at the inclusive high-water mark.
        let end = if cursor.bound == 0 {
            state.latest
        } else {
            cursor.bound - 1
        };
        (end, "m.id<=$3 ORDER BY m.id DESC")
    };
    // Never leak messages committed after the reported high-water mark.
    let stmt=as_json(&format!("SELECT m.id,m.content,m.created_at AS datetime,{AUTHOR} chatter
        FROM common_directmessage m JOIN user_user u ON u.id=m.sender_id WHERE m.conversation_id=$1 AND m.id<=$2 AND {clause} LIMIT $4"));
    let mut rows: Vec<Value> = if cursor.after && bound >= state.latest {
        Vec::new()
    } else {
        query_scalar(&stmt)
            .bind(state.id)
            .bind(state.latest)
            .bind(bound)
            .bind(cursor.size)
            .fetch_all(&app.db)
            .await?
    };
    if !cursor.after {
        rows.reverse()
    }
    for row in &mut rows {
        author(&app, &mut row["chatter"])
    }
    // An empty directional page is beyond the corresponding end of the chat.
    let has_older = state
        .earliest
        .is_some_and(|id| rows.first().map_or(cursor.after, |row| row["id"] != id));
    let has_newer = state.latest > 0
        && rows
            .last()
            .map_or(!cursor.after, |row| row["id"] != state.latest);
    let more = if cursor.after || start.is_some() {
        has_newer
    } else {
        has_older
    };
    Ok(ok(json!({
        "conversation_id": state.id, "count": state.count, "results": rows,
        "has_more": more, "has_older": has_older, "has_newer": has_newer,
        "before_id": rows.first().map(|v| &v["id"]), "after_id": rows.last().map(|v| &v["id"]),
        "snapshot_latest_message_id": state.latest, "last_read_message_id": state.last_read,
        "first_unread_id": state.first_unread, "unread_count": state.unread_count,
    })))
}

pub(super) async fn send(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "message_write").await?;
    let receiver = id(&data, "receiver", false)?;
    if data.get("classify").is_some_and(|v| v != "user") {
        return Err(invalid("classify"));
    }
    let content = text(&data, "content", 500)?;
    if receiver == user {
        return Err(err(
            400,
            "user",
            "cannot_send_message_to_self",
            "不能给自己发送站内信",
        ));
    }
    let (low, high) = (user.min(receiver), user.max(receiver));
    let submission = submission::Submission::new(&data, user, "message", receiver, 0, content)?;
    let mut tx = app.db.begin().await?;
    if let Some(previous) = submission.previous(&mut tx).await? {
        return Ok(created(previous, ""));
    }
    // The unique pair is also the serialization point for message order.
    let conv:i32=query_scalar("INSERT INTO common_conversation(user_low_id,user_high_id)
        SELECT $1,$2 WHERE EXISTS(SELECT FROM user_user WHERE id=$3)
        ON CONFLICT(user_low_id,user_high_id) DO UPDATE SET user_low_id=excluded.user_low_id RETURNING id")
        .bind(low).bind(high).bind(receiver).fetch_optional(&mut *tx).await?.ok_or_else(||err(400,"user","user_not_exist","目标用户不存在"))?;
    query(
        "INSERT INTO common_conversationparticipant(conversation_id,user_id,last_read_message_id)
        VALUES($1,$2,0),($1,$3,0) ON CONFLICT DO NOTHING",
    )
    .bind(conv)
    .bind(low)
    .bind(high)
    .execute(&mut *tx)
    .await?;
    let output=query_scalar("WITH sent AS (
        INSERT INTO common_directmessage(conversation_id,sender_id,content,created_at)
        VALUES($1,$2,$3,clock_timestamp()) RETURNING id,created_at)
        UPDATE common_conversation c SET last_message_id=sent.id FROM sent WHERE c.id=$1
        RETURNING json_build_object('message',sent.id,'conversation_id',c.id,'datetime',sent.created_at)")
        .bind(conv).bind(user).bind(content).fetch_one(&mut *tx).await?;
    submission.save(&mut tx, &output).await?;
    tx.commit().await?;
    Ok(created(output, ""))
}
pub(super) async fn read_chat(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(other): Path<i32>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    let through = id(&data, "through_message_id", true)?;
    let mut tx = app.db.begin().await?;
    let changed=query("INSERT INTO common_conversationparticipant AS p(conversation_id,user_id,last_read_message_id)
        SELECT c.id,$3,$4 FROM common_conversation c WHERE user_low_id=$1 AND user_high_id=$2 AND
        ($4=0 OR EXISTS(SELECT FROM common_directmessage m WHERE m.id=$4 AND m.conversation_id=c.id))
        ON CONFLICT(conversation_id,user_id) DO UPDATE SET last_read_message_id=greatest(p.last_read_message_id,excluded.last_read_message_id)")
        .bind(user.min(other)).bind(user.max(other)).bind(user).bind(through).execute(&mut *tx).await?;
    if changed.rows_affected() == 0 {
        return Err(missing());
    }
    // The upsert may have waited for a later receipt on another device.
    // Take a fresh snapshot while we still hold the participant row lock.
    let state = chat_state(&mut *tx, user, other, false)
        .await?
        .ok_or_else(missing)?;
    tx.commit().await?;
    Ok(ok(json!({
        "through_message_id": through, "last_read_message_id": state.last_read,
        "unread_count": state.unread_count, "snapshot_latest_message_id": state.latest,
    })))
}
pub(super) async fn read_notices(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    let raw = data["ids"]
        .as_array()
        .filter(|v| (1..=100).contains(&v.len()))
        .ok_or_else(|| invalid("ids"))?;
    let ids = raw
        .iter()
        .map(|v| int(v).filter(|&x| x > 0).ok_or_else(|| invalid("ids")))
        .collect::<Result<Vec<_>>>()?;
    let versions = data.get("versions");
    if let Some(value) = versions {
        let map = value.as_object().ok_or_else(|| invalid("versions"))?;
        if map.len() != ids.len()
            || !ids.iter().all(|id| {
                map.get(&id.to_string())
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.parse::<i64>().is_ok())
            })
        {
            return Err(invalid("versions"));
        }
    }
    // Compare in the UPDATE so a new vote committed while this request
    // waits for the row lock cannot be cleared by an older receipt.
    // Legacy clients only know the ID, safe until the first aggregation.
    let updated = query(
        "UPDATE common_notification SET read_at=now()
        WHERE recipient_id=$1 AND read_at IS NULL AND id=ANY($2)
        AND CASE WHEN $3::jsonb IS NULL THEN kind<>'like' OR created_at=updated_at
        ELSE ($3->>id::text)=(extract(epoch FROM updated_at)*1000000)::bigint::text END",
    )
    .bind(user)
    .bind(ids)
    .bind(versions)
    .execute(&app.db)
    .await?
    .rows_affected();
    Ok(ok(json!({"updated":updated})))
}

pub(super) async fn notices(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
) -> Result {
    let user = a.login()?;
    let kind = uri
        .path()
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or_default();
    let count =
        query_scalar("SELECT count(*) FROM common_notification WHERE recipient_id=$1 AND kind=$2")
            .bind(user)
            .bind(kind)
            .fetch_one(&app.db)
            .await?;
    let p = Page::from(&q, count)?;
    // Hydrate from the current source after pagination; malformed historical
    // references should only affect that item, never the entire inbox.
    let (extra,join)=match kind{
        "reply"=>(format!(",e.id eid,e.content,e.is_deleted,e.anonymous,coalesce(root.is_visible AND NOT root.is_deleted,e.is_visible) visible,CASE WHEN NOT e.anonymous THEN {AUTHOR} END person"),
            "LEFT JOIN guestbook_guestbookentry e ON n.payload->>'source'=e.board AND e.id=CASE
             WHEN pg_input_is_valid(n.payload#>>'{guestbook,entry_id}','bigint') THEN (n.payload#>>'{guestbook,entry_id}')::bigint END
             LEFT JOIN guestbook_guestbookentry root ON root.id=e.root_id LEFT JOIN user_user u ON u.id=e.author_id"),
        "system"=>(",e.id eid,e.content,e.title,e.is_deleted,e.is_visible visible,b.id bid,b.enabled,b.title btitle,b.content bcontent".to_string(),
            "LEFT JOIN guestbook_guestbookentry e ON n.payload->>'source'='announcement' AND e.board='announcement'
             AND e.parent_id IS NULL AND e.root_id IS NULL AND e.id=CASE WHEN pg_input_is_valid(n.payload#>>'{guestbook,root_id}','bigint')
             THEN (n.payload#>>'{guestbook,root_id}')::bigint END
             LEFT JOIN common_bulletin b ON n.payload->>'source'='bulletin' AND b.id=CASE WHEN pg_input_is_valid(n.payload#>>'{bulletin,id}','integer')
             THEN (n.payload#>>'{bulletin,id}')::integer END"),
        "like"=>(",(extract(epoch FROM n.updated_at)*1000000)::bigint::text AS version,
            CASE n.payload#>>'{raw_info,raw_post,classify}'
            WHEN 'review' THEN NOT EXISTS (SELECT FROM course_assessment_review WHERE id=t.id AND NOT is_deleted)
            WHEN 'reply' THEN NOT EXISTS (SELECT FROM course_assessment_reviewreply WHERE id=t.id AND NOT is_deleted)
            END target_deleted".to_owned(),
            "CROSS JOIN LATERAL (SELECT CASE WHEN pg_input_is_valid(n.payload#>>'{raw_info,raw_post,id}','integer')
             THEN (n.payload#>>'{raw_info,raw_post,id}')::integer END id) t"),
        _=>(String::new(),"")
    };
    let stmt=as_json(&format!("SELECT n.id,n.payload,n.updated_at,n.read_at IS NULL AS unread {extra} FROM
        (SELECT id,payload,updated_at,read_at FROM common_notification WHERE recipient_id=$1 AND kind=$2
        ORDER BY updated_at DESC,id DESC LIMIT $3 OFFSET $4) n {join} ORDER BY n.updated_at DESC,n.id DESC"));
    let rows: Vec<Value> = query_scalar(&stmt)
        .bind(user)
        .bind(kind)
        .bind(p.size)
        .bind(p.offset())
        .fetch_all(&app.db)
        .await?;
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| hydrate(&app, kind, row))
        .collect();
    Ok(ok(p.contents(items)))
}
fn hydrate(app: &App, kind: &str, mut row: Value) -> Value {
    let mut item = extract(&mut row, "payload");
    if !item.is_object() {
        item = json!({})
    }
    item["id"] = extract(&mut row, "id");
    item["unread"] = extract(&mut row, "unread");
    if kind == "like" {
        item["version"] = extract(&mut row, "version");
        if row["target_deleted"] == true {
            item["target_deleted"] = json!(true);
        }
    }
    // Older Shanghai-local wall times have no timezone. Use the underlying
    // event timestamp for those records, keeping explicit offsets intact.
    if item["datetime"]
        .as_str()
        .is_none_or(|s| chrono::DateTime::parse_from_rfc3339(s).is_err())
    {
        item["datetime"] = extract(&mut row, "updated_at")
    }
    match (kind, item["source"].as_str()) {
        ("reply", Some("announcement" | "guestbook")) => {
            let content = if row["visible"] == false && item["source"] == "announcement" {
                json!("[公告已隐藏]")
            } else if row["eid"].is_null() || row["is_deleted"] == true {
                json!("[内容已删除]")
            } else {
                extract(&mut row, "content")
            };
            item["reply"] = json!({"id":item["guestbook"]["entry_id"],"content":content});
            if !row["eid"].is_null() {
                item["created_by"] = board::person(app, &mut row)
            }
        }
        ("system", Some("announcement" | "bulletin")) => {
            extract(&mut item, "target_url");
            extract(&mut item, "created_by");
            item["title"] = json!("系统通知");
            item["content"] = json!("[公告已删除]");
            if item["source"] == "bulletin" && !row["bid"].is_null() {
                if row["enabled"] == true {
                    item["title"] = extract(&mut row, "btitle");
                    item["content"] = extract(&mut row, "bcontent");
                } else {
                    item["content"] = json!("[公告已隐藏]")
                }
            } else if item["source"] == "announcement"
                && !row["eid"].is_null()
                && row["is_deleted"] == false
            {
                if row["visible"] == true {
                    item["title"] = extract(&mut row, "title");
                    item["content"] = extract(&mut row, "content");
                    item["target_url"] = json!(format!("/announcements/{}", row["eid"]));
                } else {
                    item["content"] = json!("[公告已隐藏]")
                }
            }
        }
        _ => {}
    }
    item
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cursors() {
        let mut q = Params::from([("after_id".into(), "13".into())]);
        assert!(Cursor::parse(&q).is_ok_and(|c| c.bound == 13 && c.after));
        q.insert("before_id".into(), "2".into());
        assert!(Cursor::parse(&q).is_err());
    }
}
