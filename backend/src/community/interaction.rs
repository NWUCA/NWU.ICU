use super::*;

struct Target {
    course_id: i32,
    course_name: String,
    owner: i32,
    raw: Value,
}
impl Target {
    fn course(&self) -> Value {
        json!({"id":self.course_id,"name":self.course_name})
    }
}

// Every mutation of a thread acquires the review first. This serializes
// author deletion against child creation, voting and notification upserts.
async fn lock_target(
    conn: &mut PgConnection,
    review: i32,
    reply: i32,
    voting: bool,
) -> Result<Target> {
    let (course_id,course_name,mut owner,mut content,deleted):(i32,String,i32,String,bool)=query_as("SELECT v.course_id,c.name,v.created_by_id,v.content,v.is_deleted
        FROM course_assessment_review v JOIN course_assessment_course c ON c.id=v.course_id WHERE v.id=$1 FOR UPDATE OF v")
        .bind(review).fetch_optional(&mut *conn).await?.ok_or_else(||err(400,if voting{"review"}else{"course"},"review_not_exist","课程评价不存在"))?;
    let (kind, id) = if reply != 0 {
        let (parent,user,body):(i32,i32,String)=query_as("SELECT review_id,created_by_id,content FROM course_assessment_reviewreply WHERE id=$1 AND NOT is_deleted FOR UPDATE")
            .bind(reply).fetch_optional(conn).await?.ok_or_else(||if voting{err(400,"reply","reply_not_exist","课程评价回复不存在")}else{err(400,"reply","review_not_exist","课程评价不存在")})?;
        if parent != review {
            return Err(err(400, "reply", "wrong_parent_id", "错误的父评论ID"));
        }
        owner = user;
        content = body;
        ("reply", reply)
    } else {
        if deleted {
            return Err(err(400, "review", "review_not_exist", "课程评价不存在"));
        }
        ("review", review)
    };
    Ok(Target {
        course_id,
        course_name,
        owner,
        raw: json!({"classify":kind,"id":id,"content":content}),
    })
}

pub(super) async fn notice(
    conn: &mut PgConnection,
    key: &str,
    kind: &str,
    recipient: i32,
    actor: Option<i32>,
    payload: Value,
) -> Result<()> {
    query("INSERT INTO common_notification(dedupe_key,kind,recipient_id,actor_id,payload,created_at,updated_at)
        VALUES($1,$2,$3,$4,$5,now(),now()) ON CONFLICT(dedupe_key) DO UPDATE SET payload=excluded.payload,
        actor_id=excluded.actor_id,updated_at=greatest(clock_timestamp(),common_notification.updated_at+interval '1 microsecond'),read_at=NULL")
        .bind(key).bind(kind).bind(recipient).bind(actor).bind(payload).execute(conn).await?;
    Ok(())
}
pub(super) async fn redact(conn: &mut PgConnection, owner: i32, id: i32, kind: &str) -> Result<()> {
    query(r#"UPDATE common_notification SET payload=CASE WHEN payload ? 'raw_post'
        THEN jsonb_set(payload,'{raw_post,content}','"内容已被删除"')
        ELSE jsonb_set(payload,'{raw_info,raw_post,content}','"内容已被删除"') END
        WHERE recipient_id=$1 AND kind IN ('reply','like') AND
        coalesce(payload->'raw_post',payload#>'{raw_info,raw_post}') @> jsonb_build_object('classify',$3::text,'id',$2::int)"#)
        .bind(owner).bind(id).bind(kind).execute(conn).await?;
    Ok(())
}
pub(super) async fn reply(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "reply_write").await?;
    let content = text(&data, "content", 2000)?;
    let review = id(&data, "review_id", false)?;
    let parent = id(&data, "parent_id", true)?;
    let submission = submission::Submission::new(&data, user, "reply", review, parent, content)?;
    let mut tx = app.db.begin().await?;
    if let Some(previous) = submission.previous(&mut tx).await? {
        return Ok(created(previous, "成功创建课程评价回复"));
    }
    let target = lock_target(&mut tx, review, parent, false).await?;
    let (id, time): (i32, chrono::DateTime<chrono::Utc>) = query_as(
        "INSERT INTO course_assessment_reviewreply
        (review_id,parent_id,created_by_id,content,create_time,is_deleted,like_count,dislike_count)
        VALUES($1,nullif($2,0),$3,$4,now(),false,0,0) RETURNING id,create_time",
    )
    .bind(review)
    .bind(parent)
    .bind(user)
    .bind(content)
    .fetch_one(&mut *tx)
    .await?;
    // The review lock serializes inserts. Deleted placeholders keep their
    // floors, just as in the paginated and targeted reply queries.
    let floor: i64 = query_scalar(
        "SELECT count(*) FROM course_assessment_reviewreply WHERE review_id=$1 AND id<=$2",
    )
    .bind(review)
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    if target.owner != user {
        let mut person: Value =
            query_scalar(&format!("SELECT {AUTHOR} FROM user_user u WHERE u.id=$1"))
                .bind(user)
                .fetch_one(&mut *tx)
                .await?;
        author(&app, &mut person);
        notice(&mut tx,&format!("reply:{id}:{}",target.owner),"reply",target.owner,Some(user),
            json!({"reply":{"id":id,"content":content},"created_by":person,"datetime":time,"course":target.course(),"raw_post":target.raw})).await?;
    }
    let output = json!({"reply_id":id,"floor_number":floor,"created_time":time});
    submission.save(&mut tx, &output).await?;
    tx.commit().await?;
    notify_ops(
        &app,
        Some(user),
        "reply",
        &format!("新课程评价回复 #{id}"),
        &format!(
            "课程: {} (ID {})\n评价: #{review}",
            target.course_name, target.course_id
        ),
        content,
        &format!("/review/course/{}", target.course_id),
    )
    .await;
    Ok(created(output, "成功创建课程评价回复"))
}
pub(super) async fn delete(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    a.login()?;
    let mut tx = app.db.begin().await?;
    remove_reply_in(
        &mut tx,
        &a,
        id(&data, "review_id", false)?,
        id(&data, "reply_id", false)?,
        false,
    )
    .await?;
    tx.commit().await?;
    Ok(success(json!({}), "成功删除课程评价回复"))
}
pub async fn remove_reply_in(
    tx: &mut PgConnection,
    actor: &Actor,
    review_id: i32,
    reply_id: i32,
    moderate: bool,
) -> Result<()> {
    let user = actor.login()?;
    let owner: i32 =
        query_scalar("SELECT created_by_id FROM course_assessment_review WHERE id=$1 FOR UPDATE")
            .bind(review_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or_else(|| err(404, "review", "review_not_exist", "课程评价不存在"))?;
    let (parent,author):(Option<i32>,i32)=query_as("UPDATE course_assessment_reviewreply SET is_deleted=true,deleted_at=now()
        WHERE id=$1 AND review_id=$2 AND (created_by_id=$3 OR $4) AND NOT is_deleted RETURNING parent_id,created_by_id")
        .bind(reply_id).bind(review_id).bind(user).bind(moderate&&actor.staff&&actor.superuser).fetch_optional(&mut *tx).await?
        .ok_or_else(||err(404,"review","reply_not_exist","课程评价回复不存在"))?;
    redact(tx, author, reply_id, "reply").await?;
    let recipient = if let Some(parent) = parent {
        query_scalar("SELECT created_by_id FROM course_assessment_reviewreply WHERE id=$1")
            .bind(parent)
            .fetch_one(&mut *tx)
            .await?
    } else {
        owner
    };
    query("DELETE FROM common_notification WHERE dedupe_key=$1")
        .bind(format!("reply:{reply_id}:{recipient}"))
        .execute(&mut *tx)
        .await?;
    Ok(())
}
fn parse_vote(data: &Value, key: &str) -> Result<i16> {
    match int(&data[key]) {
        Some(1) => Ok(1),
        Some(-1) => Ok(-1),
        _ => Err(err(400, key, "operation_error", "操作错误")),
    }
}
// New clients send the intended state, so a retry or a second open tab
// cannot toggle a successful vote back off. Older clients still toggle.
fn vote_choice(data: &Value, vote: i16, previous: i16) -> Result<i16> {
    let select = if data.get("selected").is_some() {
        boolean(data, "selected")?
    } else {
        previous != vote
    };
    Ok(if select {
        vote
    } else if previous == vote {
        0
    } else {
        previous
    })
}
pub(super) async fn vote_course(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "interaction").await?;
    let course = id(&data, "course_id", false)?;
    let vote = parse_vote(&data, "like")?;
    let mut tx = app.db.begin().await?;
    let name: String = query_scalar(&format!(
        "SELECT {} FROM course_assessment_course c WHERE id=$1 FOR UPDATE",
        catalog::NAME
    ))
    .bind(course)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| err(400, "course", "course_not_exist", "课程不存在"))?;
    let previous: Option<i16> = query_scalar(
        r#"SELECT coalesce("like",0::smallint) FROM course_assessment_courselike WHERE course_id=$1 AND created_by_id=$2"#,
    )
    .bind(course)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let previous = previous.unwrap_or_default();
    let choice = vote_choice(&data, vote, previous)?;
    if previous != 0 && choice == 0 {
        query("DELETE FROM course_assessment_courselike WHERE course_id=$1 AND created_by_id=$2")
            .bind(course)
            .bind(user)
            .execute(&mut *tx)
            .await?;
    } else if choice != previous {
        query(r#"INSERT INTO course_assessment_courselike(course_id,created_by_id,"like",create_time)
            VALUES($1,$2,$3,now()) ON CONFLICT(course_id,created_by_id) DO UPDATE SET "like"=excluded."like""#)
            .bind(course).bind(user).bind(vote).execute(&mut *tx).await?;
    }
    let counts:Value=query_scalar(r#"UPDATE course_assessment_course SET (like_count,dislike_count)=(
        SELECT count(*) FILTER(WHERE "like"=1),count(*) FILTER(WHERE "like"=-1) FROM course_assessment_courselike WHERE course_id=$1)
        WHERE id=$1 RETURNING json_build_object('like',like_count,'dislike',dislike_count)"#)
        .bind(course).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(ok(
        json!({"id":course,"name":name,"like":counts,"user_option":choice}),
    ))
}
pub(super) async fn vote(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "interaction").await?;
    let review = id(&data, "review_id", false)?;
    let reply = id(&data, "reply_id", true)?;
    let vote = parse_vote(&data, "like_or_dislike")?;
    let mut tx = app.db.begin().await?;
    let target = lock_target(&mut tx, review, reply, true).await?;
    let (table, filter, id) = if reply == 0 {
        ("review", "review_id=$1 AND review_reply_id IS NULL", review)
    } else {
        ("reviewreply", "review_reply_id=$1", reply)
    };
    let existing: Option<(i32, i16)> = query_as(&format!(
        r#"SELECT id,"like" FROM course_assessment_reviewandreplylike
        WHERE {filter} AND created_by_id=$2 FOR UPDATE"#
    ))
    .bind(id)
    .bind(user)
    .fetch_optional(&mut *tx)
    .await?;
    let previous = existing.map_or(0, |(_, previous)| previous);
    let choice = vote_choice(&data, vote, previous)?;
    let time: Option<chrono::DateTime<chrono::Utc>> = if choice == previous {
        None
    } else if let Some((pk, _)) = existing {
        if choice == 0 {
            query("DELETE FROM course_assessment_reviewandreplylike WHERE id=$1")
                .bind(pk)
                .execute(&mut *tx)
                .await?;
            None
        } else {
            Some(
                query_scalar(
                    r#"UPDATE course_assessment_reviewandreplylike SET "like"=$2,create_time=now()
                WHERE id=$1 RETURNING create_time"#,
                )
                .bind(pk)
                .bind(vote)
                .fetch_one(&mut *tx)
                .await?,
            )
        }
    } else {
        Some(query_scalar(r#"INSERT INTO course_assessment_reviewandreplylike(review_id,review_reply_id,created_by_id,"like",create_time)
            VALUES($1,nullif($2,0),$3,$4,now()) RETURNING create_time"#).bind(review).bind(reply).bind(user).bind(vote).fetch_one(&mut *tx).await?)
    };
    let (counts, external):(Value,bool)=query_as(&format!(
        r#"WITH totals AS (
        SELECT count(*) FILTER(WHERE "like"=1) positive,count(*) FILTER(WHERE "like"=-1) negative,
        coalesce(bool_or(created_by_id<>$2),false) external
        FROM course_assessment_reviewandreplylike WHERE {filter})
        UPDATE course_assessment_{table} SET like_count=positive,dislike_count=negative FROM totals
        WHERE id=$1 RETURNING json_build_object('like',like_count,'dislike',dislike_count),external"#
    )).bind(id).bind(target.owner).fetch_one(&mut *tx).await?;
    let kind = if reply == 0 { "review" } else { "reply" };
    let key = format!("like:{kind}:{id}:{}", target.owner);
    if !external {
        query("DELETE FROM common_notification WHERE dedupe_key=$1")
            .bind(key)
            .execute(&mut *tx)
            .await?;
    } else if time.is_none() || target.owner == user {
        query("UPDATE common_notification SET payload=jsonb_set(payload,'{like}',$2) WHERE dedupe_key=$1")
            .bind(key).bind(&counts).execute(&mut *tx).await?;
    } else {
        notice(&mut tx,&key,"like",target.owner,None,json!({"raw_info":{"raw_post":target.raw,"course":target.course()},"like":counts,"datetime":time})).await?;
    }
    tx.commit().await?;
    Ok(ok(json!({"like":counts,"user_option":choice})))
}
