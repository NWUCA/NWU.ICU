use super::catalog::{NAME, SCHOOL, TEACHERS, TERM, TERMS};
use super::*;

const JOINS: &str = "JOIN course_assessment_course c ON c.id=v.course_id JOIN course_assessment_semeseter t ON t.id=v.semester_id";
const FACULTY:&str="coalesce((SELECT json_agg(json_build_object('id',teacher.id,'name',teacher.name) ORDER BY teacher.school_id,teacher.id)
    FROM course_assessment_course_teachers ct JOIN course_assessment_teacher teacher ON teacher.id=ct.teacher_id WHERE ct.course_id=c.id),'[]'::json) teachers";
const VOTES: &str = r#"json_build_object('like',v.like_count,'dislike',v.dislike_count,'user_option',
    coalesce((SELECT l."like" FROM course_assessment_reviewandreplylike l WHERE l.review_id=v.id AND l.review_reply_id IS NULL AND l.created_by_id=$1),0)) AS "like""#;
const REPLY: &str = r#"b.id,b.create_time AS created_time,b.is_deleted,
    CASE WHEN b.is_deleted THEN '内容已删除' ELSE b.content END AS content,
    coalesce(b.parent_id,0) AS parent,
    json_build_object('like',b.like_count,'dislike',b.dislike_count,'user_option',
    coalesce((SELECT l."like" FROM course_assessment_reviewandreplylike l WHERE l.review_reply_id=b.id AND l.created_by_id=$1),0)) AS "like""#;
pub(super) fn identity() -> String {
    format!(
        "{AUTHOR} identity_data,v.anonymous,CASE WHEN u.college_email_verified THEN split_part(lower(u.college_email),'@',2) END student_domain"
    )
}
pub(super) fn review_author(app: &App, row: &mut Value, viewer: Option<i32>) -> Value {
    let mut person = extract(row, "identity_data");
    let deleted = row["is_deleted"] == true;
    let anonymous = extract(row, "anonymous") == true || deleted;
    let domain = extract(row, "student_domain");
    if deleted {
        person = json!({"id":0,"nickname":"已删除用户","avatar":"","is_student":false});
    } else if anonymous {
        let id = viewer.filter(|u| person["id"] == *u).unwrap_or(-1);
        person =
            json!({"id":id,"nickname":"匿名用户","avatar":app.anonymous_avatar,"is_student":false});
    } else {
        author(app, &mut person);
        person["is_student"] =
            json!(domain.as_str().is_some_and(|d| d.eq_ignore_ascii_case(&env(
                "UNIVERSITY_STUDENT_MAIL_SUFFIX",
                "stumail.nwu.edu.cn"
            ))));
    }
    if viewer.is_some() {
        person["anonymous"] = json!(anonymous)
    } else {
        person["avatar_uuid"] = extract(&mut person, "avatar")
    }
    person
}
fn reply_author(app: &App, row: &mut Value) {
    let person = &mut row["created_by"];
    author(app, person);
    person["name"] = extract(person, "nickname");
    if row["is_deleted"] == true {
        row["created_by"] = json!({"id":0,"name":"未知用户","avatar":""})
    }
}
fn direction(q: &Params) -> &'static str {
    if param(q, "desc", "1") == "1" {
        "DESC"
    } else {
        "ASC"
    }
}
pub(super) async fn analysis(State(app): State<App>) -> Result {
    let stats=query_scalar("WITH days AS (
        SELECT create_time::date d FROM course_assessment_review WHERE NOT is_deleted
        UNION ALL SELECT modify_time::date FROM course_assessment_review WHERE edited AND NOT is_deleted
        UNION ALL SELECT create_time::date FROM course_assessment_reviewreply WHERE NOT is_deleted
      ), totals AS (SELECT d,count(*) n FROM days GROUP BY d)
      SELECT json_build_object('total',coalesce(sum(n),0),'contribute',coalesce(json_object_agg(d,n),'{}'::json)) FROM totals").fetch_one(&app.db).await?;
    Ok(ok(stats))
}
pub(super) async fn latest(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    let count = query_scalar("SELECT count(*) FROM course_assessment_review WHERE NOT is_deleted")
        .fetch_one(&app.db)
        .await?;
    let p = Page::from(&q, count)?;
    // Page before looking up faculty, votes or history for individual rows.
    let order = format!("v.modify_time {},v.id", direction(&q));
    let statement = as_json(&format!(
        "SELECT v.id,{},v.modify_time AS datetime,v.content,v.edited,
        json_build_object('id',c.id,'name',{NAME},'semester',{TERM}) course,{FACULTY},{VOTES}
        FROM (SELECT v.* FROM course_assessment_review v WHERE NOT v.is_deleted
              ORDER BY {order} LIMIT $2 OFFSET $3) v
        JOIN user_user u ON u.id=v.created_by_id {JOINS} ORDER BY {order}",
        identity()
    ));
    let mut rows: Vec<Value> = query_scalar(&statement)
        .bind(a.user)
        .bind(p.size)
        .bind(p.offset())
        .fetch_all(&app.db)
        .await?;
    for row in &mut rows {
        row["author"] = review_author(&app, row, None)
    }
    Ok(ok(p.contents(rows)))
}
pub(super) async fn activities(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(user): Path<i32>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
) -> Result {
    let replies = uri.path().contains("/reply/");
    let (review, reply): (i32, i32) =
        query_as("SELECT private_review,private_reply FROM user_user WHERE id=$1")
            .bind(user)
            .fetch_optional(&app.db)
            .await?
            .ok_or_else(|| err(400, "user", "user_not_exist", "目标用户不存在"))?;
    let (privacy, key, label) = if replies {
        (reply, "reply", "课程评价回复")
    } else {
        (review, "review", "课程评价")
    };
    let me = user == a.user;
    if !me && privacy >= 2 {
        return Err(err(
            403,
            "review",
            &format!("{key}_private"),
            &format!("{label}私密"),
        ));
    }
    if a.user == 0 && privacy == 1 {
        return Err(err(
            403,
            "review",
            &format!("{key}_login_private"),
            &format!("{label}仅允许登陆用户查看"),
        ));
    }
    let (source, filter, fields, order, joins) = if replies {
        (
            "FROM course_assessment_reviewreply b",
            "WHERE b.created_by_id=$1 AND NOT b.is_deleted",
            format!(
                r#"b.id,b.create_time AS datetime,json_build_object('id',b.id,'content',b.content) reply,
         json_build_object('like',b.like_count,'dislike',b.dislike_count) AS "like",v.is_deleted,
         CASE WHEN v.is_deleted THEN '内容已被删除' ELSE v.content END AS content,{}"#,
                identity()
            ),
            format!("b.create_time {},b.id", direction(&q)),
            "b JOIN course_assessment_review v ON v.id=b.review_id JOIN user_user u ON u.id=v.created_by_id",
        )
    } else {
        let extra = if me {
            ",v.anonymous,ARRAY(SELECT h.content FROM course_assessment_reviewhistory h WHERE h.review_id=v.id AND NOT h.is_deleted ORDER BY h.id) AS history"
        } else {
            ""
        };
        (
            "FROM course_assessment_review v",
            if me {
                "WHERE NOT v.is_deleted AND v.created_by_id=$1"
            } else {
                "WHERE NOT v.is_deleted AND v.created_by_id=$1 AND NOT v.anonymous"
            },
            format!(
                r#"v.id,v.modify_time AS datetime,v.content,{TERM} semester,{FACULTY},
          json_build_object('like',v.like_count,'dislike',v.dislike_count) AS "like",
          json_build_object('rating',v.rating,'difficulty',v.difficulty,'grade',v.grade,'homework',v.homework,'reward',v.reward) rating{extra}"#
            ),
            format!("v.modify_time {},v.id", direction(&q)),
            "v",
        )
    };
    let count = query_scalar(&format!("SELECT count(*) {source} {filter}"))
        .bind(user)
        .fetch_one(&app.db)
        .await?;
    let p = Page::from(&q, count)?;
    let mut rows: Vec<Value> = query_scalar(&as_json(&format!(
        "SELECT {fields},json_build_object('id',c.id,'name',{NAME},'semester',{TERM}) course
        FROM (SELECT * {source} {filter} ORDER BY {order} LIMIT $2 OFFSET $3)
        {joins} {JOINS} ORDER BY {order}"
    )))
    .bind(user)
    .bind(p.size)
    .bind(p.offset())
    .fetch_all(&app.db)
    .await?;
    for row in &mut rows {
        if replies {
            row["review"] = json!({"author":review_author(&app,row,None),"content":extract(row,"content"),"is_deleted":extract(row,"is_deleted")});
        } else {
            row["is_me"] = json!(me);
            let mut content = json!({"current_content":extract(row,"content")});
            if me {
                content["content_history"] = extract(row, "history")
            }
            row["content"] = content;
        }
    }
    Ok(ok(p.contents(rows)))
}
pub(super) async fn course(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(course): Path<i32>,
    Query(q): Query<Params>,
) -> Result {
    let stmt = as_json(&format!(
        r#"SELECT c.id,c.course_code code,{NAME} name,c.classification,{SCHOOL} school,{TERMS} semester,
        coalesce(c.average_rating,0) rating_avg,coalesce(c.normalized_rating,0) normalized_rating_avg,
        json_build_object('like',c.like_count,'dislike',c.dislike_count,'user_option',coalesce(
            (SELECT l."like" FROM course_assessment_courselike l WHERE l.course_id=c.id AND l.created_by_id=$2),0)) AS "like",
        (SELECT count(*) FROM course_assessment_review v WHERE v.course_id=c.id AND NOT v.is_deleted) total_review_count,
        (SELECT json_build_object('id',v.id,'version',{},'content',v.content,'rating',v.rating,'anonymous',v.anonymous,
            'difficulty',v.difficulty,'grade',v.grade,'homework',v.homework,'reward',v.reward,'semester',v.semester_id)
            FROM course_assessment_review v WHERE v.course_id=c.id AND NOT v.is_deleted AND v.created_by_id=$2) request_user_review,
        coalesce((SELECT json_agg(json_build_object('id',t.id,'avatar_uuid',t.avatar_uuid,'name',t.name,'school',{SCHOOL},
            'course',coalesce((SELECT json_agg(json_build_object('id',c.id,'name',{NAME}) ORDER BY c.school_id,c.id)
            FROM course_assessment_course c JOIN course_assessment_course_teachers other ON other.course_id=c.id
            WHERE other.teacher_id=t.id AND c.id<>$1),'[]'::json)) ORDER BY t.school_id,t.id)
            FROM course_assessment_course_teachers ct JOIN course_assessment_teacher t ON t.id=ct.teacher_id
            LEFT JOIN course_assessment_school s ON s.id=t.school_id WHERE ct.course_id=$1),'[]'::json) teachers
        FROM course_assessment_course c JOIN course_assessment_school s ON s.id=c.school_id WHERE c.id=$1"#,
        reviews::VERSION
    ));
    // Read detail, facets and discussion from one consistent snapshot.
    let mut tx = app.db.begin().await?;
    query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let mut result: Value = query_scalar(&stmt)
        .bind(course)
        .bind(a.user)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| err(404, "course", "course_not_exist", "课程不存在"))?;
    catalog::label(&mut result);
    result["category"] = extract(&mut result, "classification");
    for field in ["rating_avg", "normalized_rating_avg"] {
        let value = result[field].as_f64().unwrap_or_default();
        result[field] = json!(format!("{:.1}", (value * 10.0).round() / 10.0))
    }
    result["request_user_review_id"] = result["request_user_review"]["id"].clone();
    let name = result["name"].as_str().unwrap_or_default();
    let others: Vec<Value> = query_scalar(&as_json(&format!(
        "SELECT c.id course_id,{TEACHERS} teacher_name,coalesce(c.average_rating,0) rating,
            coalesce(c.normalized_rating,0) normalized_rating,{SCHOOL} school
        FROM course_assessment_course c JOIN course_assessment_school s ON s.id=c.school_id
        WHERE {NAME}=$1 AND c.id<>$2 ORDER BY c.school_id,c.id"
    )))
    .bind(name)
    .bind(course)
    .fetch_all(&mut *tx)
    .await?;
    result["other_dup_name_course"] = others.into();
    result["reviews"] = discussion(&app, &mut tx, course, a.user, &q).await?;
    tx.commit().await?;
    Ok(ok(result))
}

const FILTER:&str="WHERE v.course_id=$2 AND ($3::int IS NULL OR v.semester_id=$3) AND ($4::int IS NULL OR v.rating=$4)
    AND (NOT v.is_deleted OR ($3 IS NULL AND $4 IS NULL AND EXISTS(
        SELECT 1 FROM course_assessment_reviewreply b WHERE b.review_id=v.id AND NOT b.is_deleted)))";
fn optional(q: &Params, key: &str) -> Result<Option<i32>> {
    q.get(key)
        .filter(|s| !s.is_empty())
        .map(|s| s.parse().map_err(|_| invalid(key)))
        .transpose()
}
async fn discussion(
    app: &App,
    conn: &mut PgConnection,
    course: i32,
    user: i32,
    q: &Params,
) -> Result<Value> {
    let order = match param(q, "sort", "liked") {
        "liked" => "v.like_count DESC,v.create_time DESC,v.id DESC",
        "oldest" => "v.create_time,v.id",
        "newest" => "v.create_time DESC,v.id DESC",
        "highest" => "v.rating DESC,v.create_time DESC,v.id DESC",
        "lowest" => "v.rating,v.create_time DESC,v.id DESC",
        _ => return Err(invalid("sort")),
    };
    let term = optional(q, "semester")?;
    let rating = optional(q, "rating")?;
    if rating.is_some_and(|r| !(1..=5).contains(&r)) {
        return Err(invalid("rating"));
    }
    let size = i64::from(optional(q, "pageSize")?.unwrap_or(10)).clamp(1, 50);
    let mut page = i64::from(optional(q, "page")?.unwrap_or(1));
    let focus = optional(q, "focus_review_id")?;
    let reply = optional(q, "focus_reply_id")?;
    let (count, rank): (i64, Option<i64>) = if focus.is_some() || reply.is_some() {
        query_as(&format!("SELECT count(*),max(pos) FILTER(WHERE id=coalesce($1,(SELECT review_id FROM course_assessment_reviewreply WHERE id=$5)))
            FROM (SELECT v.id,row_number() OVER(ORDER BY {order}) pos FROM course_assessment_review v {FILTER}) ranked"))
            .bind(focus).bind(course).bind(term).bind(rating).bind(reply).fetch_one(&mut *conn).await?
    } else {
        query_as(&format!(
            "SELECT count(*),NULL::bigint FROM course_assessment_review v {FILTER} AND $1::bool"
        ))
        .bind(true)
        .bind(course)
        .bind(term)
        .bind(rating)
        .fetch_one(&mut *conn)
        .await?
    };
    if let Some(rank) = rank {
        page = (rank - 1) / size + 1
    }
    let pages = ((count - 1) / size + 1).max(1);
    let p = Page {
        num: page.clamp(1, pages),
        size,
        count,
        pages,
    };
    let stmt=as_json(&format!("SELECT v.id,v.is_deleted,CASE WHEN v.is_deleted THEN '内容已被删除' ELSE v.content END content,
        v.rating,v.modify_time modified_time,v.create_time created_time,v.edited,v.difficulty,v.grade,v.homework,v.reward,
        {TERM} semester,{}, {VOTES}
        FROM (SELECT v.* FROM course_assessment_review v {FILTER} ORDER BY {order} LIMIT $5 OFFSET $6) v
        JOIN user_user u ON u.id=v.created_by_id JOIN course_assessment_semeseter t ON t.id=v.semester_id
        ORDER BY {order}",identity()));
    let mut rows: Vec<Value> = query_scalar(&stmt)
        .bind(user)
        .bind(course)
        .bind(term)
        .bind(rating)
        .bind(size)
        .bind(p.offset())
        .fetch_all(&mut *conn)
        .await?;
    let mut by_id = HashMap::new();
    for (index, row) in rows.iter_mut().enumerate() {
        by_id.insert(id(row, "id", false)?, index);
        // Only the review selected by the ranked query should request an
        // off-page reply. Never hint at a reply outside this filtered course.
        if focus.is_none() && rank == Some(p.offset() + index as i64 + 1) {
            row["focus_reply_id"] = json!(reply);
        }
        row["author"] = review_author(app, row, Some(user));
        row["reply"] = json!([]);
        row["reply_count"] = json!(0);
        row["reply_next_cursor"] = Value::Null;
    }
    if !rows.is_empty() {
        let previews:Vec<(i32,i64,Value)>=query_as(&format!("SELECT b.review_id,b.n,
            (SELECT row_to_json(card) FROM LATERAL (SELECT b.floor_number,{REPLY},{AUTHOR} created_by) card)
            FROM unnest($2::int[]) ids(id) CROSS JOIN LATERAL (
                SELECT b.*,count(*) OVER () n,row_number() OVER(ORDER BY b.id) floor_number
                FROM course_assessment_reviewreply b WHERE b.review_id=ids.id ORDER BY b.id LIMIT 20
            ) b JOIN user_user u ON u.id=b.created_by_id ORDER BY b.review_id,b.id"))
            .bind(user).bind(by_id.keys().copied().collect::<Vec<_>>()).fetch_all(&mut *conn).await?;
        for (key, count, mut reply) in previews {
            let row = &mut rows[by_id[&key]];
            reply_author(app, &mut reply);
            row["reply_count"] = json!(count);
            if count > 20 {
                row["reply_next_cursor"] = reply["id"].clone()
            }
            if let Some(list) = row["reply"].as_array_mut() {
                list.push(reply)
            }
        }
    }
    // Each option counts the rows it would show if the other filter stayed set.
    // A bookmarked term can still have a name after its last review was deleted.
    let facets: Value = query_scalar(
        r"WITH reviews AS (
            SELECT semester_id, rating FROM course_assessment_review
            WHERE course_id=$1 AND NOT is_deleted
        )
        SELECT json_build_object(
          'selected_semester_name', (SELECT name FROM course_assessment_semeseter WHERE id=$2 AND name ~ '\S'),
          'semesters', coalesce((SELECT json_agg(s) FROM (
            SELECT v.semester_id, t.name semester__name, count(*) AS count
            FROM reviews v JOIN course_assessment_semeseter t ON t.id=v.semester_id
            WHERE t.name ~ '\S' AND ($3::int IS NULL OR v.rating=$3)
            GROUP BY v.semester_id,t.name ORDER BY t.name DESC,v.semester_id DESC
          ) s),'[]'::json),
          'ratings', coalesce((SELECT json_agg(r) FROM (
            SELECT rating, count(*) AS count FROM reviews
            WHERE $2::int IS NULL OR semester_id=$2 GROUP BY rating ORDER BY rating DESC
          ) r),'[]'::json))",
    )
    .bind(course)
    .bind(term)
    .bind(rating)
    .fetch_one(conn)
    .await?;
    let mut result = p.contents(rows);
    result["facets"] = facets;
    Ok(result)
}

pub(super) async fn replies(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(review): Path<i32>,
    Query(q): Query<Params>,
) -> Result {
    let count:i64=query_scalar("SELECT (SELECT count(*) FROM course_assessment_reviewreply WHERE review_id=v.id) FROM course_assessment_review v WHERE v.id=$1")
        .bind(review).fetch_optional(&app.db).await?.ok_or_else(||err(404,"course","review_not_exist","课程评价不存在"))?;
    let mut next = Value::Null;
    let mut rows: Vec<Value> = if let Some(target) = optional(&q, "target")? {
        let stmt=as_json(&format!("WITH RECURSIVE branch AS (
            SELECT id,parent_id FROM course_assessment_reviewreply WHERE id=$3 AND review_id=$2
            UNION SELECT p.id,p.parent_id FROM course_assessment_reviewreply p JOIN branch ON p.id=branch.parent_id WHERE p.review_id=$2),
            numbered AS (SELECT b.*,row_number() OVER(ORDER BY id) floor_number FROM course_assessment_reviewreply b WHERE review_id=$2)
            SELECT b.floor_number,{REPLY},{AUTHOR} created_by FROM numbered b JOIN branch ON b.id=branch.id JOIN user_user u ON u.id=b.created_by_id"));
        let list: Vec<Value> = query_scalar(&stmt)
            .bind(a.user)
            .bind(review)
            .bind(target)
            .fetch_all(&app.db)
            .await?;
        if list.is_empty() {
            return Err(err(404, "reply", "reply_not_exist", "课程评价回复不存在"));
        }
        let mut by_id: HashMap<_, _> = list
            .into_iter()
            .filter_map(|v| Some((int(&v["id"])?, v)))
            .collect();
        let mut items = Vec::new();
        let mut current = target;
        while let Some(row) = by_id.remove(&current) {
            current = int(&row["parent"]).unwrap_or(0);
            items.push(row)
        }
        items.reverse();
        items
    } else {
        let after = optional(&q, "after")?.unwrap_or(0);
        let stmt=as_json(&format!("SELECT row_number() OVER(ORDER BY b.id)+
            (SELECT count(*) FROM course_assessment_reviewreply WHERE review_id=$2 AND id<=$3) floor_number,
            {REPLY},{AUTHOR} created_by FROM course_assessment_reviewreply b JOIN user_user u ON u.id=b.created_by_id
            WHERE b.review_id=$2 AND b.id>$3 ORDER BY b.id LIMIT 21"));
        let mut list: Vec<Value> = query_scalar(&stmt)
            .bind(a.user)
            .bind(review)
            .bind(after)
            .fetch_all(&app.db)
            .await?;
        if list.len() > 20 {
            list.truncate(20);
            next = list[19]["id"].clone()
        }
        list
    };
    for row in &mut rows {
        reply_author(&app, row)
    }
    Ok(success(
        json!({"count":count,"next_cursor":next,"results":rows}),
        "课程评价获取成功",
    ))
}
