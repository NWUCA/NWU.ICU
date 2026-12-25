use super::*;

// The prior is global. Use an empty set of courses and reviews so the
// expected scores do not depend on which other tests ran first.
pub(super) async fn catalogue() -> Result<App> {
    crate::testing::with_temp_tables(&[
        "course_assessment_course",
        "course_assessment_review",
        "course_assessment_reviewhistory",
        "course_assessment_courselike",
        "course_assessment_reviewreply",
        "course_assessment_reviewandreplylike",
        "course_assessment_course_semester",
        "course_assessment_course_teachers",
    ])
    .await
}

pub(super) async fn courses(db: &PgPool) -> Result<([i32; 3], i32)> {
    let ids:Vec<i32> = query_scalar("INSERT INTO course_assessment_course
        (name,school_id,classification,created_time,course_code,dislike_count,like_count,review_count,pinyin)
        SELECT $1::text||i,(SELECT min(id) FROM course_assessment_school),'general',now(),'',0,0,0,''
        FROM generate_series(1,3) i ORDER BY i RETURNING id")
        .bind(format!("Fixture{}",&Uuid::new_v4().simple().to_string()[..8]))
        .fetch_all(db).await?;
    let semester = query_scalar("SELECT min(id) FROM course_assessment_semeseter")
        .fetch_one(db)
        .await?;
    Ok((ids.try_into().ok().context("three courses")?, semester))
}

pub(super) fn review(course: i32, semester: i32, rating: i32) -> Value {
    json!({"course":course,"semester":semester,"rating":rating,"anonymous":false,
        "difficulty":3,"grade":4,"homework":2,"reward":5,"content":"课程评价"})
}

const PATH: &str = "assessment/review/";
type Scores = Vec<(f64, f64, i32)>;
async fn scores(db: &PgPool, ids: &[i32]) -> Result<Scores> {
    Ok(query_as(
        "SELECT average_rating,normalized_rating,review_count
        FROM course_assessment_course WHERE id=ANY($1) ORDER BY id",
    )
    .bind(ids)
    .fetch_all(db)
    .await?)
}

#[tokio::test]
async fn course_facets_follow_the_other_filter_and_related_scores_match_detail() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = catalogue().await?;
    let (ids, term) = courses(&app.db).await?;
    let (spring, name): (i32, String) = query_as(
        r"SELECT id,name FROM course_assessment_semeseter WHERE id<>$1 AND name ~ '\S' ORDER BY id LIMIT 1",
    ).bind(term).fetch_one(&app.db).await?;
    query("UPDATE course_assessment_course SET name=(SELECT name FROM course_assessment_course WHERE id=$1) WHERE id=$2")
        .bind(ids[0]).bind(ids[1]).execute(&app.db).await?;
    let me = Client::new(&app, false).await?;
    me.post(PATH, review(ids[1], term, 2), 200).await?;
    for (semester, stars) in [(term, 3), (spring, 4), (spring, 5), (spring, 4)] {
        Client::new(&app, false)
            .await?
            .post(PATH, review(ids[0], semester, stars), 200)
            .await?;
    }
    let path = format!("assessment/course/{}/", ids[0]);
    let detail = me
        .get(&format!("{path}?semester={spring}&rating=3"))
        .await?;
    let reviews = &detail["reviews"];
    assert_eq!(reviews["count"], 0);
    let facets = &reviews["facets"];
    assert_eq!(facets["selected_semester_name"], name);
    assert_eq!(
        facets["ratings"],
        json!([{"rating":5,"count":1},{"rating":4,"count":2}])
    );
    assert_eq!(
        facets["semesters"].as_array().context("semesters")?.len(),
        1
    );
    assert_eq!(facets["semesters"][0]["semester_id"], term);
    assert_eq!(facets["semesters"][0]["count"], 1);
    let related = &detail["other_dup_name_course"][0];
    assert_eq!(related["course_id"], ids[1]);
    assert_eq!(related["rating"].as_f64(), Some(2.));
    let actual = scores(&app.db, &ids).await?;
    assert_ne!(actual[1].1, 2.);
    assert_eq!(related["normalized_rating"].as_f64(), Some(actual[1].1));
    let filtered = me
        .get(&format!("{path}?semester={spring}&rating=4"))
        .await?;
    assert_eq!(filtered["reviews"]["count"], 2);
    assert_eq!(filtered["reviews"]["facets"]["semesters"][0]["count"], 2);
    let missing = me.get(&format!("{path}?semester=-1")).await?;
    assert!(missing["reviews"]["facets"]["selected_semester_name"].is_null());
    assert_eq!(missing["reviews"]["facets"]["ratings"], json!([]));
    assert_eq!(me.get(&path).await?["reviews"]["count"], 4);
    Ok(())
}

#[tokio::test]
async fn shared_prior_is_independent_of_order_and_votes() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    for order in [[0, 1], [1, 0]] {
        let app = catalogue().await?;
        let writer = Client::new(&app, false).await?;
        let voter = Client::new(&app, false).await?;
        let (ids, term) = courses(&app.db).await?;
        for i in order {
            writer
                .post(PATH, review(ids[i], term, [5, 1][i]), 200)
                .await?;
        }
        let expected = [(5., 4., 1), (1., 2., 1), (0., 0., 0)];
        assert_eq!(scores(&app.db, &ids).await?, expected);
        voter
            .post(
                "assessment/course/like/",
                json!({"course_id":ids[0],"like":1}),
                200,
            )
            .await?;
        assert_eq!(scores(&app.db, &ids).await?, expected);
    }
    Ok(())
}

#[tokio::test]
async fn edits_deletion_rollback_and_restore_recompute_other_courses() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = catalogue().await?;
    let writer = Client::new(&app, false).await?;
    let (ids, term) = courses(&app.db).await?;
    let first = writer.post(PATH, review(ids[0], term, 5), 200).await?;
    writer.post(PATH, review(ids[1], term, 1), 200).await?;
    let mut edit = review(ids[0], term, 3);
    edit["review_id"] = first["review_id"].clone();
    edit["version"] = first["version"].clone();
    let saved = writer.call("PUT", PATH, edit, 200).await?;
    let expected = [(3., 2.5, 1), (1., 1.5, 1), (0., 0., 0)];
    assert_eq!(scores(&app.db, &ids).await?, expected);
    let id = int(&saved["review_id"]).context("review id")?;
    let actor = Actor {
        user: writer.user,
        ..Default::default()
    };
    let mut tx = app.db.begin().await?;
    remove_review_in(
        &mut tx,
        &actor,
        id,
        Some(saved["version"].as_str().context("version")?),
    )
    .await?;
    assert_eq!(
        query_scalar::<_, f64>(
            "SELECT normalized_rating FROM course_assessment_course WHERE id=$1"
        )
        .bind(ids[1])
        .fetch_one(&mut *tx)
        .await?,
        1.
    );
    tx.rollback().await?;
    assert_eq!(scores(&app.db, &ids).await?, expected);
    writer.call("DELETE", PATH, saved, 200).await?;
    assert_eq!(
        scores(&app.db, &ids).await?,
        [(0., 0., 0), (1., 1., 1), (0., 0., 0)]
    );
    query("UPDATE course_assessment_review SET is_deleted=false,deleted_at=NULL WHERE id=$1")
        .bind(id)
        .execute(&app.db)
        .await?;
    recalculate(&app.db).await?;
    assert_eq!(scores(&app.db, &ids).await?, expected);
    query("DELETE FROM pg_temp.course_assessment_review")
        .execute(&app.db)
        .await?;
    recalculate(&app.db).await?;
    assert_eq!(scores(&app.db, &ids).await?, [(0., 0., 0); 3]);
    Ok(())
}

#[tokio::test]
async fn repair_uses_review_counts_and_excludes_deleted_reviews() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = catalogue().await?;
    let (ids, term) = courses(&app.db).await?;
    let first = Client::new(&app, false).await?;
    let other = Client::new(&app, false).await?;
    first.post(PATH, review(ids[0], term, 5), 200).await?;
    other.post(PATH, review(ids[0], term, 3), 200).await?;
    let deleted = other.post(PATH, review(ids[1], term, 5), 200).await?;
    other.call("DELETE", PATH, deleted, 200).await?;
    first.post(PATH, review(ids[1], term, 1), 200).await?;
    query("UPDATE pg_temp.course_assessment_course SET average_rating=99, normalized_rating=99,review_count=99")
        .execute(&app.db).await?;
    recalculate(&app.db).await?;
    assert_eq!(
        scores(&app.db, &ids).await?,
        [(4., 12.5 / 3.5, 2), (1., 5.5 / 2.5, 1), (0., 0., 0)]
    );
    let versions = || {
        query_scalar::<_, String>("SELECT xmin::text FROM course_assessment_course ORDER BY id")
            .fetch_all(&app.db)
    };
    let before = versions().await?;
    recalculate(&app.db).await?;
    assert_eq!(versions().await?, before);
    Ok(())
}

#[tokio::test]
async fn simultaneous_reviews_commit_one_global_baseline() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    // Use the multi-connection pool here. Include any pre-existing reviews
    // in the independent expectation instead of clearing shared test data.
    let app = crate::testing::app().await?;
    let (ids, term) = courses(&app.db).await?;
    let first = Client::new(&app, false).await?;
    let other = Client::new(&app, false).await?;
    let (total,count,rated):(f64,f64,f64) = query_as("SELECT coalesce(sum(rating),0)::float8,
        count(*)::float8,count(DISTINCT course_id)::float8 FROM course_assessment_review WHERE NOT is_deleted")
        .fetch_one(&app.db).await?;
    tokio::try_join!(
        first.post(PATH, review(ids[0], term, 5), 200),
        other.post(PATH, review(ids[1], term, 1), 200)
    )?;
    let normalized =
        |value: f64| (value + (total + 6.) / (rated + 2.)) / (1. + (count + 2.) / (rated + 2.));
    let expected = [
        (5., normalized(5.), 1),
        (1., normalized(1.), 1),
        (0., 0., 0),
    ];
    assert_eq!(scores(&app.db, &ids).await?, expected);
    recalculate(&app.db).await?;
    assert_eq!(scores(&app.db, &ids).await?, expected);
    Ok(())
}
