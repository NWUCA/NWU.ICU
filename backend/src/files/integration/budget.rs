//! Exercise policy changes after both authorization and handoff, using the
//! isolated mock bucket, temporary catalog and actors of the transfer test.
use super::*;
use crate::traffic::Stage;

const API: &str = "/api/resources/file/transfer/";
const LOCAL: &str = "202.112.0.10";
const OUTSIDE: &str = "192.0.2.1";

fn visitor(app: &App, address: &str) -> Router {
    router(
        app,
        &Actor {
            browser: "same-browser".into(),
            ip: address.into(),
            route_ip: address.parse().ok(),
            ..Default::default()
        },
    )
}

async fn start(
    client: &Router,
    path: &str,
    single: bool,
    inline: bool,
    limit: Option<u64>,
) -> anyhow::Result<Value> {
    let data = json!({"path":path, "single":single, "inline":inline});
    let grant = post(client, API, data.clone(), 200).await?;
    assert_eq!(grant["route"], "r2");
    assert_eq!(grant["relay_min_bps"], limit.unwrap_or_default());
    assert_eq!(grant["relay_failure_only"], limit == Some(0));
    assert_eq!(grant["resume"].is_string(), limit.is_some());
    let mut resumed = data;
    resumed["resume"] = grant["resume"].clone();
    resumed["reason"] = json!("interrupted");
    resumed["trigger_at"] = json!(3);
    resumed["trigger_ms"] = json!(120);
    Ok(resumed)
}

fn slow(request: &Value) -> Value {
    let mut attempt = request.clone();
    attempt["reason"] = json!("slow");
    attempt["trigger_ms"] = json!(5000);
    attempt["window_ms"] = json!(5000);
    attempt["window_bytes"] = json!(3);
    attempt
}

async fn read(client: &Router, url: &str, expected: u16) -> anyhow::Result<()> {
    let req = request(url)
        .header(header::RANGE, "bytes=3-")
        .body(Body::empty())?;
    let res = client.clone().oneshot(req).await?;
    assert_eq!(res.status(), expected);
    if expected == 206 {
        assert_eq!(to_bytes(res.into_body(), 8).await?, "defgh");
    } else {
        let location = url::Url::parse(res.headers()[header::LOCATION].to_str()?)?;
        assert_eq!(location.host_str(), Some("127.0.0.1"));
        assert!(res.headers()[header::LOCATION].is_sensitive());
    }
    Ok(())
}

pub(super) async fn local(app: &App, path: &str) -> anyhow::Result<()> {
    let cn = visitor(app, LOCAL);
    let outside = visitor(app, OUTSIDE);
    let unknown = visitor(app, "");
    let raw = format!("/api/resources/file/legacy/?path={}", encoded(path));
    // Turning off the budget preserves the pre-existing regional restriction.
    start(&outside, path, true, false, None).await?;
    app.traffic.set_stage(Stage::Normal);
    let mut single = start(&cn, path, true, false, Some(500_000)).await?;
    let preview = start(&cn, path, false, true, Some(500_000)).await?;
    let zip = start(&cn, path, false, false, Some(500_000)).await?;
    let outside_single = start(&outside, path, true, false, Some(0)).await?;
    start(&outside, path, false, false, None).await?;
    start(&outside, path, false, true, None).await?;
    start(&unknown, path, true, false, None).await?;
    for client in [&cn, &outside] {
        let req = request(API)
            .method(Method::POST)
            .header(header::USER_AGENT, "ClaudeBot/1.0")
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(json!({"path":path,"single":true}).to_string()))?;
        let grant = call(client, req, 200).await?;
        assert!(grant["resume"].is_null());
    }
    post(&outside, API, single.clone(), 403).await?;
    post(&outside, API, slow(&outside_single), 403).await?;
    let outside_handoff = post(&outside, API, outside_single.clone(), 200).await?;
    read(&outside, text(&outside_handoff["url"]), 206).await?;
    read(&cn, text(&outside_handoff["url"]), 307).await?;
    read(&outside, &raw, 307).await?;
    let mut legacy = single.clone();
    legacy.as_object_mut().unwrap().remove("reason");
    let old = post(&cn, API, legacy.clone(), 200).await?;
    app.traffic.set_stage(Stage::Reduced);
    read(&cn, text(&old["url"]), 307).await?;
    post(&cn, API, legacy, 403).await?;
    start(&cn, path, true, false, Some(200_000)).await?;
    start(&outside, path, true, false, Some(0)).await?;
    let mut invalid = slow(&single);
    invalid["window_ms"] = json!(4900);
    post(&cn, API, invalid, 403).await?;
    let low = post(&cn, API, slow(&single), 200).await?;
    read(&cn, text(&low["url"]), 206).await?;
    app.traffic.set_stage(Stage::FailureOnly);
    read(&cn, text(&low["url"]), 307).await?;
    read(&outside, text(&outside_handoff["url"]), 307).await?;
    post(&outside, API, outside_single, 403).await?;
    post(&cn, API, slow(&single), 403).await?;
    start(&cn, path, false, true, Some(0)).await?;
    start(&cn, path, false, false, Some(0)).await?;
    let p = post(&cn, API, preview, 200).await?;
    let z = post(&cn, API, zip.clone(), 200).await?;
    for grant in [&p, &z] {
        read(&cn, text(&grant["url"]), 206).await?;
    }
    read(&cn, &raw, 307).await?;
    let native = post(
        &cn,
        "/api/resources/file/authorize/",
        json!({"path":path}),
        200,
    )
    .await?;
    read(&cn, text(&native["url"]), 307).await?;
    app.traffic.set_stage(Stage::DownloadOnly);
    for grant in [&p, &z] {
        read(&cn, text(&grant["url"]), 307).await?;
    }
    let mut forged = zip;
    forged["single"] = json!(true);
    post(&cn, API, forged, 403).await?;
    start(&cn, path, false, true, None).await?;
    start(&cn, path, false, false, None).await?;
    start(&cn, path, true, false, Some(0)).await?;
    single["reason"] = json!("stall");
    post(&cn, API, single.clone(), 403).await?;
    single["trigger_ms"] = json!(3000);
    post(&cn, API, single.clone(), 200).await?;
    single["reason"] = json!("connect_error");
    post(&cn, API, single.clone(), 403).await?;
    single["trigger_at"] = json!(0);
    let d = post(&cn, API, single.clone(), 200).await?;
    read(&cn, text(&d["url"]), 206).await?;
    app.traffic.set_stage(Stage::DirectOnly);
    read(&cn, text(&d["url"]), 307).await?;
    start(&cn, path, true, false, None).await?;
    post(&cn, API, single.clone(), 403).await?;
    single["refresh"] = json!(true);
    let fresh = post(&cn, API, single, 200).await?;
    assert_eq!(fresh["route"], "r2");
    assert_eq!(fresh["relay_min_bps"], 0);
    assert_eq!(fresh["relay_failure_only"], false);
    metrics::drain().await;
    Ok(())
}

pub(super) async fn global(app: &App, path: &str) -> anyhow::Result<()> {
    let outside = visitor(app, OUTSIDE);
    app.traffic.set_stage(Stage::Reduced);
    let preview = start(&outside, path, false, true, Some(200_000)).await?;
    let handoff = post(&outside, API, preview.clone(), 200).await?;
    read(&outside, text(&handoff["url"]), 206).await?;
    app.traffic.set_stage(Stage::FailureOnly);
    post(&outside, API, preview, 403).await?;
    read(&outside, text(&handoff["url"]), 307).await?;
    start(&outside, path, true, false, None).await?;
    app.traffic.set_enabled(false);
    metrics::drain().await;
    Ok(())
}

async fn redeem(client: &Router, url: &str, expected: u16) -> anyhow::Result<Value> {
    let url = url::Url::parse(url)?;
    assert_eq!(url.host_str(), Some("node.invalid"));
    let ticket = url
        .query_pairs()
        .find(|(key, _)| key == "t")
        .context("missing ticket")?
        .1
        .into_owned();
    let req = request("/api/resources/delivery/")
        .method(Method::POST)
        .header(
            header::AUTHORIZATION,
            format!("Bearer {}", env("DOWNLOAD_HK_TOKEN", "")),
        )
        .header("x-transfer-node", "hk")
        .header("x-transfer-method", "GET")
        .body(Body::from(ticket))?;
    let res = client.clone().oneshot(req).await?;
    assert_eq!(res.status(), expected);
    Ok(serde_json::from_slice(
        &to_bytes(res.into_body(), 8192).await?,
    )?)
}

pub(super) async fn node(app: &App, path: &str) -> anyhow::Result<()> {
    let client = visitor(app, LOCAL);
    app.traffic.set_stage(Stage::Normal);
    let raw = format!("/api/resources/file/legacy/?path={}", encoded(path));
    let res = client
        .clone()
        .oneshot(request(&raw).body(Body::empty())?)
        .await?;
    let public = res.headers()[header::LOCATION].to_str()?;
    redeem(&client, public, 200).await?;
    let single = start(&client, path, true, false, Some(500_000)).await?;
    let zip = start(&client, path, false, false, Some(500_000)).await?;
    let low = post(&client, API, slow(&single), 200).await?;
    let single = post(&client, API, single, 200).await?;
    let zip = post(&client, API, zip, 200).await?;
    let overseas = visitor(app, OUTSIDE);
    let backup = start(&overseas, path, true, false, Some(0)).await?;
    let local = post(&overseas, API, backup, 200).await?;
    assert!(text(&local["url"]).starts_with("/api/resources/file/?"));
    app.traffic.set_stage(Stage::FailureOnly);
    redeem(&client, public, 403).await?;
    redeem(&client, text(&low["url"]), 403).await?;
    let grant = redeem(&client, text(&zip["url"]), 200).await?;
    assert_eq!(grant["mainland_relay_only"], true);
    assert_eq!(grant["relay_region"], "Mainland");
    app.traffic.set_stage(Stage::DownloadOnly);
    redeem(&client, text(&zip["url"]), 403).await?;
    redeem(&client, text(&single["url"]), 200).await?;
    app.traffic.set_stage(Stage::DirectOnly);
    redeem(&client, text(&single["url"]), 403).await?;
    // Even if the budget later recovers, old-format takeover tickets do
    // not establish the required trigger, region or file purpose.
    app.traffic.set_stage(Stage::Normal);
    sqlx::query(
        "UPDATE resource_capability SET payload=payload-'permit' WHERE payload->>'resume'='true'",
    )
    .execute(&app.db)
    .await?;
    redeem(&client, text(&single["url"]), 403).await?;
    metrics::drain().await;
    Ok(())
}
