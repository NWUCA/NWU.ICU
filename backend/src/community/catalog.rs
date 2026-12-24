use super::*;
use chrono::{Datelike, Utc};

pub(super) const NAME: &str = "translate(c.name,'（）','()')";
pub(super) const SCHOOL: &str = "regexp_replace(s.name,'^[0-9]+','')";
pub(super) const TERM: &str = r"regexp_replace(coalesce(t.name,''),'^\s+|\s+$','','g')";
// Keep registrar, manual and unattributed historical offerings intact. Derive
// additional terms from live reviews in the same snapshot, deduplicated by ID.
pub(super) const TERMS: &str = r"ARRAY(
 SELECT regexp_replace(t.name,'^\s+|\s+$','','g') FROM (
    SELECT semeseter_id AS id FROM course_assessment_course_semester WHERE course_id=c.id
    UNION
    SELECT semester_id FROM course_assessment_review WHERE course_id=c.id AND NOT is_deleted
 ) offered JOIN course_assessment_semeseter t ON t.id=offered.id
 WHERE t.name ~ '\S' ORDER BY t.id)";
pub(super) const TEACHERS:&str="coalesce((SELECT string_agg(t.name,',' ORDER BY t.school_id,t.id)
 FROM course_assessment_course_teachers ct JOIN course_assessment_teacher t ON t.id=ct.teacher_id WHERE ct.course_id=c.id),'')";
pub(super) const VECTOR: &str =
    "setweight(to_tsvector($1::text),'A') || setweight(to_tsvector($2::text),'B')";
pub fn category(code: &str) -> Option<&'static str> {
    Some(match code {
        "general" => "通识",
        "pe" => "体育",
        "english" => "英语",
        "professional" => "专业课",
        "politics" => "政治",
        "required" => "必修",
        "optional" => "选修",
        _ => return None,
    })
}
pub(super) fn label(row: &mut Value) {
    if let Some(label) = row["classification"].as_str().and_then(category) {
        row["classification"] = json!(label)
    }
}
pub(super) async fn schools(State(app): State<App>) -> Result {
    let rows:Vec<(i32,String)>=query_as("SELECT id,name FROM course_assessment_school ORDER BY substring(name FROM '^[0-9]+')::numeric NULLS LAST,id").fetch_all(&app.db).await?;
    let schools = Value::Array(
        rows.into_iter()
            .map(|(id, name)| json!({"id":id,"name":name}))
            .collect(),
    );
    Ok(ok(Value::Object(
        [("schools".to_owned(), schools)].into_iter().collect(),
    )))
}
pub(super) async fn semesters(State(app): State<App>) -> Result {
    let map:Value=query_scalar(&format!(r"SELECT coalesce(json_object_agg(t.id,{TERM}),'{{}}'::json) FROM course_assessment_semeseter t WHERE t.name ~ '\S'")).fetch_one(&app.db).await?;
    Ok(ok(map))
}
fn terms(start: i32, year: i32, month: u32) -> Result<Vec<String>> {
    if !(1..=year).contains(&start) {
        return Err(invalid("start_year"));
    }
    let mut terms = Vec::new();
    for y in start..=year {
        if y < year || month >= 3 {
            terms.push(format!("{y:04}-春"))
        }
        if y < year || month >= 7 {
            terms.push(format!("{y:04}-秋"))
        }
    }
    Ok(terms)
}
pub async fn ensure_semesters(pool: &PgPool, year: i32) -> Result<()> {
    let mut tx = pool.begin().await?;
    ensure_semesters_in(&mut tx, year).await?;
    tx.commit().await?;
    Ok(())
}
pub(crate) async fn ensure_semesters_in(tx: &mut PgConnection, year: i32) -> Result<()> {
    let now = Utc::now() + chrono::Duration::hours(8);
    let names = terms(year, now.year(), now.month())?;
    query("LOCK TABLE course_assessment_semeseter IN SHARE ROW EXCLUSIVE MODE")
        .execute(&mut *tx)
        .await?;
    query("INSERT INTO course_assessment_semeseter(name) SELECT n FROM unnest($1::text[]) WITH ORDINALITY AS terms(n,i)
        WHERE NOT EXISTS(SELECT 1 FROM course_assessment_semeseter t WHERE t.name=n) ORDER BY i")
        .bind(names).execute(&mut *tx).await?;
    Ok(())
}
const TEACHER_FROM: &str =
    "FROM course_assessment_teacher t LEFT JOIN course_assessment_school s ON s.id=t.school_id";
pub(super) async fn teachers(State(app): State<App>, Query(q): Query<Params>) -> Result {
    let school = q.get("school");
    let cond = "WHERE $1::text IS NULL OR strpos(upper(s.name),upper($1))>0";
    let count = query_scalar(&format!("SELECT count(*) {TEACHER_FROM} {cond}"))
        .bind(school)
        .fetch_one(&app.db)
        .await?;
    let p = Page::from(&q, count)?;
    let order = param(&q, "order", "");
    let (join, rank) = match order {
        "popular" | "rating" => (
            "LEFT JOIN course_assessment_course_teachers ct ON ct.teacher_id=t.id LEFT JOIN course_assessment_course c ON c.id=ct.course_id",
            if order == "popular" {
                "GROUP BY t.id,s.id ORDER BY coalesce(sum(c.review_count),0) DESC,"
            } else {
                "GROUP BY t.id,s.id ORDER BY sum(c.average_rating*c.review_count)/nullif(sum(c.review_count),0) DESC NULLS LAST,coalesce(sum(c.review_count),0) DESC,"
            },
        ),
        _ => ("", "ORDER BY"),
    };
    let rows:Vec<Value>=query_scalar(&as_json(&format!("SELECT t.id,t.name,{SCHOOL} school {TEACHER_FROM} {join} {cond} {rank} t.school_id,t.id LIMIT $2 OFFSET $3")))
        .bind(school).bind(p.size).bind(p.offset()).fetch_all(&app.db).await?;
    Ok(ok(p.contents(rows)))
}
pub(super) async fn teacher(State(app): State<App>, Path(id): Path<i32>) -> Result {
    let info: Value = query_scalar(&as_json(&format!(
        "SELECT t.id,t.name,{SCHOOL} school {TEACHER_FROM} WHERE t.id=$1"
    )))
    .bind(id)
    .fetch_optional(&app.db)
    .await?
    .ok_or_else(|| err(404, "teacher", "teacher_not_exist", "教师不存在"))?;
    let rows:Vec<Value>=query_scalar(&as_json(&format!("SELECT json_build_object('id',c.id,'code',c.course_code,'name',{NAME},
        'semester',array_to_string({TERMS},',')) course,coalesce(c.average_rating,0) rating_avg,
        coalesce(c.normalized_rating,0) normalized_rating_avg,
        (SELECT count(*) FROM course_assessment_review v WHERE v.course_id=c.id AND NOT v.is_deleted) review_count
        FROM course_assessment_course_teachers ct JOIN course_assessment_course c ON c.id=ct.course_id
        WHERE ct.teacher_id=$1 ORDER BY c.school_id,c.id"))).bind(id).fetch_all(&app.db).await?;
    Ok(ok(json!({"teacher_info":info,"course_list":rows})))
}
pub(super) async fn courses(State(app): State<App>, Query(q): Query<Params>) -> Result {
    let kind = q.get("course_type").filter(|s| category(s).is_some());
    let from = "FROM course_assessment_course c WHERE $1::text IS NULL OR c.classification=$1";
    let order = match param(&q, "order_by", "rating") {
        "rating" => "c.average_rating DESC",
        "popular" => "c.review_count DESC",
        _ => "c.average_rating",
    };
    let count = query_scalar(&format!("SELECT count(*) {from}"))
        .bind(kind)
        .fetch_one(&app.db)
        .await?;
    let p = Page::from(&q, count)?;
    let mut rows:Vec<Value>=query_scalar(&as_json(&format!("SELECT c.id,{NAME} name,c.classification,{TEACHERS} teacher,array_to_string({TERMS},' ') semester,
        c.review_count,coalesce(c.average_rating,0) average_rating,coalesce(c.normalized_rating,0) normalized_rating
        {from} ORDER BY {order},c.like_count,c.id LIMIT $2 OFFSET $3"))).bind(kind).bind(p.size).bind(p.offset()).fetch_all(&app.db).await?;
    for row in &mut rows {
        label(row)
    }
    Ok(ok(p.contents(rows)))
}

fn teachers_input(data: &Value) -> Result<Vec<i32>> {
    let (field, values) = match (data.get("teacher_id"), data.get("teacher_ids")) {
        (Some(_), Some(_)) => {
            return Err(err(
                400,
                "teacher",
                "invalid",
                "请只提交 teacher_id 或 teacher_ids 中的一个字段",
            ));
        }
        (None, None) => return Err(err(400, "teacher", "invalid", "请选择至少一位授课教师")),
        (Some(v), None) => ("teacher_id", std::slice::from_ref(v)),
        (None, Some(v)) => ("teacher_ids", v.as_array().map_or(&[][..], Vec::as_slice)),
    };
    if values.is_empty() {
        return Err(err(400, field, "empty", "请选择至少一位授课教师"));
    }
    let mut ids = values
        .iter()
        .map(|v| int(v).ok_or_else(|| invalid(field)))
        .collect::<Result<Vec<_>>>()?;
    ids.sort_unstable();
    ids.dedup();
    Ok(ids)
}
pub(super) async fn create(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Input(data): Input,
) -> Result {
    let user = a.login()?;
    auth::limit(&app, &a, "catalog_write").await?;
    let teacher = uri.path().ends_with("/teacher/");
    let name = text(&data, "name", if teacher { 20 } else { 30 })?;
    let py = pinyin(name);
    if py.chars().count() > 100 {
        return Err(err(400, "name", "max_length", "名称的拼音过长。"));
    }
    let unknown = || err(400, "school", "school_not_exist", "学院不存在");
    let school = int(&data["school"]).ok_or_else(unknown)?;
    let mut tx = app.db.begin().await?;
    // A school-scoped lock keeps a duplicate check and its insert together.
    query("SELECT id FROM course_assessment_school WHERE id=$1 FOR UPDATE")
        .bind(school)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(unknown)?;
    let response = if teacher {
        let id:Option<i32>=query_scalar(&format!("INSERT INTO course_assessment_teacher(name,pinyin,search_vector,school_id,created_by_id,created_time)
            SELECT $1,$2,{VECTOR},$3,$4,now() WHERE NOT EXISTS(SELECT FROM course_assessment_teacher WHERE name=$1 AND school_id=$3) RETURNING id"))
            .bind(name).bind(py).bind(school).bind(user).fetch_optional(&mut *tx).await?;
        let id = id.ok_or_else(|| err(200, "teacher", "teacher_has_exist", "教师已存在"))?;
        success(json!({"teacher_id":id}), "教师创建成功")
    } else {
        let ids = teachers_input(&data)?;
        let kind = data["classification"]
            .as_str()
            .filter(|s| category(s).is_some())
            .ok_or_else(|| {
                err(
                    400,
                    "classification",
                    "classification_not_exist",
                    "课程类别不存在",
                )
            })?;
        let found: Vec<i32> = query_scalar(
            "SELECT id FROM course_assessment_teacher WHERE id=ANY($1) ORDER BY id FOR KEY SHARE",
        )
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
        if found != ids {
            return Err(err(400, "teacher", "teacher_not_exist", "教师不存在"));
        }
        let course:i32=query_scalar(&format!("INSERT INTO course_assessment_course(name,pinyin,search_vector,school_id,created_by_id,created_time,
            classification,course_code,average_rating,normalized_rating,like_count,dislike_count,review_count)
            SELECT $1,$2,{VECTOR},$3,$4,now(),$5,'',0,0,0,0,0 WHERE NOT EXISTS(SELECT FROM course_assessment_course
            WHERE name=$1 AND school_id=$3 AND classification=$5) RETURNING id"))
            .bind(name).bind(py).bind(school).bind(user).bind(kind).fetch_optional(&mut *tx).await?.ok_or_else(||err(400,"course","course_has_exist","课程已经存在"))?;
        query("INSERT INTO course_assessment_course_teachers(course_id,teacher_id) SELECT $1,unnest($2::int[])").bind(course).bind(ids).execute(&mut *tx).await?;
        success(json!({"course_id":course}), "新建课程成功")
    };
    tx.commit().await?;
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn term_boundaries() {
        assert_eq!(terms(2025, 2026, 2).ok().map(|v| v.len()), Some(2));
        assert_eq!(terms(2025, 2026, 3).ok().map(|v| v.len()), Some(3));
        assert_eq!(terms(2025, 2026, 7).ok().map(|v| v.len()), Some(4));
        assert!(terms(2027, 2026, 7).is_err());
    }
    #[test]
    fn teacher_selection() {
        assert_eq!(
            teachers_input(&json!({"teacher_ids":[3,1,3]})).ok(),
            Some(vec![1, 3])
        );
        for v in [
            json!([]),
            json!(null),
            json!(1),
            json!([true]),
            json!([1.5]),
            json!(["a"]),
        ] {
            assert!(teachers_input(&json!({"teacher_ids":v})).is_err());
        }
    }
}
