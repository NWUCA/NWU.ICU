use super::*;

#[tokio::test]
async fn course_search_keeps_literal_hits_ranking_and_pagination() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = ratings::catalogue().await?;
    let reader = Client::new(&app, false).await?;
    let insert = format!(
        "INSERT INTO course_assessment_course
         (name,pinyin,course_code,school_id,classification,created_time,dislike_count,like_count,review_count,search_vector)
         VALUES ($1,$2,$3,(SELECT min(id) FROM course_assessment_school),'general',now(),0,0,0,{})",
        catalog::VECTOR
    );
    for (name, code) in [
        ("高　等数 学（上）", "Ma101"),
        ("离散数学", "MA101A"),
        ("数学", "MA201"),
        ("数学", "MA202"),
        ("数学", "MA203"),
        ("ShuXue导论", "MA204"),
        ("重庆银行", "EC101"),
        ("Theory Network", "CS101"),
        ("实验%_!", "CS102"),
        ("实验abc", "CS103"),
    ] {
        query(&insert)
            .bind(name)
            .bind(pinyin(name))
            .bind(code)
            .execute(&app.db)
            .await?;
    }

    // Independent full scan of the ff53ca0 predicates. strpos is the literal
    // equivalent of escaped LIKE; rank before slicing so ties span pages.
    let reference = "SELECT id FROM course_assessment_course
        WHERE search_vector @@ (plainto_tsquery($1) || plainto_tsquery($2))
           OR strpos(upper(name),upper($1))>0 OR strpos(upper(pinyin),upper($2))>0
           OR upper(course_code)=upper($1)
           OR strpos(upper(translate(name,'（） 　','()')),upper($1))>0
        ORDER BY similarity(name,$1)+similarity(pinyin,$2) DESC,id";
    for (keyword, normalized, count) in [
        ("mA 101", "mA101", 1usize),
        ("ma10", "ma10", 0),
        ("高等　数 学(上)", "高等数学(上)", 1),
        ("学（上）", "学(上)", 1),
        ("学", "学", 6),
        ("数学", "数学", 6),
        ("shuxue", "shuxue", 5),
        ("network,theory", "network,theory", 1),
        ("%", "%", 1),
        ("_", "_", 1),
        ("!", "!", 1),
        ("%_!", "%_!", 1),
    ] {
        let ids: Vec<i32> = query_scalar(reference)
            .bind(normalized)
            .bind(pinyin(normalized))
            .fetch_all(&app.db)
            .await?;
        assert_eq!(ids.len(), count, "{keyword}");
        let pages = count.div_ceil(2).max(1);
        for requested in 1..=pages + 1 {
            let result = reader
                .post(
                    "search/",
                    json!({"type":"course","keyword":keyword,"page_size":2,"current_page":requested}),
                    200,
                )
                .await?;
            let page = requested.min(pages);
            let start = (page - 1) * 2;
            let hits = result["search_result"].as_array().context("hits")?;
            let actual: Vec<_> = hits.iter().filter_map(|row| int(&row["id"])).collect();
            assert_eq!(actual.len(), hits.len());
            assert_eq!(
                actual,
                ids[start..count.min(start + 2)],
                "{keyword} page {requested}"
            );
            assert_eq!(result["total_count"], count);
            assert_eq!(result["total_pages"], pages);
            assert_eq!(result["current_page"], page);
            assert_eq!(result["has_previous"], page > 1);
            assert_eq!(result["has_next"], page < pages);
        }
    }

    // This hit requires the contextual reading of 重 in 重庆.
    let mixed = reader
        .post(
            "search/",
            json!({"type":"course","keyword":"重Qing银Hang"}),
            200,
        )
        .await?;
    assert_eq!(mixed["total_count"], 1);
    assert_eq!(mixed["search_result"][0]["course_code"], "EC101");
    assert_eq!(
        mixed["search_result"][0]["name_highlight_ranges"],
        json!([[0, 4]])
    );
    Ok(())
}

#[tokio::test]
async fn short_queries_match_teachers_and_only_visible_reviews() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = ratings::catalogue().await?;
    query("CREATE TEMP TABLE course_assessment_teacher (LIKE public.course_assessment_teacher INCLUDING ALL)")
        .execute(&app.db)
        .await?;
    let reader = Client::new(&app, false).await?;
    let (courses, term) = ratings::courses(&app.db).await?;
    let school = reader.get("assessment/school/").await?["schools"][0]["id"].clone();
    let teacher = reader
        .post(
            "assessment/teacher/",
            json!({"name":"张小明","school":school}),
            200,
        )
        .await?;
    let mut reviews = Vec::new();
    for course in &courses[..2] {
        let mut review = ratings::review(*course, term, 5);
        review["content"] = json!("<p>张小<strong>明</strong>老师</p>");
        reviews.push(reader.post("assessment/review/", review, 200).await?);
    }
    reader
        .call("DELETE", "assessment/review/", reviews.remove(0), 200)
        .await?;
    for (kind, id) in [
        ("teacher", &teacher["teacher_id"]),
        ("review", &reviews[0]["review_id"]),
    ] {
        for keyword in ["小明", "xi", "小Ming"] {
            let result = reader
                .post("search/", json!({"type":kind,"keyword":keyword}), 200)
                .await?;
            assert_eq!(result["total_count"], 1, "{kind} {keyword}");
            assert_eq!(&result["search_result"][0]["id"], id);
        }
    }
    Ok(())
}
