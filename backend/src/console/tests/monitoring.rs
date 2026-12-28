use super::*;

const COLLECT: &str = "/api/monitoring/";
const DASHBOARD: &str = "/api/management/monitoring/";
const SESSION: &str = "/api/management/session/";

fn event() -> Value {
    json!({
        "id":Uuid::new_v4(), "at":chrono::Utc::now().timestamp_millis(),
        "release":"012abcd", "browser":"Firefox/122", "page":"/disk", "kind":"load", "ms":400
    })
}

fn guest() -> axum::http::request::Builder {
    Request::post(COLLECT)
        .header("host", "localhost")
        .header("sec-fetch-mode", "cors")
        .header("cookie", "csrftoken=01234567890123456789012345678901")
        .header("x-csrftoken", "01234567890123456789012345678901")
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn anonymous_collection_validates_csrf_and_quotas_per_event() -> Result<()> {
    let app = crate::testing::with_temp_tables(&["nwu_frontend_events", "nwu_limit"]).await?;
    let router = crate::router(app.clone());
    let post = |origin: &str, mime: &str, events: Value| -> Result<_> {
        let request = guest()
            .header("origin", origin)
            .header("content-type", mime)
            .body(Body::from(json!({"events":events}).to_string()))?;
        Ok(router.clone().oneshot(request))
    };
    let send = |events| post("http://localhost", "application/json", events);
    assert_eq!(
        post("http://other", "application/json", json!([event()]))?
            .await?
            .status(),
        403
    );
    assert_eq!(
        post("http://localhost", "text/plain", json!([event()]))?
            .await?
            .status(),
        415
    );
    assert_eq!(send(json!(["x".repeat(17000)]))?.await?.status(), 413);
    assert_eq!(send(json!([]))?.await?.status(), 400);
    assert_eq!(send(json!(vec![event(); 21]))?.await?.status(), 400);
    for (key, bad) in [
        ("id", json!(Uuid::nil())),
        ("browser", json!("Firefox/123 private")),
        ("release", json!("secret!")),
        ("ms", json!(-1)),
        ("ms", json!(600001)),
        ("chunk", json!("/path")),
        ("page", json!("/disk/file")),
        ("page", json!("/manage")),
        ("message", json!("secret")),
        ("kind", json!("input")),
        (
            "context",
            json!({"source":"vue","category":"runtime","mounted":true}),
        ),
    ] {
        let mut item = event();
        item[key] = bad;
        assert_eq!(send(json!([event(), item]))?.await?.status(), 400, "{key}");
    }
    let records: Vec<_> = (0..20).map(|_| event()).collect();
    for _ in 0..2 {
        let res = send(json!(records))?.await?;
        assert_eq!(res.status(), 200);
    }
    // Rotate the browser on each request. The same address can submit at most
    // another 70 records and a rejected batch leaves no quota or partial rows.
    for size in [20, 20, 20, 10] {
        assert_eq!(
            send(json!((0..size).map(|_| event()).collect::<Vec<_>>()))?
                .await?
                .status(),
            200
        );
    }
    let limited = send(json!([event()]))?.await?;
    assert_eq!(limited.status(), 429);
    assert!(limited.headers().contains_key(header::RETRY_AFTER));
    let counter =
        || query_scalar::<_, i64>("SELECT count(*) FROM nwu_frontend_events").fetch_one(&app.db);
    assert_eq!(counter().await?, 90);
    let quotas: Vec<i32> = query_scalar(
        "SELECT cardinality(hits) FROM nwu_limit WHERE id NOT LIKE 'monitor:browser:%'",
    )
    .fetch_all(&app.db)
    .await?;
    assert_eq!(quotas, [90, 90, 90]);
    for (policy, quota) in [("browser", 40), ("minute", 180), ("hour", 840)] {
        query("UPDATE nwu_limit SET hits=CASE WHEN id LIKE $1 THEN array_fill(now(), ARRAY[$2::int]) ELSE '{}'::timestamptz[] END")
            .bind(format!("monitor:{policy}:%")).bind(quota).execute(&app.db).await?;
        let mut tx = app.db.begin().await?;
        let actor = crate::Actor::default();
        if policy == "browser" {
            auth::limit_monitoring(&mut tx, &actor, 20).await?;
            auth::limit_monitoring(&mut tx, &actor, 20).await?;
        }
        let error = auth::limit_monitoring(&mut tx, &actor, 1)
            .await
            .unwrap_err();
        assert_eq!(error.status, 429, "{policy}");
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn restricted_dashboard_merges_replays_and_reports_release_percentiles() -> Result<()> {
    let app = crate::testing::with_temp_tables(&[
        "nwu_frontend_events",
        "nwu_limit",
        "nwu_sessions",
        "nwu_permissions",
        "management_panel_adminpasskeycredential",
        "management_panel_adminpasskeystate",
        "user_user",
    ])
    .await?;
    let root = Client::new(&app, true).await?;
    let mut staff = Client::new(&app, false).await?;
    assert_eq!(
        root.api("GET", SESSION, None).await?["permissions"]["view_monitoring"],
        true
    );
    assert_eq!(
        staff.api("GET", SESSION, None).await?["permissions"]["view_monitoring"],
        false
    );
    staff.request("GET", DASHBOARD, None, 403).await?;
    staff.session.clear();
    staff.request("GET", DASHBOARD, None, 404).await?;
    assert_eq!(
        root.api("GET", DASHBOARD, None).await?,
        json!({"today_errors":0,"errors":[],"releases":[]})
    );

    let mut error = event();
    error.as_object_mut().unwrap().remove("ms");
    error["kind"] = json!("error");
    error["error_type"] = json!("TypeError");
    error["chunk"] = json!("Abcd-_12");
    error["line"] = json!(12);
    error["col"] = json!(340);
    let context = json!({
        "source":"router","category":"module","target_page":"/review/course",
        "mounted":false,"asset":"Abcd-_12"
    });
    for (key, bad) in [
        ("source", json!("private")),
        ("category", json!("failed at /secret")),
        ("target_page", json!("/disk/secret")),
        ("target_page", json!("/manage")),
        ("asset", json!("/a.js?token=1234")),
        ("mounted", json!("yes")),
        ("stack", json!("sensitive")),
    ] {
        let mut malformed = error.clone();
        malformed["context"] = context.clone();
        malformed["context"][key] = bad;
        staff
            .request("POST", COLLECT, Some(json!({"events":[malformed]})), 400)
            .await?;
    }
    for (key, value) in [
        ("error_type", json!("private")),
        ("chunk", json!("a/file.js")),
        ("line", json!(10000001)),
        ("col", json!(-2)),
    ] {
        let mut malformed = error.clone();
        malformed[key] = value;
        staff
            .request("POST", COLLECT, Some(json!({"events":[malformed]})), 400)
            .await?;
    }
    let mut older = error.clone();
    older["id"] = json!(Uuid::new_v4());
    older["browser"] = json!("Safari");
    older["at"] = json!(chrono::Utc::now().timestamp_millis() - 3_600_000);
    let mut expired = event();
    expired["at"] = json!(0);
    let mut previous = event();
    previous["release"] = json!("unknown");
    previous["kind"] = json!("directory");
    previous["at"] = older["at"].clone();
    let mut contextual = error.clone();
    contextual["id"] = json!(Uuid::new_v4());
    contextual["context"] = context.clone();
    let mut items = vec![error, older, expired, previous, contextual];
    for ms in [100, 200, 300, 600] {
        let mut load = event();
        load["ms"] = json!(ms);
        items.push(load);
    }
    for accepted in [8, 0] {
        let result = staff
            .api("POST", COLLECT, Some(json!({"events":items})))
            .await?;
        assert_eq!(result["accepted"], accepted);
    }
    let stats = root.api("GET", DASHBOARD, None).await?;
    let today: i64 = query_scalar("SELECT count(*) FROM nwu_frontend_events WHERE kind='error' AND occurred_at::date=current_date")
        .fetch_one(&app.db).await?;
    assert_eq!(stats["today_errors"], today);
    let groups = stats["errors"].as_array().unwrap();
    assert_eq!(groups.len(), 2);
    let legacy = groups.iter().find(|row| row["context"].is_null()).unwrap();
    assert_eq!(legacy["count"], 2);
    assert_eq!(legacy["browser"], "Firefox/122");
    assert!(
        groups
            .iter()
            .any(|row| row["context"] == context && row["count"] == 1)
    );
    chrono::DateTime::parse_from_rfc3339(stats["errors"][0]["last_at"].as_str().unwrap())?;
    assert_eq!(stats["releases"][0]["errors"], 3);
    assert_eq!(
        stats["releases"][0]["load"],
        json!({"samples":4,"p75_ms":300})
    );
    assert_eq!(
        stats["releases"][0]["route"],
        json!({"samples":0,"p75_ms":null})
    );
    assert_eq!(
        stats["releases"][1]["directory"],
        json!({"samples":1,"p75_ms":400})
    );
    query("UPDATE nwu_sessions SET elevated_until=now()")
        .execute(&app.db)
        .await?;
    root.request("GET", DASHBOARD, None, 403).await?;
    Ok(())
}
