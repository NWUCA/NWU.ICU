use super::*;

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn retries_confirm_one_edit_even_after_a_later_revision() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let owner = admin(&app).await?;
    let client = router(&app, &owner);
    let base = "/api/upload/request/";
    let target = format!("/edits-{}", random());
    let create_token = Uuid::new_v4();
    let created = call(
        &client,
        multipart(
            base,
            Method::POST,
            form(&target, "base.pdf", create_token, "abc"),
        )?,
        201,
    )
    .await?;
    let id = &created["upload_request"]["id"];
    let first_file = &created["upload_request"]["files"][0]["id"];
    let uri = format!("{base}{id}/");
    let token = Uuid::new_v4();
    let check = format!("{base}?edit_request_id={token}");
    let edit = |key: Uuid, revision: i32, name: &str, data: &str, remove: bool| {
        let field = |name: &str, value: &str| {
            format!(
                "--test-boundary\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            )
        };
        let mut body = field("edit_request_id", &key.to_string());
        body += &field("expected_revision", &revision.to_string());
        if remove {
            body += &field("remove_file_ids", &first_file.to_string());
        }
        body += &form(&target, name, create_token, data);
        multipart(&uri, Method::PUT, body)
    };
    let update = || edit(token, 1, "second.pdf", "abc", false);
    assert!(get(&client, &check).await?["confirmed_edit"].is_null());
    let (a, b) = tokio::try_join!(call(&client, update()?, 200), call(&client, update()?, 200))?;
    for row in [a, b] {
        let request = &row["upload_request"];
        assert_eq!(request["revision"], 2);
        assert_eq!(request["total_size"], 6);
        assert_eq!(request["client_request_id"], create_token.to_string());
    }
    // Same filename and size, different content or removals must conflict.
    call(&client, edit(token, 1, "second.pdf", "xyz", false)?, 409).await?;
    call(&client, edit(token, 1, "second.pdf", "abc", true)?, 409).await?;
    call(&client, edit(token, 2, "second.pdf", "abc", false)?, 409).await?;
    // A failed stale edit does not consume its token.
    let next = Uuid::new_v4();
    call(&client, edit(next, 1, "third.pdf", "more", false)?, 409).await?;
    call(&client, edit(next, 2, "third.pdf", "more", false)?, 200).await?;
    let replay = call(&client, update()?, 200).await?;
    assert_eq!(replay["upload_request"]["revision"], 3);
    assert_eq!(replay["upload_request"]["total_size"], 10);
    assert_eq!(
        get(&client, &check).await?["confirmed_edit"],
        json!({
            "edit_request_id": token, "upload_request_id": id, "revision": 2,
        })
    );
    let other = router(
        &app,
        &Actor {
            user: i32::MAX,
            ..Actor::default()
        },
    );
    assert!(get(&other, &check).await?["confirmed_edit"].is_null());
    Ok(())
}

async fn isolated_uploads() -> anyhow::Result<(App, Router)> {
    let app = crate::testing::with_temp_tables(&[
        "common_resourceuploadrequest",
        "common_resourceuploadsubmission",
        "common_resourceuploadfile",
        "common_resourcenotificationoutbox",
        "nwu_upload_edit_receipts",
        "pending_cleanup",
    ])
    .await?;
    let client = router(&app, &admin(&app).await?);
    Ok((app, client))
}

fn multipart(path: &str, method: Method, body: String) -> axum::http::Result<Request<Body>> {
    request(path)
        .method(method)
        .header(
            "content-type",
            "multipart/form-data; boundary=test-boundary",
        )
        .body(Body::from(body))
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn failed_outbox_insert_undoes_the_submission_and_staging_before_retry() -> anyhow::Result<()>
{
    let (app, client) = isolated_uploads().await?;
    let endpoint = "/api/upload/request/";
    let target = format!("/tx-{}", random());
    let token = Uuid::new_v4();
    let create = || {
        multipart(
            endpoint,
            Method::POST,
            form(&target, "one.pdf", token, "abc"),
        )
    };
    let directory = media_root().join("resource_uploads");
    std::fs::create_dir_all(&directory)?;
    let staged = || -> io::Result<HashSet<_>> {
        std::fs::read_dir(&directory)?
            .map(|item| item.map(|e| e.file_name()))
            .collect()
    };
    let before = staged()?;
    // This fails after the request, receipt and file rows were written and
    // the cleanup journal was claimed, before COMMIT.
    sqlx::query("ALTER TABLE pg_temp.common_resourcenotificationoutbox ADD CONSTRAINT refuse_notice CHECK(false)")
        .execute(&app.db).await?;
    call(&client, create()?, 500).await?;
    assert_eq!(staged()?, before);
    let counts = "SELECT (SELECT count(*) FROM common_resourceuploadrequest),
        (SELECT count(*) FROM common_resourceuploadsubmission),
        (SELECT count(*) FROM common_resourceuploadfile),
        (SELECT count(*) FROM common_resourcenotificationoutbox),
        (SELECT count(*) FROM pending_cleanup)";
    type Counts = (i64, i64, i64, i64, i64);
    assert_eq!(
        sqlx::query_as::<_, Counts>(counts)
            .fetch_one(&app.db)
            .await?,
        (0, 0, 0, 0, 0)
    );
    sqlx::query(
        "ALTER TABLE pg_temp.common_resourcenotificationoutbox DROP CONSTRAINT refuse_notice",
    )
    .execute(&app.db)
    .await?;
    let created = call(&client, create()?, 201).await?;
    let replay = call(&client, create()?, 201).await?;
    assert_eq!(created, replay);
    assert_eq!(
        created["upload_request"]["client_request_id"],
        token.to_string()
    );
    assert_eq!(staged()?.difference(&before).count(), 1);
    assert_eq!(
        sqlx::query_as::<_, Counts>(counts)
            .fetch_one(&app.db)
            .await?,
        (1, 1, 1, 1, 0)
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn history_and_edit_agree_for_current_expired_and_unknown_states() -> anyhow::Result<()> {
    let (app, client) = isolated_uploads().await?;
    let base = "/api/upload/request/";
    let target = format!("/states-{}", random());
    let created = call(
        &client,
        multipart(
            base,
            Method::POST,
            form(&target, "before.pdf", Uuid::new_v4(), "abc"),
        )?,
        201,
    )
    .await?;
    let id = created["upload_request"]["id"].as_i64().context("id")? as i32;
    let edit = format!("{base}{id}/");
    let review = format!("/api/management/uploads/{id}/");
    for (state, expired, editable) in [
        ("pending", false, true),
        ("rejected", false, true),
        ("rejected", true, false),
        ("publishing", false, false),
        ("publish_failed", false, false),
        ("approved", false, false),
        ("legacy", false, false),
    ] {
        sqlx::query(
            "UPDATE common_resourceuploadrequest SET status=$1,revision=1,
            files_deleted_at=CASE WHEN $2 THEN now() END WHERE id=$3",
        )
        .bind(state)
        .bind(expired)
        .bind(id)
        .execute(&app.db)
        .await?;
        let history = get(&client, base).await?;
        let row = &history["upload_requests"][0];
        assert_eq!(row["status"], state);
        assert_eq!(row["can_edit"], editable);
        assert_eq!(!row["resource_url"].is_null(), state == "approved");
        let managed = get(&client, &review).await?;
        assert!(managed["upload_request"].get("client_request_id").is_none());
        assert_eq!(managed["upload_request"]["can_edit"], editable);
        let token = Uuid::new_v4();
        let body = [
            ("edit_request_id", token.to_string()),
            ("expected_revision", "1".into()),
            ("expected_status", state.into()),
            ("target_path", target.clone()),
        ]
        .into_iter()
        .map(|(k, v)| {
            format!(
                "--test-boundary\r\nContent-Disposition: form-data; name=\"{k}\"\r\n\r\n{v}\r\n"
            )
        })
        .collect::<String>()
            + "--test-boundary--\r\n";
        let submit = || multipart(&edit, Method::PUT, body.clone());
        let result = call(&client, submit()?, if editable { 200 } else { 409 }).await?;
        let confirmed = get(&client, &format!("{base}?edit_request_id={token}")).await?;
        if editable {
            // Unchanged pending edits issue a receipt without advancing the
            // revision. An unchanged rejected edit resubmits exactly once.
            let revision = if state == "pending" { 1 } else { 2 };
            assert_eq!(result["upload_request"]["revision"], revision);
            assert_eq!(result["upload_request"]["status"], "pending");
            assert_eq!(confirmed["confirmed_edit"]["revision"], revision);
            assert_eq!(call(&client, submit()?, 200).await?, result);
        } else {
            assert!(confirmed["confirmed_edit"].is_null());
        }
    }
    let events: Vec<(String, String)> = sqlx::query_as(
        "SELECT event_key,status FROM common_resourcenotificationoutbox ORDER BY id",
    )
    .fetch_all(&app.db)
    .await?;
    assert_eq!(
        events,
        [
            (
                format!("resource-upload:{id}:revision:1:created:telegram"),
                "pending".into()
            ),
            (
                format!("resource-upload:{id}:revision:2:updated:telegram"),
                "pending".into()
            )
        ]
    );
    call(
        &client,
        request("/api/management/uploads/?status=legacy").body(Body::empty())?,
        400,
    )
    .await?;
    Ok(())
}
