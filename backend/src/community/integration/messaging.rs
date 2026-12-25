use super::*;

const READ: &str = "message/notifications/read/";

#[tokio::test]
async fn consecutive_chat_pages_have_no_duplicates_or_gaps_in_either_direction() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let sender = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let mut ids = Vec::new();
    for i in 0..26 {
        let sent = sender
            .post(
                "message/",
                json!({"receiver":peer.user,"content":format!("消息{i}")}),
                201,
            )
            .await?;
        ids.push(sent["message"].clone());
    }
    let path = format!("message/user/{}", sender.user);
    for (key, mut cursor, expected) in [
        ("after_id", Some(ids[0].clone()), &ids[1..]),
        ("before_id", None, &ids[..]),
    ] {
        let mut received = Vec::new();
        for n in 0..3 {
            let suffix = cursor.map(|id| format!("&{key}={id}")).unwrap_or_default();
            let page = peer.get(&format!("{path}?page_size=10{suffix}")).await?;
            assert_eq!(page["has_more"], n < 2);
            assert_eq!(page["count"], 26);
            assert_eq!(page["has_older"], key == "after_id" || n < 2);
            assert_eq!(
                page["has_newer"],
                if key == "after_id" { n < 2 } else { n > 0 }
            );
            assert_eq!(page["snapshot_latest_message_id"], ids[25]);
            let mut chunk = page["results"]
                .as_array()
                .context("chat results")?
                .iter()
                .map(|m| m["id"].clone())
                .collect::<Vec<_>>();
            assert_eq!(chunk.first(), Some(&page["before_id"]));
            assert_eq!(chunk.last(), Some(&page["after_id"]));
            cursor = Some(page[key].clone());
            if key == "after_id" {
                received.extend(chunk);
            } else {
                chunk.append(&mut received);
                received = chunk;
            }
        }
        assert_eq!(received, expected);
    }
    for before in [json!(1), ids[0].clone()] {
        let drained = peer.get(&format!("{path}?before_id={before}")).await?;
        assert_eq!(drained["results"], json!([]));
        assert_eq!(drained["has_older"], false);
    }
    let drained = peer.get(&format!("{path}?after_id={}", ids[25])).await?;
    assert_eq!(drained["results"], json!([]));
    assert_eq!(drained["has_more"], false);
    assert_eq!(drained["after_id"], Value::Null);
    for bad in [
        "before_id=1&after_id=2",
        "page_size=101",
        "after_id=0",
        "start=unknown",
        "start=unread&before_id=1",
        "start=unread&after_id=1",
        "start=unread&order=before",
        "start=unread&last_message_id=1",
        "include_count=false",
        "after_id=1&include_count=bad",
    ] {
        peer.call("GET", &format!("{path}?{bad}"), Value::Null, 400)
            .await?;
    }
    Ok(())
}

#[tokio::test]
async fn chat_resumes_at_first_unread_across_pages_and_devices() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let reader = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let other = Client::new(&app, false).await?;
    let mut ids = Vec::new();
    for n in 0..15 {
        // The reader's replies belong on the page but never in their unread count.
        let (from, to) = if matches!(n, 4 | 10 | 14) {
            (&reader, &peer)
        } else {
            (&peer, &reader)
        };
        if n == 6 {
            peer.post(
                "message/",
                json!({"receiver":other.user,"content":"别的会话"}),
                201,
            )
            .await?;
        }
        let sent = from
            .post(
                "message/",
                json!({"receiver":to.user,"content":format!("消息{n}")}),
                201,
            )
            .await?;
        ids.push(sent["message"].clone());
    }
    let path = format!("message/user/{}", peer.user);
    let open = format!("{path}?start=unread");
    let read = format!("{path}/read/");
    let latest = reader.get(&path).await?;
    assert_eq!(latest["before_id"], ids[5]);
    assert_eq!(latest["first_unread_id"], ids[0]);
    let first = reader.get(&open).await?;
    assert_eq!(first["count"], 15);
    assert_eq!(first["unread_count"], 12);
    assert_eq!(first["last_read_message_id"], 0);
    assert_eq!(first["before_id"], ids[0]);
    assert_eq!(first["after_id"], ids[9]);
    assert_eq!(first["snapshot_latest_message_id"], ids[14]);
    assert_eq!(first["has_older"], false);
    assert_eq!(first["has_newer"], true);
    assert_eq!(first["has_more"], true);
    let next = reader
        .get(&format!("{path}?after_id={}&include_count=false", ids[9]))
        .await?;
    assert_eq!(next["count"], Value::Null);
    assert_eq!(next["before_id"], ids[10]);
    assert_eq!(next["after_id"], ids[14]);
    assert_eq!(next["has_older"], true);
    assert_eq!(next["has_newer"], false);
    assert_eq!(next["unread_count"], 12);
    assert_eq!(next["first_unread_id"], ids[0]);

    let acknowledge = |n: usize| reader.post(&read, json!({"through_message_id":ids[n]}), 200);
    let partial = acknowledge(3).await?;
    assert_eq!(partial["unread_count"], 8);
    assert_eq!(partial["last_read_message_id"], ids[3]);
    assert_eq!(partial["snapshot_latest_message_id"], ids[14]);
    let resumed = reader.get(&format!("{open}&page_size=4")).await?;
    assert_eq!(resumed["first_unread_id"], ids[5]);
    assert_eq!(resumed["before_id"], ids[5]);
    assert_eq!(resumed["after_id"], ids[8]);
    assert_eq!(resumed["has_older"], true);
    assert_eq!(resumed["has_newer"], true);
    let older = reader
        .get(&format!("{path}?before_id={}&page_size=3", ids[5]))
        .await?;
    assert_eq!(older["before_id"], ids[2]);
    assert_eq!(older["after_id"], ids[4]);
    assert_eq!(older["first_unread_id"], ids[5]);
    assert_eq!(older["unread_count"], 8);

    let (_, newer) = tokio::try_join!(acknowledge(7), acknowledge(12))?;
    assert_eq!(newer["unread_count"], 1);
    let stale = acknowledge(5).await?;
    assert_eq!(stale["through_message_id"], ids[5]);
    assert_eq!(stale["last_read_message_id"], ids[12]);
    assert_eq!(stale["unread_count"], 1);
    let idle = reader
        .get(&format!("{path}?after_id={}&include_count=false", ids[14]))
        .await?;
    assert_eq!(idle["results"], json!([]));
    assert_eq!(idle["count"], Value::Null);
    assert_eq!(idle["last_read_message_id"], ids[12]);
    assert_eq!(idle["first_unread_id"], ids[13]);
    assert_eq!(idle["unread_count"], 1);

    let tail = reader.get(&open).await?;
    assert_eq!(tail["first_unread_id"], ids[13]);
    assert_eq!(tail["results"], latest["results"]);
    assert_eq!(tail["has_older"], true);
    assert_eq!(tail["has_newer"], false);
    assert_eq!(tail["has_more"], false);
    assert_eq!(acknowledge(13).await?["unread_count"], 0);
    let caught_up = reader.get(&open).await?;
    assert_eq!(caught_up["first_unread_id"], Value::Null);
    assert_eq!(caught_up["results"], latest["results"]);
    assert_eq!(caught_up["has_more"], true);
    assert_eq!(reader.get("message/unread/").await?["unread"]["user"], 0);
    Ok(())
}

#[tokio::test]
async fn concurrent_message_retries_replay_only_the_same_submission() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let sender = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let other = Client::new(&app, false).await?;
    let token = Uuid::new_v4();
    let form = json!({"receiver":peer.user,"content":"你好","submission_id":token});
    let (first, retry) = tokio::try_join!(
        sender.post("message/", form.clone(), 201),
        sender.post("message/", form.clone(), 201)
    )?;
    assert_eq!(first, retry);
    assert_eq!(peer.get("message/unread/").await?["unread"]["user"], 1);
    for (key, value, status) in [
        ("content", json!("另一条"), 409),
        ("receiver", json!(other.user), 409),
        ("submission_id", json!("bad"), 400),
        ("submission_id", json!(Uuid::new_v4()), 201),
    ] {
        let mut changed = form.clone();
        changed[key] = value;
        sender.post("message/", changed, status).await?;
    }
    other.post("message/", form, 201).await?;
    assert_eq!(peer.get("message/unread/").await?["unread"]["user"], 3);
    Ok(())
}

#[tokio::test]
async fn legacy_post_and_reply_retries_only_accept_equivalent_submissions() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let writer = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let root = peer
        .post("guestbook/", json!({"content":"留言"}), 201)
        .await?["entry"]["id"]
        .clone();
    let replies = format!("guestbook/{root}/replies/");
    for path in ["guestbook/", replies.as_str()] {
        let legacy = r#"<p>It's "ok" &amp; <strong>好</strong></p>"#;
        let mut form = json!({"content":legacy,"submission_id":Uuid::new_v4()});
        let original = writer.post(path, form.clone(), 201).await?["entry"]["id"]
            .as_i64()
            .context("guestbook id")?;
        query("UPDATE guestbook_guestbookentry SET content=$1 WHERE id=$2")
            .bind(legacy)
            .bind(original)
            .execute(&app.db)
            .await?;
        let retry = writer.post(path, form.clone(), 201).await?;
        assert_eq!(retry["entry"]["id"], original);
        assert_eq!(retry["entry"]["content"], legacy);
        if path == "guestbook/" {
            writer.post(&replies, form.clone(), 409).await?;
            form["anonymous"] = json!(true);
            writer.post(path, form.clone(), 409).await?;
            form["anonymous"] = json!(false);
        }
        form["content"] = json!(legacy.replace("ok", "changed"));
        writer.post(path, form, 409).await?;
    }
    assert_eq!(peer.get("message/reply/").await?["count"], 1);
    Ok(())
}

fn receipt(notice: &Value) -> Value {
    let id = &notice["id"];
    json!({"ids":[id],"versions":{(id.to_string()):notice["version"]}})
}

#[tokio::test]
async fn stale_receipts_do_not_clear_aggregated_likes() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let owner = Client::new(&app, false).await?;
    let first = Client::new(&app, false).await?;
    let second = Client::new(&app, false).await?;
    let third = Client::new(&app, false).await?;
    let id = owner
        .post("guestbook/", json!({"content":"留言"}), 201)
        .await?["entry"]["id"]
        .clone();
    let path = format!("guestbook/{id}/like/");
    first.call("PUT", &path, json!({"liked":true}), 200).await?;
    let old = owner.get("message/like/").await?["results"][0].clone();
    let legacy = json!({"ids":[old["id"]]});
    assert_eq!(owner.post(READ, legacy.clone(), 200).await?["updated"], 1);
    second
        .call("PUT", &path, json!({"liked":true}), 200)
        .await?;
    let latest = owner.get("message/like/").await?["results"][0].clone();
    assert_eq!(latest["id"], old["id"]);
    assert_ne!(latest["version"], old["version"]);
    assert_eq!(latest["like"]["like"], 2);
    for stale in [legacy, receipt(&old)] {
        assert_eq!(owner.post(READ, stale, 200).await?["updated"], 0);
    }
    assert_eq!(first.post(READ, receipt(&latest), 200).await?["updated"], 0);
    owner
        .post(READ, json!({"ids":[latest["id"]],"versions":{}}), 400)
        .await?;
    assert_eq!(owner.get("message/unread/").await?["unread"]["like"], 1);
    // Both lock orders must leave the newest event unread.
    let (read, vote) = tokio::join!(
        owner.post(READ, receipt(&latest), 200),
        third.call("PUT", &path, json!({"liked":true}), 200)
    );
    read?;
    vote?;
    assert_eq!(owner.get("message/unread/").await?["unread"]["like"], 1);
    let current = owner.get("message/like/").await?["results"][0].clone();
    assert_eq!(
        owner.post(READ, receipt(&current), 200).await?["updated"],
        1
    );
    first
        .call("PUT", &path, json!({"liked":false}), 200)
        .await?;
    assert_eq!(owner.get("message/unread/").await?["unread"]["like"], 0);
    assert_eq!(
        owner.get("message/like/").await?["results"][0]["version"],
        current["version"]
    );
    Ok(())
}

#[tokio::test]
async fn focused_reply_floors_and_redaction_preserve_notification_order() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let owner = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let course: i32 = query_scalar("INSERT INTO course_assessment_course
        (name,school_id,classification,created_time,course_code,dislike_count,like_count,review_count,pinyin)
        SELECT $1,id,'general',now(),'',0,0,0,'' FROM course_assessment_school ORDER BY id LIMIT 1 RETURNING id")
        .bind(format!("讨论{}", &Uuid::new_v4().to_string()[..8])).fetch_one(&app.db).await?;
    let semester: i32 = query_scalar("SELECT min(id) FROM course_assessment_semeseter")
        .fetch_one(&app.db)
        .await?;
    let form = json!({"course":course,"semester":semester,"rating":5,"anonymous":true,"difficulty":4,
        "grade":3,"homework":1,"reward":5,"content":"课程评价"});
    peer.post("assessment/review/", form.clone(), 200).await?;
    let review = int(&owner.post("assessment/review/", form, 200).await?["review_id"])
        .context("review id")?;
    let path = "assessment/reply/";
    let mut parents = vec![];
    for content in ["旧回复", "新回复"] {
        let parent = peer
            .post(
                path,
                json!({"review_id":review,"parent_id":0,"content":content}),
                201,
            )
            .await?["reply_id"]
            .clone();
        owner
            .post(
                path,
                json!({"review_id":review,"parent_id":parent,"content":"答复"}),
                201,
            )
            .await?;
        parents.push(parent);
    }
    let before = peer.get("message/reply/").await?;
    assert_eq!(before["count"], 2);
    let old = &before["results"][1];
    assert_eq!(old["raw_post"]["id"], parents[0]);
    peer.post(READ, json!({"ids":[old["id"]]}), 200).await?;
    peer.call(
        "DELETE",
        path,
        json!({"review_id":review,"reply_id":parents[0]}),
        200,
    )
    .await?;
    let after = peer.get("message/reply/").await?;
    assert_eq!(after["results"][0], before["results"][0]);
    assert_eq!(after["results"][1]["id"], old["id"]);
    assert_eq!(after["results"][1]["raw_post"]["content"], "内容已被删除");
    assert_eq!(peer.get("message/unread/").await?["unread"]["reply"], 1);

    query("INSERT INTO course_assessment_reviewreply(review_id,created_by_id,content,create_time,is_deleted,like_count,dislike_count)
        SELECT $1,$2,'讨论',now(),false,0,0 FROM generate_series(1,24)")
        .bind(review).bind(peer.user).execute(&app.db).await?;
    let mut form = json!({"review_id":review,"parent_id":0,"content":"第 29 楼","submission_id":Uuid::new_v4()});
    let (result, retry) = tokio::try_join!(
        peer.post(path, form.clone(), 201),
        peer.post(path, form.clone(), 201)
    )?;
    assert_eq!(result, retry);
    form["parent_id"] = parents[1].clone();
    peer.post(path, form.clone(), 409).await?;
    form["parent_id"] = json!(0);
    form["content"] = json!("新内容");
    peer.post(path, form, 409).await?;
    assert_eq!(result["floor_number"], 29);
    let id = &result["reply_id"];
    assert_eq!(
        owner.get("message/reply/").await?["results"][0]["reply"]["id"],
        *id
    );
    let focus = format!("assessment/course/{course}/?sort=oldest&focus_reply_id={id}");
    let page = peer.get(&focus).await?;
    let reviews = &page["reviews"]["results"];
    assert!(reviews[0].get("focus_reply_id").is_none());
    assert_eq!(reviews[1]["focus_reply_id"], *id);
    assert_eq!(reviews[1]["author"]["id"], -1);
    assert_eq!(reviews[1]["reply"].as_array().map(Vec::len), Some(20));
    assert_eq!(reviews[1]["reply_count"], 29);
    let focused = peer.get(&format!("{focus}&pageSize=1")).await?;
    assert_eq!(focused["reviews"]["page"], 2);
    assert_eq!(focused["reviews"]["results"][0]["focus_reply_id"], *id);
    let details = peer
        .get(&format!("assessment/reply/{review}/?target={id}"))
        .await?;
    assert_eq!(details["results"][0]["floor_number"], 29);
    owner
        .post(
            "assessment/reply/like/",
            json!({"review_id":review,"reply_id":id,"like_or_dislike":1}),
            200,
        )
        .await?;
    let notice = peer.get("message/like/").await?["results"][0].clone();
    assert!(notice.get("target_deleted").is_none());
    assert_eq!(notice["unread"], true);
    chrono::DateTime::parse_from_rfc3339(
        notice["datetime"].as_str().context("notification time")?,
    )?;
    peer.post(READ, receipt(&notice), 200).await?;
    peer.call(
        "DELETE",
        path,
        json!({"review_id":review,"reply_id":id}),
        200,
    )
    .await?;
    let deleted = peer.get("message/like/").await?["results"][0].clone();
    assert_eq!(deleted["target_deleted"], true);
    assert_eq!(deleted["unread"], false);
    Ok(())
}
