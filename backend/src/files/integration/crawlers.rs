//! Run inside the handoff test's isolated R2 environment and temp catalog.
use super::*;

const TRANSFER: &str = "/api/resources/file/transfer/";
const AUTHORIZE: &str = "/api/resources/file/authorize/";
const PATH: &str = "/crawler.pdf";
const FILE: &str = "/api/resources/file/?path=/crawler.pdf";

fn crawler(client: &Router, agent: &'static str) -> Router {
    client.clone().layer(axum::middleware::map_request(
        move |mut req: Request<Body>| async move {
            req.headers_mut()
                .insert(header::USER_AGENT, header::HeaderValue::from_static(agent));
            req
        },
    ))
}

pub(super) async fn opt_out(client: &Router, path: &str) -> anyhow::Result<()> {
    let bot = crawler(client, "ClaudeBot/1.0");
    let grant = post(&bot, TRANSFER, json!({"path":path,"inline":true}), 200).await?;
    assert!(grant["resume"].is_string());
    let handoff = post(
        &bot,
        TRANSFER,
        json!({"path":path,"inline":true,"resume":grant["resume"]}),
        200,
    )
    .await?;
    assert_eq!(handoff["route"], "relay");
    let req = request(text(&handoff["url"]))
        .header(header::RANGE, "bytes=3-")
        .body(Body::empty())?;
    let response = bot.oneshot(req).await?;
    assert_eq!(response.status(), 206);
    assert_eq!(to_bytes(response.into_body(), 8).await?, "defgh");
    metrics::drain().await;
    Ok(())
}

pub(super) async fn regional(app: &App, path: &str) -> anyhow::Result<()> {
    // Simulate a user moving networks. Identity stays the same, but the
    // eligibility of new grants and existing URLs follows the validated IP.
    let base = Actor {
        browser: random(),
        ip: "127.0.0.1".into(),
        ..Default::default()
    };
    let from = |address: Option<&str>| {
        router(
            app,
            &Actor {
                route_ip: address.map(|s| s.parse().unwrap()),
                ..base.clone()
            },
        )
    };
    let local = from(Some("202.112.0.10"));
    let v6 = from(Some("2001:da8::1"));
    let overseas = from(Some("192.0.2.1"));
    let unknown = from(None);
    let bot = crawler(&local, "ClaudeBot/1.0");
    for inline in [false, true] {
        let input = json!({"path":path,"inline":inline});
        let grant = post(&local, TRANSFER, input.clone(), 200).await?;
        assert_eq!(grant["route"], "r2");
        assert!(grant["resume"].is_string());
        let v6grant = post(&v6, TRANSFER, input.clone(), 200).await?;
        assert!(v6grant["resume"].is_string());
        let resume = json!({"path":path,"inline":inline,"resume":grant["resume"]});
        let handoff = post(&local, TRANSFER, resume.clone(), 200).await?;
        assert_eq!(handoff["route"], "relay");
        let url = text(&handoff["url"]);
        let req = request(url)
            .header(header::RANGE, "bytes=3-")
            .body(Body::empty())?;
        let response = local.clone().oneshot(req).await?;
        assert_eq!(response.status(), 206);
        assert_eq!(to_bytes(response.into_body(), 8).await?, "defgh");
        for other in [&overseas, &unknown, &bot] {
            let direct = post(other, TRANSFER, input.clone(), 200).await?;
            assert_eq!(direct["route"], "r2");
            assert!(direct["resume"].is_null());
            post(other, TRANSFER, resume.clone(), 403).await?;
            redirect(other, request(url).header(header::RANGE, "bytes=3-")).await?;
            let native = post(other, AUTHORIZE, input.clone(), 200).await?;
            redirect(other, request(text(&native["url"]))).await?;
        }
    }
    metrics::drain().await;
    Ok(())
}

async fn redirect(bot: &Router, req: axum::http::request::Builder) -> anyhow::Result<()> {
    let response = bot.clone().oneshot(req.body(Body::empty())?).await?;
    assert_eq!(response.status(), 307);
    let headers = response.headers();
    assert_eq!(headers[header::CACHE_CONTROL], "private, no-store");
    assert_eq!(headers[header::REFERRER_POLICY], "no-referrer");
    let signed = url::Url::parse(headers[header::LOCATION].to_str()?)?;
    assert_eq!(signed.host_str(), Some("127.0.0.1"));
    assert_eq!(
        signed.path(),
        format!("/primary/blobs/v1/{}", digest("abcdefgh"))
    );
    assert!(
        signed
            .query_pairs()
            .any(|(key, _)| key == "X-Amz-Signature")
    );
    assert!(to_bytes(response.into_body(), 0).await?.is_empty());
    Ok(())
}

pub(super) async fn check(app: &App, client: &Router) -> anyhow::Result<()> {
    // Pausing the nested object server proves the app never fetches a blob,
    // even for a conditional request, an error, or a previously valid ticket.
    let (gate, mut reads) = tokio::sync::mpsc::unbounded_channel();
    let exercise = async {
        tokio::select! {
            result = direct_only(app, client) => result,
            _ = reads.recv() => anyhow::bail!("unexpected server-side R2 request"),
        }
    };
    r2::mock_paused(gate, exercise).await?
}

async fn direct_only(app: &App, client: &Router) -> anyhow::Result<()> {
    let hash = digest("abcdefgh");
    for path in [PATH, "/cover.png"] {
        let key = store::key(path);
        sqlx::query(
            "INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
             VALUES($1,$2,'',false,8,1,$3,'')",
        )
        .bind(digest(&key))
        .bind(key)
        .bind(&hash)
        .execute(&app.db)
        .await?;
    }
    let bot = crawler(client, "meta-webindexer/1.1");
    // Missing thumbnails never grant access to the original. Existing ones
    // are served from the database without using either transfer route.
    sqlx::query(
        "CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING ALL)",
    )
    .execute(&app.db)
    .await?;
    let thumb = "/api/resources/file/?path=/cover.png&inline=1&thumbnail=1";
    call(&bot, request(thumb).body(Body::empty())?, 404).await?;
    sqlx::query(
        "INSERT INTO common_storagepage(entry_id,digest,kind,data) VALUES($1,$2,'thumbnail',$3)",
    )
    .bind(digest(store::key("/cover.png")))
    .bind(&hash)
    .bind(b"thumb".as_slice())
    .execute(&app.db)
    .await?;
    let image = bot
        .clone()
        .oneshot(request(thumb).body(Body::empty())?)
        .await?;
    assert_eq!(image.status(), 200);
    assert_eq!(image.headers()[header::CONTENT_TYPE], "image/webp");
    assert_eq!(to_bytes(image.into_body(), 5).await?, "thumb");

    if !flag("R2_BROWSER_DIRECT_ENABLED", true) {
        for inline in [false, true] {
            post(&bot, TRANSFER, json!({"path":PATH,"inline":inline}), 403).await?;
        }
        call(&bot, request(FILE).body(Body::empty())?, 403).await?;
        return Ok(());
    }

    for (req, status) in [
        (request(FILE).method(Method::HEAD), 200),
        (
            request(FILE).header(header::IF_NONE_MATCH, format!("\"{hash}\"")),
            304,
        ),
        (request(FILE).header(header::RANGE, "bytes=8-"), 416),
    ] {
        let response = bot.clone().oneshot(req.body(Body::empty())?).await?;
        assert_eq!(response.status(), status);
        assert!(!response.headers().contains_key(header::LOCATION));
        assert!(to_bytes(response.into_body(), 0).await?.is_empty());
    }
    redirect(&bot, request(FILE)).await?;
    // An ordinary-looking UA from a verified crawler range still goes direct.
    let snapshot: Value = serde_json::from_slice(include_bytes!("../../../assets/crawlers.json"))?;
    let cidr = text(&snapshot["services"]["Googlebot"]["ipv6"][0]);
    let ip = cidr.parse::<ipnet::IpNet>()?.network();
    let agent = router(
        app,
        &Actor {
            browser: random(),
            ip: ip.to_string(),
            route_ip: Some(ip),
            ..Default::default()
        },
    );
    redirect(
        &agent,
        request(FILE).header(header::USER_AGENT, "Mozilla/5.0"),
    )
    .await?;
    let grant = post(&agent, TRANSFER, json!({"path":PATH}), 200).await?;
    assert_eq!(grant["route"], "r2");
    assert!(grant["resume"].is_null());
    redirect(
        &bot,
        request("/api/resources/file/legacy/?path=/crawler.pdf&inline=1"),
    )
    .await?;
    for (inline, agent) in [
        (false, "ClaudeBot/1.0"),
        (true, "Mozilla/5.0 (compatible; GoogleOther)"),
    ] {
        let bot = crawler(client, agent);
        let input = json!({"path":PATH,"inline":inline});
        let grant = post(&bot, TRANSFER, input.clone(), 200).await?;
        assert_eq!(grant["route"], "r2");
        assert!(text(&grant["url"]).contains("X-Amz-Signature="));
        assert!(grant["resume"].is_null());
        let native = post(&bot, AUTHORIZE, input.clone(), 200).await?;
        let url = text(&native["url"]);
        assert!(url.starts_with("/api/resources/file/?"));
        redirect(&bot, request(url)).await?;
        // Same actor, new UA. Old credentials permit a signature refresh
        // only, and already-issued handoff URLs still redirect to R2.
        let existing = post(client, TRANSFER, input, 200).await?;
        let mut resume = json!({"path":PATH,"inline":inline,"resume":existing["resume"]});
        let old = post(client, TRANSFER, resume.clone(), 200).await?;
        post(&bot, TRANSFER, resume.clone(), 403).await?;
        resume["refresh"] = json!(true);
        let fresh = post(&bot, TRANSFER, resume, 200).await?;
        assert_eq!(fresh["route"], "r2");
        assert!(fresh["resume"].is_null());
        let old_url = text(&old["url"]);
        assert!(old_url.contains("&handoff="));
        redirect(&bot, request(old_url).header(header::RANGE, "bytes=3-")).await?;
        let tampered = old_url.replace("&handoff=", "&handoff=x");
        call(&bot, request(&tampered).body(Body::empty())?, 403).await?;
    }
    sqlx::query("INSERT INTO common_resourceaccessrule(path,mode) VALUES($1,'login')")
        .bind(PATH)
        .execute(&app.db)
        .await?;
    call(&bot, request(FILE).body(Body::empty())?, 401).await?;
    post(&bot, TRANSFER, json!({"path":PATH}), 401).await?;
    Ok(())
}
