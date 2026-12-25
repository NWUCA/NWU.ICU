use super::*;
use anyhow::{Context, Result};
use axum::{
    body::{Body, to_bytes},
    http::Request,
};
use tower::ServiceExt;

mod offerings;
mod semesters;

#[test]
fn template_escapes_user_markup() -> Result<()> {
    let engine = TEMPLATES
        .as_ref()
        .map_err(|error| anyhow::anyhow!(error.to_string()))?;
    let template = engine.get_template("console.html")?;
    let unsafe_text = "<script>alert(1)</script>";
    for s in SECTIONS {
        let item = json!({"content":unsafe_text,"name":unsafe_text,"username":unsafe_text,"nickname":unsafe_text,
            "permissions":[],"status":"pending","version":"1"});
        let html = template.render(
            context! {nav=>SECTIONS,s=>s,id=>1,item=>item,options=>Vec::<String>::new(),user=>9},
        )?;
        assert!(!html.contains(unsafe_text));
    }
    Ok(())
}

struct Client {
    router: Router,
    session: String,
    csrf: String,
    user: i32,
}
impl Client {
    async fn new(app: &App, root: bool) -> Result<Self> {
        let part = Uuid::new_v4().simple().to_string();
        let username = format!("user_{}", &part[..8]);
        let user:i32=query_scalar("INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
            first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
            VALUES($1,'console@example.org','!','测试', $2,$3,now(),'','',true,true,$4,false,0,0) RETURNING id")
            .bind(username).bind(app.default_avatar).bind(Uuid::new_v4()).bind(root).fetch_one(&app.db).await?;
        let credential: i32 = query_scalar(
            "INSERT INTO management_panel_adminpasskeycredential
            (user_id,name,credential_id,public_key,sign_count,transports,created_at)
            VALUES($1,'test',$2,$3,0,'[]',now()) RETURNING id",
        )
        .bind(user)
        .bind(part.as_bytes())
        .bind(b"test".as_slice())
        .fetch_one(&app.db)
        .await?;
        query("INSERT INTO management_panel_adminpasskeystate(user_id,revision,updated_at) VALUES($1,1,now())")
            .bind(user).execute(&app.db).await?;
        let session = uuid_token();
        let digest = hex::encode(<sha2::Sha256 as sha2::Digest>::digest(&session));
        query("INSERT INTO nwu_sessions(digest,user_id,expires_at,elevated_until,credential_id,revision)
            VALUES($1,$2,now()+interval '1 day',now()+interval '10 minutes',$3,1)")
            .bind(digest).bind(user).bind(credential).execute(&app.db).await?;
        Ok(Self {
            router: crate::router(app.clone()),
            session,
            csrf: uuid_token(),
            user,
        })
    }
    async fn call(&self, path: &str, data: Option<Value>, expected: u16) -> Result<String> {
        let method = if data.is_some() { "POST" } else { "GET" };
        self.request(method, &format!("/admin/{path}"), data, expected)
            .await
    }
    async fn request(
        &self,
        method: &str,
        path: &str,
        data: Option<Value>,
        expected: u16,
    ) -> Result<String> {
        let request = Request::builder()
            .uri(path)
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("content-type", "application/json")
            .header("x-csrftoken", &self.csrf)
            .header(
                "cookie",
                format!("sessionid={}; csrftoken={}", self.session, self.csrf),
            )
            .method(method)
            .body(data.map_or_else(Body::empty, |v| Body::from(v.to_string())))?;
        let res = self.router.clone().oneshot(request).await?;
        let status = res.status();
        let text = String::from_utf8(to_bytes(res.into_body(), 1 << 20).await?.to_vec())?;
        assert_eq!(
            status.as_u16(),
            expected,
            "path={path}, response={}",
            text.chars().take(120).collect::<String>()
        );
        Ok(text)
    }
    async fn add(&self, path: &str, mut data: Value) -> Result<i32> {
        if data.get("action").is_none() {
            data["action"] = json!("save")
        }
        let text = self.call(&format!("{path}/add/"), Some(data), 200).await?;
        Ok(serde_json::from_str::<Value>(&text)?["contents"]["id"]
            .as_i64()
            .context("missing id")?
            .try_into()?)
    }
    async fn api(&self, method: &str, path: &str, body: Option<Value>) -> Result<Value> {
        let text = self.request(method, path, body, 200).await?;
        Ok(serde_json::from_str::<Value>(&text)?["contents"].take())
    }
    async fn edit(&self, section: &str, id: i32, mut data: Value, expected: u16) -> Result<Value> {
        let path = format!("{section}/{id}/change/");
        let html = self.call(&path, None, 200).await?;
        let version = html
            .split("name=\"version\" value=\"")
            .nth(1)
            .and_then(|text| text.split('"').next())
            .context("version")?;
        data["version"] = json!(version);
        self.call(&path, Some(data.clone()), expected).await?;
        Ok(data)
    }
}

fn uuid_token() -> String {
    use base64::Engine;
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(Uuid::new_v4().simple().to_string())
}

#[tokio::test]
async fn elevation_slides_on_live_requests_but_never_after_expiry() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let admin = Client::new(&app, true).await?;
    let session = "/api/management/session/";
    let reports = "/api/management/reports/";
    let remaining = |seconds: i32| {
        query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "UPDATE nwu_sessions SET elevated_until=now()+$2*interval '1 second'
         WHERE user_id=$1 RETURNING now()",
        )
        .bind(admin.user)
        .bind(seconds)
    };
    let expiry = || {
        query_scalar::<_, chrono::DateTime<chrono::Utc>>(
            "SELECT elevated_until FROM nwu_sessions WHERE user_id=$1",
        )
        .bind(admin.user)
    };
    // Advance to the last second of each lease without sleeping or changing
    // the system clock. Compare expiry to database time on both sides.
    for path in [session, reports, reports, "/admin/"] {
        let start = remaining(1).fetch_one(&app.db).await?;
        let text = admin.request("GET", path, None, 200).await?;
        let until = expiry().fetch_one(&app.db).await?;
        let end: chrono::DateTime<chrono::Utc> =
            query_scalar("SELECT now()").fetch_one(&app.db).await?;
        let duration = chrono::Duration::seconds(600);
        assert!(
            (start + duration..=end + duration).contains(&until),
            "{path}"
        );
        if path == session {
            let body: Value = serde_json::from_str(&text)?;
            assert_eq!(body["contents"]["elevated"], true);
            let seconds = body["contents"]["elevated_until"]
                .as_f64()
                .context("expiry")?;
            assert_eq!((seconds * 1000.).round() as i64, until.timestamp_millis());
        }
    }
    let expired = remaining(0).fetch_one(&app.db).await?;
    let state = admin.api("GET", session, None).await?;
    assert_eq!(state["elevated"], false);
    assert_eq!(state["elevated_until"], Value::Null);
    let denied: Value = serde_json::from_str(&admin.request("GET", reports, None, 403).await?)?;
    assert_eq!(denied["errors"][0]["err_code"], "admin_passkey_required");
    admin.call("", None, 302).await?;
    admin.api("GET", "/api/user/profile/", None).await?;
    assert_eq!(expiry().fetch_one(&app.db).await?, expired);
    Ok(())
}

#[tokio::test]
async fn content_edit_waits_for_media_before_locking_the_admin() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let root = Client::new(&app, true).await?;
    let mut upload = app.db.begin().await?;
    files::lock_file_lifecycle(&mut upload).await?;
    let edit = root.add(
        "common/announcement",
        json!({"type":"all","content":"锁顺序测试","enabled":false}),
    );
    let change_avatar = async {
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            while !query_scalar::<_,bool>("SELECT EXISTS(
                SELECT FROM pg_locks held JOIN pg_locks waiting USING(database,classid,objid,objsubid)
                WHERE held.locktype='advisory' AND held.pid=pg_backend_pid() AND held.granted
                AND waiting.locktype='advisory' AND NOT waiting.granted)")
                .fetch_one(&mut *upload).await? {
                tokio::time::sleep(std::time::Duration::from_millis(10)).await;
            }
            query("SELECT id FROM user_user WHERE id=$1 FOR NO KEY UPDATE NOWAIT")
                .bind(root.user).execute(&mut *upload).await?;
            upload.rollback().await
        }).await??;
        Ok::<_, anyhow::Error>(())
    };
    tokio::try_join!(edit, change_avatar)?;
    Ok(())
}

#[tokio::test]
async fn notification_tests_require_a_live_grant_and_only_accept_channel_ids() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let staff = Client::new(&app, false).await?;
    let list = "/api/management/notifications/channels/";
    let test = "/api/management/notifications/test/";
    let link = "/manage/notifications";
    let email = json!({"channel":"email"});
    assert!(!staff.call("", None, 200).await?.contains(link));
    staff.request("GET", list, None, 403).await?;
    staff
        .request("POST", test, Some(email.clone()), 403)
        .await?;

    query("INSERT INTO nwu_permissions(user_id,permission) VALUES($1,$2)")
        .bind(staff.user)
        .bind(crate::admin::PERM)
        .execute(&app.db)
        .await?;
    assert!(staff.call("", None, 200).await?.contains(link));
    let channels = staff.api("GET", list, None).await?;
    let channels = channels["channels"].as_array().context("channels")?;
    for id in ["telegram", "email"] {
        let channel = channels.iter().find(|c| c["id"] == id).context("channel")?;
        assert_eq!(channel.as_object().context("metadata")?.len(), 4);
        // The isolated environment has no Telegram credentials and DEBUG
        // skips SMTP, so neither channel may report a successful delivery.
        let reason = channel["unavailable"].as_str().context("reason")?;
        assert!(!reason.is_empty());
        let response = staff
            .request("POST", test, Some(json!({"channel":id})), 409)
            .await?;
        let error: Value = serde_json::from_str(&response)?;
        assert_eq!(error["errors"][0]["err_code"], "channel_unavailable");
        assert_eq!(error["errors"][0]["err_msg"], reason);
    }
    for invalid in [
        json!({}),
        json!({"channel":"unknown"}),
        json!({"channel":"email","to":"other@example.org"}),
        json!({"channel":"telegram","text":"custom"}),
    ] {
        staff.request("POST", test, Some(invalid), 400).await?;
    }
    query("UPDATE nwu_sessions SET elevated_until=now() WHERE user_id=$1")
        .bind(staff.user)
        .execute(&app.db)
        .await?;
    staff.request("GET", list, None, 403).await?;
    staff.request("POST", test, Some(email), 403).await?;
    Ok(())
}

#[tokio::test]
async fn console_permissions_and_writes() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let root = Client::new(&app, true).await?;
    let staff = Client::new(&app, false).await?;
    let page = root.call("", None, 200).await?;
    assert!(page.contains("账号与权限"));
    for section in SECTIONS {
        root.call(
            &format!("{}/?q=测试", section.key).replace("测试", "%E6%B5%8B%E8%AF%95"),
            None,
            200,
        )
        .await?;
        if section.create {
            root.call(&format!("{}/add/", section.key), None, 200)
                .await?;
        }
    }
    staff.call("user/user/", None, 404).await?;
    staff.call("guestbook/guestbookreport/", None, 404).await?;
    staff
        .call("common/resourceuploadrequest/1/review/", None, 403)
        .await?;
    query(
        "INSERT INTO nwu_permissions(user_id,permission) VALUES($1,'guestbook.moderate_reports')",
    )
    .bind(staff.user)
    .execute(&app.db)
    .await?;
    staff.call("guestbook/guestbookreport/", None, 200).await?;
    let uid = Uuid::new_v4().simple().to_string();
    let username = format!("user_{}", &uid[..10]);
    let id = root
        .add(
            "user/user",
            json!({"action":"create","username":username,"nickname":"新账号",
        "email":format!("{username}@example.org"),"role":"superuser"}),
        )
        .await?;
    let (is_staff, is_active): (bool, bool) =
        query_as("SELECT is_staff,is_active FROM user_user WHERE id=$1")
            .bind(id)
            .fetch_one(&app.db)
            .await?;
    assert!(!is_staff && is_active);
    let mut update = json!({"action":"save","username":username,"nickname":"编辑","state":"active","role":"staff","grant_moderate_reports":true});
    let stale = root.edit("user/user", id, update.clone(), 200).await?;
    root.call(&format!("user/user/{id}/change/"), Some(stale), 409)
        .await?;
    update["role"] = json!("user");
    root.edit("user/user", root.user, update, 409).await?;
    let school = root
        .add(
            "course_assessment/school",
            json!({"name":format!("学院{}",&uid[..8])}),
        )
        .await?;
    let term = root
        .add(
            "course_assessment/semeseter",
            json!({"name":format!("学期{}",&uid[..8])}),
        )
        .await?;
    let teacher = root
        .add(
            "course_assessment/teacher",
            json!({"name":"李老师","school_id":school}),
        )
        .await?;
    let course = json!({"name":"数学","classification":"general","teachers":teacher.to_string(),"school_id":school,"terms":term.to_string()});
    let course_id = root.add("course_assessment/course", course.clone()).await?;
    // Imported courses may not have a classification. A statistics refresh
    // must not invalidate the form, but an actual catalog edit still must.
    query("UPDATE course_assessment_course SET classification='' WHERE id=$1")
        .bind(course_id)
        .execute(&app.db)
        .await?;
    let path = format!("course_assessment/course/{course_id}/change/");
    let page = root.call(&path, None, 200).await?;
    assert!(page.contains(r#"<option value="" selected>未分类</option>"#));
    let mut edit = course;
    edit["action"] = json!("save");
    edit["classification"] = json!("");
    edit["course_code"] = json!("QA9050x");
    edit["version"] = json!(
        page.split("name=\"version\" value=\"")
            .nth(1)
            .and_then(|s| s.split('"').next())
            .context("version")?
    );
    query("UPDATE course_assessment_course SET normalized_rating=3 WHERE id=$1")
        .bind(course_id)
        .execute(&app.db)
        .await?;
    root.call(&path, Some(edit.clone()), 200).await?;
    let saved: (String, String) =
        query_as("SELECT classification,course_code FROM course_assessment_course WHERE id=$1")
            .bind(course_id)
            .fetch_one(&app.db)
            .await?;
    assert_eq!(saved, (String::new(), "QA9050x".to_owned()));
    let previous = root
        .edit("course_assessment/course", course_id, edit.clone(), 200)
        .await?;
    edit["classification"] = json!("professional");
    root.edit("course_assessment/course", course_id, edit, 200)
        .await?;
    root.call(&path, Some(previous), 409).await?;
    root.edit(
        "course_assessment/teacher",
        teacher,
        json!({"action":"remove"}),
        409,
    )
    .await?;
    root.edit(
        "course_assessment/course",
        course_id,
        json!({"action":"remove"}),
        200,
    )
    .await?;
    let notice = json!({"action":"save","title":"测试公告","content":"正文","enabled":true});
    let bulletin = root.add("common/bulletin", notice.clone()).await?;
    root.edit("common/bulletin", bulletin, notice, 200).await?;
    let count: i64 = query_scalar("SELECT count(*) FROM common_notification WHERE dedupe_key=$1")
        .bind(format!("bulletin:publish:{bulletin}:{}", root.user))
        .fetch_one(&app.db)
        .await?;
    assert_eq!(count, 1);
    let count:i64=query_scalar("SELECT count(*) FROM nwu_console_audit WHERE section='user/user' AND object_id=$1 AND actor_id=$2")
        .bind(id).bind(root.user).fetch_one(&app.db).await?;
    assert_eq!(count, 2);
    Ok(())
}

#[tokio::test]
async fn batch_actions_respect_visibility_and_revisions() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = crate::testing::app().await?;
    let root = Client::new(&app, true).await?;
    let moderator = Client::new(&app, false).await?;
    query(
        "INSERT INTO nwu_permissions(user_id,permission) VALUES($1,'guestbook.moderate_reports')",
    )
    .bind(moderator.user)
    .execute(&app.db)
    .await?;
    let mut posts = Vec::new();
    for board in ["guestbook", "announcement"] {
        let (id, version): (i64, String) = query_as(
            "INSERT INTO guestbook_guestbookentry(author_id,board,title,content,anonymous,
            priority,is_deleted,is_visible,like_count,created_at,updated_at)
            VALUES($1,$2,'','test',true,0,false,true,0,now(),now()) RETURNING id,xmin::text",
        )
        .bind(root.user)
        .bind(board)
        .fetch_one(&app.db)
        .await?;
        posts.push(json!({"id":id,"version":version,"revision":1}));
    }
    let path = "guestbook/guestbookentry/";
    let public = moderator.call(path, None, 200).await?;
    assert!(public.contains(&format!("data-id=\"{}\"", posts[0]["id"])));
    assert!(!public.contains(&format!("data-id=\"{}\"", posts[1]["id"])));
    let batch = json!({"action":"remove","batch":posts});
    moderator.call(path, Some(batch.clone()), 404).await?;
    root.call(path, Some(batch), 409).await?;
    let just_one = json!({"action":"remove","batch":[posts[0]]});
    moderator.call(path, Some(just_one), 200).await?;
    let (id,version):(i32,String)=query_as("INSERT INTO common_resourceuploadrequest(uploaded_by_id,target_path,
        creates_new_folder,status,total_size,created_at,updated_at,revision,publish_error,rejection_reason)
        VALUES($1,'test',false,'pending',0,now(),now(),1,'','') RETURNING id,xmin::text")
        .bind(moderator.user).fetch_one(&app.db).await?;
    let path = "common/resourceuploadrequest/";
    let html = root.call(&format!("{path}{id}/review/"), None, 200).await?;
    assert!(html.contains("expected_revision"));
    let mut reject = json!({"action":"reject","reason":"测试说明","batch":[{"id":id,"version":version,"revision":2}]});
    root.call(path, Some(reject.clone()), 409).await?;
    reject["batch"][0]["revision"] = json!(1);
    root.call(path, Some(reject), 200).await?;
    let status: String =
        query_scalar("SELECT status FROM common_resourceuploadrequest WHERE id=$1")
            .bind(id)
            .fetch_one(&app.db)
            .await?;
    assert_eq!(status, "rejected");
    Ok(())
}
