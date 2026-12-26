//! Exercise actual route dispatch and database boundaries with synthetic
//! principals. Cookie issuance and CSRF are tested in the auth suite.
use super::*;
use anyhow::{Context, Result};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;
use uuid::Uuid;

mod anonymous;
mod media;
mod messaging;
mod query_counts;
mod ratings;
mod review_changes;
mod search_regression;

#[tokio::test]
async fn simultaneous_offerings_cannot_duplicate_the_same_teaching_team() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let me = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let school = me.get("assessment/school/").await?["schools"][0]["id"].clone();
    let tag = &Uuid::new_v4().simple().to_string()[..8];
    let teacher = me
        .post(
            "assessment/teacher/",
            json!({"name":format!("教师{tag}"),"school":school}),
            200,
        )
        .await?["teacher_id"]
        .clone();
    let name = format!("并发课程{tag}");
    let request = |kind: &str| {
        Request::builder()
            .method("POST")
            .uri("/api/assessment/course/")
            .header("content-type", "application/json")
            .body(Body::from(
                json!({"name":name,"school":school,
            "teacher_id":teacher,"classification":kind})
                .to_string(),
            ))
    };
    let (first, second) = tokio::join!(
        me.router.clone().oneshot(request("optional")?),
        peer.router.clone().oneshot(request("required")?),
    );
    let mut codes = [first?.status().as_u16(), second?.status().as_u16()];
    codes.sort_unstable();
    assert_eq!(codes, [200, 400]);
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM course_assessment_course WHERE name=$1")
            .bind(name)
            .fetch_one(&app.db)
            .await?,
        1
    );
    Ok(())
}

struct Client {
    user: i32,
    router: Router,
}
impl Client {
    async fn new(app: &App, admin: bool) -> Result<Self> {
        let nonce = Uuid::new_v4();
        let user:i32=query_scalar("INSERT INTO user_user(password,is_superuser,username,first_name,last_name,email,is_staff,is_active,
            date_joined,nickname,avatar_uuid,college_email_verified,private_reply,private_review,uuid)
            VALUES('!',$1,$2,'','',$3,$1,true,now(),'同学',$4,false,0,0,$5) RETURNING id")
            .bind(admin).bind(nonce.to_string()).bind(format!("{nonce}@example.org")).bind(app.default_avatar).bind(nonce)
            .fetch_one(&app.db).await?;
        if admin {
            query("INSERT INTO management_panel_adminpasskeystate(user_id,revision,updated_at) VALUES($1,1,now())").bind(user).execute(&app.db).await?;
            query("WITH credential AS (INSERT INTO management_panel_adminpasskeycredential(name,credential_id,public_key,sign_count,transports,created_at,user_id)
                VALUES('test',$1,$1,0,'[]',now(),$2) RETURNING id)
                INSERT INTO nwu_sessions(digest,user_id,expires_at,elevated_until,credential_id,revision)
                SELECT $3,$2,now()+interval '1 hour',now()+interval '1 minute',id,1 FROM credential")
                .bind(nonce.as_bytes().as_slice()).bind(user).bind(nonce.to_string()).execute(&app.db).await?;
        }
        let actor = Actor {
            user,
            staff: admin,
            superuser: admin,
            session: nonce.to_string(),
            ip: "127.0.0.1".to_owned(),
            ..Default::default()
        };
        Ok(Self {
            user,
            router: routes().layer(Extension(actor)).with_state(app.clone()),
        })
    }
    async fn call(&self, method: &str, path: &str, body: Value, status: u16) -> Result<Value> {
        let req = Request::builder()
            .uri(format!("/api/{path}"))
            .method(method)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let res = self.router.clone().oneshot(req).await?;
        let code = res.status().as_u16();
        let value: Value = serde_json::from_slice(&to_bytes(res.into_body(), 4 << 20).await?)
            .with_context(|| format!("{method} {path} ({code})"))?;
        assert_eq!(code, status, "{method} {path}: {value}");
        Ok(value["contents"].clone())
    }
    async fn get(&self, path: &str) -> Result<Value> {
        self.call("GET", path, Value::Null, 200).await
    }
    async fn post(&self, path: &str, data: Value, status: u16) -> Result<Value> {
        self.call("POST", path, data, status).await
    }
}

#[tokio::test]
async fn course_search_history_and_tombstones() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let me = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let school = me.get("assessment/school/").await?["schools"][0]["id"].clone();
    let semesters = me.get("assessment/semester/").await?;
    let term = semesters
        .as_object()
        .and_then(|v| v.keys().next())
        .context("no semester")?
        .parse::<i32>()?;
    let tag = &Uuid::new_v4().to_string()[..8];
    let teacher = me
        .post(
            "assessment/teacher/",
            json!({"school":school,"name":format!("甲{tag}")}),
            200,
        )
        .await?["teacher_id"]
        .clone();
    let course=me.post("assessment/course/",json!({"school":school,"name":format!("重庆银行{tag}"),"classification":"general","teacher_ids":[teacher,teacher]}),200).await?["course_id"].clone();
    me.get(&format!("assessment/teacher/{teacher}/")).await?;
    me.get("assessment/teacher/?order=rating").await?;
    me.get("assessment/courselist/?order_by=popular").await?;
    let course_like = me
        .post(
            "assessment/course/like/",
            json!({"course_id":course,"like":"1"}),
            200,
        )
        .await?;
    assert_eq!(course_like["like"]["like"], 1);
    assert_eq!(course_like["user_option"], 1);
    for (selected, expected) in [(true, 1), (false, 0), (false, 0)] {
        let result = me
            .post(
                "assessment/course/like/",
                json!({"course_id":course,"like":"1","selected":selected}),
                200,
            )
            .await?;
        assert_eq!(result["user_option"], expected);
        assert_eq!(result["like"]["like"], expected);
    }
    let imported: i32 = query_scalar("INSERT INTO course_assessment_course_semester(course_id,semeseter_id)
        SELECT $1,id FROM course_assessment_semeseter WHERE id<>$2 ORDER BY id LIMIT 1 RETURNING id")
        .bind(int(&course).context("missing course id")?).bind(term).fetch_one(&app.db).await?;
    let mut form = json!({"course":course,"semester":term,"rating":5,"anonymous":true,"difficulty":4,"grade":3,"homework":1,"reward":5,"content":format!("<p>📚音乐节{tag}</p>")});
    let review = me.post("assessment/review/", form.clone(), 200).await?["review_id"].clone();
    let course_id = int(&course).context("missing course id")?;
    query("UPDATE course_assessment_course SET review_count=7 WHERE id=$1")
        .bind(course_id)
        .execute(&app.db)
        .await?;
    let profile = me.get(&format!("assessment/teacher/{teacher}/")).await?;
    assert_eq!(profile["course_list"][0]["review_count"], 1);
    assert!(recalculate_counts(&app.db).await? >= 1);
    assert_eq!(recalculate_counts(&app.db).await?, 0);
    let cached = || {
        query_scalar::<_, i32>("SELECT review_count FROM course_assessment_course WHERE id=$1")
            .bind(course_id)
    };
    assert_eq!(cached().fetch_one(&app.db).await?, 1);
    query("UPDATE course_assessment_course SET course_code=$1 WHERE id=$2")
        .bind(format!("QA{tag}"))
        .bind(course_id)
        .execute(&app.db)
        .await?;
    let by_code = peer
        .post(
            "search/",
            json!({"type":"course","keyword":format!("qa{tag}")}),
            200,
        )
        .await?;
    assert_eq!(by_code["search_result"][0]["id"], course);
    assert_eq!(
        by_code["search_result"][0]["course_code"],
        format!("QA{tag}")
    );
    let details = format!("assessment/course/{course}/");
    me.call(
        "GET",
        &format!("{details}?page=last&sort=time"),
        Value::Null,
        400,
    )
    .await?;
    let detail = me.get(&details).await?;
    assert_eq!(detail["rating_avg"], "5.0");
    assert_eq!(detail["request_user_review_id"], review);
    assert_eq!(detail["reviews"]["results"][0]["author"]["id"], me.user);
    assert_eq!(detail["teachers"].as_array().map(Vec::len), Some(1));
    assert_eq!(
        peer.get(&details).await?["reviews"]["results"][0]["author"]["id"],
        -1
    );
    let latest = me.get("assessment/latest-review/").await?;
    assert_eq!(latest["results"][0]["author"]["id"], -1);
    assert!(latest["results"][0]["author"].get("uuid").is_none());
    for (kind, query) in [
        ("review", "yinyue节"),
        ("review", "yin乐节"),
        ("teacher", "jia"),
        ("course", "chongqing银行"),
        ("course", "重Qing银行"),
        ("course", "重庆 银行"),
    ] {
        let search = peer
            .post(
                "search/",
                json!({"type":kind,"keyword":format!("{query}{tag}")}),
                200,
            )
            .await?;
        assert_eq!(search["total_count"], 1, "{search}");
        let hit = &search["search_result"][0];
        if kind == "review" {
            assert_eq!(hit["created_by"]["id"], -1);
            assert_eq!(hit["content_highlight_ranges"][0][0], 1);
        } else {
            assert_eq!(hit["name_highlight_ranges"][0][0], 0)
        }
    }
    let profile = format!("assessment/user/activities/review/{}/", me.user);
    assert_eq!(peer.get(&profile).await?["count"], 0);
    form["review_id"] = review.clone();
    form["version"] = detail["request_user_review"]["version"].clone();
    me.call("PUT", "assessment/review/", form.clone(), 200)
        .await?;
    form["rating"] = json!(3);
    let updated = me.call("PUT", "assessment/review/", form, 200).await?;
    assert_eq!(
        me.get(&profile).await?["results"][0]["content"]["content_history"]
            .as_array()
            .map(Vec::len),
        Some(1)
    );
    let reply = peer
        .post(
            "assessment/reply/",
            json!({"review_id":review,"parent_id":0,"content":"回复"}),
            201,
        )
        .await?["reply_id"]
        .clone();
    let focus = me
        .get(&format!(
            "{details}?sort=newest&rating=3&focus_reply_id={reply}"
        ))
        .await?;
    assert_eq!(focus["reviews"]["results"][0]["reply"][0]["id"], reply);
    assert_eq!(focus["rating_avg"], "3.0");
    let thread = format!("assessment/reply/{review}/");
    me.get(&thread).await?;
    me.get(&format!("{thread}?target={reply}")).await?;
    me.get("assessment/review/analysis/").await?;
    me.get(&format!("assessment/user/activities/reply/{}/", peer.user))
        .await?;
    for (vote, expected) in [(1, 1), (-1, 0)] {
        let counts = peer
            .post(
                "assessment/review/like/",
                json!({"review_id":review,"reply_id":0,"like_or_dislike":vote}),
                200,
            )
            .await?;
        assert_eq!(counts["like"]["like"], expected);
        assert_eq!(counts["user_option"], vote);
    }
    let third = Client::new(&app, false).await?;
    let path = "assessment/review/like/";
    let ballot = json!({"review_id":review,"reply_id":0,"like_or_dislike":1});
    third.post(path, ballot.clone(), 200).await?;
    let key = format!("like:review:{review}:{}", me.user);
    let before:i64=sqlx::query_scalar("UPDATE common_notification SET read_at=now() WHERE dedupe_key=$1 RETURNING (extract(epoch FROM updated_at)*1000000)::bigint").bind(&key).fetch_one(&app.db).await?;
    let repeated = third
        .post(
            path,
            json!({"review_id":review,"reply_id":0,"like_or_dislike":1,"selected":true}),
            200,
        )
        .await?;
    assert_eq!(repeated["user_option"], 1);
    assert_eq!(repeated["like"]["like"], 1);
    me.post(path, ballot.clone(), 200).await?;
    third.post(path, ballot, 200).await?;
    let snapshot:(bool,i64,Value)=sqlx::query_as("SELECT read_at IS NOT NULL,(extract(epoch FROM updated_at)*1000000)::bigint,payload->'like' FROM common_notification WHERE dedupe_key=$1").bind(&key).fetch_one(&app.db).await?;
    assert_eq!(snapshot, (true, before, json!({"like":1,"dislike":1})));
    peer.post(
        path,
        json!({"review_id":review,"reply_id":0,"like_or_dislike":-1}),
        200,
    )
    .await?;
    let left: bool =
        sqlx::query_scalar("SELECT EXISTS (SELECT FROM common_notification WHERE dedupe_key=$1)")
            .bind(key)
            .fetch_one(&app.db)
            .await?;
    assert!(!left);
    me.call("DELETE", "assessment/review/", updated, 200)
        .await?;
    assert_eq!(
        me.get(&details).await?["reviews"]["results"][0]["author"]["id"],
        0
    );
    assert_eq!(
        me.get("message/reply/").await?["results"][0]["raw_post"]["content"],
        "内容已被删除"
    );
    peer.call(
        "DELETE",
        "assessment/reply/",
        json!({"review_id":review,"reply_id":reply}),
        200,
    )
    .await?;
    assert_eq!(me.get(&details).await?["reviews"]["count"], 0);
    assert!(
        query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM course_assessment_course_semester WHERE id=$1)"
        )
        .bind(imported)
        .fetch_one(&app.db)
        .await?
    );
    query("UPDATE course_assessment_course SET review_count=1 WHERE id=$1")
        .bind(course_id)
        .execute(&app.db)
        .await?;
    recalculate(&app.db).await?;
    assert_eq!(cached().fetch_one(&app.db).await?, 0);
    reindex(&app.db).await?;
    Ok(())
}

#[tokio::test]
async fn board_concurrent_retries_and_moderation() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let me = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let staff = Client::new(&app, true).await?;
    let form =
        json!({"content":"<p>甲</p><p>乙</p>","anonymous":true,"submission_id":Uuid::new_v4()});
    let (first, second) = tokio::join!(
        me.post("guestbook/", form.clone(), 201),
        me.post("guestbook/", form, 201)
    );
    let entry = first?["entry"].clone();
    assert_eq!(entry["id"], second?["entry"]["id"]);
    let root = format!("guestbook/{}/", entry["id"]);
    assert!(peer.get(&root).await?["entry"]["author"]["id"].is_null());
    peer.get("guestbook/").await?;
    let last = peer.get("guestbook/?page=last&pageSize=1").await?;
    assert_eq!(last["page"], last["count"]);
    assert_eq!(last["results"].as_array().context("results")?.len(), 1);
    peer.call("GET", "guestbook/?page=999999", Value::Null, 404)
        .await?;
    let reply = peer
        .post(&format!("{root}replies/"), json!({"content":"回答"}), 201)
        .await?["entry"]
        .clone();
    let child = format!("guestbook/{}/", reply["id"]);
    assert_eq!(me.get(&format!("{root}replies/")).await?["count"], 1);
    assert_eq!(
        me.get(&format!("{child}context/")).await?["path"],
        json!([entry["id"], reply["id"]])
    );
    for _ in 0..2 {
        assert_eq!(
            peer.call("PUT", &format!("{root}like/"), json!({"liked":true}), 200)
                .await?["like_count"],
            1
        );
    }
    let like = me.get("message/like/").await?;
    assert_eq!(like["count"], 1);
    me.post(
        "message/notifications/read/",
        json!({"ids":[like["results"][0]["id"]]}),
        200,
    )
    .await?;
    // A stale moderator action must leave the entry intact even while the
    // caller still holds its transaction, before conflict handling or rollback.
    let dismissed = me
        .post(&format!("{child}reports/"), json!({"reason":"spam"}), 201)
        .await?["report_id"]
        .as_i64()
        .context("missing report id")?;
    let mut tx = app.db.begin().await?;
    resolve_report(&mut tx, staff.user, dismissed, "dismiss", "保留").await?;
    let conflict = resolve_report(&mut tx, staff.user, dismissed, "remove", "删除")
        .await
        .expect_err("report has already been dismissed");
    assert_eq!(conflict.status, StatusCode::CONFLICT);
    tx.commit().await?;
    assert_eq!(me.get(&child).await?["entry"]["is_deleted"], false);
    let mut reports = Vec::new();
    for client in [&peer, &staff] {
        let report = client
            .post(&format!("{root}reports/"), json!({"reason":"spam"}), 201)
            .await?;
        reports.push(report["report_id"].clone());
    }
    let queued = staff.get("management/reports/").await?;
    assert_eq!(queued["results"][0]["entry"]["content"], "甲 乙");
    let path = format!("management/reports/{}/resolve/", reports[0]);
    let decision = json!({"decision":"remove","note":"已处理"});
    let resolved = staff.post(&path, decision.clone(), 200).await?;
    assert_eq!(resolved["report_ids"], json!(reports));
    staff.post(&path, decision, 409).await?;
    assert_eq!(
        peer.get("message/system/").await?["results"][0]["title"],
        format!("留言板举报处理结果 #{} · 已移除内容", reports[0])
    );
    assert_eq!(
        peer.get("message/system/").await?["results"][0]["content"],
        "已处理"
    );
    assert_eq!(peer.get(&root).await?["entry"]["is_deleted"], true);
    peer.call("DELETE", &child, json!({}), 200).await?;
    Ok(())
}
#[tokio::test]
async fn announcements_visibility_and_notification_hydration() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let staff = Client::new(&app, true).await?;
    let peer = Client::new(&app, false).await?;
    let base = "management/announcements/";
    let mut form =
        json!({"title":"公告","content":"第一版","priority":2,"submission_id":Uuid::new_v4()});
    peer.post(base, form.clone(), 404).await?;
    staff
        .call("PUT", &format!("{base}0/"), form.clone(), 404)
        .await?;
    let result = staff.post(base, form.clone(), 201).await?;
    let id = &result["entry"]["id"];
    let edit = format!("{base}{id}/");
    let root = format!("announcements/{id}/");
    let reply = peer
        .post(&format!("{root}replies/"), json!({"content":"回复"}), 201)
        .await?;
    let child = format!("announcements/{}/", reply["entry"]["id"]);
    assert_eq!(staff.post(base, form.clone(), 200).await?["created"], false);
    assert_eq!(peer.get("message/system/").await?["count"], 1);
    form["content"] = json!("第二版");
    staff.call("PUT", &edit, form.clone(), 409).await?;
    form["expected_updated_at"] = result["entry"]["updated_at"].clone();
    let saved = staff.call("PUT", &edit, form.clone(), 200).await?;
    form["priority"] = json!(10);
    form["content"] = json!("第一版");
    staff.call("PUT", &edit, form, 409).await?;
    assert_eq!(
        peer.get("message/system/").await?["results"][0]["content"],
        "第二版"
    );
    let visibility = format!("{edit}visibility/");
    let version = |entry: &Value| json!({"expected_updated_at":entry["updated_at"]});
    let change = |entry: &Value, visible: bool| json!({"visible":visible,"expected_updated_at":entry["updated_at"]});
    staff
        .call("DELETE", &edit, version(&saved["entry"]), 409)
        .await?;
    staff
        .post(&visibility, json!({"visible":false}), 409)
        .await?;
    staff
        .post(&visibility, change(&result["entry"], false), 409)
        .await?;
    staff
        .post(&visibility, change(&saved["entry"], false), 200)
        .await?;
    for tail in ["", "context/", "replies/"] {
        peer.call("GET", &format!("{child}{tail}"), Value::Null, 404)
            .await?;
    }
    assert_eq!(
        staff.get("message/reply/").await?["results"][0]["reply"]["content"],
        "[公告已隐藏]"
    );
    let hidden = peer.get("message/system/").await?;
    assert_eq!(hidden["results"][0]["content"], "[公告已隐藏]");
    assert!(hidden["results"][0].get("target_url").is_none());
    staff
        .get("management/announcements/?visibility=hidden")
        .await?;
    let lookup = format!("{base}?id={id}");
    peer.call("GET", &lookup, Value::Null, 404).await?;
    let current = staff.get(&lookup).await?;
    assert_eq!(current["count"], 1);
    let entry = &current["results"][0];
    assert_eq!(entry["id"], *id);
    assert_eq!(entry["content"], "第二版");
    assert_eq!(entry["priority"], 2);
    assert_eq!(entry["is_visible"], false);
    assert_ne!(entry["updated_at"], result["entry"]["updated_at"]);
    assert_eq!(
        staff.get(&format!("{lookup}&visibility=published")).await?["count"],
        0
    );
    staff
        .call("GET", &format!("{base}?id=invalid"), Value::Null, 400)
        .await?;
    assert_eq!(
        staff
            .get(&format!("{base}?id={}", reply["entry"]["id"]))
            .await?["count"],
        0
    );
    // Another administrator revises the hidden draft before this tab acts.
    let editor = Client::new(&app, true).await?;
    let revision = json!({"title":"公告","content":"第三版","priority":2,"expected_updated_at":entry["updated_at"]});
    let revised = editor.call("PUT", &edit, revision, 200).await?;
    peer.post(&visibility, change(&revised["entry"], true), 404)
        .await?;
    peer.call("DELETE", &edit, version(&revised["entry"]), 404)
        .await?;
    staff.post(&visibility, change(entry, true), 409).await?;
    staff.call("DELETE", &edit, version(entry), 409).await?;
    staff.call("DELETE", &edit, json!({}), 409).await?;
    let fresh = staff.get(&lookup).await?;
    let latest = &fresh["results"][0];
    assert_eq!(latest["is_visible"], false);
    assert_eq!(latest["content"], "第三版");
    let published = staff.post(&visibility, change(latest, true), 200).await?;
    let hidden = staff
        .post(&visibility, change(&published["entry"], false), 200)
        .await?;
    staff
        .call("DELETE", &edit, version(&hidden["entry"]), 200)
        .await?;
    assert_eq!(staff.get(&lookup).await?["count"], 0);
    assert_eq!(peer.get("message/system/").await?["count"], 0);
    let about = "management/about/";
    let stamp = staff.get(about).await?["about"]["update_time"].clone();
    let saved = staff
        .call(
            "PUT",
            about,
            json!({"content":"介绍","expected_update_time":stamp}),
            200,
        )
        .await?;
    staff
        .call(
            "PUT",
            about,
            json!({"content":"过期草稿","expected_update_time":stamp}),
            409,
        )
        .await?;
    assert_eq!(staff.get(about).await?["about"], saved["about"]);
    for path in ["about/", "bulletins/", "blogs/", "blogs/1"] {
        peer.get(path).await?;
    }
    Ok(())
}
#[tokio::test]
async fn messages_first_send_and_read_watermark() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let me = Client::new(&app, false).await?;
    let peer = Client::new(&app, false).await?;
    let other = Client::new(&app, false).await?;
    me.post(
        "message/",
        json!({"receiver":i64::MAX,"content":"超范围编号"}),
        400,
    )
    .await?;
    let send = || {
        me.post(
            "message/",
            json!({"receiver":peer.user,"content":"私信"}),
            201,
        )
    };
    let (first, second) = tokio::join!(send(), send());
    assert_eq!(first?["conversation_id"], second?["conversation_id"]);
    let path = format!("message/user/{}", me.user);
    let page = peer.get(&format!("{path}?page_size=1")).await?;
    assert_eq!(page["has_more"], true);
    let before = peer
        .get(&format!("{path}?before_id={}", page["before_id"]))
        .await?;
    let watermark = &page["snapshot_latest_message_id"];
    let latest = send().await?;
    let after = peer.get(&format!("{path}?after_id={watermark}")).await?;
    assert_eq!(after["results"][0]["id"], latest["message"]);
    let foreign = other
        .post(
            "message/",
            json!({"receiver":peer.user,"content":"私信"}),
            201,
        )
        .await?;
    let read = format!("{path}/read/");
    peer.post(&read, json!({"through_message_id":foreign["message"]}), 404)
        .await?;
    for id in [watermark, &before["before_id"]] {
        peer.post(&read, json!({"through_message_id":id}), 200)
            .await?;
    }
    assert_eq!(peer.get("message/user/").await?["count"], 2);
    assert_eq!(peer.get("message/unread/").await?["total"], 2);
    Ok(())
}
