use super::catalog::{NAME, SCHOOL, TEACHERS, TERM, TERMS};
use super::*;

fn pattern(text: &str) -> String {
    let mut value = String::with_capacity(text.len() + 2);
    value.push('%');
    for c in text.chars() {
        if matches!(c, '%' | '_' | '!') {
            value.push('!')
        }
        value.push(c)
    }
    value.push('%');
    value
}

// For these case-invariant literals, exact one- and two-character fragments
// are equivalent to the case-insensitive substring predicate.
fn short_han(text: &str) -> bool {
    (1..=2).contains(&text.chars().count())
        && text.chars().all(|c| matches!(c, '\u{3400}'..='\u{9fff}'))
}

fn paging(data: &Value, key: &str, default: i32, max: i32) -> Result<i64> {
    match data.get(key) {
        None => Ok(i64::from(default)),
        Some(v) => int(v)
            .filter(|n| (1..=max).contains(n))
            .map(i64::from)
            .ok_or_else(|| invalid(key)),
    }
}

pub(super) async fn catalog(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::limit(&app, &a, "search").await?;
    ApiError::require_fields(&data, &["keyword", "type"])?;
    let keyword = text(&data, "keyword", 200)?;
    let kind = text(&data, "type", 30)?;
    let page = paging(&data, "current_page", 1, i32::MAX)?;
    let size = paging(&data, "page_size", 10, 100)?;
    if kind == "resource" {
        return Ok(ok(files::search(&app, &a, keyword, page, size).await?));
    }
    let normalized;
    let keyword = if kind == "course" {
        normalized = keyword
            .replace('（', "(")
            .replace('）', ")")
            .replace([' ', '　'], "");
        normalized.as_str()
    } else {
        keyword
    };
    let py = pinyin(keyword);
    let (table, alias, column, filter, columns, joins) = match kind {
        "teacher" => (
            "teacher",
            "t",
            "name",
            "",
            format!("t.id,t.name,t.avatar_uuid,{SCHOOL} school"),
            "LEFT JOIN course_assessment_school s ON s.id=t.school_id",
        ),
        "course" => (
            "course",
            "c",
            "name",
            "",
            format!(
                r#"c.id,{NAME} name,c.course_code,c.classification,{TEACHERS} teacher,array_to_string({TERMS},' ') semester,
            {SCHOOL} school,json_build_object('average_rating',coalesce(c.average_rating,0),'normalized_rating',coalesce(c.normalized_rating,0)) rating,
            json_build_object('like',c.like_count,'dislike',c.dislike_count) AS "like",c.review_count,
            (SELECT max(modify_time) FROM course_assessment_review WHERE course_id=c.id AND NOT is_deleted) latest_review_time"#
            ),
            "JOIN course_assessment_school s ON s.id=c.school_id",
        ),
        "review" => (
            "review",
            "v",
            "visible_text",
            "NOT v.is_deleted AND ",
            format!(
                r#"v.id,v.content,v.visible_text,v.rating,v.modify_time,{},
            json_build_object('id',c.id,'name',{NAME}) course,{TERM} semester,json_build_object('like',v.like_count,'dislike',v.dislike_count) AS "like""#,
                timeline::identity()
            ),
            "JOIN course_assessment_course c ON c.id=v.course_id JOIN course_assessment_semeseter t ON t.id=v.semester_id JOIN user_user u ON u.id=v.created_by_id",
        ),
        _ => return Err(err(400, "type", "operation_error", "操作错误")),
    };
    // The isolated reading in a mixed keyword may differ from the reading
    // stored for a phrase. Only then do we need contextual matches in
    // addition to the regular indexed hits. Keep the normal path at one SQL.
    let anchors = phonetic::mixed_anchors(keyword);
    // Course keywords already have spaces removed and brackets folded, so
    // the normalized name also contains every literal hit of the raw name.
    // Keep the short-name GIN scan separate: a lossy pinyin bitmap OR would
    // otherwise rebuild all fragments for each rechecked row. UNION removes
    // overlaps before scoring, counting and slicing the page.
    let (literal, short_names, needle) = match kind {
        "course" if short_han(keyword) => (
            "upper(course_code)=upper($1)",
            "UNION SELECT id,name,pinyin FROM course_assessment_course
             WHERE public.nwu_course_parts(name) @> ARRAY[$3::text]",
            keyword.to_owned(),
        ),
        "course" => (
            "upper(course_code)=upper($1) OR upper(translate(name,'（） 　','()')) LIKE upper($3) ESCAPE '!'",
            "",
            pattern(keyword),
        ),
        "review" => (
            "upper(visible_text) LIKE upper($3) ESCAPE '!'",
            "",
            pattern(keyword),
        ),
        _ => (
            "upper(name) LIKE upper($3) ESCAPE '!'",
            "",
            pattern(keyword),
        ),
    };
    // A one- or two-letter pinyin fragment has no usable trigram. A generic
    // LIKE plan can scan the entire GIN index before rechecking every row.
    let py_pattern;
    let (phonetic, py_needle) = if py.len() < 3 {
        ("strpos(upper(pinyin),upper($4))>0", py.as_str())
    } else {
        py_pattern = pattern(&py);
        (
            "upper(pinyin) LIKE upper($4) ESCAPE '!'",
            py_pattern.as_str(),
        )
    };
    let extra = if anchors.is_some() {
        " OR id=ANY($7::int[])"
    } else {
        ""
    };
    // The uncorrelated SELECT parses the text query once, including on
    // sequential scans for broad teacher and review keywords.
    let stmt=format!("WITH candidates AS (
        SELECT id,{column},pinyin FROM course_assessment_{table} v WHERE {filter}
        (search_vector @@ (SELECT plainto_tsquery($1) || plainto_tsquery($2))
         OR {phonetic} OR {literal}{extra})
        {short_names}),
        hits AS MATERIALIZED (
        SELECT id,similarity({column},$1)+similarity(pinyin,$2) AS score FROM candidates),
        totals AS (SELECT count(*) n FROM hits),
        page AS (SELECT id,score FROM hits ORDER BY score DESC,id LIMIT $5 OFFSET (SELECT least($6,(n-1)/$5)*$5 FROM totals))
        SELECT n,(SELECT row_to_json(card) FROM LATERAL (SELECT {columns}) card)
        FROM page JOIN course_assessment_{table} {alias} ON {alias}.id=page.id CROSS JOIN totals {joins}
        ORDER BY page.score DESC,page.id");
    let ranked = query_as::<_, (i64, Value)>(&stmt)
        .bind(keyword)
        .bind(&py)
        .bind(needle)
        .bind(py_needle)
        .bind(size)
        .bind(page - 1);
    let rows = if let Some((literal, latin)) = anchors {
        use futures_util::TryStreamExt;
        let mut tx = app.db.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *tx)
            .await?;
        // Filter by both literal and Latin runs before streaming only the
        // text that wasn't matched by the indexed phonetic key already.
        let candidates = format!(
            "SELECT id,{column} FROM course_assessment_{table} v WHERE {filter}
            upper({column}) LIKE upper($1) ESCAPE '!' AND upper(pinyin) LIKE upper($2) ESCAPE '!'
            AND upper(pinyin) NOT LIKE upper($3) ESCAPE '!'"
        );
        let mut ids = Vec::new();
        {
            let mut rows = query_as::<_, (i32, String)>(&candidates)
                .bind(pattern(literal))
                .bind(pattern(latin))
                .bind(pattern(&py))
                .fetch(&mut *tx);
            let needle = keyword.to_ascii_lowercase();
            while let Some((id, text)) = rows.try_next().await? {
                if mixed_match(&text, &needle) {
                    ids.push(id);
                }
            }
        }
        let rows = ranked.bind(ids).fetch_all(&mut *tx).await?;
        tx.commit().await?;
        rows
    } else {
        ranked.fetch_all(&app.db).await?
    };
    let total = rows.first().map_or(0, |r| r.0);
    let pages = ((total - 1) / size + 1).max(1);
    let page = page.min(pages);
    let highlighter = phonetic::Highlighter::new(keyword, &py);
    let mut hits = Vec::with_capacity(rows.len());
    for (_, mut row) in rows {
        if kind == "review" {
            row["created_by"] = timeline::review_author(&app, &mut row, None);
            let plain = extract(&mut row, "visible_text");
            row["content_highlight_ranges"] =
                json!(highlighter.ranges(plain.as_str().unwrap_or_default()));
        } else {
            if kind == "course" {
                catalog::label(&mut row)
            }
            let name = row["name"].as_str().unwrap_or_default();
            let ranges = if kind == "course" && name.contains([' ', '　']) {
                let offsets: Vec<_> = name
                    .chars()
                    .enumerate()
                    .filter_map(|(i, ch)| (!matches!(ch, ' ' | '　')).then_some(i))
                    .collect();
                highlighter
                    .ranges(&name.replace([' ', '　'], ""))
                    .into_iter()
                    .map(|(a, b)| (offsets[a], offsets[b - 1] + 1))
                    .collect()
            } else {
                highlighter.ranges(name)
            };
            row["name_highlight_ranges"] = json!(ranges);
        }
        hits.push(row);
    }
    Ok(ok(
        json!({"search_result":hits,"total_pages":pages,"current_page":page,"total_count":total,"has_next":page<pages,"has_previous":page>1}),
    ))
}

/// Rebuild in keyset batches with row locks so concurrent edits cannot
/// publish a stale phonetic key. Safe to resume after interruption.
pub async fn reindex(pool: &PgPool) -> Result<()> {
    for (table, field) in [
        ("teacher", "name"),
        ("course", "name"),
        ("review", "content"),
    ] {
        let mut last = i32::MIN;
        let batch = format!(
            "SELECT id,{field} FROM course_assessment_{table} WHERE id>$1 ORDER BY id LIMIT 128 FOR UPDATE"
        );
        loop {
            let mut tx = pool.begin().await?;
            let rows: Vec<(i32, String)> = query_as(&batch).bind(last).fetch_all(&mut *tx).await?;
            let Some((id, _)) = rows.last() else {
                tx.commit().await?;
                break;
            };
            last = *id;
            index_batch(&mut tx, table, rows, false).await?;
            tx.commit().await?;
        }
    }
    Ok(())
}

async fn index_batch(
    db: &mut PgConnection,
    table: &str,
    rows: Vec<(i32, String)>,
    preserve_original: bool,
) -> Result<()> {
    let (ids, texts): (Vec<_>, Vec<_>) = rows
        .into_iter()
        .map(|(id, raw)| {
            let text = if table == "review" {
                html::search_text(&raw)
            } else {
                raw
            };
            (id, text)
        })
        .unzip();
    if preserve_original {
        // Django adoption checks every original column before running reindex.
        query(
            "UPDATE course_assessment_review d SET visible_text=src.body,search_indexed_at=d.modify_time,search_layout_at=d.modify_time
            FROM unnest($1::int[],$2::text[]) AS src(id,body) WHERE d.id=src.id",
        )
        .bind(ids)
        .bind(texts)
        .execute(db)
        .await?;
        return Ok(());
    }
    let plain = if table == "review" {
        "visible_text=src.body,search_indexed_at=d.modify_time,search_layout_at=d.modify_time,"
    } else {
        ""
    };
    let keys: Vec<_> = texts.iter().map(|s| pinyin(s)).collect();
    query(&format!(
        "UPDATE course_assessment_{table} d SET {plain}pinyin=src.py,
            search_vector=setweight(to_tsvector(src.body),'A')||setweight(to_tsvector(src.py),'B')
            FROM unnest($1::int[],$2::text[],$3::text[]) AS src(id,body,py) WHERE d.id=src.id"
    ))
    .bind(ids)
    .bind(texts)
    .bind(keys)
    .execute(db)
    .await?;
    Ok(())
}

// Runs in the DDL transaction. Bound memory even on large imported catalogues.
pub(crate) async fn backfill_reviews(db: &mut PgConnection, adopting: bool) -> Result<()> {
    let mut last = i32::MIN;
    loop {
        let rows = query_as::<_, (i32, String)>(
            "SELECT id,content FROM course_assessment_review WHERE id>$1
            AND (visible_text IS NULL OR search_layout_at IS DISTINCT FROM modify_time)
            ORDER BY id LIMIT 128",
        )
        .bind(last)
        .fetch_all(&mut *db)
        .await?;
        let Some((id, _)) = rows.last() else {
            return Ok(());
        };
        last = *id;
        index_batch(db, "review", rows, adopting).await?;
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn escaped_like() {
        assert_eq!(super::pattern("a_%!"), "%a!_!%!!%")
    }
}
