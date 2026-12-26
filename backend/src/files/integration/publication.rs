use super::*;
use anyhow::Result;
use sqlx::{query, query_scalar};
use tokio::{
    sync::{mpsc, oneshot},
    time::timeout,
};

type PausedRequest = (Method, oneshot::Sender<()>);

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn shutdown_during_local_install_removes_verification_blocking_receipts() -> Result<()> {
    stop_during_install(false).await
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn offline_recovery_replays_receipt_after_post_commit_lock_timeout() -> Result<()> {
    stop_during_install(true).await
}

async fn stop_during_install(contended: bool) -> Result<()> {
    let app = crate::testing::app().await?;
    let reviewer = router(&app, &admin(&app).await?);
    let folder = format!("/shutdown-{}", random());
    let id = submit_for_review(
        &reviewer,
        &reviewer,
        &folder,
        form(&folder, "local.txt", Uuid::new_v4(), "complete"),
    )
    .await?;
    // Stall the installer only after it has entered the final transaction.
    // The stop signal must still allow the commit and the local unlink.
    let mut blocker = app.db.begin().await?;
    query("SELECT pg_advisory_xact_lock(854733162)")
        .execute(&mut *blocker)
        .await?;
    let (stop, rx) = tokio::sync::watch::channel(());
    let publish = worker::publication_step_until(&app, rx);
    let mut editor = app.db.begin().await?;
    let signal = async {
        const WAITERS: &str = "SELECT count(*) FROM pg_locks held JOIN pg_locks waiting
                USING(database,classid,objid,objsubid)
             WHERE held.pid=pg_backend_pid() AND held.locktype='advisory'
               AND held.granted AND NOT waiting.granted";
        while query_scalar::<_, i64>(WAITERS)
            .fetch_one(&mut *blocker)
            .await?
            == 0
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        stop.send_replace(());
        if contended {
            // Queue the editor *behind* installation but before the worker
            // can reacquire the lock to clean up its committed link.
            let queue = query("SELECT pg_advisory_xact_lock(854733162)").execute(&mut *editor);
            let release = async {
                while query_scalar::<_, i64>(WAITERS)
                    .fetch_one(&mut *blocker)
                    .await?
                    < 2
                {
                    tokio::time::sleep(Duration::from_millis(10)).await;
                }
                blocker.commit().await
            };
            tokio::try_join!(queue, release)?;
        } else {
            blocker.commit().await?;
        }
        Ok::<_, anyhow::Error>(())
    };
    let (published, ()) = timeout(Duration::from_secs(15), async {
        tokio::try_join!(async { Ok::<_, anyhow::Error>(publish.await?) }, signal)
    })
    .await??;
    assert!(published);
    editor.commit().await?;
    let dir = storage_root().join(&folder[1..]);
    if contended {
        assert_eq!(std::fs::read_dir(&dir)?.count(), 2);
        let due: bool = query_scalar(
            "SELECT EXISTS(SELECT FROM common_resourceuploadfile f JOIN pending_cleanup p
             ON p.key LIKE 'receipt/'||f.id||'/%' WHERE f.upload_request_id=$1)",
        )
        .bind(id)
        .fetch_one(&app.db)
        .await?;
        assert!(due);
        recover_publication_receipts(&app).await?;
        recover_publication_receipts(&app).await?;
    }
    let installed = query_scalar::<_, bool>(
        "SELECT r.status='approved' AND r.files_deleted_at IS NOT NULL
         AND f.staging_key IS NULL AND f.file='' AND NOT EXISTS(
             SELECT FROM pending_cleanup WHERE key LIKE 'receipt/'||f.id||'/%')
         FROM common_resourceuploadrequest r JOIN common_resourceuploadfile f
         ON f.upload_request_id=r.id WHERE r.id=$1",
    )
    .bind(id)
    .fetch_one(&app.db)
    .await?;
    assert!(installed);
    assert_eq!(std::fs::read(dir.join("local.txt"))?, b"complete");
    assert_eq!(std::fs::read_dir(dir)?.count(), 1);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn r2_publication_rechecks_leases_and_conflicts_after_unlocked_io() -> Result<()> {
    if !remote() {
        crate::testing::app().await?.db.close().await;
        let status = std::process::Command::new(std::env::current_exe()?)
            .args(["--include-ignored", "--exact",
                "files::integration::publication::r2_publication_rechecks_leases_and_conflicts_after_unlocked_io"])
            .env("FILE_STORAGE_MODE", "r2")
            .env("R2_ACCOUNT_ID", "")
            .status()?;
        anyhow::ensure!(status.success(), "R2 worker concurrency fixture failed");
        return Ok(());
    }
    let app = publication_app().await?;
    // Isolate both queues and all submission references on the single pooled
    // connection. HTTP waits must not keep this connection checked out.
    sqlx::raw_sql("CREATE TEMP TABLE common_resourcepublishjob (LIKE public.common_resourcepublishjob INCLUDING ALL);
        CREATE TEMP TABLE common_resourcenotificationoutbox (LIKE public.common_resourcenotificationoutbox INCLUDING ALL);
        CREATE TEMP TABLE common_resourceuploadrequest (LIKE public.common_resourceuploadrequest INCLUDING ALL);
        CREATE TEMP TABLE common_resourceuploadfile (LIKE public.common_resourceuploadfile INCLUDING ALL);
        CREATE TEMP TABLE common_resourceuploadsubmission (LIKE public.common_resourceuploadsubmission INCLUDING ALL);
        CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING ALL);
        CREATE TEMP TABLE pending_cleanup (LIKE public.pending_cleanup INCLUDING ALL);
        CREATE TEMP TABLE nwu_schedule (LIKE public.nwu_schedule INCLUDING ALL);")
        .execute(&app.db).await?;
    let reviewer = router(&app, &admin(&app).await?);
    for lost_claim in [false, true] {
        drain(&app, &reviewer, lost_claim).await?;
    }
    for conflict in [false, true] {
        race(&app, &reviewer, conflict).await?;
    }
    Ok(())
}

async fn drain(app: &App, reviewer: &Router, lost_claim: bool) -> Result<()> {
    let folder = format!("/drain-{}", random());
    let (gate, mut requests) = mpsc::unbounded_channel::<PausedRequest>();
    let exercise = async {
        let submit = submit_for_review(
            reviewer,
            reviewer,
            &folder,
            form(&folder, "drain.txt", Uuid::new_v4(), "staged"),
        );
        let allow_stage = async {
            let (method, resume) = requests.recv().await.context("staging PUT")?;
            assert_eq!(method, Method::PUT);
            resume.send(()).unwrap();
            Ok::<_, anyhow::Error>(())
        };
        let (id, ()) = tokio::try_join!(submit, allow_stage)?;
        let (stop, rx) = tokio::sync::watch::channel(());
        let work = publication_step_until(app, rx);
        tokio::pin!(work);
        let (method, resume) = tokio::select! {
            result = &mut work => panic!("premature publication {result:?}"),
            request = requests.recv() => request.context("missing slow staging GET")?,
        };
        assert_eq!(method, Method::GET);
        if lost_claim {
            query(
                "UPDATE common_resourcepublishjob SET locked_at=now()-interval '16 minutes'
                   WHERE upload_request_id=$1",
            )
            .bind(id)
            .execute(&app.db)
            .await?;
        }
        stop.send_replace(());
        // The blocked HTTP call remains suspended for the entire shutdown.
        assert!(timeout(Duration::from_secs(2), work).await??);
        let intact = query_scalar::<_, bool>(
            "SELECT j.attempts=0 AND j.status=$2 AND (j.locked_at IS NULL)=$3
             AND r.status='publishing' AND r.files_deleted_at IS NULL
             AND f.staging_key IS NOT NULL AND f.published_path=''
             AND NOT EXISTS(SELECT FROM common_resourcenotificationoutbox
                 WHERE upload_request_id=r.id AND event_key LIKE '%:approved:%')
             FROM common_resourceuploadrequest r JOIN common_resourcepublishjob j ON j.upload_request_id=r.id
             JOIN common_resourceuploadfile f ON f.upload_request_id=r.id WHERE r.id=$1",
        )
        .bind(id)
        .bind(if lost_claim { "processing" } else { "retry" })
        .bind(!lost_claim)
        .fetch_one(&app.db)
        .await?;
        assert!(intact);
        assert!(stat(&app.db, &folder).await.is_err());
        let _ = resume.send(());
        if lost_claim {
            requests.close();
            assert!(publication_step(app).await?);
        } else {
            let next = publication_step(app);
            tokio::pin!(next);
            for expected in [Method::GET, Method::PUT, Method::GET, Method::DELETE] {
                let (method, resume) = tokio::select! {
                    result = &mut next => panic!("publication stopped before cleanup {result:?}"),
                    request = requests.recv() => request.context("missing retry I/O")?,
                };
                assert_eq!(method, expected);
                if method == Method::DELETE {
                    // A hung DELETE cannot occupy the publication loop indefinitely.
                    assert!(timeout(Duration::from_secs(5), &mut next).await??);
                    let count = "SELECT count(*) FROM pending_cleanup";
                    assert_eq!(query_scalar::<_, i64>(count).fetch_one(&app.db).await?, 1);
                    requests.close();
                    let _ = resume.send(());
                    worker::sweep_remote(app).await?;
                    assert_eq!(query_scalar::<_, i64>(count).fetch_one(&app.db).await?, 0);
                } else {
                    resume.send(()).unwrap();
                }
            }
        }
        assert_eq!(
            stat(&app.db, &join(&folder, "drain.txt")).await?.hash,
            digest("staged")
        );
        assert!(!publication_step(app).await?);
        Ok(())
    };
    timeout(Duration::from_secs(10), r2::mock_paused(gate, exercise)).await??
}

async fn race(app: &App, reviewer: &Router, conflict: bool) -> Result<()> {
    let folder = format!("/race-{}", random());
    let path = join(&folder, "readme.md");
    let (gate, mut requests) = mpsc::unbounded_channel::<PausedRequest>();
    let exercise = async {
        let publish = async {
            let id = submit_for_review(
                reviewer,
                reviewer,
                &folder,
                form(&folder, "readme.md", Uuid::new_v4(), "original"),
            )
            .await?;
            assert!(publication_step(app).await?);
            if !conflict {
                // The first worker lost its lease during readback. No result,
                // directory or file may become visible from that attempt.
                let pending: bool = query_scalar("SELECT r.status='publishing' AND j.status='processing'
                    AND j.attempts=0 AND r.files_deleted_at IS NULL AND f.published_path=''
                    AND NOT EXISTS(SELECT FROM common_resourcenotificationoutbox
                        WHERE upload_request_id=r.id AND event_key LIKE '%:approved:%')
                    FROM common_resourceuploadrequest r JOIN common_resourcepublishjob j ON j.upload_request_id=r.id
                    JOIN common_resourceuploadfile f ON f.upload_request_id=r.id WHERE r.id=$1")
                    .bind(id).fetch_one(&app.db).await?;
                assert!(pending);
                assert!(stat(&app.db, &folder).await.is_err());
                assert!(publication_step(app).await?);
            }
            Ok::<_, anyhow::Error>(id)
        };
        let contend = async {
            let (method, resume) = requests.recv().await.context("staging PUT")?;
            assert_eq!(method, Method::PUT);
            resume.send(()).unwrap();
            let mut operations = vec![Method::GET, Method::PUT, Method::GET];
            if !conflict {
                operations.extend([Method::GET, Method::PUT, Method::GET, Method::DELETE]);
            }
            for (i, expected) in operations.into_iter().enumerate() {
                let (method, resume) = requests.recv().await.context("publication I/O")?;
                assert_eq!(method, expected);
                assert!(!publication_step(app).await?);
                let mut tx = app.db.begin().await?;
                assert!(
                    query_scalar::<_, bool>("SELECT pg_try_advisory_xact_lock(854733162)")
                        .fetch_one(&mut *tx)
                        .await?
                );
                if i == 2 {
                    if conflict {
                        store::catalog(&mut tx, &store::key(&folder), "", 0, 1, false).await?;
                        store::catalog(&mut tx, &store::key(&path), &digest("other"), 5, 1, false)
                            .await?;
                    } else {
                        let updated = query(
                            "UPDATE common_resourcepublishjob
                            SET locked_at=now()-interval '16 minutes' WHERE status='processing'",
                        )
                        .execute(&mut *tx)
                        .await?;
                        assert_eq!(updated.rows_affected(), 1);
                    }
                }
                if method == Method::DELETE {
                    assert_eq!(
                        query_scalar::<_, i64>("SELECT count(*) FROM pending_cleanup")
                            .fetch_one(&mut *tx)
                            .await?,
                        1
                    );
                }
                tx.commit().await?;
                resume.send(()).unwrap();
            }
            requests.close();
            Ok::<_, anyhow::Error>(())
        };
        let (id, ()) = timeout(Duration::from_secs(10), async {
            tokio::try_join!(publish, contend)
        })
        .await??;
        let (status, stage): (String, Option<String>) = sqlx::query_as(
            "SELECT r.status,f.staging_key FROM common_resourceuploadrequest r
             JOIN common_resourceuploadfile f ON f.upload_request_id=r.id WHERE r.id=$1",
        )
        .bind(id)
        .fetch_one(&app.db)
        .await?;
        let entry = stat(&app.db, &path).await?;
        if conflict {
            assert_eq!(status, "publish_failed");
            assert_eq!(entry.hash, digest("other"));
            assert_eq!(
                r2::head(app, &stage.context("lost staging key")?).await?,
                Some(8)
            );
        } else {
            assert_eq!(status, "approved");
            assert!(stage.is_none());
            assert_eq!(entry.hash, digest("original"));
            let page: Vec<u8> =
                query_scalar("SELECT data FROM common_storagepage WHERE entry_id=$1")
                    .bind(digest(store::key(&path)))
                    .fetch_one(&app.db)
                    .await?;
            assert_eq!(page, b"original");
            assert_eq!(
                query_scalar::<_, i64>("SELECT count(*) FROM pending_cleanup")
                    .fetch_one(&app.db)
                    .await?,
                0
            );
            assert_eq!(
                query_scalar::<_, i64>(
                    "SELECT count(*) FROM common_resourcenotificationoutbox
                WHERE upload_request_id=$1 AND event_key LIKE '%:approved:%'"
                )
                .bind(id)
                .fetch_one(&app.db)
                .await?,
                2
            );
        }
        Ok(())
    };
    r2::mock_paused(gate, exercise).await?
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn interrupted_private_delete_keeps_the_journal_until_retry() -> Result<()> {
    let app =
        crate::testing::with_temp_tables(&["pending_cleanup", "common_resourceuploadfile"]).await?;
    let key = format!("pending/v1/{}", random());
    query("INSERT INTO pending_cleanup(key) VALUES($1)")
        .bind(&key)
        .execute(&app.db)
        .await?;
    let (gate, mut requests) = mpsc::unbounded_channel::<PausedRequest>();
    let exercise = async {
        let keys = [key.as_str()];
        let count = "SELECT count(*) FROM pending_cleanup";
        let (method, resume) = {
            let cleanup = worker::abandon(&app, &keys);
            tokio::select! {
                result = cleanup => panic!("premature cleanup {result:?}"),
                request = requests.recv() => request.context("missing DELETE")?,
            }
        };
        assert_eq!(method, Method::DELETE);
        // The first request was dropped after transmission. Whether or not
        // storage completes the deletion, the next pass must be idempotent.
        requests.close();
        let _ = resume.send(());
        assert_eq!(query_scalar::<_, i64>(count).fetch_one(&app.db).await?, 1);
        worker::abandon(&app, &keys).await?;
        assert_eq!(query_scalar::<_, i64>(count).fetch_one(&app.db).await?, 0);
        Ok(())
    };
    timeout(Duration::from_secs(5), r2::mock_paused(gate, exercise)).await??
}
