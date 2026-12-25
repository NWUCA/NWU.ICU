use super::*;
use catalog::VECTOR;

#[derive(Debug, sqlx::FromRow, PartialEq)]
struct Review {
    course_id: i32,
    semester_id: i32,
    content: String,
    anonymous: bool,
    rating: i16,
    difficulty: i16,
    grade: i16,
    homework: i16,
    reward: i16,
}
impl Review {
    fn parse(data: &Value) -> Result<Self> {
        let metric = |key: &str| {
            int(&data[key])
                .filter(|v| (1..=5).contains(v))
                .map(|n| n as i16)
                .ok_or_else(|| err(400, key, "rating_out_range", "评分超过范围"))
        };
        Ok(Self {
            course_id: id(data, "course", false)?,
            semester_id: id(data, "semester", false)?,
            content: text(data, "content", 10_000)?.to_owned(),
            anonymous: if data.get("anonymous").is_none() {
                true
            } else {
                boolean(data, "anonymous")?
            },
            rating: metric("rating")?,
            difficulty: metric("difficulty")?,
            grade: metric("grade")?,
            homework: metric("homework")?,
            reward: metric("reward")?,
        })
    }
}

const LOCK_SCORES: &str = "SELECT pg_advisory_xact_lock(1129270867,1380013129)";
// All rated courses share a prior. Derive it and update changed scores from
// a single database snapshot so write order cannot affect the outcome.
const SCORES:&str="WITH scores AS MATERIALIZED (
 SELECT course_id,sum(rating)::float8 score,count(*)::float8 n
 FROM course_assessment_review WHERE NOT is_deleted GROUP BY course_id
), prior AS (SELECT avg(score) score,avg(n) n FROM scores),
recalculated AS (
 SELECT c.id,coalesce(s.score/s.n,0) mean,coalesce((s.score+p.score)/(s.n+p.n),0) normalized
 FROM course_assessment_course c LEFT JOIN scores s ON s.course_id=c.id CROSS JOIN prior p
)
UPDATE course_assessment_course c SET average_rating=r.mean,normalized_rating=r.normalized
FROM recalculated r WHERE c.id=r.id AND (c.average_rating,c.normalized_rating) IS DISTINCT FROM (r.mean,r.normalized)";
// Repair only the derived fields after verifying original columns on adoption.
async fn recount(conn: &mut PgConnection) -> Result<u64> {
    query(LOCK_SCORES).execute(&mut *conn).await?;
    let changed = query(
        "WITH totals AS (
            SELECT course_id, count(*)::integer AS n, max(modify_time) AS latest
            FROM course_assessment_review WHERE NOT is_deleted GROUP BY course_id
        ), expected AS (
            SELECT c.id, coalesce(t.n,0) AS n, t.latest FROM course_assessment_course c
            LEFT JOIN totals t ON t.course_id=c.id
        )
        UPDATE course_assessment_course c SET review_count=e.n,last_review_time=e.latest
        FROM expected e WHERE c.id=e.id AND (c.review_count,c.last_review_time) IS DISTINCT FROM (e.n,e.latest)",
    )
    .execute(conn)
    .await?;
    Ok(changed.rows_affected())
}
pub async fn recalculate_counts(pool: &PgPool) -> Result<u64> {
    let mut tx = pool.begin().await?;
    let changed = recount(&mut tx).await?;
    tx.commit().await?;
    Ok(changed)
}
pub async fn recalculate(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    recalculate_in(&mut tx).await?;
    tx.commit().await?;
    Ok(())
}
pub async fn recalculate_in(conn: &mut PgConnection) -> Result<()> {
    recount(conn).await?;
    query(SCORES).execute(conn).await?;
    Ok(())
}
async fn refresh(conn: &mut PgConnection, course: i32, scores_changed: bool) -> Result<()> {
    if scores_changed {
        query(LOCK_SCORES).execute(&mut *conn).await?;
    }
    query("UPDATE course_assessment_course SET (review_count,last_review_time)=(
        SELECT count(*),max(modify_time) FROM course_assessment_review WHERE course_id=$1 AND NOT is_deleted
        ) WHERE id=$1").bind(course).execute(&mut *conn).await?;
    if scores_changed {
        query(SCORES).execute(conn).await?;
    }
    Ok(())
}

// Votes and reindexing also change xmin. Only edits advance modify_time.
pub(super) const VERSION: &str = "(extract(epoch FROM modify_time)*1000000)::bigint::text";

fn stale() -> ApiError {
    err(
        409,
        "review",
        "review_conflict",
        "评价已更改或删除，请重新加载后再操作。",
    )
}

fn expected(data: &Value) -> Result<(i32, &str)> {
    let review = id(data, "review_id", false).map_err(|_| stale())?;
    let version = data["version"]
        .as_str()
        .filter(|v| !v.is_empty())
        .ok_or_else(stale)?;
    Ok((review, version))
}

enum Action<'a> {
    Create,
    Edit(i32, &'a str),
    // Console edits have already checked the admin form version under lock.
    Moderate(i32),
}

pub(super) async fn save(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    method: Method,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "review_write").await?;
    let review = Review::parse(&data)?;
    let create = method == Method::POST;
    let action = if create {
        Action::Create
    } else {
        let (id, version) = expected(&data)?;
        Action::Edit(id, version)
    };
    let mut tx = app.db.begin().await?;
    let (id, version, name) = write(&mut tx, &review, user, action).await?;
    tx.commit().await?;
    if create {
        let anon = if review.anonymous { "是" } else { "否" };
        notify_ops(
            &app,
            (!review.anonymous).then_some(user),
            "course_review",
            &format!("新课程评价 #{id}"),
            &format!(
                "课程: {name} (ID {})\n匿名发布: {anon}\n评分: {}/5",
                review.course_id, review.rating
            ),
            &review.content,
            &format!("/review/course/{}", review.course_id),
        )
        .await;
    }
    Ok(success(
        json!({"review_id":id,"version":version}),
        if create {
            "新建课程评价成功"
        } else {
            "更新课程评价成功"
        },
    ))
}
pub async fn edit_review_in(
    conn: &mut PgConnection,
    moderator: &Actor,
    review_id: i32,
    data: &Value,
) -> Result<()> {
    if !moderator.staff || !moderator.superuser {
        return Err(ApiError::missing());
    }
    let review = Review::parse(data)?;
    let owner: i32 = query_scalar(
        "SELECT created_by_id FROM course_assessment_review WHERE id=$1 AND NOT is_deleted",
    )
    .bind(review_id)
    .fetch_one(&mut *conn)
    .await?;
    write(conn, &review, owner, Action::Moderate(review_id)).await?;
    Ok(())
}

#[derive(sqlx::FromRow)]
struct Previous {
    id: i32,
    version: String,
    #[sqlx(flatten)]
    review: Review,
}
async fn write(
    tx: &mut PgConnection,
    f: &Review,
    owner: i32,
    action: Action<'_>,
) -> Result<(i32, String, String)> {
    files::lock_file_lifecycle(tx).await?;
    let (name, semester): (String, bool) = query_as(
        "SELECT name,EXISTS(SELECT 1 FROM course_assessment_semeseter WHERE id=$2)
        FROM course_assessment_course WHERE id=$1",
    )
    .bind(f.course_id)
    .bind(f.semester_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| err(400, "course", "course_not_exist", "课程不存在"))?;
    if !semester {
        return Err(err(400, "semester", "does_not_exist", "学期不存在"));
    }
    let prev:Option<Previous>=query_as(&format!("SELECT id,{VERSION} version,course_id,semester_id,content,anonymous,rating,difficulty,grade,homework,reward
        FROM course_assessment_review WHERE course_id=$1 AND created_by_id=$2 AND NOT is_deleted FOR UPDATE"))
        .bind(f.course_id).bind(owner).fetch_optional(&mut *tx).await?;
    if let Some(old) = &prev {
        match action {
            Action::Create => {
                return Err(ApiError::body(
                    404,
                    json!({"message":"","contents":{"review":old.id},
                "errors":[{"field":"review","err_code":"review_has_exist","err_msg":"课程评价已经存在"}]}),
                ));
            }
            Action::Edit(id, version) if id != old.id || version != old.version => {
                return Err(stale());
            }
            Action::Moderate(id) if id != old.id => return Err(ApiError::missing()),
            _ => (),
        }
        if old.review == *f {
            return Ok((old.id, old.version.clone(), name));
        }
    } else if !matches!(action, Action::Create) {
        return Err(stale());
    }
    files::check_references(
        tx,
        &f.content,
        prev.as_ref().map_or("", |old| old.review.content.as_str()),
        None,
    )
    .await?;
    let stmt = if let Some(old) = &prev {
        query("INSERT INTO course_assessment_reviewhistory(review_id,content,create_time,is_deleted) VALUES($1,$2,now(),false)")
            .bind(old.id).bind(&old.review.content).execute(&mut *tx).await?;
        format!("UPDATE course_assessment_review SET visible_text=$1,pinyin=$2,content=$12,anonymous=$5,semester_id=$6,
            rating=$7,difficulty=$8,grade=$9,homework=$10,reward=$11,search_vector={VECTOR},edited=true,
            modify_time=greatest(statement_timestamp(),modify_time+interval '1 microsecond'),
            search_indexed_at=greatest(statement_timestamp(),modify_time+interval '1 microsecond'),
            search_layout_at=greatest(statement_timestamp(),modify_time+interval '1 microsecond')
            WHERE id=$3 AND created_by_id=$4 AND NOT is_deleted RETURNING id,{VERSION}")
    } else {
        format!("INSERT INTO course_assessment_review(content,visible_text,search_indexed_at,search_layout_at,pinyin,course_id,created_by_id,anonymous,semester_id,
            rating,difficulty,grade,homework,reward,search_vector,create_time,modify_time,edited,like_count,dislike_count,source,is_deleted)
            VALUES($12,$1,now(),now(),$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,{VECTOR},now(),now(),false,0,0,'user',false) RETURNING id,{VERSION}")
    };
    let visible = html::search_text(&f.content);
    let (id, version) = query_as(&stmt)
        .bind(&visible)
        .bind(pinyin(&visible))
        .bind(prev.as_ref().map_or(f.course_id, |old| old.id))
        .bind(owner)
        .bind(f.anonymous)
        .bind(f.semester_id)
        .bind(f.rating)
        .bind(f.difficulty)
        .bind(f.grade)
        .bind(f.homework)
        .bind(f.reward)
        .bind(&f.content)
        .fetch_one(&mut *tx)
        .await?;
    refresh(
        tx,
        f.course_id,
        prev.is_none_or(|old| old.review.rating != f.rating),
    )
    .await?;
    Ok((id, version, name))
}
pub(super) async fn delete(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    a.login()?;
    let (review, version) = expected(&data)?;
    let mut tx = app.db.begin().await?;
    remove_review_in(&mut tx, &a, review, Some(version)).await?;
    tx.commit().await?;
    Ok(success(json!({"review_id":review}), "删除课程评价成功"))
}
pub async fn remove_review_in(
    tx: &mut PgConnection,
    actor: &Actor,
    review_id: i32,
    expected: Option<&str>,
) -> Result<()> {
    let user = actor.login()?;
    files::lock_file_lifecycle(tx).await?;
    let (owner, course, version): (i32, i32, String) = query_as(&format!(
        "SELECT created_by_id,course_id,{VERSION}
        FROM course_assessment_review WHERE id=$1 AND NOT is_deleted FOR UPDATE"
    ))
    .bind(review_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(stale)?;
    match expected {
        Some(_) if owner != user => return Err(err(401, "auth", "auth_error", "权限不足")),
        Some(old) if old != version => return Err(stale()),
        None if !(actor.staff && actor.superuser) => return Err(ApiError::missing()),
        _ => (),
    }
    query("WITH removed AS (
        UPDATE course_assessment_review SET is_deleted=true,deleted_at=now(),modify_time=now(),search_indexed_at=now(),search_layout_at=now() WHERE id=$1
        ) UPDATE course_assessment_reviewhistory SET is_deleted=true,deleted_at=now() WHERE review_id=$1 AND NOT is_deleted")
        .bind(review_id).execute(&mut *tx).await?;
    interaction::redact(tx, owner, review_id, "review").await?;
    refresh(tx, course, true).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn metrics_and_anonymity() {
        let mut data = json!({"course":1,"semester":2,"content":"正文","rating":1,"grade":2,"difficulty":5,"homework":4,"reward":3});
        assert!(Review::parse(&data).is_ok_and(|r| r.anonymous));
        for metric in ["rating", "grade", "difficulty", "homework", "reward"] {
            data[metric] = json!(6);
            assert!(Review::parse(&data).is_err());
            data[metric] = json!(1);
        }
    }
}
