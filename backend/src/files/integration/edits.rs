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
    let make = |uri: &str, method: Method, body: String| {
        request(uri)
            .method(method)
            .header(
                "content-type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(body))
    };
    let created = call(
        &client,
        make(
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
        make(&uri, Method::PUT, body)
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
