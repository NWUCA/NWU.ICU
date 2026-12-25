use super::*;

#[tokio::test]
async fn anonymous_replies_follow_the_root_and_mask_identifiers() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let owner = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let masked =
        json!({"id":null,"nickname":"匿名楼主","has_avatar":true,"avatar":app.anonymous_avatar});
    let post = owner
        .post(
            "guestbook/",
            json!({"content":"提问","anonymous":true}),
            201,
        )
        .await?;
    let id = &post["entry"]["id"];
    let thread = format!("guestbook/{id}/");
    assert_eq!(post["entry"]["can_reply_anonymously"], true);
    assert_eq!(post["entry"]["author"], masked);
    let public = peer.get(&thread).await?;
    assert_eq!(public["entry"]["can_reply_anonymously"], false);
    assert_eq!(public["entry"]["author"], masked);

    let replies = format!("{thread}replies/");
    peer.post(
        &replies,
        json!({"content":"试图冒充","anonymous":true}),
        400,
    )
    .await?;
    let question = peer
        .post(&replies, json!({"content":"请补充"}), 201)
        .await?;
    assert_eq!(question["entry"]["author"]["id"], peer.user);
    let child = format!("guestbook/{}/replies/", question["entry"]["id"]);
    let protected = format!("guestbook/{}/anonymous-replies/", question["entry"]["id"]);
    owner
        .post(
            &protected,
            json!({"content":"不能降级","anonymous":false}),
            400,
        )
        .await?;
    peer.post(
        &protected,
        json!({"content":"不是楼主","anonymous":true}),
        400,
    )
    .await?;
    let form = json!({"content":"补充","submission_id":Uuid::new_v4()});
    let mut explicit = form.clone();
    explicit["anonymous"] = json!(true);
    let (first, retry) = tokio::try_join!(
        owner.post(&child, form.clone(), 201),
        owner.post(&protected, explicit, 201)
    )?;
    let reply = &first["entry"];
    let reply_id = reply["id"].as_i64().context("reply id")?;
    assert_eq!(reply["id"], retry["entry"]["id"]);
    assert_eq!(reply["author"], masked);
    assert_eq!(reply["anonymous"], true);
    assert_eq!(reply["root_id"], *id);
    let mut changed = form.clone();
    changed["anonymous"] = json!(false);
    owner.post(&child, changed, 409).await?;

    let path = format!("guestbook/{reply_id}/");
    let nested = peer.get(&child).await?;
    assert_eq!(nested["count"], 1);
    let context = peer.get(&format!("{path}context/")).await?;
    for item in [
        &nested["results"][0],
        &context["entries"][0],
        &context["entries"][2],
    ] {
        assert_eq!(item["author"], masked);
        assert_eq!(item["is_me"], false);
        assert_eq!(item["can_reply_anonymously"], false);
        assert!(item.get("person").is_none() && item.get("author_id").is_none());
    }
    let notices = peer.get("message/reply/").await?;
    assert_eq!(notices["count"], 1);
    assert_eq!(notices["results"][0]["created_by"], masked);
    let (actor, payload, author): (Option<i32>, Value, i32) = query_as(
        "SELECT n.actor_id,n.payload,e.author_id FROM common_notification n
        JOIN guestbook_guestbookentry e ON e.id=$2 WHERE n.id=$1",
    )
    .bind(notices["results"][0]["id"].as_i64().context("notice id")?)
    .bind(reply_id)
    .fetch_one(&app.db)
    .await?;
    assert_eq!(actor, None);
    assert_eq!(author, owner.user);
    assert_eq!(payload["created_by"], masked);
    peer.call("DELETE", &path, json!({}), 403).await?;

    let signed = owner
        .post(&child, json!({"content":"公开署名","anonymous":false}), 201)
        .await?;
    assert_eq!(signed["entry"]["author"]["id"], owner.user);
    assert_eq!(peer.get(&child).await?["results"][0]["author"], masked);
    let direct = owner
        .post(
            &replies,
            json!({"content":"楼主补充","anonymous":true}),
            201,
        )
        .await?;
    assert_eq!(direct["entry"]["author"], masked);

    owner.call("DELETE", &thread, json!({}), 200).await?;
    assert_eq!(
        owner.get(&thread).await?["entry"]["can_reply_anonymously"],
        false
    );
    // A committed submission may be retried after deletion, but no new
    // anonymous reply or implicit switch to public attribution is allowed.
    assert_eq!(
        owner.post(&child, form, 201).await?["entry"]["id"],
        reply_id
    );
    owner
        .post(&child, json!({"content":"过期匿名","anonymous":true}), 400)
        .await?;
    owner
        .post(&child, json!({"content":"旧编辑器"}), 400)
        .await?;
    owner.call("DELETE", &path, json!({}), 200).await?;
    let deleted = peer.get(&format!("{path}context/")).await?;
    assert_eq!(deleted["entries"][2]["author"], masked);
    assert_eq!(deleted["entries"][2]["is_deleted"], true);
    assert_eq!(peer.get("message/reply/").await?["count"], 1);
    Ok(())
}

#[tokio::test]
async fn public_guestbook_posts_and_announcements_never_allow_anonymous_replies() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let author = Client::new(&app, true).await?;
    for (create, read) in [
        ("guestbook/", "guestbook"),
        ("management/announcements/", "announcements"),
    ] {
        let root = author
            .post(create, json!({"title":"公开","content":"正文"}), 201)
            .await?;
        assert_eq!(root["entry"]["can_reply_anonymously"], false);
        let replies = format!("{read}/{}/replies/", root["entry"]["id"]);
        author
            .post(&replies, json!({"content":"测试","anonymous":true}), 400)
            .await?;
        let signed = author
            .post(&replies, json!({"content":"回复"}), 201)
            .await?;
        assert_eq!(signed["entry"]["author"]["id"], author.user);
        assert_eq!(signed["entry"]["anonymous"], false);
    }
    Ok(())
}
