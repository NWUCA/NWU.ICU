//! Exercise actual middleware, cookie rotation and transaction boundaries.
use super::*;
use anyhow::{Context, Result};
use axum::{
    body::{Body, to_bytes},
    http::{Request, header},
};
use std::collections::BTreeMap;
use tower::ServiceExt;

#[derive(Clone)]
struct Browser {
    router: Router,
    cookies: BTreeMap<String, String>,
    expected_user: Option<i32>,
}

impl Browser {
    fn new(app: &App) -> Self {
        Self {
            router: crate::router(app.clone()),
            cookies: BTreeMap::new(),
            expected_user: None,
        }
    }

    async fn send(&mut self, path: &str, data: Option<Value>) -> Result<(u16, Value)> {
        let mut builder = Request::builder()
            .uri(format!("/api/{path}"))
            .header("host", "localhost")
            .header("origin", "http://localhost")
            .header("content-type", "application/json")
            .method(if data.is_some() { "POST" } else { "GET" });
        let cookies = self
            .cookies
            .iter()
            .map(|(k, v)| format!("{k}={v}"))
            .collect::<Vec<_>>();
        if !cookies.is_empty() {
            builder = builder.header(header::COOKIE, cookies.join("; "));
        }
        if let Some(csrf) = self.cookies.get("csrftoken") {
            builder = builder.header("x-csrftoken", csrf);
        }
        if let Some(id) = self.expected_user {
            builder = builder
                .header("sec-fetch-mode", "cors")
                .header("x-expected-user", id.to_string());
        }
        let body = data.map_or_else(Body::empty, |v| Body::from(v.to_string()));
        let response = self.router.clone().oneshot(builder.body(body)?).await?;
        let status = response.status().as_u16();
        for cookie in response.headers().get_all(header::SET_COOKIE) {
            let value = cookie.to_str()?;
            let pair = value.split(';').next().context("empty cookie")?;
            let (name, text) = pair.split_once('=').context("missing cookie name")?;
            if name == "sessionid" {
                assert!(value.contains("HttpOnly"))
            }
            if text.is_empty() {
                self.cookies.remove(name);
            } else {
                self.cookies.insert(name.into(), text.into());
            }
        }
        let b = to_bytes(response.into_body(), 1 << 20).await?;
        Ok((
            status,
            if b.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&b)?
            },
        ))
    }

    async fn call(
        &mut self,
        path: &str,
        data: impl Into<Option<Value>>,
        status: u16,
    ) -> Result<Value> {
        let (actual, response) = self.send(path, data.into()).await?;
        assert_eq!(actual, status, "{path}: {}", response["errors"]);
        Ok(response["contents"].clone())
    }
}

async fn test_app() -> Result<App> {
    anyhow::ensure!(
        flag("DEBUG", false)
            && env("DB_NAME", "") == "nwuicu_test"
            && flag("CAPTCHA_TEST_MODE", false),
        "authentication integration tests require isolated .env.test settings"
    );
    let app = crate::testing::app().await?;
    Ok(app)
}

fn username() -> String {
    format!("USER_{}", &Uuid::new_v4().simple().to_string()[..12])
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn password_change_failures_preserve_the_session_and_password() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    browser.call("user/csrf/", None, 200).await?;
    let path = "user/reset-login/";
    let old = "legacy_password";
    let next = "FreshPassword9";
    let change = |current, new, confirm| {
        json!({
            "old_password":current,"new_password":new,"confirm_password":confirm
        })
    };
    let (status, body) = browser.send(path, Some(change(old, next, next))).await?;
    assert_eq!(status, 401);
    assert_eq!(body["errors"][0]["err_code"], "not_login");
    let name = username();
    let user:i32 = sqlx::query_scalar("INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
        first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
        VALUES($1,$2,$3,'测试',$4,$5,now(),'','',false,true,false,false,0,0) RETURNING id")
        .bind(&name).bind(format!("{name}@example.org")).bind(hash_password(old).await?)
        .bind(app.default_avatar).bind(Uuid::new_v4()).fetch_one(&app.db).await?;
    browser
        .call("user/login/", json!({"username":name,"password":old}), 200)
        .await?;
    let session = browser.cookies["sessionid"].clone();
    for (current, new, confirm, code) in [
        ("wrong", next, next, "password_old_not_true"),
        (old, old, old, "password_re_equal_old"),
        (old, old, next, "password_re_not_consistent"),
        (
            old,
            "missingdigits",
            "missingdigits",
            "password_invalid_char",
        ),
        (old, "Aa1", "Aa1", "password_not_match_length"),
    ] {
        let (status, body) = browser
            .send(path, Some(change(current, new, confirm)))
            .await?;
        assert_eq!(status, 400, "{code}");
        assert_eq!(body["errors"][0]["field"], "password");
        assert_eq!(body["errors"][0]["err_code"], code);
        assert_eq!(browser.cookies["sessionid"], session);
        assert_eq!(browser.call("user/profile/", None, 200).await?["id"], user);
    }
    browser.call(path, change(old, next, next), 200).await?;
    browser.call("user/profile/", None, 401).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn incomplete_requests_identify_all_missing_fields() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    browser.call("user/csrf/", None, 200).await?;
    for (path, expected) in [
        ("user/login/", vec!["password"]),
        ("user/active/", vec!["password"]),
        ("search/", vec!["keyword", "type"]),
    ] {
        let (status, body) = browser
            .send(path, Some(json!({"username":"synthetic"})))
            .await?;
        assert_eq!(status, 400);
        let errors = body["errors"].as_array().context("expected field errors")?;
        assert_eq!(errors.len(), expected.len());
        for (error, key) in errors.iter().zip(expected) {
            assert_eq!(error["field"], key);
            assert_eq!(error["err_code"], "required");
        }
    }
    assert!(!browser.cookies.contains_key("sessionid"));
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn registration_survives_activation_email_failure_and_allows_resend() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    browser.call("user/csrf/", None, 200).await?;
    let name = username();
    let password = format!("Auth9{}", &name[..8]);
    let login = json!({"username":name,"password":password});
    let register = json!({
        "username":name, "password":password, "email":format!("{name}@example.org"),
        "captcha_key":"test", "captcha_value":"test"
    });
    let (status, body) = mail::FAIL_DELIVERY
        .scope((), browser.send("user/register/", Some(register.clone())))
        .await?;
    assert_eq!(status, 200);
    assert_eq!(body["errors"], json!([]));
    assert_eq!(body["contents"], json!({"activation_email_sent":false}));
    assert!(!browser.cookies.contains_key("sessionid"));
    let (id, active): (i32, bool) =
        sqlx::query_as("SELECT id,is_active FROM user_user WHERE username=$1")
            .bind(&name)
            .fetch_one(&app.db)
            .await?;
    assert!(!active);

    let (status, body) = browser.send("user/register/", Some(register)).await?;
    assert_eq!(status, 400);
    assert_eq!(body["errors"][0]["err_code"], "username_duplicate");
    let (status, body) = browser.send("user/login/", Some(login.clone())).await?;
    assert_eq!(status, 403);
    assert_eq!(body["errors"][0]["err_code"], "not_active");

    // Retrying delivery has no registration side effect to report as success.
    mail::FAIL_DELIVERY
        .scope((), browser.call("user/active/", login.clone(), 503))
        .await?;
    let resent = browser.call("user/active/", login.clone(), 200).await?;
    browser.call("user/register/activate/", resent, 200).await?;
    let user = browser.call("user/login/", login, 200).await?;
    assert_eq!(user["id"], id);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn account_lifecycle() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    let name = username();
    let email = format!("{name}@example.org");
    let password = format!("Auth9{}", &name[..8]);
    let login = json!({"username":name,"password":password});
    let register = json!({"username":name,"password":password,"email":email,"captcha_key":"test","captcha_value":"test"});
    browser.call("user/login/", login.clone(), 403).await?;
    let csrf = browser.call("user/csrf/", None, 200).await?["csrf_token"].clone();
    browser
        .call("user/username/", json!({"username":name}), 200)
        .await?;
    let first = browser
        .call("user/register/", register.clone(), 200)
        .await?;
    assert_eq!(first["activation_email_sent"], true);
    assert!(first["token"].is_string());
    browser
        .call("user/username/", json!({"username":name}), 400)
        .await?;
    browser.call("user/login/", login.clone(), 403).await?;
    let resent = browser.call("user/active/", login.clone(), 200).await?;
    browser.call("user/register/activate/", first, 400).await?;
    let mut concurrent = browser.clone();
    let (a, b) = tokio::try_join!(
        browser.send("user/register/activate/", Some(resent.clone())),
        concurrent.send("user/register/activate/", Some(resent))
    )?;
    assert!(matches!((a.0, b.0), (200, 400) | (400, 200)));
    let user = browser.call("user/login/", login.clone(), 200).await?;
    assert!(user.get("password").is_none());
    assert_ne!(csrf, browser.cookies["csrftoken"]);
    let stale = browser.cookies["sessionid"].clone();
    browser.call("management/session/", None, 404).await?;
    browser
        .call("user/profile/", json!({"avatar_uuid":Uuid::new_v4()}), 400)
        .await?;
    browser
        .call(
            "user/profile/",
            json!({"nickname":"新昵称","bio":"test"}),
            200,
        )
        .await?;
    let public = concurrent
        .call(&format!("user/profile/{}/", user["id"]), None, 200)
        .await?;
    assert!(public.get("email").is_none() && public.get("username").is_none());
    assert_eq!(public["nickname"], "新昵称");
    let mut form = browser.clone();
    let id = serde_json::from_value::<i32>(user["id"].clone())?;
    // A stale page sends the *new* session and matching CSRF cookie, but
    // still carries the account which originally opened its form.
    form.expected_user = Some(id + 1);
    for path in ["user/profile/", "upload/request/", "user/logout/"] {
        let (status, body) = form
            .send(path, Some(json!({"nickname":"旧账号","bio":"stale"})))
            .await?;
        assert_eq!(status, 409);
        assert_eq!(body["errors"][0]["err_code"], "account_changed");
    }
    form.expected_user = Some(id);
    let unchanged = form.call("user/profile/", None, 200).await?;
    assert_eq!(unchanged["nickname"], "新昵称");
    assert_eq!(unchanged["bio"], "test");
    for bio in [json!(""), json!(" \n　"), Value::Null] {
        let saved = form
            .call("user/profile/", json!({"nickname":"新名字","bio":bio}), 200)
            .await?;
        assert_eq!(saved["nickname"], "新名字");
        assert!(saved["bio"].is_null());
        form.call("user/profile/", json!({"bio":"test"}), 200)
            .await?;
    }
    for bio in [json!(false), json!(1), json!("长".repeat(256))] {
        form.call("user/profile/", json!({"bio":bio}), 400).await?;
    }
    let saved = form
        .call("user/profile/", json!({"nickname":"新昵称"}), 200)
        .await?;
    assert_eq!(saved["bio"], "test");
    let saved = form
        .call(
            "user/profile/",
            json!({"bio":null,"expected_bio":"test"}),
            200,
        )
        .await?;
    assert_eq!(saved["nickname"], "新昵称");
    form.call(
        "user/profile/",
        json!({"nickname":"改回旧名","expected_nickname":"新名字","bio":"draft","expected_bio":""}),
        409,
    )
    .await?;
    let saved = form
        .call(
            "user/profile/",
            json!({"bio":"test","expected_bio":""}),
            200,
        )
        .await?;
    assert_eq!(saved["nickname"], "新昵称");
    let path = "user/private/";
    form.call(
        path,
        json!({"private_review":2,"expected_private_review":0}),
        200,
    )
    .await?;
    let merged = browser
        .call(
            path,
            json!({"private_reply":1,"expected_private_reply":0}),
            200,
        )
        .await?;
    assert_eq!(merged["review"]["setting"], 2);
    assert_eq!(merged["reply"]["setting"], 1);
    let (status, body) = browser.send(path, Some(json!({"private_review":1,"expected_private_review":0,"private_reply":0,"expected_private_reply":1}))).await?;
    assert_eq!(status, 409);
    assert_eq!(body["errors"][0]["err_code"], "settings_changed");
    assert_eq!(browser.call(path, None, 200).await?, merged);
    browser
        .call(
            path,
            json!({"private_reply":2,"expected_private_reply":3}),
            400,
        )
        .await?;
    browser
        .call(
            "user/private/",
            json!({"private_reply":1,"private_review":2}),
            200,
        )
        .await?;
    let privacy = browser.call("user/private/", None, 200).await?;
    assert_eq!(privacy["review"]["setting"], 2);
    let school = format!("{name}@student.example.edu");
    let bind = browser
        .call(
            "user/bind-college-email/bind/",
            json!({"college_email":school}),
            200,
        )
        .await?;
    concurrent
        .call("user/bind-college-email/verify/", bind.clone(), 401)
        .await?;
    // Two tabs may submit the same verification link before either gets a response.
    let mut other = browser.clone();
    let path = "user/bind-college-email/verify/";
    let (a, b) = tokio::join!(
        browser.send(path, Some(bind.clone())),
        other.send(path, Some(bind.clone()))
    );
    let mut statuses = [a?.0, b?.0];
    statuses.sort_unstable();
    assert_eq!(statuses, [200, 400]);
    browser.call(path, bind, 400).await?;
    assert_eq!(
        browser.call("user/profile/", None, 200).await?["verified"],
        true
    );
    let reset = browser.call("user/reset/", register, 200).await?;
    browser
        .call("user/mail-reset/verify/", reset.clone(), 200)
        .await?;
    let next = format!("{password}2");
    browser
        .call(
            "user/mail-reset/",
            json!({"token":reset["token"],"new_password":next,
        "confirm_password":next,"captcha_key":"test","captcha_value":"test"}),
            200,
        )
        .await?;
    browser.call("user/mail-reset/verify/", reset, 400).await?;
    assert!(!browser.cookies.contains_key("sessionid"));
    browser.cookies.insert("sessionid".into(), stale);
    browser.call("user/profile/", None, 401).await?;
    browser.call("user/login/", login.clone(), 401).await?;
    browser
        .call("user/login/", json!({"username":name,"password":next}), 200)
        .await?;
    browser
        .call(
            "user/reset-login/",
            json!({"old_password":next,"new_password":password,"confirm_password":password}),
            200,
        )
        .await?;
    browser.call("user/profile/", None, 401).await?;
    browser.call("user/login/", login, 200).await?;
    browser.call("user/logout/", json!({}), 200).await?;
    browser.call("user/logout/", json!({}), 401).await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn imported_empty_password_requires_email_reset() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    let name = username();
    let email = format!("{name}@example.org");
    let user: i32 = sqlx::query_scalar(
        "INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
         first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
         VALUES($1,$2,'','历史账号',$3,$4,now(),'','',false,true,false,false,0,0) RETURNING id",
    )
    .bind(&name)
    .bind(&email)
    .bind(app.default_avatar)
    .bind(Uuid::new_v4())
    .fetch_one(&app.db)
    .await?;
    browser.call("user/csrf/", None, 200).await?;
    browser
        .call("user/login/", json!({"username":name,"password":""}), 400)
        .await?;
    let password = format!("New9{}", &name[..8]);
    let login = json!({"username":name,"password":password});
    browser.call("user/login/", login.clone(), 401).await?;
    assert!(!browser.cookies.contains_key("sessionid"));
    let reset = browser
        .call(
            "user/reset/",
            json!({"email":email.to_lowercase(),"captcha_key":"test","captcha_value":"test"}),
            200,
        )
        .await?;
    browser
        .call(
            "user/mail-reset/",
            json!({"token":reset["token"],"new_password":password,"confirm_password":password,
                "captcha_key":"test","captcha_value":"test"}),
            200,
        )
        .await?;
    assert_eq!(browser.call("user/login/", login, 200).await?["id"], user);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn scoped_proofs_are_single_use() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    browser.call("user/csrf/", None, 200).await?;
    for scope in [json!(null), json!(1), json!(false), json!([])] {
        browser
            .call(
                "captcha/",
                json!({"captcha_key":"test","captcha_value":"test","scope":scope}),
                400,
            )
            .await?;
    }
    let actor = Actor {
        browser: browser.cookies["nwu_client_id"]
            .split('.')
            .next()
            .context("browser")?
            .into(),
        ..Actor::default()
    };
    let response = browser
        .call(
            "captcha/",
            json!({"captcha_key":"test","captcha_value":"test","scope":"guest_upload"}),
            200,
        )
        .await?;
    let value = response["captcha_proof"]
        .as_str()
        .context("missing proof")?;
    assert!(proof(&app, &actor, "review_write", value).await.is_err());
    assert!(
        proof(&app, &Actor::default(), "guest_upload", value)
            .await
            .is_err()
    );
    let (a, b) = tokio::join!(
        proof(&app, &actor, "guest_upload", value),
        proof(&app, &actor, "guest_upload", value)
    );
    assert_ne!(a.is_ok(), b.is_ok());
    Ok(())
}

use openssl::{
    bn::BigNumContext,
    ec::{EcGroup, EcKey, PointConversionForm},
    hash::MessageDigest,
    nid::Nid,
    pkey::{PKey, Private},
    sign::Signer,
};
use serde_cbor_2::Value as Cbor;

struct Authenticator {
    key: PKey<Private>,
    public_key: Vec<u8>,
    id: Vec<u8>,
}

impl Authenticator {
    fn new() -> Result<Self> {
        let group = EcGroup::from_curve_name(Nid::X9_62_PRIME256V1)?;
        let k = EcKey::generate(&group)?;
        let mut context = BigNumContext::new()?;
        let point =
            k.public_key()
                .to_bytes(&group, PointConversionForm::UNCOMPRESSED, &mut context)?;
        let public_key = serde_cbor_2::to_vec(&Cbor::Map(BTreeMap::from([
            (Cbor::Integer(1), Cbor::Integer(2)),
            (Cbor::Integer(3), Cbor::Integer(-7)),
            (Cbor::Integer(-1), Cbor::Integer(1)),
            (Cbor::Integer(-2), Cbor::Bytes(point[1..33].to_vec())),
            (Cbor::Integer(-3), Cbor::Bytes(point[33..65].to_vec())),
        ])))?;
        Ok(Self {
            key: PKey::from_ec_key(k)?,
            public_key,
            id: Uuid::new_v4().as_bytes().to_vec(),
        })
    }

    fn credential(
        &self,
        challenge: &Value,
        registration: bool,
        verified: bool,
        counter: u32,
    ) -> Result<Value> {
        let ceremony = if registration {
            "webauthn.create"
        } else {
            "webauthn.get"
        };
        let client =
            serde_json::to_vec(&json!({"type":ceremony,"challenge":challenge["challenge"],
            "origin":"http://localhost:5173","crossOrigin":false}))?;
        let mut data = Sha256::digest(b"localhost").to_vec();
        let mut flags = if verified { 0x05 } else { 0x01 };
        if registration {
            flags |= 0x40
        }
        data.push(flags);
        data.extend(counter.to_be_bytes());
        let mut response = json!({"clientDataJSON":URL_SAFE_NO_PAD.encode(&client)});
        if registration {
            data.extend([0u8; 16]);
            data.extend(u16::try_from(self.id.len())?.to_be_bytes());
            data.extend(&self.id);
            data.extend(&self.public_key);
            let attestation = serde_cbor_2::to_vec(&Cbor::Map(BTreeMap::from([
                (Cbor::Text("fmt".into()), Cbor::Text("none".into())),
                (Cbor::Text("authData".into()), Cbor::Bytes(data)),
                (Cbor::Text("attStmt".into()), Cbor::Map(BTreeMap::new())),
            ])))?;
            response["attestationObject"] = json!(URL_SAFE_NO_PAD.encode(attestation));
        } else {
            let mut signer = Signer::new(MessageDigest::sha256(), &self.key)?;
            signer.update(&data)?;
            signer.update(&Sha256::digest(client))?;
            response["signature"] = json!(URL_SAFE_NO_PAD.encode(signer.sign_to_vec()?));
            response["authenticatorData"] = json!(URL_SAFE_NO_PAD.encode(data));
        }
        let id = URL_SAFE_NO_PAD.encode(&self.id);
        Ok(json!({"credential":{"id":id,"rawId":id,"type":"public-key","response":response}}))
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn passkey_ceremony_and_revocation() -> Result<()> {
    let app = test_app().await?;
    let mut browser = Browser::new(&app);
    let name = username();
    let password = format!("Auth9{}", &name[..8]);
    let user:i32=sqlx::query_scalar("INSERT INTO user_user(username,email,password,nickname,avatar_uuid,uuid,date_joined,
         first_name,last_name,is_staff,is_active,is_superuser,college_email_verified,private_reply,private_review)
         VALUES($1,'test@example.org',$2,'admin',$3,$4,now(),'','',true,true,false,false,0,0) RETURNING id")
        .bind(&name).bind(hash_password(&password).await?).bind(app.default_avatar).bind(Uuid::new_v4())
        .fetch_one(&app.db).await?;
    sqlx::query(
        "INSERT INTO nwu_permissions(user_id,permission) VALUES($1,'guestbook.moderate_reports')",
    )
    .bind(user)
    .execute(&app.db)
    .await?;
    let code = token();
    sqlx::query("INSERT INTO management_panel_adminpasskeyenrollment(user_id,token_digest,created_at,expires_at)
        VALUES($1,$2,now(),now()+interval '5 minutes')").bind(user).bind(digest(&code)).execute(&app.db).await?;
    browser.call("user/csrf/", None, 200).await?;
    browser
        .call(
            "user/login/",
            json!({"username":name,"password":password}),
            200,
        )
        .await?;
    let old = browser.clone();
    let session = browser.call("management/session/", None, 200).await?;
    assert_eq!(session["elevated"], false);
    assert_eq!(session["permissions"]["moderate_reports"], true);
    let device = Authenticator::new()?;
    let register = "management/passkeys/registration/options/";
    let verify = "management/passkeys/registration/verify/";
    let data = json!({"name":"test key","enrollment_code":code});
    let options = browser.call(register, data.clone(), 200).await?;
    assert_eq!(
        options["authenticatorSelection"]["userVerification"],
        "preferred"
    );
    browser
        .call(verify, device.credential(&options, true, false, 0)?, 400)
        .await?;
    browser
        .call(verify, device.credential(&options, true, true, 0)?, 400)
        .await?;
    let options = browser.call(register, data.clone(), 200).await?;
    browser
        .call(verify, device.credential(&options, true, true, 0)?, 201)
        .await?;
    browser.call(register, data, 400).await?;
    let mut old = old;
    old.call("user/profile/", None, 401).await?;
    let session = browser.call("management/session/", None, 200).await?;
    assert_eq!(session["elevated"], true);
    let key: Vec<u8> = sqlx::query_scalar(
        "SELECT public_key FROM management_panel_adminpasskeycredential WHERE user_id=$1",
    )
    .bind(user)
    .fetch_one(&app.db)
    .await?;
    assert_eq!(key, device.public_key);
    sqlx::query(
        "UPDATE management_panel_adminpasskeycredential SET backup_eligible=NULL WHERE user_id=$1",
    )
    .bind(user)
    .execute(&app.db)
    .await?;
    for (verified, count, status) in [(false, 1, 400), (true, 1, 200), (true, 1, 400)] {
        let challenge = browser
            .call(
                "management/passkeys/authentication/options/",
                json!({}),
                200,
            )
            .await?;
        assert_eq!(challenge["userVerification"], "preferred");
        browser
            .call(
                "management/passkeys/authentication/verify/",
                device.credential(&challenge, false, verified, count)?,
                status,
            )
            .await?;
    }
    let admin = Actor {
        user,
        staff: true,
        session: digest(&browser.cookies["sessionid"]),
        ..Actor::default()
    };
    require_admin(&app, &admin, "moderate_reports").await?;
    assert!(require_admin(&app, &admin, "").await.is_err());
    assert!(
        require_admin(&app, &admin, "publish_announcements")
            .await
            .is_err()
    );
    cli(
        &app,
        &["passkey".into(), "revoke".into(), name, "--all".into()],
    )
    .await?;
    assert!(
        require_admin(&app, &admin, "moderate_reports")
            .await
            .is_err()
    );
    assert_eq!(
        browser.call("management/session/", None, 200).await?["elevated"],
        false
    );
    Ok(())
}
