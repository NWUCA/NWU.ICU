//! Domain tests use a real PostgreSQL database and disk storage. Authentication
//! middleware is tested separately: use an already-elevated synthetic session.
use super::*;
use anyhow::Context;
use axum::{body::to_bytes, http::Request};
use tower::ServiceExt;

mod avatars;
mod budget;
mod crawlers;
mod directories;
mod edits;
mod publication;
mod reports;

fn router(app: &App, actor: &Actor) -> Router {
    routes()
        .layer(Extension(actor.clone()))
        .with_state(app.clone())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn download_drain_includes_requests_waiting_for_authentication() -> anyhow::Result<()> {
    use axum::extract::ConnectInfo;
    use tokio::time::{sleep, timeout};

    let app = crate::testing::app().await?;
    let service = crate::router(app.clone());
    let local = |path: &str| {
        request(path)
            .extension(ConnectInfo(std::net::SocketAddr::from((
                [127, 0, 0, 1],
                8000,
            ))))
            .header(header::HOST, "localhost")
            .header("x-forwarded-proto", "https")
    };
    let probe = || -> anyhow::Result<_> {
        Ok(service
            .clone()
            .oneshot(local("/readyz/uploads").body(Body::empty())?))
    };
    for (method, path, busy) in [
        (Method::HEAD, "/api/download/invalid/", false),
        (Method::GET, "/api/site-config/", false),
        (Method::GET, "/api/download/invalid", true),
        (Method::GET, "/api/download/invalid/", true),
        (Method::GET, "/api/resources/file/legacy/", true),
        (
            Method::GET,
            "/api/upload/request/file/invalid/download/",
            true,
        ),
        (
            Method::GET,
            "/api/management/uploads/files/invalid/download/",
            true,
        ),
        (Method::GET, "/api/resources/file/", true),
    ] {
        // An authenticated request can be inside the app but still far from
        // opening a file. Wait for the real session query to block on our lock.
        let mut blocker = app.db.begin().await?;
        sqlx::query("LOCK TABLE nwu_sessions IN ACCESS EXCLUSIVE MODE")
            .execute(&mut *blocker)
            .await?;
        let req = local(path)
            .method(method)
            .header(header::COOKIE, format!("sessionid={}", "a".repeat(43)))
            .body(Body::empty())?;
        let mut response = Box::pin(service.clone().oneshot(req));
        let waiting = async {
            while !sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT FROM pg_locks WHERE relation='nwu_sessions'::regclass
                 AND mode='AccessShareLock' AND NOT granted AND pg_backend_pid()=ANY(pg_blocking_pids(pid)))",
            )
            .fetch_one(&mut *blocker)
            .await?
            {
                sleep(Duration::from_millis(10)).await;
            }
            Ok::<_, anyhow::Error>(())
        };
        tokio::select! {
            early = &mut response => panic!("session did not block: {early:?}"),
            result = timeout(Duration::from_secs(3), waiting) => result??,
        }
        for _ in 0..2 {
            let expected = if busy { 503 } else { 204 };
            assert_eq!(probe()?.await?.status(), expected, "{path}");
        }
        if path == "/api/resources/file/" {
            // A client disconnects before the session query can complete.
            drop(response);
            assert_eq!(probe()?.await?.status(), 204);
            blocker.rollback().await?;
        } else {
            blocker.rollback().await?;
            let response = response.await?;
            if busy {
                assert!(response.status().is_client_error(), "{path}");
            }
            assert_eq!(probe()?.await?.status(), 204, "{path}");
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn direct_r2_handoff_to_local_range() -> anyhow::Result<()> {
    // Run with a private environment. Changing process-wide storage settings
    // in a running test binary would affect concurrent tests.
    if !remote() {
        crate::testing::app().await?.db.close().await;
        for (direct, opt_out, mainland, accelerator) in [
            ("true", false, false, "local"),
            ("false", false, false, "local"),
            ("true", true, false, "local"),
            ("true", false, true, "local"),
            ("true", false, true, "hk"),
        ] {
            let mut command = std::process::Command::new(std::env::current_exe()?);
            // Exercise the default independently of the developer's environment.
            command.env_remove("R2_CRAWLER_DIRECT_ONLY");
            command.env_remove("R2_MAINLAND_RELAY_ONLY");
            command.env_remove("DOWNLOAD_CN_NETWORKS");
            if !mainland {
                command.env("R2_MAINLAND_RELAY_ONLY", "false");
            }
            command.env_remove("R2_ACCOUNT_ID");
            if opt_out {
                command.env("R2_CRAWLER_DIRECT_ONLY", "false");
            }
            let status = command
                .args([
                    "--include-ignored",
                    "--exact",
                    "files::integration::direct_r2_handoff_to_local_range",
                ])
                .env("FILE_STORAGE_MODE", "r2")
                .env("R2_BROWSER_DIRECT_ENABLED", direct)
                .env("DOWNLOAD_STATS_ENABLED", "true")
                .env("DOWNLOAD_STATS_RETENTION_DAYS", "10")
                .env("DOWNLOAD_ACCELERATOR", accelerator)
                .env("DOWNLOAD_HK_HOST", "node.invalid")
                .env("DOWNLOAD_HK_TOKEN", random())
                .status()?;
            anyhow::ensure!(status.success(), "isolated handoff test failed");
        }
        return Ok(());
    }
    crate::testing::require_integration()?;
    let mut app = App::connect().await?;
    app.client = reqwest::Client::builder().no_proxy().build()?;
    app.db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(app.db.connect_options().as_ref().clone())
        .await?;
    sqlx::raw_sql(
        "SET search_path=pg_temp;
         CREATE TEMP TABLE user_user (LIKE public.user_user);
         CREATE TEMP TABLE common_storageentry (LIKE public.common_storageentry INCLUDING ALL);
         CREATE TEMP TABLE common_resourceaccessrule (LIKE public.common_resourceaccessrule INCLUDING ALL);
         CREATE TEMP TABLE resource_index_revision (LIKE public.resource_index_revision INCLUDING ALL);
         INSERT INTO resource_index_revision DEFAULT VALUES;
         CREATE TEMP TABLE common_resourcedownloadevent (LIKE public.common_resourcedownloadevent INCLUDING ALL);
         CREATE TEMP TABLE common_r2downloadwindow (LIKE public.common_r2downloadwindow INCLUDING ALL);
         CREATE TEMP TABLE common_r2dailyusage (LIKE public.common_r2dailyusage INCLUDING ALL);
         CREATE TEMP TABLE resource_capability (LIKE public.resource_capability INCLUDING ALL);
         CREATE TEMP TABLE common_storagestate AS SELECT 1 AS id, 'r2'::text AS authority;",
    )
    .execute(&app.db)
    .await?;
    sqlx::raw_sql(include_str!("../../migrations/download_metrics.ddl"))
        .execute(&app.db)
        .await?;
    let path = "/续传.pdf";
    let key = store::key(path);
    let hash = digest("abcdefgh");
    sqlx::query(
        "INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
         VALUES($1,$2,'',false,8,1,$3,'')",
    )
    .bind(digest(&key))
    .bind(key)
    .bind(&hash)
    .execute(&app.db)
    .await?;
    let guest = || {
        router(
            &app,
            &Actor {
                browser: random(),
                ip: "127.0.0.1".into(),
                ..Default::default()
            },
        )
    };
    let client = guest();
    r2::mock(async {
        let tmp = tempfile::NamedTempFile::new()?;
        std::fs::write(tmp.path(), b"abcdefgh")?;
        r2::put(&app, &format!("blobs/v1/{hash}"), 8, tmp.path()).await?;
        if std::env::var_os("R2_MAINLAND_RELAY_ONLY").is_none() {
            assert!(crate::network::mainland_only());
            if env("DOWNLOAD_ACCELERATOR", "") == "hk" {
                return budget::node(&app, path).await;
            }
            crawlers::regional(&app, path).await?;
            return budget::local(&app, path).await;
        }
        if !flag("R2_CRAWLER_DIRECT_ONLY", true) {
            budget::global(&app, path).await?;
            return crawlers::opt_out(&client, path).await;
        }
        let endpoint = "/api/resources/file/transfer/";
        let current = store::stat(&app.db, path).await?;
        if !flag("R2_BROWSER_DIRECT_ENABLED", true) {
            let preview = post(&client, endpoint, json!({"path":path,"inline":true}), 200).await?;
            assert_eq!(preview["route"], "relay");
            assert!(preview["resume"].is_null() && preview["stats_token"].is_null());
            let url = text(&preview["url"]);
            assert!(url.starts_with("/api/resources/file/?") && url.contains("&inline=1"));
            assert!(url.contains(&format!("&v={hash}")));
            let res = client.clone().oneshot(request(url).body(Body::empty())?).await?;
            assert_eq!(res.status(), 200);
            assert_eq!(res.headers()["content-type"], "application/pdf");
            assert_eq!(to_bytes(res.into_body(), 8).await?, "abcdefgh");
            metrics::drain().await;
            let stats = metrics::stats(&app,&[]).await?;
            assert_eq!(stats["preview_bytes"], 8);
            assert_eq!(stats["grants"], 0);
            app.traffic.set_enabled(true);
            app.traffic.set_stage(crate::traffic::Stage::FailureOnly);
            post(&client,endpoint,json!({"path":path,"inline":true}),403).await?;
            call(&client,request(url).body(Body::empty())?,403).await?;
            app.traffic.set_stage(crate::traffic::Stage::Normal);
            app.traffic.set_enabled(false);
            return crawlers::check(&app, &client).await;
        }
        let mut old = current.clone();
        old.hash = digest("ABCDEFGH");
        // Same path, size and timestamp, different R2 object.
        for url in [endpoint, "/api/resources/file/authorize/"] {
            post(&client, url, json!({"path":path,"revision":old.file()["revision"]}), 412).await?;
        }
        let native = post(&client, "/api/resources/file/authorize/",
            json!({"path":path,"revision":current.file()["revision"]}), 200).await?;
        let native_url = native["url"].as_str().context("native URL")?;
        assert!(native_url.contains(&format!("&v={hash}")));
        let grant = post(&client, endpoint, json!({"path":path,"revision":current.file()["revision"]}), 200).await?;
        assert!(text(&grant["url"]).contains("X-Amz-Signature="));
        assert_eq!(grant["route"], "r2");
        assert_eq!(grant["range_bytes"],0);
        let token = grant["stats_token"].as_str().context("missing stats token")?;
        assert!(!text(&grant["url"]).contains(token));
        let proof = grant["resume"].as_str().context("missing proof")?;
        // Starting another signed Range after the first URL expires must
        // not mint a new resume capability, download event or stats row.
        let renewal=json!({"path":path,"resume":proof,"refresh":true});
        post(&client, endpoint, json!({"path":path,"refresh":true}),400).await?;
        post(&guest(), endpoint, renewal.clone(),403).await?;
        let renewed=post(&client, endpoint, renewal.clone(),200).await?;
        assert!(text(&renewed["url"]).contains("X-Amz-Signature="));
        assert_eq!(renewed["version"],hash);
        assert_eq!(renewed["route"],"r2");
        assert_eq!(renewed["expires_in"],300);
        assert!(renewed["stats_token"].is_null() && renewed["resume"].is_null());
        let resume = json!({
            "path":path, "resume":proof, "stats_token":token,
            "reason":"interrupted", "trigger_at":3, "trigger_ms":120
        });
        post(&guest(), endpoint, resume.clone(), 403).await?;
        let next = post(&client, endpoint, resume.clone(), 200).await?;
        let url = next["url"].as_str().context("missing handoff URL")?;
        assert!(url.starts_with("/api/resources/file/?"));
        assert!(url.contains("&handoff=") && url.contains("&meter="));
        assert!(!url.contains(proof) && !url.contains(token));
        assert_eq!(next["route"], "relay");
        assert_eq!(next["expires_in"], 90);
        assert_eq!(next["version"], hash);
        assert!(next["resume"].is_null());
        let read = || request(url).body(Body::empty());
        call(&guest(), read()?, 403).await?;
        call(
            &client,
            request(&url.replace("&handoff=", "&handoff=x")).body(Body::empty())?,
            403,
        )
        .await?;
        // A retry may follow a grant whose response never reached the
        // browser. Use its fresh ticket but preserve the first trigger.
        let mut retry = resume.clone();
        retry["reason"] = json!("stall");
        retry["trigger_at"] = json!(4);
        retry["trigger_ms"] = json!(3000);
        let reissued = post(&client, endpoint, retry, 200).await?;
        assert_eq!(reissued["metric_reason"], "interrupted");
        let retry_url = text(&reissued["url"]);
        assert!(retry_url.contains("&meter="));
        let range = request(retry_url)
            .header("Range", "bytes=3-")
            .body(Body::empty())?;
        let part = client.clone().oneshot(range).await?;
        assert_eq!(part.status(), 206);
        assert_eq!(part.headers()["content-range"], "bytes 3-7/8");
        assert_eq!(part.headers()["etag"], format!("\"{hash}\""));
        assert_eq!(to_bytes(part.into_body(), 8).await?, "defgh");
        metrics::drain().await;
        let partial: (i64, Option<i64>) =
            sqlx::query_as("SELECT server_bytes,relay_bytes FROM pg_temp.nwu_download_metrics")
                .fetch_one(&app.db)
                .await?;
        assert_eq!(partial, (5, None));

        let report_api = "/api/resources/file/report/";
        let report = json!({
            "stats_token":token, "status":"complete", "reason":"interrupted",
            "diagnostics":["part_failed","relay_interrupted"],
            "direct_bytes":3, "relay_bytes":5, "direct_ms":120, "relay_ms":10,
            "range_start":3, "resume_at":3
        });
        let oversized=request(report_api).method(Method::POST).header("content-type","application/json")
            .body(Body::from(format!("{report}{}", " ".repeat(2048))))?;
        assert_eq!(client.clone().oneshot(oversized).await?.status(),413);
        post(&guest(), report_api, report.clone(), 403).await?;
        for (field, value, status) in [
            ("stats_token", json!(format!("{token}x")), 403),
            ("server_bytes", json!(0), 400),
            ("client_ip", json!("192.0.2.1"), 400),
            ("diagnostics", json!(["unknown"]), 400),
            ("diagnostics", json!(["local_write_failed"]), 400),
            ("resume_at", json!(4), 400),
            ("resume_at", json!(2), 400),
        ] {
            let mut forged = report.clone();
            forged[field] = value;
            post(&client, report_api, forged, status).await?;
        }
        // A later snapshot includes all earlier bytes, and retries or
        // reordered requests must never rewind an observation.
        let mut progress = report.clone();
        progress["status"] = json!("progress");
        progress["diagnostics"] = json!([]);
        progress["relay_bytes"] = json!(2);
        progress["relay_ms"] = json!(5);
        post(&guest(), report_api, progress.clone(), 403).await?;
        for accepted in [true, false] {
            let result = post(&client, report_api, progress.clone(), 200).await?;
            assert_eq!(result["accepted"], accepted);
        }
        let mut newer = progress.clone();
        newer["relay_ms"] = json!(8);
        assert_eq!(post(&client, report_api, newer.clone(), 200).await?["accepted"], true);
        newer["relay_bytes"] = json!(4);
        assert_eq!(post(&client, report_api, newer, 200).await?["accepted"], true);
        assert_eq!(post(&client, report_api, progress.clone(), 200).await?["accepted"], false);
        let snapshot = metrics::stats(&app, &[]).await?;
        assert_eq!(snapshot["grants"], 1);
        assert_eq!(snapshot["partial"], 1);
        assert_eq!(snapshot["reports"], 0);
        assert_eq!(snapshot["recent"][0]["status"], "progress");
        assert_eq!(snapshot["client_relay_bytes"], 4);
        assert_eq!(snapshot["recent"][0]["relay_ms"], 8);
        for accepted in [true, false] {
            let result = post(&client, report_api, report.clone(), 200).await?;
            assert_eq!(result["accepted"], accepted);
        }
        assert_eq!(post(&client, report_api, progress, 200).await?["accepted"], false);

        // Change user-agent so the five-minute deduplication cannot mask a double count.
        let full = request(url)
            .header("user-agent", "retry")
            .body(Body::empty())?;
        let res = client.clone().oneshot(full).await?;
        assert_eq!(res.status(), 200);
        assert_eq!(to_bytes(res.into_body(), 8).await?, "abcdefgh");
        // Retrying after a terminal report adds real traffic, not adopted bytes.
        metrics::drain().await;
        let rows: Vec<Value> = sqlx::query_scalar(
            "SELECT to_jsonb(m) FROM (
                SELECT host(client_ip) AS client_ip, initial, status, reason, trigger_at, trigger_ms,
                       range_start, resume_at, direct_bytes, relay_bytes, direct_ms, relay_ms,
                       server_start, server_bytes, server_requests, server_incomplete, server_ms>0 AS timed
                FROM pg_temp.nwu_download_metrics
             ) m",
        )
        .fetch_all(&app.db)
        .await?;
        assert_eq!(
            rows,
            [json!({
                "client_ip":"127.0.0.1", "initial":"r2", "status":"complete", "reason":"interrupted",
                "trigger_at":3, "trigger_ms":120, "range_start":3, "resume_at":3,
                "direct_bytes":3, "relay_bytes":5, "direct_ms":120, "relay_ms":10,
                "server_start":3, "server_bytes":13, "server_requests":2, "server_incomplete":0,
                "timed":true
            })]
        );
        let totals: (i64, i64) = sqlx::query_as(
            "SELECT (SELECT count(*) FROM common_resourcedownloadevent),
                    (SELECT sum(requests) FROM common_r2downloadwindow)",
        )
        .fetch_one(&app.db)
        .await?;
        assert_eq!(totals, (1, 4));
        let summary = metrics::stats(&app, &["--network".into(), "127.0.0.0/8".into()]).await?;
        assert_eq!(summary["switched"], 1);
        assert_eq!(summary["server_bytes"], 13);
        assert_eq!(summary["client_relay_bytes"], 5);
        assert_eq!(summary["recent"][0]["direct_bytes_per_sec"], 25);
        assert_eq!(summary["recent"][0]["relay_bytes_per_sec"], 500);
        assert!(summary["recent"][0]["client_ip"].is_null());
        let private = metrics::stats(&app,&["--with-ip".into(),"--path".into(),path.into()]).await?;
        assert_eq!(private["recent"][0]["client_ip"], "127.0.0.1");
        // Cancelling without polling the body must not charge Content-Length.
        drop(client.clone().oneshot(read()?).await?);
        metrics::drain().await;
        let incomplete=metrics::stats(&app,&["--limit".into(),"0".into()]).await?;
        assert_eq!(incomplete["server_incomplete"],1);
        assert_eq!(incomplete["server_requests"],3);
        assert_eq!(incomplete["server_bytes"],13);
        // A complete R2 suffix is retained when the proxy only fills a gap.
        let second = post(&client, endpoint, json!({"path":path}), 200).await?;
        // Reporting while the handoff is pending can't authorize relay
        // bytes or reserve a different reason from the actual handoff.
        let mut pending = json!({
            "stats_token":second["stats_token"], "status":"progress", "reason":"slow",
            "direct_bytes":2, "relay_bytes":0, "direct_ms":90, "relay_ms":0
        });
        assert_eq!(post(&client,report_api,pending.clone(),200).await?["accepted"],true);
        pending["relay_bytes"]=json!(1);
        pending["relay_ms"]=json!(1);
        pending["range_start"]=json!(2);
        pending["resume_at"]=json!(2);
        assert_eq!(post(&client,report_api,pending,200).await?["accepted"],false);
        let mut gap = resume.clone();
        gap["stats_token"] = second["stats_token"].clone();
        gap["resume"] = second["resume"].clone();
        let grant = post(&client, endpoint, gap, 200).await?;
        assert_eq!(grant["metric_reason"],"interrupted");
        let req=request(text(&grant["url"])).header("Range","bytes=3-4").body(Body::empty())?;
        let proxy=client.clone().oneshot(req).await?;
        assert_eq!(proxy.status(),206);
        assert_eq!(to_bytes(proxy.into_body(),8).await?, "de");
        metrics::drain().await;
        let mut combined=report.clone();
        combined["stats_token"]=second["stats_token"].clone();
        combined["direct_bytes"]=json!(6);
        combined["relay_bytes"]=json!(2);
        assert_eq!(post(&client,report_api,combined,200).await?["accepted"],true);
        let stats=metrics::stats(&app,&[]).await?;
        assert_eq!(stats["reused_tail_bytes"],3);
        assert_eq!(stats["server_bytes"],15);
        assert_eq!(stats["client_relay_bytes"],7);
        // Clear the deduplication slot so a spurious preview download event is visible.
        sqlx::query("DELETE FROM pg_temp.common_resourcedownloadevent").execute(&app.db).await?;
        let preview = post(&client, endpoint, json!({"path":path,"inline":true}), 200).await?;
        assert_eq!(preview["route"], "r2");
        assert!(text(&preview["url"]).contains("X-Amz-Signature="));
        let preview_proof = preview["resume"].as_str().context("preview resume")?;
        let preview_refresh = json!({"path":path,"inline":true,"resume":preview_proof,"refresh":true});
        post(&client,endpoint,json!({"path":path,"resume":preview_proof}),403).await?;
        post(&client,endpoint,json!({"path":path,"resume":proof,"inline":true}),403).await?;
        post(&guest(),endpoint,preview_refresh.clone(),403).await?;
        let fresh = post(&client,endpoint,preview_refresh.clone(),200).await?;
        assert_eq!(fresh["route"], "r2");
        assert!(fresh["stats_token"].is_null());
        // A valid download proof must not be able to attach the preview meter.
        let mut mixed = resume.clone();
        mixed["stats_token"] = preview["stats_token"].clone();
        let separate = post(&client,endpoint,mixed,200).await?;
        assert!(!text(&separate["url"]).contains("&meter="));
        let mut takeover = resume.clone();
        takeover["inline"] = json!(true);
        takeover["resume"] = preview["resume"].clone();
        takeover["stats_token"] = preview["stats_token"].clone();
        let relay = post(&client,endpoint,takeover.clone(),200).await?;
        assert_eq!(relay["route"], "relay");
        let preview_url = relay["url"].as_str().context("preview handoff")?;
        assert!(preview_url.starts_with("/api/resources/file/?"));
        assert!(preview_url.contains("&inline=1") && preview_url.contains("&handoff="));
        assert!(preview_url.contains("&meter="));
        call(&client,request(&preview_url.replace("&inline=1","")).body(Body::empty())?,403).await?;
        call(&client,request(&format!("{url}&inline=1")).body(Body::empty())?,403).await?;
        let req = request(preview_url).header("Range","bytes=3-").body(Body::empty())?;
        let partial = client.clone().oneshot(req).await?;
        assert_eq!(partial.status(), 206);
        assert_eq!(partial.headers()["content-range"], "bytes 3-7/8");
        assert_eq!(partial.headers()["etag"], format!("\"{hash}\""));
        assert_eq!(partial.headers()["content-type"], "application/pdf");
        assert_eq!(to_bytes(partial.into_body(),8).await?, "defgh");
        metrics::drain().await;
        let mut outcome = report.clone();
        outcome["stats_token"] = preview["stats_token"].clone();
        assert_eq!(post(&client,report_api,outcome,200).await?["accepted"],true);
        let after = metrics::stats(&app,&[]).await?;
        for key in ["grants","reports","attempted","switched","relay_completed","reasons",
                    "reused_tail_bytes","direct_bytes","client_relay_bytes"] {
            assert_eq!(after[key],stats[key],"{key}");
        }
        assert_eq!(after["server_bytes"],20);
        assert_eq!(after["preview_bytes"],5);
        assert_eq!(after["preview_direct_bytes"],3);
        assert_eq!(after["preview_client_relay_bytes"],5);
        let direct = post(&client,endpoint,json!({"path":path,"inline":true}),200).await?;
        let outcome = json!({
            "stats_token":direct["stats_token"], "status":"complete",
            "direct_bytes":8, "relay_bytes":0, "direct_ms":100, "relay_ms":0
        });
        assert_eq!(post(&client,report_api,outcome,200).await?["accepted"],true);
        let complete = metrics::stats(&app,&[]).await?;
        assert_eq!(complete["preview_direct_bytes"],11);
        assert_eq!(complete["preview_bytes"],5);
        assert_eq!(complete["r2_completed"],stats["r2_completed"]);
        assert_eq!(sqlx::query_scalar::<_,i64>("SELECT count(*) FROM common_resourcedownloadevent")
            .fetch_one(&app.db).await?,0);
        // A direct renewal at the relay limit must leave the last Range
        // available. Cover both minutes if the clock ticks during this test.
        let minute = Utc::now().timestamp()/60;
        let relay = delivery::mac(&app,"r2-download","127.0.0.1")?;
        let signing = delivery::mac(&app,"r2-sign","127.0.0.1")?;
        for key in [&relay,&signing] {
            sqlx::query("INSERT INTO common_r2downloadwindow(minute,client,requests,small_ranges)
              VALUES ($1,$2,239,0),($1+1,$2,239,0)
              ON CONFLICT(minute,client) DO UPDATE SET requests=239,small_ranges=0")
              .bind(minute).bind(key).execute(&app.db).await?;
        }
        post(&client,endpoint,renewal.clone(),200).await?;
        let suffix = || request(url).header("Range","bytes=7-").body(Body::empty());
        let last=client.clone().oneshot(suffix()?).await?;
        assert_eq!(last.status(),206);
        assert_eq!(to_bytes(last.into_body(),8).await?, "h");
        sqlx::query("UPDATE common_r2downloadwindow SET requests=240")
            .execute(&app.db).await?;
        post(&client,endpoint,renewal.clone(),429).await?;
        post(&client,endpoint,preview_refresh.clone(),429).await?;
        assert_eq!(client.clone().oneshot(suffix()?).await?.status(),429);
        metrics::drain().await;
        sqlx::query("DELETE FROM common_r2downloadwindow").execute(&app.db).await?;
        sqlx::query("UPDATE common_storageentry SET digest=$1")
            .bind(digest("replaced"))
            .execute(&app.db)
            .await?;
        call(&client, read()?, 412).await?;
        call(&client, request(native_url).body(Body::empty())?, 412).await?;
        post(&client, endpoint, resume.clone(), 403).await?;
        post(&client, endpoint, renewal.clone(), 403).await?;
        post(&client, endpoint, preview_refresh, 403).await?;
        call(&client, request(preview_url).body(Body::empty())?, 412).await?;
        sqlx::query("INSERT INTO common_resourceaccessrule(path,mode) VALUES($1,'login')")
            .bind(path)
            .execute(&app.db)
            .await?;
        call(&client, read()?, 401).await?;
        post(&client, endpoint, resume, 401).await?;
        post(&client, endpoint, renewal, 401).await?;
        post(&client, endpoint, takeover, 401).await?;
        post(&client, endpoint, json!({"path":path,"inline":true}), 401).await?;
        call(&client, request(preview_url).body(Body::empty())?, 401).await?;
        reports::check_download_metrics(&app, path).await?;
        crawlers::check(&app, &client).await
    })
    .await?
}

async fn guest_with_proof(app: &App) -> anyhow::Result<Router> {
    let actor = Actor {
        browser: random(),
        proof: random(),
        ..Default::default()
    };
    sqlx::query("INSERT INTO nwu_proofs(digest,actor,scope,expires_at) VALUES($1,$2,'guest_upload',now()+interval '1 minute')")
        .bind(digest(&actor.proof)).bind(actor.id()).execute(&app.db).await?;
    Ok(router(app, &actor))
}
fn request(uri: &str) -> axum::http::request::Builder {
    Request::builder().uri(uri)
}
fn form(target: &str, file: &str, client: Uuid, data: &str) -> String {
    format!(
        "--test-boundary\r\nContent-Disposition: form-data; name=\"target_path\"\r\n\r\n{target}\r\n--test-boundary\r\nContent-Disposition: form-data; name=\"client_request_id\"\r\n\r\n{client}\r\n--test-boundary\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{file}\"\r\nContent-Type: application/octet-stream\r\n\r\n{data}\r\n--test-boundary--\r\n"
    )
}
async fn post(r: &Router, uri: &str, data: Value, code: u16) -> anyhow::Result<Value> {
    let req = request(uri)
        .method(Method::POST)
        .header("content-type", "application/json")
        .body(Body::from(data.to_string()))?;
    call(r, req, code).await
}
async fn get(r: &Router, uri: &str) -> anyhow::Result<Value> {
    call(r, request(uri).body(Body::empty())?, 200).await
}
async fn call(r: &Router, req: Request<Body>, code: u16) -> anyhow::Result<Value> {
    let path = req.uri().path().to_string();
    let res = r.clone().oneshot(req).await?;
    let status = res.status();
    let bytes = to_bytes(res.into_body(), 1 << 20).await?;
    assert_eq!(
        status.as_u16(),
        code,
        "{path}: {}",
        String::from_utf8_lossy(&bytes)
    );
    if bytes.is_empty() {
        return Ok(Value::Null);
    }
    let payload: Value = serde_json::from_slice(&bytes)?;
    Ok(payload["contents"].clone())
}
async fn admin(app: &App) -> anyhow::Result<Actor> {
    let session = digest(random());
    let user: i32 =
        sqlx::query_scalar("SELECT id FROM user_user WHERE is_superuser AND is_active LIMIT 1")
            .fetch_one(&app.db)
            .await?;
    let revision:i64=sqlx::query_scalar("INSERT INTO management_panel_adminpasskeystate(user_id,revision,updated_at) VALUES($1,1,now()) ON CONFLICT(user_id) DO UPDATE SET updated_at=now() RETURNING revision::bigint").bind(user).fetch_one(&app.db).await?;
    let credential:i32=sqlx::query_scalar("INSERT INTO management_panel_adminpasskeycredential(name,credential_id,public_key,sign_count,transports,created_at,user_id) VALUES('file-test',$1,$1,0,'[]',now(),$2) RETURNING id")
        .bind(random().as_bytes()).bind(user).fetch_one(&app.db).await?;
    sqlx::query("INSERT INTO nwu_sessions(digest,user_id,expires_at,elevated_until,credential_id,revision) VALUES($1,$2,now()+interval '5 minute',now()+interval '5 minute',$3,$4)")
        .bind(&session).bind(i64::from(user)).bind(i64::from(credential)).bind(revision).execute(&app.db).await?;
    Ok(Actor {
        user,
        staff: true,
        superuser: true,
        session,
        browser: random(),
        ip: "127.0.0.1".into(),
        ..Actor::default()
    })
}
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn idempotent_submission_publication_and_management() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    assert!(!remote());
    let a = admin(&app).await?;
    let admin = router(&app, &a);
    let guest = router(
        &app,
        &Actor {
            browser: random(),
            ..Default::default()
        },
    );
    let folder = format!("/folder-{}", random());
    let file = "微积分-10.avif";
    let path = join(&folder, file);
    let id = Uuid::new_v4();
    let req = |data: &str| {
        request("/api/upload/request/")
            .method(Method::POST)
            .header(
                "content-type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(form(&folder, file, id, data)))
    };
    let (x, y) = tokio::try_join!(
        call(&admin, req("abcdefgh")?, 201),
        call(&admin, req("abcdefgh")?, 201)
    )?;
    let upload = &x["upload_request"];
    assert_eq!(upload["id"], y["upload_request"]["id"]);
    assert_eq!(upload["total_size"], 8);
    let request_id = upload["id"].as_i64().context("upload id")? as i32;
    let fingerprint: String = sqlx::query_scalar(
        "SELECT fingerprint FROM common_resourceuploadsubmission WHERE upload_request_id=$1",
    )
    .bind(request_id)
    .fetch_one(&app.db)
    .await?;
    assert!(fingerprint.starts_with("v2:"));
    // Exhaust the remaining quota using metadata only. Replays must still
    // return the original submission before quota rejection or reporting.
    let remaining = get(&admin, "/api/upload/config/").await?["quota"]["remaining"]
        .as_i64()
        .context("remaining quota")?;
    let filler: i32 = sqlx::query_scalar(
        "INSERT INTO common_resourceuploadrequest(uploaded_by_id,target_path,status,total_size,
         created_at,updated_at,rejection_reason,publish_error,creates_new_folder,revision)
         VALUES($1,'/quota','pending',$2,now(),now(),'','',false,1) RETURNING id",
    )
    .bind(a.user)
    .bind(remaining)
    .fetch_one(&app.db)
    .await?;
    let replay = call(&admin, req("abcdefgh")?, 201).await?;
    assert_eq!(replay["upload_request"]["id"], upload["id"]);
    call(&admin, req("abcdefghx")?, 409).await?;
    let edit = format!("/api/upload/request/{request_id}/");
    let body = form(&folder, "new.pdf", Uuid::new_v4(), "x");
    let revision = "--test-boundary\r\nContent-Disposition: form-data; name=\"expected_revision\"\r\n\r\n1\r\n";
    for (uri, method, payload) in [
        ("/api/upload/request/", Method::POST, body.clone()),
        (&edit, Method::PUT, format!("{revision}{body}")),
        (
            "/api/upload/",
            Method::POST,
            body.replace("name=\"files\"", "name=\"file\""),
        ),
    ] {
        let req = request(uri)
            .method(method)
            .header(
                "content-type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(payload))?;
        let res = admin.clone().oneshot(req).await?;
        assert_eq!(res.status(), 413);
        let data: Value = serde_json::from_slice(&to_bytes(res.into_body(), 4096).await?)?;
        assert_eq!(data["errors"][0]["err_code"], "upload_quota_exceeded");
    }
    sqlx::query("DELETE FROM common_resourceuploadrequest WHERE id=$1")
        .bind(filler)
        .execute(&app.db)
        .await?;
    let review = format!("/api/management/uploads/{}/", upload["id"]);
    get(
        &admin,
        "/api/management/uploads/?status=pending&page=1&pageSize=10",
    )
    .await?;
    let file_url = format!(
        "/api/management/uploads/files/{}/download/",
        upload["files"][0]["id"]
    );
    call(&guest, request(&file_url).body(Body::empty())?, 404).await?;
    let staged = admin
        .clone()
        .oneshot(request(&file_url).body(Body::empty())?)
        .await?;
    assert_eq!(to_bytes(staged.into_body(), 100).await?, "abcdefgh");
    post(
        &admin,
        &review,
        json!({"action":"approve","target_path":folder,"expected_revision":2}),
        409,
    )
    .await?;
    let approve = json!({"action":"approve","target_path":folder,"expected_revision":1});
    let approved = post(&admin, &review, approve.clone(), 200).await?;
    assert_eq!(approved["upload_request"]["status"], "publishing");
    post(&admin, &review, approve, 409).await?;
    let private: String =
        sqlx::query_scalar("SELECT file FROM common_resourceuploadfile WHERE upload_request_id=$1")
            .bind(request_id)
            .fetch_one(&app.db)
            .await?;
    let private = media_root().join(private);
    // Replacing a staged file with equally long data between approval and the
    // worker must leave no published bytes or success receipt. A repaired
    // source should then publish via the same durable job.
    std::fs::write(&private, b"ABCDEFGH")?;
    assert!(worker_step(&app).await?);
    assert!(!storage_root().join(&path[1..]).exists());
    let failed: (String, String) = sqlx::query_as("SELECT j.status,f.published_path FROM common_resourcepublishjob j JOIN common_resourceuploadfile f USING(upload_request_id) WHERE j.upload_request_id=$1")
        .bind(request_id).fetch_one(&app.db).await?;
    assert_eq!(failed, ("retry".into(), String::new()));
    std::fs::write(&private, b"abcdefgh")?;
    // Old in-flight jobs may have lost their lock timestamp during recovery.
    sqlx::query("UPDATE common_resourcepublishjob SET status='processing',locked_at=NULL,available_at=now() WHERE upload_request_id=$1")
        .bind(request_id).execute(&app.db).await?;
    assert!(worker_step(&app).await?);
    let row = get(&admin, &review).await?;
    assert_eq!(row["upload_request"]["status"], "approved");
    assert!(!row["upload_request"]["files_deleted_at"].is_null());
    assert_eq!(row["upload_request"]["files"][0]["published_path"], path);
    // AVIF is a download-only type. A caller cannot opt it out of the
    // download counters by labelling its grant as a preview.
    post(
        &guest,
        "/api/resources/file/transfer/",
        json!({"path":path,"inline":true}),
        400,
    )
    .await?;
    let grant = post(
        &guest,
        "/api/resources/file/transfer/",
        json!({"path":path}),
        200,
    )
    .await?;
    let url = grant["url"].as_str().context("no url")?;
    let partial = guest
        .clone()
        .oneshot(
            request(url)
                .header("Range", "bytes=2-4")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(partial.status(), 206);
    assert_eq!(partial.headers()["content-range"], "bytes 2-4/8");
    assert_eq!(to_bytes(partial.into_body(), 32).await?, "cde");
    let bad = guest
        .clone()
        .oneshot(
            request(url)
                .header("Range", "bytes=10-")
                .body(Body::empty())?,
        )
        .await?;
    assert_eq!(bad.status(), 416);
    let full = guest
        .clone()
        .oneshot(request(url).body(Body::empty())?)
        .await?;
    assert_eq!(full.status(), 200);
    assert_eq!(to_bytes(full.into_body(), 32).await?, "abcdefgh");
    let search = format!(
        "/api/resources/search/?q=weijifen&path={}",
        encoded(&folder)
    );
    let results = get(&guest, &search).await?;
    assert_eq!(results["entries"][0]["path"], path);
    let base = "/api/management/resources/";
    for suffix in ["statistics/?days=7", "audit/", "access/", "index/"] {
        get(&admin, &format!("{base}{suffix}")).await?;
    }
    let readme = format!("{base}readme/");
    let data = json!({"path":folder,"version":"","content":"<script>alert(1)</script>"});
    post(&admin, &readme, data.clone(), 200).await?;
    post(&admin, &readme, data, 409).await?;
    let access = format!("{base}access/");
    let legacy = join(&folder, "legacy/README.md");
    std::fs::create_dir_all(storage_root().join(&legacy[1..]))?;
    let old_file = join(&legacy, "notes.pdf");
    std::fs::write(storage_root().join(&old_file[1..]), b"notes")?;
    let legacy_listing = get(&admin, &format!("{base}?path={}", encoded(&legacy))).await?;
    assert_eq!(legacy_listing["entries"][0]["path"], old_file);
    call(
        &guest,
        request(&format!("/api/resources/browse/?path={}", encoded(&legacy))).body(Body::empty())?,
        404,
    )
    .await?;
    post(
        &admin,
        &format!("{base}operations/"),
        json!({"action":"mkdir","path":legacy,"name":"new"}),
        404,
    )
    .await?;
    post(&admin,&format!("{base}action/"),json!({"action":"move","path":old_file,"version":legacy_listing["entries"][0]["version"],"destination":folder}),200).await?;
    assert_eq!(
        std::fs::read(storage_root().join(&folder[1..]).join("notes.pdf"))?,
        b"notes"
    );
    post(&admin, &access, json!({"path":legacy,"mode":"login"}), 200).await?;
    let acl = get(&admin, &format!("{access}?path={}", encoded(&legacy))).await?;
    assert_eq!(acl["effective"], "login");
    get(
        &guest,
        &format!("/api/resources/browse/?path={}", encoded(&folder)),
    )
    .await?;
    post(&admin, &access, json!({"path":legacy,"mode":"public"}), 200).await?;
    let note = join(&folder, "readme.md");
    post(&admin, &access, json!({"path":note,"mode":"login"}), 400).await?;
    let download = format!("/api/resources/file/?path={}", encoded(&note));
    call(&guest, request(&download).body(Body::empty())?, 404).await?;
    let seo = guest
        .clone()
        .oneshot(request(&disk_url(&folder)).body(Body::empty())?)
        .await?;
    assert_eq!(seo.status(), 200);
    let html = String::from_utf8(to_bytes(seo.into_body(), 1 << 20).await?.to_vec())?;
    assert!(html.contains("resource-bootstrap") && !html.contains("<script>alert(1)</script>"));
    post(&admin, &access, json!({"path":folder,"mode":"admin"}), 200).await?;
    assert_eq!(
        guest
            .clone()
            .oneshot(request(url).body(Body::empty())?)
            .await?
            .status(),
        404
    );
    let q = get(&guest, "/api/resources/search/?q=weijifen").await?;
    assert!(
        q["entries"]
            .as_array()
            .is_some_and(|rows| rows.iter().all(|r| r["path"] != path))
    );
    let files = get(&admin, &format!("{base}?path={}", encoded(&folder))).await?;
    let item = files["entries"]
        .as_array()
        .context("no listing")?
        .iter()
        .find(|e| e["path"] == path)
        .context("no file")?;
    let action = format!("{base}action/");
    let notes = join(&folder, "notes.pdf");
    let original = files["entries"]
        .as_array()
        .context("listing")?
        .iter()
        .find(|e| e["path"] == notes)
        .context("notes")?;
    let mut rename = json!({"action":"rename","path":notes,"version":"stale","name":"Notes.PDF"});
    post(&admin, &action, rename.clone(), 409).await?;
    rename["version"] = original["version"].clone();
    for (next, status) in [
        ("notes.pdf", 409),
        ("README.MD", 409),
        ("../notes.pdf", 400),
        ("Notes.PDF", 200),
    ] {
        rename["name"] = json!(next);
        post(&admin, &action, rename.clone(), status).await?;
    }
    let renamed = get(&admin, &format!("{base}?path={}", encoded(&folder))).await?;
    let entries = renamed["entries"].as_array().context("renamed listing")?;
    assert!(!entries.iter().any(|e| e["path"] == notes));
    assert!(
        entries
            .iter()
            .any(|e| e["path"] == join(&folder, "Notes.PDF"))
    );
    assert_eq!(
        std::fs::read(storage_root().join(&folder[1..]).join("Notes.PDF"))?,
        b"notes"
    );
    post(
        &admin,
        &action,
        json!({"action":"delete","version":item["version"],"path":path}),
        200,
    )
    .await?;
    assert!(!storage_root().join(&path[1..]).exists());
    let trash = get(&admin, &format!("{base}trash/")).await?;
    let record = trash["entries"]
        .as_array()
        .context("no trash")?
        .iter()
        .find(|e| e["path"] == path)
        .context("no record")?;
    post(
        &admin,
        &action,
        json!({"action":"restore","trash_id":record["id"]}),
        200,
    )
    .await?;
    assert_eq!(std::fs::read(storage_root().join(&path[1..]))?, b"abcdefgh");
    let legacy_name = join(&folder, "CON.txt");
    std::fs::write(storage_root().join(&legacy_name[1..]), b"legacy")?;
    let version = stat(&app.db, &legacy_name).await?.version();
    post(
        &admin,
        &action,
        json!({"action":"delete","version":version,"path":legacy_name}),
        200,
    )
    .await?;
    let trash = get(&admin, &format!("{base}trash/")).await?;
    let deleted = trash["entries"]
        .as_array()
        .context("trash")?
        .iter()
        .find(|r| r["path"] == legacy_name)
        .context("legacy file")?;
    let mut restore = json!({"action":"restore","trash_id":deleted["id"]});
    post(&admin, &action, restore.clone(), 400).await?;
    restore["name"] = json!("notes.pdf");
    post(&admin, &action, restore.clone(), 409).await?;
    restore["name"] = json!("recovered.txt");
    post(&admin, &action, restore, 200).await?;
    assert_eq!(
        std::fs::read(storage_root().join(&folder[1..]).join("recovered.txt"))?,
        b"legacy"
    );
    Ok(())
}
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn invalid_upload_ids_and_malformed_guest_forms_use_json() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let reviewer = router(&app, &admin(&app).await?);
    for path in [
        "/api/management/uploads/2147483648/",
        "/api/management/uploads/files/2147483648/download/",
        "/api/upload/request/file/2147483648/download/",
    ] {
        call(&reviewer, request(path).body(Body::empty())?, 404).await?;
    }
    post(
        &reviewer,
        "/api/management/uploads/2147483648/",
        json!({"action":"reject","reason":"重复","expected_revision":1}),
        404,
    )
    .await?;
    let guest = guest_with_proof(&app).await?;
    let before = get(&guest, "/api/upload/config/").await?["quota"]["used"].clone();
    let mut batch = form("/guest", "first.txt", Uuid::new_v4(), "a");
    batch.truncate(batch.len() - "--test-boundary--\r\n".len());
    for i in 0..20 {
        batch.push_str(&format!("--test-boundary\r\nContent-Disposition: form-data; name=\"files\"; filename=\"{i}.txt\"\r\n\r\na\r\n"));
    }
    batch.push_str("--test-boundary--\r\n");
    let submit = "/api/upload/request/";
    // The invalid content type must not spend the proof. A 21-file batch
    // then exercises the reservation and releases it on multipart rejection.
    for (method, path, content_type, body, status, code) in [
        (
            Method::PUT,
            "/api/upload/request/1/",
            "application/json",
            "{}".to_owned(),
            401,
            "not_login",
        ),
        (
            Method::POST,
            submit,
            "application/json",
            "{\"file\":\"not multipart\"}".to_owned(),
            400,
            "guest_invalid_files",
        ),
        (
            Method::POST,
            submit,
            "multipart/form-data; boundary=test-boundary",
            batch,
            400,
            "guest_invalid_files",
        ),
    ] {
        let req = request(path)
            .method(method)
            .header("content-type", content_type)
            .header("content-length", body.len())
            .header("x-upload-bytes", "21")
            .body(Body::from(body))?;
        let response = guest.clone().oneshot(req).await?;
        assert_eq!(response.status().as_u16(), status);
        let error: Value = serde_json::from_slice(&to_bytes(response.into_body(), 1 << 16).await?)?;
        assert_eq!(error["errors"][0]["err_code"], code);
    }
    assert_eq!(
        get(&guest, "/api/upload/config/").await?["quota"]["used"],
        before
    );
    assert_eq!(get(&guest, submit).await?["upload_requests"], json!([]));
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn guest_isolation_and_staging_quota() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let guest = guest_with_proof(&app).await?;
    let admin = router(&app, &admin(&app).await?);
    let other = router(
        &app,
        &Actor {
            browser: random(),
            ..Default::default()
        },
    );
    let before = get(&guest, "/api/upload/config/").await?["quota"]["used"]
        .as_i64()
        .context("quota")?;
    let body = form("/guest", "example.pdf", Uuid::new_v4(), "hello");
    let req = || {
        request("/api/upload/request/")
            .method(Method::POST)
            .header("x-upload-bytes", "5")
            .header("content-length", body.len())
            .header(
                "content-type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(body.clone()))
    };
    let mut duplicate = req()?;
    duplicate
        .headers_mut()
        .append("x-upload-bytes", "5".parse()?);
    call(&guest, duplicate, 413).await?;
    let mut empty = req()?;
    empty.headers_mut().insert("x-upload-bytes", "".parse()?);
    call(&admin, empty, 409).await?;
    let data = call(&guest, req()?, 201).await?;
    let id = &data["upload_request"]["id"];
    assert!(id.is_number());
    assert_eq!(
        get(&guest, "/api/upload/config/").await?["quota"]["used"],
        before + 5
    );
    assert_eq!(
        get(&other, "/api/upload/request/").await?["upload_requests"],
        json!([])
    );
    assert_eq!(
        get(&guest, "/api/upload/request/").await?["upload_requests"][0]["id"],
        *id
    );
    post(
        &admin,
        &format!("/api/management/uploads/{id}/"),
        json!({"action":"reject","reason":"不符合要求","expected_revision":1}),
        200,
    )
    .await?;
    assert_eq!(
        get(&guest, "/api/upload/config/").await?["quota"]["used"],
        before
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn media_deduplication_and_live_reference_cleanup() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let a = admin(&app).await?;
    let r = router(&app, &a);
    let inline = random();
    let submit = || {
        request("/api/upload/").method(Method::POST)
        .header("content-type","multipart/form-data; boundary=test-boundary")
        .body(Body::from(format!("--test-boundary\r\nContent-Disposition: form-data; name=\"file\"; filename=\"教材.avif\"\r\nContent-Type: image/avif\r\n\r\n{inline}\r\n--test-boundary--\r\n")))
    };
    let id1: Uuid = serde_json::from_value(call(&r, submit()?, 201).await?["uuid"].clone())?;
    let id2: Uuid = serde_json::from_value(call(&r, submit()?, 201).await?["uuid"].clone())?;
    assert_ne!(id1, id2);
    let paths: Vec<String> =
        sqlx::query_scalar("SELECT DISTINCT file FROM common_uploadedfile WHERE id=ANY($1)")
            .bind([id1, id2].as_slice())
            .fetch_all(&app.db)
            .await?;
    assert_eq!(paths.len(), 1);
    let link = format!("/api/download/{id1}/");
    let record: i32 = sqlx::query_scalar(
        "INSERT INTO common_about(content,create_time,update_time,type,weight,title)
            VALUES($1,now(),now(),'test',0,'file-test') RETURNING id",
    )
    .bind(format!("[教材]({link}) {link}"))
    .fetch_one(&app.db)
    .await?;
    let preview = clean_media(&app, false).await?;
    assert_eq!(preview["dry_run"], true);
    assert!(preview["unused"].as_i64().is_some_and(|n| n >= 1));
    let delete = || {
        request(&format!("/api/delete/{id1}/"))
            .method(Method::DELETE)
            .body(Body::empty())
    };
    call(&r, delete()?, 409).await?;
    let report = clean_media(&app, true).await?;
    assert!(report["deleted"].as_i64().is_some_and(|n| n >= 1));
    let count: i32 = sqlx::query_scalar("SELECT ref_count FROM common_uploadedfile WHERE id=$1")
        .bind(id1)
        .fetch_one(&app.db)
        .await?;
    assert_eq!(count, 1);
    let response = r
        .clone()
        .oneshot(request(&link).body(Body::empty())?)
        .await?;
    assert_eq!(to_bytes(response.into_body(), 64).await?, inline);
    let legacy = format!("/api/download/{id1}?name=photo");
    for method in [Method::HEAD, Method::GET] {
        let res = r
            .clone()
            .oneshot(
                request(&legacy)
                    .method(method.clone())
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(res.status(), 200);
        let body = to_bytes(res.into_body(), 64).await?;
        if method == Method::GET {
            assert_eq!(body, inline)
        } else {
            assert!(body.is_empty())
        }
    }
    call(
        &r,
        request(&format!("/api/download/{id2}/")).body(Body::empty())?,
        404,
    )
    .await?;
    sqlx::query("DELETE FROM common_about WHERE id=$1")
        .bind(record)
        .execute(&app.db)
        .await?;
    call(&r, delete()?, 204).await?;
    assert!(!media_root().join(&paths[0]).exists());
    Ok(())
}
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn edit_checks_before_staging_and_nested_index_refresh() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let r = router(&app, &admin(&app).await?);
    let target = format!("/{}", random());
    std::fs::create_dir(storage_root().join(&target[1..]))?;
    let submit = |link: &str, method: Method, f: &str, revision: i32, status: Option<&str>| {
        let mut extra = format!(
            "--test-boundary\r\nContent-Disposition: form-data; name=\"expected_revision\"\r\n\r\n{revision}\r\n"
        );
        if let Some(status) = status {
            extra.push_str(&format!("--test-boundary\r\nContent-Disposition: form-data; name=\"expected_status\"\r\n\r\n{status}\r\n"));
        }
        let body = format!("{extra}{}", form(&target, f, Uuid::new_v4(), "abc"));
        request(link)
            .method(method)
            .header(
                "content-type",
                "multipart/form-data; boundary=test-boundary",
            )
            .body(Body::from(body))
    };
    let packet = |link: &str, method: Method, f: &str, revision: i32| {
        submit(link, method, f, revision, None)
    };
    call(
        &r,
        packet("/api/upload/request/", Method::POST, "CON.txt", 1)?,
        400,
    )
    .await?;
    let first = call(
        &r,
        packet("/api/upload/request/", Method::POST, "第一.pdf", 1)?,
        201,
    )
    .await?;
    let link = format!("/api/upload/request/{}/", first["upload_request"]["id"]);
    let count =
        || sqlx::query_scalar::<_, i64>("SELECT count(*) FROM pending_cleanup").fetch_one(&app.db);
    let before = count().await?;
    let unchanged = request(&link).method(Method::PUT)
        .header("content-type", "multipart/form-data; boundary=test-boundary")
        .body(Body::from(format!("--test-boundary\r\nContent-Disposition: form-data; name=\"expected_revision\"\r\n\r\n1\r\n--test-boundary\r\nContent-Disposition: form-data; name=\"target_path\"\r\n\r\n{target}\r\n--test-boundary--\r\n")))?;
    assert_eq!(
        call(&r, unchanged, 200).await?["upload_request"]["revision"],
        1
    );
    call(&r, packet(&link, Method::PUT, "第二.pdf", 2)?, 409).await?;
    assert_eq!(count().await?, before);
    let changed = call(&r, packet(&link, Method::PUT, "第二.pdf", 1)?, 200).await?;
    assert_eq!(changed["upload_request"]["total_size"], 6);
    assert_eq!(changed["upload_request"]["revision"], 2);
    let review = format!("/api/management/uploads/{}/", first["upload_request"]["id"]);
    post(
        &r,
        &review,
        json!({"action":"reject","expected_revision":2,"reason":"请补充"}),
        200,
    )
    .await?;
    let page = get(&r, "/api/management/uploads/?status=pending&page=9999").await?;
    assert_eq!(page["page"], page["max_page"]);
    call(&r, packet(&link, Method::PUT, "第三.pdf", 2)?, 409).await?;
    call(
        &r,
        submit(&link, Method::PUT, "第三.pdf", 2, Some("pending"))?,
        409,
    )
    .await?;
    let fresh = call(
        &r,
        submit(&link, Method::PUT, "第三.pdf", 2, Some("rejected"))?,
        200,
    )
    .await?;
    assert_eq!(fresh["upload_request"]["status"], "pending");
    assert_eq!(fresh["upload_request"]["revision"], 3);
    assert_eq!(fresh["upload_request"]["rejection_reason"], "");
    let logical = join(&target, "重庆银行.pdf");
    let query = format!(
        "/api/resources/search/?path={}&q=chongqingyinhang",
        encoded(&target)
    );
    get(&r, &query).await?;
    let mut tx = app.db.begin().await?;
    std::fs::write(storage_root().join(&logical[1..]), "data")?;
    store::mark(&mut tx, &store::key(&logical)).await?;
    tx.commit().await?;
    let results = get(&r, &query).await?;
    assert_eq!(results["entries"][0]["path"], logical);
    let revision = results["entries"][0]["revision"]
        .as_str()
        .context("file revision")?;
    let grant = post(
        &r,
        "/api/resources/file/transfer/",
        json!({"path":logical,"revision":revision}),
        200,
    )
    .await?;
    let url = grant["url"].as_str().context("no url")?;
    let preview = post(
        &r,
        "/api/resources/file/transfer/",
        json!({"path":logical,"revision":revision,"inline":true}),
        200,
    )
    .await?;
    assert_eq!(preview["route"], "local");
    let inline = preview["url"].as_str().context("no preview URL")?;
    assert!(inline.contains("&inline=1") && inline.contains("&v="));
    let native = post(
        &r,
        "/api/resources/file/authorize/",
        json!({"path":logical,"revision":revision}),
        200,
    )
    .await?;
    let native_url = native["url"].as_str().context("no native URL")?;
    let initial = r
        .clone()
        .oneshot(request(native_url).body(Body::empty())?)
        .await?;
    assert_eq!(initial.status(), 200);
    let drain = || -> anyhow::Result<_> {
        Ok(intake::drained(
            Request::get("/readyz/uploads")
                .extension(axum::extract::ConnectInfo(
                    "127.0.0.1:2451".parse::<std::net::SocketAddr>()?,
                ))
                .body(Body::empty())?,
        ))
    };
    assert_eq!(drain()?.await, StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(to_bytes(initial.into_body(), 32).await?, "data");
    assert_eq!(drain()?.await, StatusCode::NO_CONTENT);
    let path = storage_root().join(&logical[1..]);
    let old_time = std::fs::metadata(&path)?.modified()?;
    let opened = r.clone().oneshot(request(url).body(Body::empty())?).await?;
    assert!(opened.headers().get("x-accel-redirect").is_none());
    let tmp = path.with_extension("new");
    std::fs::write(&tmp, b"next")?;
    std::fs::File::open(&tmp)?.set_modified(old_time)?;
    std::fs::rename(tmp, &path)?;
    #[cfg(unix)]
    post(
        &r,
        "/api/resources/file/transfer/",
        json!({"path":logical,"revision":revision}),
        412,
    )
    .await?;
    assert_eq!(to_bytes(opened.into_body(), 32).await?, "data");
    call(&r, request(native_url).body(Body::empty())?, 412).await?;
    call(&r, request(inline).body(Body::empty())?, 412).await?;
    call(
        &r,
        request(native_url)
            .header("Range", "bytes=2-")
            .body(Body::empty())?,
        412,
    )
    .await?;
    call(
        &r,
        request(url)
            .header("Range", "bytes=2-")
            .body(Body::empty())?,
        412,
    )
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn interrupted_guest_body_times_out_and_releases_quota() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let guest = guest_with_proof(&app).await?;
    let before = get(&guest, "/api/upload/config/").await?["quota"]["used"].clone();
    let body = form("/guest", "stalled.pdf", Uuid::new_v4(), "hello");
    let size = body.len();
    let end = body.find("hello").context("missing file content")? + 2;
    let stream =
        futures_util::stream::once(async move { Ok::<_, io::Error>(body[..end].to_owned()) });
    let stream = futures_util::StreamExt::chain(stream, futures_util::stream::pending());
    let req = request("/api/upload/request/")
        .method(Method::POST)
        .header("x-upload-bytes", "5")
        .header("content-length", size)
        .header(
            "content-type",
            "multipart/form-data; boundary=test-boundary",
        )
        .body(Body::from_stream(stream))?;
    let limit = number("UPLOAD_IDLE_SECONDS", 60).clamp(5, 600) as u64;
    tokio::time::timeout(Duration::from_secs(limit + 5), call(&guest, req, 408)).await??;
    assert_eq!(
        get(&guest, "/api/upload/config/").await?["quota"]["used"],
        before
    );
    Ok(())
}

// Hold one body per receiver after admission. No writer, database connection
// or thread should be tied up waiting for those clients to produce bytes.
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn slow_guests_do_not_spend_an_overflowing_clients_proof() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let capacity = number("UPLOAD_RECEIVERS", 8).clamp(1, 32) as usize;
    let mut tasks = tokio::task::JoinSet::new();
    let (arrival, mut arrivals) = tokio::sync::mpsc::channel(capacity);
    let (release, paused) = tokio::sync::watch::channel(false);
    for i in 0..=capacity {
        let r = guest_with_proof(&app).await?;
        let body = form(
            "/guest",
            &format!("concurrent-{i}.pdf"),
            Uuid::new_v4(),
            "hello",
        );
        let len = body.len();
        let req = || {
            request("/api/upload/request/")
                .method(Method::POST)
                .header("x-upload-bytes", "5")
                .header("content-length", len)
                .header(
                    "content-type",
                    "multipart/form-data; boundary=test-boundary",
                )
        };
        if i < capacity {
            let mut paused = paused.clone();
            let arrival = arrival.clone();
            let stream = futures_util::stream::once(async move {
                let _ = arrival.send(()).await;
                let _ = paused.changed().await;
                Ok::<_, io::Error>(body)
            });
            let req = req().body(Body::from_stream(stream))?;
            tasks.spawn(async move { call(&r, req, 201).await });
        } else {
            tokio::time::timeout(Duration::from_secs(8), async {
                for _ in 0..capacity {
                    arrivals.recv().await.context("body never polled")?;
                }
                anyhow::Ok(())
            })
            .await??;
            let retry = || req().body(Body::from(body.clone()));
            call(&r, retry()?, 429).await?;
            get(&r, "/api/upload/config/").await?;
            release.send(true)?;
            while let Some(result) = tasks.join_next().await {
                result??;
            }
            // Same browser, proof, request ID and bytes.
            call(&r, retry()?, 201).await?;
        }
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn guest_publication_rolls_back_then_allows_manual_retry() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let guest = guest_with_proof(&app).await?;
    let reviewer = router(&app, &admin(&app).await?);
    let quota = "/api/upload/config/";
    let before = get(&guest, quota).await?["quota"]["used"]
        .as_i64()
        .context("quota")?;
    let folder = format!("/retry-{}", random());
    let dest = storage_root().join(&folder[1..]);
    let body = form(&folder, "first.txt", Uuid::new_v4(), "guest").replace(
        "--test-boundary--",
        "--test-boundary\r\nContent-Disposition: form-data; name=\"files\"; filename=\"second.txt\"\r\n\r\nguest\r\n--test-boundary--",
    );
    let req = request("/api/upload/request/")
        .method(Method::POST)
        .header("x-upload-bytes", "10")
        .header("content-length", body.len())
        .header(
            "content-type",
            "multipart/form-data; boundary=test-boundary",
        )
        .body(Body::from(body))?;
    let row = call(&guest, req, 201).await?;
    let id = i32::try_from(row["upload_request"]["id"].as_i64().context("upload id")?)?;
    let (file, key): (i32, String) = sqlx::query_as(
        "SELECT id,staging_key FROM common_resourceuploadfile WHERE upload_request_id=$1 AND relative_path='second.txt'",
    ).bind(id).fetch_one(&app.db).await?;
    let source = guest_root().join(key);
    std::fs::write(&source, b"wrong")?;
    let url = format!("/api/management/uploads/files/{file}/download/");
    let response = reviewer
        .clone()
        .oneshot(request(&url).body(Body::empty())?)
        .await?;
    assert_eq!(response.status(), 503);
    let error = to_bytes(response.into_body(), 4096).await?;
    assert!(!String::from_utf8_lossy(&error).contains("wrong"));

    let review = format!("/api/management/uploads/{id}/");
    let action = |verb: &str| json!({"action":verb,"target_path":folder,"expected_revision":1});
    post(&reviewer, &review, action("approve"), 200).await?;
    assert!(worker_step(&app).await?);
    assert!(!dest.join("first.txt").exists());
    // Confirm the first backoff, then advance to the final automatic attempt.
    let advanced = sqlx::query(
        "UPDATE common_resourcepublishjob SET attempts=4,available_at=now()
         WHERE upload_request_id=$1 AND status='retry' AND attempts=1 AND available_at>now()",
    )
    .bind(id)
    .execute(&app.db)
    .await?;
    assert_eq!(advanced.rows_affected(), 1);
    assert!(worker_step(&app).await?);
    let history = "/api/upload/request/";
    let failed = &get(&guest, history).await?["upload_requests"][0];
    assert_eq!(failed["status"], "publish_failed");
    assert!(failed["files_deleted_at"].is_null());
    assert!(!dest.join("first.txt").exists());
    assert!(!dest.join("second.txt").exists());
    assert_eq!(std::fs::read(&source)?, b"wrong");
    assert_eq!(get(&guest, quota).await?["quota"]["used"], before + 10);

    std::fs::write(&source, b"guest")?;
    post(&reviewer, &review, action("retry"), 200).await?;
    assert!(worker_step(&app).await?);
    assert_eq!(
        get(&guest, history).await?["upload_requests"][0]["status"],
        "approved"
    );
    for file in ["first.txt", "second.txt"] {
        assert_eq!(std::fs::read(dest.join(file))?, b"guest");
    }
    assert!(!source.exists());
    assert_eq!(get(&guest, quota).await?["quota"]["used"], before);
    Ok(())
}

async fn submit_for_review(
    submitter: &Router,
    reviewer: &Router,
    folder: &str,
    body: String,
) -> anyhow::Result<i32> {
    let req = request("/api/upload/request/")
        .method(Method::POST)
        .header(
            "content-type",
            "multipart/form-data; boundary=test-boundary",
        )
        .body(Body::from(body))?;
    let submitted = call(submitter, req, 201).await?;
    let id = i32::try_from(
        submitted["upload_request"]["id"]
            .as_i64()
            .context("upload id")?,
    )?;
    post(
        reviewer,
        &format!("/api/management/uploads/{id}/"),
        json!({"action":"approve","target_path":folder,"expected_revision":1}),
        200,
    )
    .await?;
    Ok(id)
}

async fn check_collision(app: &App, id: i32, relative: &str) -> anyhow::Result<()> {
    assert!(worker_step(app).await?);
    let (status, reason, retained, attempts): (String, String, bool, i32) = sqlx::query_as(
        "SELECT r.status,r.publish_error,r.files_deleted_at IS NULL,j.attempts
          FROM common_resourceuploadrequest r JOIN common_resourcepublishjob j
            ON r.id=j.upload_request_id WHERE r.id=$1",
    )
    .bind(id)
    .fetch_one(&app.db)
    .await?;
    assert_eq!(status, "publish_failed");
    assert!(reason.ends_with(relative), "{reason}");
    assert!(retained);
    assert_eq!(attempts, 1);
    let sources = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&app.db)
        .await?;
    assert!(!sources.is_empty());
    for file in sources {
        assert!(file.published_path.is_empty());
        if remote() {
            assert_eq!(r2::head(app, file.key()).await?, Some(file.size));
        } else {
            assert!(media_root().join(file.key()).is_file());
        }
    }
    Ok(())
}

async fn publication_conflicts(app: &App) -> anyhow::Result<()> {
    let reviewer = router(app, &admin(app).await?);
    let submitter = router(app, &admin(app).await?);
    let before = browse::snapshot(app, true).await?;
    let folder = format!("/Paper-{}", random());
    let file = "É.pdf";
    let path = join(&folder, file);
    let id = submit_for_review(
        &reviewer,
        &reviewer,
        &folder,
        form(&folder, file, Uuid::new_v4(), "original"),
    )
    .await?;
    assert!(worker_step(app).await?);
    let approved:bool=sqlx::query_scalar("SELECT status='approved' AND files_deleted_at IS NOT NULL FROM common_resourceuploadrequest WHERE id=$1")
        .bind(id).fetch_one(&app.db).await?;
    assert!(approved);
    let current = browse::snapshot(app, false).await?;
    assert!(current.entries().any(|e| e.path == path));
    if remote() {
        assert!(before.shares_entry(&current, "/"));
    }
    let other = folder.to_lowercase();
    for (target, leaf, data) in [
        (&folder, file, "original"),
        (&folder, file, "replaced"),
        (&folder, "é.PDF", "case"),
        (&folder, "E\u{301}.pdf", "decomposed"),
        (&other, "new.pdf", "wrong-parent"),
        (&path, "nested.pdf", "parent-is-file"),
    ] {
        let next = submit_for_review(
            &submitter,
            &reviewer,
            target,
            form(target, leaf, Uuid::new_v4(), data),
        )
        .await?;
        assert_ne!(id, next);
        check_collision(app, next, leaf).await?;
    }

    let body=form(&folder,"00first.pdf",Uuid::new_v4(),"first").replace(
        "--test-boundary--",
        "--test-boundary\r\nContent-Disposition: form-data; name=\"files\"; filename=\"É.pdf\"\r\n\r\nchanged\r\n--test-boundary--",
    );
    let mixed = submit_for_review(&submitter, &reviewer, &folder, body).await?;
    check_collision(app, mixed, file).await?;
    if remote() {
        assert!(
            r2::head(app, &format!("blobs/v1/{}", digest("first")))
                .await?
                .is_none()
        );
        // Simulate a valid catalog row whose immutable body was lost. A
        // matching submission must not lose the only surviving staged bytes.
        let key = store::key(&join(&folder, "lost.pdf"));
        sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
                     VALUES($1,$2,$3,false,10,1,$4,'')")
            .bind(digest(&key)).bind(key).bind(digest(store::key(&folder))).bind(digest("recover-me"))
            .execute(&app.db).await?;
        let id = submit_for_review(
            &submitter,
            &reviewer,
            &folder,
            form(&folder, "lost.pdf", Uuid::new_v4(), "recover-me"),
        )
        .await?;
        check_collision(app, id, "lost.pdf").await?;
        assert!(
            r2::head(app, &format!("blobs/v1/{}", digest("recover-me")))
                .await?
                .is_none()
        );
        assert_eq!(stat(&app.db, &path).await?.hash, digest("original"));
    } else {
        assert_eq!(std::fs::read(storage_root().join(&path[1..]))?, b"original");
        assert_eq!(
            std::fs::read_dir(storage_root().join(&folder[1..]))?.count(),
            1
        );
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn independent_submissions_cannot_reuse_existing_names() -> anyhow::Result<()> {
    if !remote() {
        let app = crate::testing::app().await?;
        publication_conflicts(&app).await?;
        app.db.close().await;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--include-ignored",
                "--exact",
                "files::integration::independent_submissions_cannot_reuse_existing_names",
            ])
            .env("FILE_STORAGE_MODE", "r2")
            .env("R2_ACCOUNT_ID", "")
            .status()?;
        anyhow::ensure!(status.success(), "R2 publication fixture failed");
        return Ok(());
    }
    let app = publication_app().await?;
    r2::mock(publication_conflicts(&app)).await?
}

async fn publication_app() -> anyhow::Result<App> {
    crate::testing::require_integration()?;
    let mut app = App::connect().await?;
    app.client = reqwest::Client::builder().no_proxy().build()?;
    app.db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .connect_with(app.db.connect_options().as_ref().clone())
        .await?;
    sqlx::raw_sql("SET search_path=pg_temp,public;
        CREATE TEMP TABLE common_storagestate (LIKE public.common_storagestate INCLUDING ALL);
        CREATE TEMP TABLE resource_index_revision (LIKE public.resource_index_revision INCLUDING ALL);
        INSERT INTO resource_index_revision DEFAULT VALUES;
        CREATE TEMP TABLE nwu_resource_index_change (LIKE public.nwu_resource_index_change INCLUDING ALL);
        CREATE TEMP TABLE common_storageentry (LIKE public.common_storageentry INCLUDING ALL);
        INSERT INTO common_storagestate(id,authority,mounts,epoch,revision) VALUES(1,'r2','{}',gen_random_uuid(),gen_random_uuid());")
        .execute(&app.db).await?;
    sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
                 VALUES($1,'resources','',true,0,1,'','')")
        .bind(digest("resources")).execute(&app.db).await?;
    Ok(app)
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn interrupted_publication_requires_its_own_linked_receipt() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let reviewer = router(&app, &admin(&app).await?);
    for before_link in [false, true] {
        let folder = format!("/resume-{}", random());
        let file = "resume.txt";
        let path = join(&folder, file);
        let id = submit_for_review(
            &reviewer,
            &reviewer,
            &folder,
            form(&folder, file, Uuid::new_v4(), "complete"),
        )
        .await?;
        let source = sqlx::query_as::<_, Source>(upload::SOURCES)
            .bind(id)
            .fetch_one(&app.db)
            .await?;
        let marker = worker::receipt(id, 1, &source, &path);
        assert_ne!(marker, worker::receipt(id, 2, &source, &path));
        let marker = storage_root().join(&marker[1..]);
        let destination = storage_root().join(&path[1..]);
        std::fs::create_dir(storage_root().join(&folder[1..]))?;
        if before_link {
            std::fs::write(&marker, b"incomplete")?;
        } else {
            std::fs::write(&marker, b"complete")?;
            std::fs::hard_link(&marker, &destination)?;
        }
        assert!(worker_step(&app).await?);
        let row = get(&reviewer, &format!("/api/management/uploads/{id}/")).await?;
        assert_eq!(row["upload_request"]["status"], "approved");
        assert_eq!(std::fs::read(destination)?, b"complete");
        assert!(!marker.exists());
    }
    Ok(())
}

#[cfg(unix)]
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn interrupted_batch_rolls_back_before_retarget_or_reject() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let reviewer = router(&app, &admin(&app).await?);
    for situation in [
        "conflict",
        "damaged",
        "replaced",
        "missing-source",
        "partial",
        "legacy-retarget",
    ] {
        let folder = format!("/batch-{}", random());
        let body=form(&folder,"first.txt",Uuid::new_v4(),"first").replace(
            "--test-boundary--",
            "--test-boundary\r\nContent-Disposition: form-data; name=\"files\"; filename=\"second.txt\"\r\n\r\nsecond\r\n--test-boundary--",
        );
        let id = submit_for_review(&reviewer, &reviewer, &folder, body).await?;
        if situation == "legacy-retarget" {
            sqlx::query(
                "UPDATE common_resourceuploadfile SET published_path='/previous/first.txt',
                 published_at=now() WHERE upload_request_id=$1 AND relative_path='first.txt'",
            )
            .bind(id)
            .execute(&app.db)
            .await?;
        }
        let files = sqlx::query_as::<_, Source>(upload::SOURCES)
            .bind(id)
            .fetch_all(&app.db)
            .await?;
        if situation == "legacy-retarget" {
            assert_eq!(files[0].published_path, "/previous/first.txt");
        }
        let dir = storage_root().join(&folder[1..]);
        std::fs::create_dir(&dir)?;
        let first = dir.join("first.txt");
        let marker = worker::receipt(id, 1, &files[0], &join(&folder, "first.txt"));
        let recovery = media_root()
            .join("resource_uploads")
            .join(format!("recovered-{}", digest(&marker)));
        let marker = storage_root().join(&marker[1..]);
        std::fs::write(&marker, b"first")?;
        if situation == "partial" {
            std::fs::write(&marker, b"fir")?;
        } else if situation == "replaced" {
            // Replacement with identical bytes still has a different inode.
            std::fs::write(&first, b"first")?;
        } else {
            std::fs::hard_link(&marker, &first)?;
        }
        if matches!(situation, "missing-source" | "partial") {
            std::fs::remove_file(media_root().join(files[0].key()))?;
        }
        if matches!(situation, "damaged" | "partial") {
            std::fs::write(media_root().join(files[1].key()), b"wrong!")?;
            sqlx::query(
                "UPDATE common_resourcepublishjob SET attempts=4 WHERE upload_request_id=$1",
            )
            .bind(id)
            .execute(&app.db)
            .await?;
        } else {
            std::fs::write(dir.join("second.txt"), b"reserved")?;
        }
        assert!(worker_step(&app).await?);
        let url = format!("/api/management/uploads/{id}/");
        let row = get(&reviewer, &url).await?;
        assert_eq!(row["upload_request"]["status"], "publish_failed");
        assert!(!marker.exists());
        assert_eq!(first.exists(), situation == "replaced");
        if situation == "missing-source" {
            assert_eq!(std::fs::read(&recovery)?, b"first");
        } else if situation == "partial" {
            assert_eq!(std::fs::read(&recovery)?, b"fir");
        }
        if situation == "conflict" {
            let new = format!("/fresh-{}", random());
            post(
                &reviewer,
                &url,
                json!({"action":"retry","target_path":new,"expected_revision":1}),
                200,
            )
            .await?;
            assert!(worker_step(&app).await?);
            assert_eq!(
                get(&reviewer, &url).await?["upload_request"]["status"],
                "approved"
            );
            assert_eq!(
                std::fs::read(storage_root().join(&new[1..]).join("first.txt"))?,
                b"first"
            );
            assert_eq!(std::fs::read(dir.join("second.txt"))?, b"reserved");
        } else {
            post(
                &reviewer,
                &url,
                json!({"action":"reject","reason":"test","expected_revision":1}),
                200,
            )
            .await?;
        }
        assert_eq!(first.exists(), situation == "replaced");
        assert!(!marker.exists());
    }
    Ok(())
}
