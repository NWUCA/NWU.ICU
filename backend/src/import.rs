//! One-shot registrar import and explicitly approved legacy course merges.
//! Validate and deduplicate the whole input before opening a write transaction.
use crate::{App, community, files};
use anyhow::{Context, Result, bail, ensure};
use reqwest::header::{COOKIE, HeaderValue};
use serde::{Deserialize, Serialize};
use sqlx::{Executor, PgConnection, query, query_as, query_scalar, types::Json};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{IsTerminal, Read},
    time::Duration,
};

const ENDPOINT: &str = "https://jwgl.nwu.edu.cn/jwglxt/design/funcData_cxFuncDataList.html?func_widget_guid=5920CCA8B9E61FBAE0530100007F0493&gnmkdm=N219933";
const MAX_BYTES: usize = 16 << 20;
const MAX_ROWS: usize = 50_000;

#[derive(Default)]
struct Options<'a> {
    input: Option<&'a str>,
    cookie: Option<&'a str>,
    semesters: Vec<&'a str>,
    migrate: bool,
    show: bool,
    merges: BTreeMap<i32, i32>,
}

fn term(value: &str) -> Result<(i32, &'static str)> {
    let (year, season) = value
        .split_once('-')
        .context("学期请填写 YYYY-春 或 YYYY-秋")?;
    ensure!(
        year.len() == 4 && year.bytes().all(|b| b.is_ascii_digit()),
        "学年格式错误"
    );
    let year: i32 = year.parse()?;
    ensure!(year > 1, "学年无效");
    match season {
        "春" => Ok((year - 1, "12")),
        "秋" => Ok((year, "3")),
        _ => bail!("学期请填写 YYYY-春 或 YYYY-秋"),
    }
}

fn parse(args: &[String]) -> Result<Options<'_>> {
    let mut o = Options::default();
    let mut it = args.iter().map(String::as_str);
    while let Some(option) = it.next() {
        let mut value = || {
            it.next()
                .filter(|s| !s.is_empty() && !s.starts_with("--"))
                .context("缺少选项值")
        };
        match option {
            "--cookies" if o.cookie.is_none() => o.cookie = Some(value()?),
            "--input" if o.input.is_none() => o.input = Some(value()?),
            "--semester" => {
                let name = value()?;
                term(name)?;
                ensure!(
                    o.semesters.len() < 20 && !o.semesters.contains(&name),
                    "一次支持最多 20 个不同学期"
                );
                o.semesters.push(name);
            }
            "--show" => o.show = true,
            "--migrate-old" => o.migrate = true,
            "--merge" => {
                let (from, to) = value()?
                    .split_once(':')
                    .context("请填写 --merge 原ID:目标ID")?;
                let (from, to) = (from.parse::<i32>()?, to.parse::<i32>()?);
                ensure!(
                    from > 0 && to > 0 && from != to && o.merges.insert(from, to).is_none(),
                    "课程合并编号无效或重复"
                );
            }
            _ => bail!("参数无效，详见 deploy/course-import.md"),
        }
    }
    if o.migrate {
        ensure!(
            o.input.is_none() && o.cookie.is_none() && o.semesters.is_empty(),
            "合并与导入需要分开执行"
        );
        ensure!(
            o.merges.values().all(|id| !o.merges.contains_key(id)),
            "不能串联合并"
        );
    } else {
        ensure!(
            o.merges.is_empty() && o.input.is_some() != o.cookie.is_some(),
            "请选择 --input 或 --cookies"
        );
        if o.input.is_some() {
            ensure!(o.semesters.len() == 1, "本地文件仅支持指定一个 --semester");
        } else if o.semesters.is_empty() {
            o.semesters.extend(["2021-秋", "2022-春"]);
        }
    }
    Ok(o)
}

#[derive(Deserialize)]
struct Item {
    kkxy: String,
    kcmc: String,
    rkjs: String,
    kch: String,
    kcxz: String,
}

#[derive(Deserialize)]
struct Page {
    items: Vec<Item>,
    #[serde(rename = "totalPage")]
    total: Option<serde_json::Value>,
}
impl Page {
    fn pages(&self) -> Result<usize> {
        let n = match &self.total {
            Some(serde_json::Value::String(n)) => n.parse::<usize>()?,
            Some(v) => usize::try_from(v.as_u64().context("totalPage 格式错误")?)?,
            None => bail!("响应中缺少 totalPage"),
        };
        ensure!(n <= 100 && (n > 0 || self.items.is_empty()), "分页数量异常");
        Ok(n)
    }
}

#[derive(Serialize)]
struct Offering {
    code: String,
    kind: &'static str,
    py: String,
    terms: BTreeSet<String>,
}

#[derive(Default)]
struct Catalog {
    // The same teacher set can appear under many class or timetable numbers.
    courses: BTreeMap<(String, String, Vec<String>), Offering>,
    teachers: BTreeMap<String, String>,
    rows: usize,
}
fn transcription(name: &str) -> Result<String> {
    let value = community::pinyin(name);
    ensure!(value.chars().count() <= 100, "拼音超过数据库字段长度");
    Ok(value)
}

impl Catalog {
    fn add(&mut self, items: Vec<Item>, semester: &str) -> Result<()> {
        ensure!(self.rows + items.len() <= MAX_ROWS, "单批最多五万行");
        for item in items {
            self.rows += 1;
            let school = item.kkxy.trim();
            let name = community::course_name(&item.kcmc);
            let code = item.kch.trim();
            let mut teachers = Vec::new();
            for raw in item
                .rkjs
                .split([';', '；'])
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                ensure!(
                    raw.chars().count() <= 20 && teachers.len() < 100,
                    "第 {} 行教师字段无效",
                    self.rows
                );
                if !self.teachers.contains_key(raw) {
                    self.teachers.insert(raw.to_owned(), transcription(raw)?);
                }
                teachers.push(raw.to_owned());
            }
            teachers.sort_unstable();
            teachers.dedup();
            ensure!(
                !teachers.is_empty()
                    && (1..=255).contains(&school.chars().count())
                    && (1..=30).contains(&name.chars().count())
                    && code.chars().count() <= 30,
                "第 {} 行课程字段缺失或过长",
                self.rows
            );
            let kind = [
                "optional",
                "required",
                "politics",
                "professional",
                "english",
                "pe",
                "general",
            ]
            .into_iter()
            .find(|k| community::category(k).is_some_and(|label| item.kcxz.contains(label)))
            .unwrap_or("");
            let key = (school.to_owned(), name.clone(), teachers);
            let course = match self.courses.entry(key) {
                std::collections::btree_map::Entry::Occupied(slot) => slot.into_mut(),
                std::collections::btree_map::Entry::Vacant(slot) => slot.insert(Offering {
                    code: code.to_owned(),
                    kind,
                    py: transcription(&name)?,
                    terms: BTreeSet::new(),
                }),
            };
            course.terms.insert(semester.to_owned());
        }
        Ok(())
    }
    fn offline(reader: impl Read, semester: &str) -> Result<Self> {
        let mut bytes = Vec::new();
        reader.take(MAX_BYTES as u64 + 1).read_to_end(&mut bytes)?;
        ensure!(bytes.len() <= MAX_BYTES, "单份文件过大");
        let items = if bytes.iter().find(|b| !b.is_ascii_whitespace()) == Some(&b'[') {
            serde_json::from_slice(&bytes)?
        } else {
            let page: Page = serde_json::from_slice(&bytes)?;
            ensure!(
                page.total.is_none() || page.pages()? <= 1,
                "请先合并各页 items 为一个 JSON 数组"
            );
            page.items
        };
        let mut catalog = Self::default();
        catalog.add(items, semester)?;
        Ok(catalog)
    }
}

async fn online(app: &App, value: &str, semesters: &[&str]) -> Result<Catalog> {
    let mut secret = String::new();
    let raw = if value == "-" {
        std::io::stdin()
            .lock()
            .take(16385)
            .read_to_string(&mut secret)?;
        secret.trim()
    } else {
        value
    };
    ensure!(
        !raw.is_empty() && raw.len() <= 16384 && raw.contains('='),
        "请提供 Cookie"
    );
    let mut cookie = HeaderValue::from_str(raw).context("Cookie 格式错误")?;
    cookie.set_sensitive(true);
    let mut catalog = Catalog::default();
    for semester in semesters {
        let (year, season) = term(semester)?;
        let mut total = None;
        for number in 1..=100 {
            let mut response = app
                .client
                .post(ENDPOINT)
                .header(COOKIE, cookie.clone())
                .form(&[
                    ("xnm", year.to_string()),
                    ("xqm", season.to_owned()),
                    ("queryModel.showCount", "500".into()),
                    ("queryModel.currentPage", number.to_string()),
                ])
                .timeout(Duration::from_secs(30))
                .send()
                .await?;
            ensure!(
                response.status().is_success(),
                "教务系统请求失败，请确认登录状态"
            );
            let mut buf = Vec::new();
            while let Some(chunk) = response.chunk().await? {
                ensure!(buf.len() + chunk.len() <= MAX_BYTES, "教务系统响应过大");
                buf.extend_from_slice(&chunk);
            }
            let page: Page = serde_json::from_slice(&buf).context("教务系统响应无效")?;
            let pages = page.pages()?;
            ensure!(
                total.replace(pages).is_none_or(|old| old == pages),
                "分页期间课表已改变，请重试"
            );
            ensure!(pages == 0 || !page.items.is_empty(), "教务系统返回空页");
            catalog.add(page.items, semester)?;
            if number >= pages {
                break;
            }
        }
    }
    Ok(catalog)
}

// Resolve all rows as a set. The import tables disappear on commit. A scalar
// subquery intentionally aborts on ambiguous historical names or teacher sets.
async fn insert(db: &mut PgConnection, data: &Catalog) -> Result<i64> {
    #[derive(Serialize)]
    struct Row<'a> {
        school: &'a str,
        name: &'a str,
        teachers: &'a [String],
        #[serde(flatten)]
        offering: &'a Offering,
    }
    let rows: Vec<Row<'_>> = data
        .courses
        .iter()
        .map(|((school, name, teachers), offering)| Row {
            school,
            name,
            teachers,
            offering,
        })
        .collect();
    db.execute("LOCK TABLE course_assessment_semeseter,course_assessment_school,
                course_assessment_teacher,course_assessment_course,course_assessment_course_teachers,
                course_assessment_course_semester IN SHARE ROW EXCLUSIVE MODE;
        CREATE TEMP TABLE registrar_rows(
            school text, name text, teachers text[], code text, kind text, py text, terms text[],
            sid integer, tids integer[], cid integer, fresh boolean DEFAULT false
        ) ON COMMIT DROP").await?;
    query(
        "INSERT INTO registrar_rows(school,name,teachers,code,kind,py,terms)
        SELECT * FROM jsonb_to_recordset($1::jsonb)
        AS r(school text,name text,teachers text[],code text,kind text,py text,terms text[])",
    )
    .bind(Json(rows))
    .execute(&mut *db)
    .await?;
    db.execute("INSERT INTO course_assessment_semeseter(name)
            SELECT DISTINCT x FROM registrar_rows,unnest(terms) x
            WHERE NOT EXISTS (SELECT FROM course_assessment_semeseter WHERE name=x) ORDER BY x;
        INSERT INTO course_assessment_school(name)
            SELECT DISTINCT school FROM registrar_rows WHERE NOT EXISTS (
                SELECT FROM course_assessment_school s WHERE s.name=school OR regexp_replace(s.name,'^[0-9]+','')=school
            ) ORDER BY school;
        UPDATE registrar_rows r SET sid=coalesce(
           (SELECT id FROM course_assessment_school WHERE name=r.school),
           (SELECT id FROM course_assessment_school WHERE regexp_replace(name,'^[0-9]+','')=r.school)
        );
        CREATE TEMP TABLE registrar_people ON COMMIT DROP AS
           SELECT DISTINCT sid,teacher FROM registrar_rows,unnest(teachers) teacher").await?;
    query(
        "INSERT INTO course_assessment_teacher(name,school_id,pinyin,created_time,search_vector)
        SELECT teacher,sid,$1::jsonb->>teacher,now(),
             setweight(to_tsvector(teacher),'A')||setweight(to_tsvector($1::jsonb->>teacher),'B')
        FROM registrar_people WHERE NOT EXISTS (
            SELECT FROM course_assessment_teacher WHERE school_id=sid AND name=teacher
        ) ORDER BY sid,teacher",
    )
    .bind(Json(&data.teachers))
    .execute(&mut *db)
    .await?;
    db.execute("CREATE TEMP TABLE registrar_ids ON COMMIT DROP AS
        SELECT t.id,p.sid,p.teacher FROM registrar_people p JOIN course_assessment_teacher t
            ON t.school_id=p.sid AND t.name=p.teacher;
        CREATE UNIQUE INDEX ON registrar_ids(sid,teacher);
        ANALYZE registrar_ids;
        UPDATE registrar_rows r SET tids=ARRAY(
            SELECT id FROM registrar_ids t WHERE t.sid=r.sid AND t.teacher=ANY(r.teachers) ORDER BY id);
        ALTER TABLE registrar_rows ADD CHECK (cardinality(tids)=cardinality(teachers) AND sid IS NOT NULL);
        CREATE UNIQUE INDEX ON registrar_rows(sid,name,tids);
        UPDATE registrar_rows r SET cid=(
            SELECT c.id FROM course_assessment_course c WHERE public.nwu_course_name(c.name)=r.name AND c.school_id=r.sid
            AND r.tids=ARRAY(SELECT teacher_id FROM course_assessment_course_teachers WHERE course_id=c.id ORDER BY teacher_id)
        );
        UPDATE registrar_rows SET cid=nextval(pg_get_serial_sequence('course_assessment_course','id')),fresh=true WHERE cid IS NULL;
        INSERT INTO course_assessment_course(id,name,classification,course_code,school_id,pinyin,created_time,
            average_rating,normalized_rating,like_count,dislike_count,review_count,search_vector)
        SELECT cid,name,kind,code,sid,py,now(),0,0,0,0,0,setweight(to_tsvector(name),'A')||setweight(to_tsvector(py),'B')
        FROM registrar_rows WHERE fresh;
        INSERT INTO course_assessment_course_teachers(course_id,teacher_id)
            SELECT cid,unnest(tids) FROM registrar_rows WHERE fresh;
        INSERT INTO course_assessment_course_semester(course_id,semeseter_id)
            SELECT cid,(SELECT id FROM course_assessment_semeseter WHERE name=x)
            FROM registrar_rows,unnest(terms) x ON CONFLICT DO NOTHING").await?;
    Ok(
        query_scalar("SELECT count(*) FROM registrar_rows WHERE fresh")
            .fetch_one(db)
            .await?,
    )
}

const CANDIDATES: &str = "SELECT src.id,src.name,dst.id,dst.name
    FROM course_assessment_course src JOIN course_assessment_course dst
       ON dst.created_by_id IS NULL AND dst.school_id=src.school_id
       AND strpos(dst.name,left(src.name,3))>0
    WHERE src.created_by_id IS NOT NULL AND EXISTS (
      SELECT FROM course_assessment_course_teachers x
      JOIN course_assessment_course_teachers y ON x.teacher_id=y.teacher_id
      WHERE x.course_id=src.id AND y.course_id=dst.id)
    ORDER BY src.id,dst.id";

async fn migrate(app: &App, mut o: Options<'_>) -> Result<()> {
    if o.merges.is_empty() {
        let mut source = 0;
        let mut candidates = Vec::new();
        let rows: Vec<(i32, String, i32, String)> = query_as(CANDIDATES).fetch_all(&app.db).await?;
        for (from, name, to, target) in rows {
            if source != from {
                choose(&mut o, source, &candidates)?;
                println!("原课程 {from} {name:?}");
                candidates.clear();
                source = from;
            }
            println!("  可选目标 {to} {target:?}");
            candidates.push(to);
        }
        choose(&mut o, source, &candidates)?;
    }
    if o.merges.is_empty() {
        return Ok(());
    }
    let mut tx = app.db.begin().await?;
    files::lock_file_lifecycle(&mut tx).await?;
    for (&from, &to) in &o.merges {
        merge(&mut tx, from, to)
            .await
            .with_context(|| format!("无法合并课程 {from} 到 {to}"))?;
    }
    if o.show {
        tx.rollback().await?;
        println!("预演通过，未保存修改");
    } else {
        community::recalculate_in(&mut tx).await?;
        tx.commit().await?;
        println!("已合并 {} 门课程", o.merges.len());
    }
    Ok(())
}

fn choose(o: &mut Options<'_>, source: i32, candidates: &[i32]) -> Result<()> {
    if source != 0 && !o.show {
        ensure!(
            std::io::stdin().is_terminal(),
            "请选择 --show 查看，或显式指定 --merge 原ID:目标ID"
        );
        eprintln!("输入目标 ID 确认合并，回车跳过");
        let mut line = String::new();
        std::io::stdin().read_line(&mut line)?;
        if !line.trim().is_empty() {
            let id = line.trim().parse()?;
            ensure!(candidates.contains(&id), "所选目标不是候选课程");
            o.merges.insert(source, id);
        }
    }
    Ok(())
}
async fn merge(db: &mut PgConnection, source: i32, target: i32) -> Result<()> {
    let rows: Vec<(i32, bool, String)> = query_as(
        "SELECT id,created_by_id IS NOT NULL,name
        FROM course_assessment_course WHERE id IN ($1,$2) ORDER BY id FOR UPDATE",
    )
    .bind(source)
    .bind(target)
    .fetch_all(&mut *db)
    .await?;
    ensure!(
        rows.len() == 2
            && rows
                .iter()
                .all(|(id, user_created, _)| (*id == source) == *user_created),
        "仅允许从用户自建课程合并到教务课程"
    );
    let (_, _, name) = rows
        .iter()
        .find(|r| r.0 == target)
        .context("目标课程无效")?;
    // Duplicate live reviews and duplicate votes require a moderator decision.
    // Never overwrite either side or silently downgrade a live review.
    let conflicting:bool=query_scalar("SELECT EXISTS(
        SELECT FROM course_assessment_review x JOIN course_assessment_review y USING(created_by_id)
            WHERE x.course_id=$1 AND y.course_id=$2 AND NOT x.is_deleted AND NOT y.is_deleted
        UNION ALL
        SELECT FROM course_assessment_courselike x JOIN course_assessment_courselike y USING(created_by_id)
            WHERE x.course_id=$1 AND y.course_id=$2)")
        .bind(source).bind(target).fetch_one(&mut *db).await?;
    ensure!(
        !conflicting,
        "同一用户在两门课程已有有效评价或推荐，请先审核冲突"
    );
    for table in [
        "course_assessment_review",
        "course_assessment_courselike",
        "course_assessment_coursefollow",
    ] {
        query(&format!(
            "UPDATE {table} SET course_id=$2 WHERE course_id=$1"
        ))
        .bind(source)
        .bind(target)
        .execute(&mut *db)
        .await?;
    }
    for (table, id) in [
        ("course_assessment_course_semester", "semeseter_id"),
        ("user_user_followed_courses", "user_id"),
    ] {
        query(&format!(
            "DELETE FROM {table} x USING {table} y
           WHERE x.course_id=$1 AND y.course_id=$2 AND x.{id}=y.{id}"
        ))
        .bind(source)
        .bind(target)
        .execute(&mut *db)
        .await?;
        query(&format!(
            "UPDATE {table} SET course_id=$2 WHERE course_id=$1"
        ))
        .bind(source)
        .bind(target)
        .execute(&mut *db)
        .await?;
    }
    query("UPDATE common_notification SET payload=CASE kind
            WHEN 'reply' THEN jsonb_set(payload,'{course}',(payload->'course')||jsonb_build_object('id',$2::int,'name',$3::text))
            ELSE jsonb_set(payload,'{raw_info,course}',(payload#>'{raw_info,course}')||jsonb_build_object('id',$2::int,'name',$3::text)) END
           WHERE (kind='reply' AND payload#>>'{course,id}'=$1) OR (kind='like' AND payload#>>'{raw_info,course,id}'=$1)")
        .bind(source.to_string()).bind(target).bind(name).execute(&mut *db).await?;
    query("DELETE FROM course_assessment_course_teachers WHERE course_id=$1")
        .bind(source)
        .execute(&mut *db)
        .await?;
    query("DELETE FROM course_assessment_course WHERE id=$1")
        .bind(source)
        .execute(&mut *db)
        .await?;
    query(r#"UPDATE course_assessment_course SET (review_count,last_review_time)=(
          SELECT count(*),max(modify_time) FROM course_assessment_review WHERE course_id=$1 AND NOT is_deleted
        ),(like_count,dislike_count)=(
          SELECT count(*) FILTER(WHERE "like"=1),count(*) FILTER(WHERE "like"=-1)
          FROM course_assessment_courselike WHERE course_id=$1
        ) WHERE id=$1"#).bind(target).execute(db).await?;
    Ok(())
}

pub async fn run(app: &App, args: &[String]) -> Result<()> {
    let o = parse(args)?;
    if o.migrate {
        return migrate(app, o).await;
    }
    let catalog = match o.input {
        Some("-") => Catalog::offline(std::io::stdin().lock(), o.semesters[0])?,
        Some(path) => Catalog::offline(std::fs::File::open(path)?, o.semesters[0])?,
        None => online(app, o.cookie.context("缺少 Cookie")?, &o.semesters).await?,
    };
    let unknown = catalog
        .courses
        .values()
        .filter(|v| v.kind.is_empty())
        .count();
    println!(
        "课表 {} 行，去重后 {} 门，未分类 {unknown} 门",
        catalog.rows,
        catalog.courses.len()
    );
    if o.show || catalog.courses.is_empty() {
        return Ok(());
    }
    let mut tx = app.db.begin().await?;
    let count = insert(&mut tx, &catalog).await?;
    tx.commit().await?;
    println!("新增 {count} 门，已同步开课学期");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use uuid::Uuid;

    fn args(input: &str) -> Vec<String> {
        input.split_whitespace().map(str::to_owned).collect()
    }

    #[test]
    fn options_and_semester_codes() -> Result<()> {
        assert_eq!(term("2025-春")?, (2024, "12"));
        assert_eq!(term("2025-秋")?, (2025, "3"));
        assert_eq!(
            parse(&args("--cookies -"))?.semesters,
            ["2021-秋", "2022-春"]
        );
        for invalid in [
            "--input -",
            "--semester 2025-夏 --input -",
            "--cookies X --input -",
            "--migrate-old --merge 1:2 --merge 2:3",
            "--merge 1:2",
            "--migrate-old --merge 5:5",
            "--migrate-old --cookies -",
            "--migrate-old --other",
        ] {
            assert!(parse(&args(invalid)).is_err());
        }
        Ok(())
    }

    fn items(name: &str) -> serde_json::Value {
        json!([
            {"kkxy":"示例学院","kcmc":name,"rkjs":"甲;乙","kch":"123","kcxz":"通识必修"},
            {"kkxy":"示例学院","kcmc":name,"rkjs":"乙 ；甲;乙;","kch":"123","kcxz":"通识必修"}
        ])
    }

    #[test]
    fn deduplicate_by_teacher_set_without_partial_pages() -> Result<()> {
        let mut list = items("示例课（上）");
        list[1]["kcmc"] = json!("示例课(上)");
        let mut page = json!({"items":list,"totalPage":"2"});
        assert!(Catalog::offline(page.to_string().as_bytes(), "2024-春").is_err());
        page["totalPage"] = json!("1");
        let data = Catalog::offline(page.to_string().as_bytes(), "2024-春")?;
        assert_eq!(data.courses.len(), 1);
        assert_eq!(data.teachers.len(), 2);
        assert_eq!(
            data.courses.values().next().context("无记录")?.kind,
            "required"
        );
        for (field, value) in [("kkxy", ""), ("rkjs", ";;"), ("kcmc", " ")] {
            let mut bad = list.clone();
            bad[1][field] = json!(value);
            assert!(Catalog::offline(bad.to_string().as_bytes(), "2024-春").is_err());
        }
        Ok(())
    }

    #[tokio::test]
    async fn import_idempotently_and_merge_references() -> Result<()> {
        if std::env::var_os("NWU_INTEGRATION").is_none() {
            return Ok(());
        }
        let app = crate::testing::app().await?;
        let id = Uuid::new_v4();
        let name = format!("导入测试{}", &id.to_string()[..8]);
        let rows = items(&name);
        let mut data = Catalog::offline(rows.to_string().as_bytes(), "2024-春")?;
        data.add(serde_json::from_value(rows)?, "2025-秋")?;
        for count in [1, 0] {
            let mut tx = app.db.begin().await?;
            assert_eq!(insert(&mut tx, &data).await?, count);
            tx.commit().await?;
        }
        let mut tx = app.db.begin().await?;
        let target:i32=query_scalar("SELECT id FROM course_assessment_course WHERE name=$1 AND classification='required' AND search_vector IS NOT NULL")
            .bind(&name).fetch_one(&mut *tx).await?;
        let terms: i64 = query_scalar(
            "SELECT count(*) FROM course_assessment_course_semester WHERE course_id=$1",
        )
        .bind(target)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(terms, 2);
        let actor:i32=query_scalar("INSERT INTO user_user(password,is_superuser,username,first_name,last_name,email,is_staff,is_active,
            date_joined,nickname,avatar_uuid,college_email_verified,private_reply,private_review,uuid)
            VALUES('!',false,$1,'','',$2,false,true,now(),'同学',$3,false,0,0,$4) RETURNING id")
            .bind(id.to_string()).bind(format!("{id}@example.org")).bind(app.default_avatar).bind(id)
            .fetch_one(&mut *tx).await?;
        let source:i32=query_scalar("INSERT INTO course_assessment_course(name,school_id,classification,course_code,
            created_by_id,created_time,dislike_count,like_count,review_count,pinyin)
            SELECT name,school_id,classification,'',$2,now(),0,0,0,pinyin FROM course_assessment_course WHERE id=$1 RETURNING id")
            .bind(target).bind(actor).fetch_one(&mut *tx).await?;
        query(
            "INSERT INTO course_assessment_course_teachers(course_id,teacher_id)
            SELECT $1,teacher_id FROM course_assessment_course_teachers WHERE course_id=$2",
        )
        .bind(source)
        .bind(target)
        .execute(&mut *tx)
        .await?;
        let candidates: Vec<(i32, String, i32, String)> =
            query_as(CANDIDATES).fetch_all(&mut *tx).await?;
        assert!(candidates.iter().any(|v| v.0 == source && v.2 == target));
        query("INSERT INTO course_assessment_review(content,rating,anonymous,course_id,created_by_id,
          create_time,difficulty,grade,homework,like_count,reward,source,edited,modify_time,dislike_count,semester_id,is_deleted,pinyin)
          SELECT '测试',5,true,$1,$2,now(),1,1,1,0,1,'test',false,now(),0,min(id),false,'' FROM course_assessment_semeseter")
          .bind(source).bind(actor).execute(&mut *tx).await?;
        query("INSERT INTO user_user_followed_courses(course_id,user_id) VALUES ($1,$3),($2,$3)")
            .bind(source)
            .bind(target)
            .bind(actor)
            .execute(&mut *tx)
            .await?;
        query(
            r#"INSERT INTO course_assessment_courselike(course_id,created_by_id,"like",create_time)
            VALUES ($1,$3,1,now()),($2,$3,-1,now())"#,
        )
        .bind(source)
        .bind(target)
        .bind(actor)
        .execute(&mut *tx)
        .await?;
        query("INSERT INTO common_notification(kind,payload,dedupe_key,created_at,updated_at,recipient_id)
            VALUES ('reply',$1,$2,now(),now(),$3)")
            .bind(json!({"course":{"id":source,"name":"来源"}})).bind(id.to_string()).bind(actor).execute(&mut *tx).await?;
        assert!(merge(&mut tx, source, target).await.is_err());
        query("DELETE FROM course_assessment_courselike WHERE course_id=$1")
            .bind(target)
            .execute(&mut *tx)
            .await?;
        merge(&mut tx, source, target).await?;
        community::recalculate_in(&mut tx).await?;
        let (votes, reviews, score): (i32, i32, f64) = query_as(
            "SELECT like_count,review_count,average_rating
            FROM course_assessment_course WHERE id=$1",
        )
        .bind(target)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!((votes, reviews, score), (1, 1, 5.0));
        let moved: serde_json::Value =
            query_scalar("SELECT payload FROM common_notification WHERE recipient_id=$1")
                .bind(actor)
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(moved["course"]["id"], target);
        sqlx::query("SET CONSTRAINTS ALL IMMEDIATE")
            .execute(&mut *tx)
            .await?;
        tx.rollback().await?;
        Ok(())
    }
}
