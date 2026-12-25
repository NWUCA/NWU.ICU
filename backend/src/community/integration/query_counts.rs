//! Measure statements actually executed by PostgreSQL. The isolated test
//! project runs serially, so deltas need no cluster-wide counter reset.
use super::*;

async fn calls(db: &PgPool) -> Result<i64> {
    Ok(query_scalar(
        "SELECT coalesce(sum(calls),0)::bigint FROM public.pg_stat_statements
        WHERE dbid=(SELECT oid FROM pg_database WHERE datname=current_database())
        AND toplevel AND query NOT ILIKE '%pg_stat_statements%'
        AND ltrim(query) ~* '^(SELECT|WITH|INSERT|UPDATE|DELETE)'",
    )
    .fetch_one(db)
    .await?)
}

async fn measure(
    db: &PgPool,
    request: impl Future<Output = Result<Value>>,
) -> Result<(Value, i64)> {
    let before = calls(db).await?;
    let body = request.await?;
    Ok((body, calls(db).await? - before))
}

fn bounded(label: &str, counts: [i64; 2], limit: i64) {
    assert!(
        (1..=limit).contains(&counts[0]),
        "{label}: {counts:?}, limit {limit}"
    );
    assert_eq!(counts[0], counts[1], "{label} scales with page size");
}

#[tokio::test]
async fn catalogue_and_reply_preview_queries_do_not_scale_with_page_size() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = ratings::catalogue().await?;
    query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA public")
        .execute(&app.db)
        .await?;
    let reader = Client::new(&app, false).await?;
    let (ids, term) = ratings::courses(&app.db).await?;
    for _ in 0..3 {
        let writer = Client::new(&app, false).await?;
        let saved = writer
            .post("assessment/review/", ratings::review(ids[0], term, 4), 200)
            .await?;
        query(
            "INSERT INTO course_assessment_reviewreply
            (review_id,created_by_id,content,create_time,is_deleted,like_count,dislike_count)
            SELECT $1,$2,'讨论',now(),i=1,0,0 FROM generate_series(1,21) i",
        )
        .bind(int(&saved["review_id"]).context("review id")?)
        .bind(reader.user)
        .execute(&app.db)
        .await?;
    }
    let mut latest = [0; 2];
    let mut list = [0; 2];
    let mut search = [0; 2];
    let mut details = [0; 2];
    for (i, size) in [1, 3].into_iter().enumerate() {
        let (page, n) = measure(
            &app.db,
            reader.get(&format!("assessment/latest-review/?pageSize={size}")),
        )
        .await?;
        latest[i] = n;
        assert_eq!(page["results"].as_array().context("latest")?.len(), size);
        assert!(page["results"][0]["course"]["semester"].is_string());
        let (page, n) = measure(
            &app.db,
            reader.get(&format!(
                "assessment/courselist/?course_type=general&pageSize={size}"
            )),
        )
        .await?;
        list[i] = n;
        assert_eq!(page["count"], 3);
        assert_eq!(page["results"].as_array().context("courses")?.len(), size);
        let (page, n) = measure(
            &app.db,
            reader.post(
                "search/",
                json!({"type":"course","keyword":"Fixture","page_size":size}),
                200,
            ),
        )
        .await?;
        search[i] = n;
        assert_eq!(
            page["search_result"].as_array().context("search")?.len(),
            size
        );
        assert!(page["search_result"][0]["school"].is_string());
        let (page, n) = measure(
            &app.db,
            reader.get(&format!("assessment/course/{}/?pageSize={size}", ids[0])),
        )
        .await?;
        details[i] = n;
        let reviews = page["reviews"]["results"].as_array().context("reviews")?;
        assert_eq!(reviews.len(), size);
        for row in reviews {
            assert_eq!(row["reply_count"], 21);
            assert_eq!(row["reply"].as_array().context("preview")?.len(), 20);
            assert_eq!(row["reply_next_cursor"], row["reply"][19]["id"]);
        }
    }
    bounded("latest reviews", latest, 2);
    bounded("course list", list, 2);
    bounded("search with rate limit", search, 2);
    bounded("course with reply previews", details, 6);
    for course in ids {
        reader
            .post("assessment/review/", ratings::review(course, term, 4), 200)
            .await?;
    }
    // Moving LIMIT below the projections must preserve ordering, ties and
    // data associated with a nonzero offset.
    for (path, section) in [
        ("assessment/courselist/?order_by=rating".to_owned(), false),
        ("assessment/courselist/?order_by=popular".to_owned(), false),
        ("assessment/latest-review/?desc=0".to_owned(), false),
        (format!("assessment/course/{}/?sort=liked", ids[0]), true),
        (
            format!("assessment/user/activities/review/{}/?desc=1", reader.user),
            false,
        ),
        (
            format!("assessment/user/activities/reply/{}/?desc=1", reader.user),
            false,
        ),
    ] {
        let full = reader.get(&format!("{path}&pageSize=3")).await?;
        let last = reader.get(&format!("{path}&pageSize=1&page=3")).await?;
        let (full, last) = if section {
            (&full["reviews"], &last["reviews"])
        } else {
            (&full, &last)
        };
        assert!(full["results"][2]["id"].is_number(), "{path}");
        assert_eq!(full["results"][2], last["results"][0], "{path}");
    }
    Ok(())
}

#[tokio::test]
async fn unread_and_conversation_queries_stay_bounded_across_senders() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    query("CREATE EXTENSION IF NOT EXISTS pg_stat_statements WITH SCHEMA public")
        .execute(&app.db)
        .await?;
    let reader = Client::new(&app, false).await?;
    let mut unread = [0; 2];
    let mut inbox = [0; 2];
    for (i, (additional, count)) in [(1, 1), (3, 4)].into_iter().enumerate() {
        for _ in 0..additional {
            let writer = Client::new(&app, false).await?;
            let sent = writer
                .post(
                    "message/",
                    json!({"receiver":reader.user,"content":"已读"}),
                    201,
                )
                .await?;
            reader
                .post(
                    &format!("message/user/{}/read/", writer.user),
                    json!({"through_message_id":sent["message"]}),
                    200,
                )
                .await?;
            writer
                .post(
                    "message/",
                    json!({"receiver":reader.user,"content":"未读"}),
                    201,
                )
                .await?;
            query("INSERT INTO common_notification(kind,payload,dedupe_key,created_at,updated_at,recipient_id)
                VALUES ('like','{}',$1,now(),now(),$2)")
                .bind(Uuid::new_v4().to_string()).bind(reader.user).execute(&app.db).await?;
        }
        let (body, n) = measure(&app.db, reader.get("message/unread/")).await?;
        unread[i] = n;
        assert_eq!(
            body["unread"],
            json!({"user":count,"like":count,"system":0,"reply":0})
        );
        assert_eq!(body["total"], 2 * count);
        let (body, n) = measure(&app.db, reader.get("message/user/")).await?;
        inbox[i] = n;
        let rows = body["results"].as_array().context("inbox")?;
        assert_eq!(rows.len(), count);
        assert!(rows.iter().all(|r| r["unread_count"] == 1));
    }
    bounded("unread totals", unread, 1);
    bounded("inbox", inbox, 2);
    Ok(())
}
