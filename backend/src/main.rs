#![forbid(unsafe_code)]
use anyhow::{Result, ensure};
use nwuicu::{
    App, auth, community, db, env, files, flag, number, ops, router, storage, transfer,
    validate_site,
};
use std::{net::SocketAddr, time::Duration};
use tokio::time::sleep;

#[tokio::main(worker_threads = 4)]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "nwuicu=info".into()),
        )
        .init();
    let args: Vec<_> = std::env::args().skip(1).collect();
    let command = args.first().map_or("serve", String::as_str);
    let flags = args.get(1..).unwrap_or_default();
    match command {
        "version" => {
            println!("NWU.ICU Rust {}", env!("CARGO_PKG_VERSION"));
            if flags == ["--crawler-sources"] {
                print!("{}", include_str!("../assets/crawler-sources.txt"));
                print!("{}", include_str!("../assets/crawler-patterns.LICENSE"));
                print!("{}", include_str!("../assets/mainland.LICENSE"));
            }
            // Older binaries ignore this flag and print just the version.
            if flags == ["--capabilities"] {
                println!(
                    "readyz publication-drain publication-receipts upload-drain download-drain"
                );
            }
            return Ok(());
        }
        "download-node" => {
            let addr: SocketAddr = env("NODE_LISTEN_ADDR", "127.0.0.1:18081").parse()?;
            ensure!(addr.port() == 18081, "node port must be 18081");
            let router = transfer::node_routes()?;
            nwuicu::start_routing_updates();
            return serve(&addr.to_string(), router, None).await;
        }
        "traffic-status" if flags.is_empty() => {
            return nwuicu::traffic::status();
        }
        "node-healthcheck" => {
            return ops::health("http://127.0.0.1:18081/healthz", None).await;
        }
        "site-config" | "publish-site-bootstrap" => {
            validate_site()?;
            return ops::bootstrap(command == "publish-site-bootstrap");
        }
        "healthcheck" => {
            return ops::health(
                "http://127.0.0.1:8000/api/user/csrf/",
                Some(validate_site()?),
            )
            .await;
        }
        "check-resource-access" => {
            tempfile::NamedTempFile::new_in(env("RESOURCE_STORAGE_ROOT", "/resource-storage"))?
                .close()?;
            return Ok(());
        }
        _ => {}
    }
    let app = App::connect().await?;
    if matches!(
        command,
        "resource-worker"
            | "cron"
            | "index"
            | "clean-uploads"
            | "clean-unused-file"
            | "check"
            | "recover-publication-receipts"
    ) {
        db::migrate(&app, &["--check".into()]).await?;
        storage::check_authority(&app).await?;
    }
    match command {
        "init" if flags.is_empty() && env("FILE_STORAGE_MODE", "local") == "r2" => {
            ensure!(
                !env("R2_UPLOAD_BUCKET", "").is_empty(),
                "specify a dedicated R2_UPLOAD_BUCKET for a new site"
            );
            db::init_r2(&app).await?;
        }
        "migrate" | "init" => {
            db::migrate(&app, flags).await?;
            if command == "init" && flags.is_empty() {
                storage::check_authority(&app).await?;
                db::seed(&app).await?;
            }
        }
        "check" => {
            validate_site()?;
            nwuicu::traffic::validate()?;
        }
        "queue-probe" => ops::queues(&app, flags).await?,
        "download-stats" => println!(
            "{}",
            serde_json::to_string_pretty(&files::metrics::stats(&app, flags).await?)?
        ),
        "storage" => storage::run(&app, flags).await?,
        "index" => files::reindex(&app).await?,
        "reindex" => {
            db::migrate(&app, &["--check".into()]).await?;
            community::reindex(&app.db).await?;
        }
        "crawl-course-list" => nwuicu::import::run(&app, flags).await?,
        "recalculate" => {
            ensure!(flags.is_empty(), "unexpected recalculate options");
            community::recalculate(&app.db).await?;
        }
        "recount-reviews" => {
            ensure!(flags.is_empty(), "unexpected recount-reviews options");
            let changed = community::recalculate_counts(&app.db).await?;
            println!("course_review_counts_updated={changed}");
        }
        "update-semester" => {
            community::ensure_semesters(&app.db, number("SEMESTER_START_YEAR", 2017) as i32).await?
        }
        "clean-unused-file" => {
            ensure!(
                flags.is_empty() || flags == ["--yes"],
                "clean-unused-file [--yes]"
            );
            println!("{}", files::clean_media(&app, !flags.is_empty()).await?);
        }
        "clean-uploads" => files::cleanup(&app).await?,
        "recover-publication-receipts" => {
            ensure!(flags.is_empty(), "unexpected receipt recovery options");
            ensure!(
                env("FILE_STORAGE_MODE", "local") != "r2",
                "local publication receipts only"
            );
            tokio::time::timeout(
                Duration::from_secs(30),
                files::recover_publication_receipts(&app),
            )
            .await
            .map_err(|_| {
                anyhow::anyhow!("publication receipt recovery timed out, retry before resuming")
            })??;
        }
        "passkey" | "create-admin" | "clean-auth" => auth::cli(&app, &args).await?,
        "resource-worker" | "cron" => {
            let once = flags == ["--once"];
            ensure!(once || flags.is_empty(), "unexpected worker options");
            let (stop, rx) = tokio::sync::watch::channel(());
            let job = worker(&app, command, once, rx);
            tokio::pin!(job);
            tokio::select! {
                r=&mut job=>r?,
                _=shutdown()=>{stop.send_replace(()); job.await?;}
            }
        }
        "web" | "serve" => {
            validate_site()?;
            if command == "serve" && flag("AUTO_INIT", false) {
                db::migrate(&app, &[]).await?;
                storage::check_authority(&app).await?;
                db::seed(&app).await?;
            } else {
                db::migrate(&app, &["--check".into()]).await?;
                storage::check_authority(&app).await?;
            }
            if command == "serve" && env("FILE_STORAGE_MODE", "local") != "r2" {
                // Fail early on an inaccessible mount without walking the tree.
                let _ =
                    tokio::fs::read_dir(env("RESOURCE_STORAGE_ROOT", "/resource-storage")).await?;
            }
            let monitor = nwuicu::traffic::start(&app)?;
            let locations = app.start_ip_location_updates();
            let cleanup = tokio::spawn(files::metrics::prune(app.clone()));
            let storage = env("FILE_STORAGE_MODE", "local");
            if storage == "r2" || (storage == "mirror" && !env("R2_TRIAL_PATH", "").is_empty()) {
                nwuicu::start_routing_updates();
            }
            let http = router(app.clone());
            serve(
                &env("LISTEN_ADDR", "0.0.0.0:8000"),
                http,
                (command == "serve").then_some(app.clone()),
            )
            .await?;
            cleanup.abort();
            locations.abort();
            if let Some(monitor) = monitor {
                monitor.abort();
            }
            files::metrics::drain().await;
        }
        _ => anyhow::bail!("unknown command, see backend/README.md"),
    }
    app.db.close().await;
    Ok(())
}
#[derive(Clone, Copy, Debug)]
enum Queue {
    Cron,
    Publication,
    Notification,
}

async fn worker(
    app: &App,
    command: &str,
    once: bool,
    stop: tokio::sync::watch::Receiver<()>,
) -> Result<()> {
    if once {
        if command == "cron" {
            ops::scheduled(app, true).await?;
        } else {
            files::worker_step(app).await?;
        }
        return Ok(());
    }
    if command == "cron" {
        poll_queue(app, Queue::Cron, stop).await;
    } else {
        tokio::join!(
            poll_queue(app, Queue::Publication, stop.clone()),
            poll_queue(app, Queue::Notification, stop)
        );
    }
    Ok(())
}

async fn poll_queue(app: &App, queue: Queue, mut stop: tokio::sync::watch::Receiver<()>) {
    // Finish irreversible work. Only interrupt preparation and replayable cron jobs.
    while matches!(stop.has_changed(), Ok(false)) {
        let result = match queue {
            Queue::Cron => {
                let pass = ops::scheduled(app, false);
                tokio::pin!(pass);
                tokio::select! {
                    result = &mut pass => result.map(|_| false),
                    _ = stop.changed() => {
                        // Unfinished slots are retried at startup. Allow a normal
                        // pass to finish, but don't hang on slow object storage.
                        if tokio::time::timeout(Duration::from_secs(120), pass).await.is_err() {
                            tracing::warn!("unfinished scheduled work deferred until restart");
                        }
                        return;
                    }
                }
            }
            Queue::Publication => files::publication_step_until(app, stop.clone())
                .await
                .map_err(Into::into),
            Queue::Notification => files::notification_step(app).await.map_err(Into::into),
        };
        let delay = match result {
            Ok(true) => continue,
            Ok(false) => Duration::from_secs(if matches!(queue, Queue::Cron) { 30 } else { 2 }),
            Err(e) => {
                tracing::error!(?queue,error=%e,"worker iteration failed");
                Duration::from_secs(10)
            }
        };
        tokio::select! {
            _=sleep(delay)=>{},
            _=stop.changed()=>break,
        }
    }
}
async fn shutdown() {
    #[cfg(unix)]
    if let Ok(mut signal) =
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {_=tokio::signal::ctrl_c()=>{},_=signal.recv()=>{}}
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
async fn serve(addr: &str, router: axum::Router, app: Option<App>) -> Result<()> {
    use axum::serve::ListenerExt;
    let listener = tokio::net::TcpListener::bind(addr).await?.tap_io(|stream| {
        if let Err(error) = stream.set_nodelay(true) {
            tracing::warn!(%error, "TCP_NODELAY unavailable");
        }
    });
    let (stop, mut rx) = tokio::sync::watch::channel(());
    let mut jobs = tokio::task::JoinSet::new();
    if let Some(app) = app {
        for name in ["cron", "resource-worker"] {
            let app = app.clone();
            let cancel = stop.subscribe();
            jobs.spawn(async move { worker(&app, name, false, cancel).await });
        }
    }
    tracing::info!(addr, "listening");
    let server = axum::serve(
        listener,
        router.into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        let _ = rx.changed().await;
    })
    .into_future();
    tokio::pin!(server);
    tokio::select! {
        r=&mut server=>return Ok(r?),
        _=jobs.join_next(),if !jobs.is_empty()=>anyhow::bail!("worker exited unexpectedly"),
        _=shutdown()=>{stop.send_replace(());}
    }
    server.await?;
    while let Some(result) = jobs.join_next().await {
        result??;
    }
    Ok(())
}
