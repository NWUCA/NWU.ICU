//! Cross-check media writes against real review handlers and PostgreSQL locks.
use super::*;
use crate::files::r2;
use axum::http::header;
use sha2::{Digest, Sha256};
use std::{future::Future, time::Duration};
use tokio::{sync::mpsc, time::timeout};

const REVIEW: &str = "assessment/review/";

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn file_lock_timeout_returns_busy_and_allows_retry() -> Result<()> {
    let app = ratings::catalogue().await?;
    let writer = Client::new(&app, false).await?;
    let (ids, term) = ratings::courses(&app.db).await?;
    let review = ratings::review(ids[0], term, 4);
    // Only the writer's private connection has a shorter lock timeout.
    query("SET lock_timeout = '100ms'").execute(&app.db).await?;
    let other = App::connect().await?;
    let mut held = other.db.begin().await?;
    files::lock_file_lifecycle(&mut held).await?;
    let req = Request::builder()
        .method("POST")
        .uri(format!("/api/{REVIEW}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(review.to_string()))?;
    let res = writer.router.clone().oneshot(req).await?;
    assert_eq!(res.status(), 503);
    assert_eq!(res.headers()[header::RETRY_AFTER], "2");
    let body: Value = serde_json::from_slice(&to_bytes(res.into_body(), 4096).await?)?;
    assert_eq!(body["errors"][0]["field"], "server");
    assert_eq!(body["errors"][0]["err_code"], "busy");
    held.rollback().await?;
    writer.post(REVIEW, review, 200).await?;
    Ok(())
}

async fn upload(client: &Router, data: &str, expected: u16) -> Result<Option<Uuid>> {
    let req = Request::builder()
        .method("POST")
        .uri("/api/upload/")
        .header(header::CONTENT_TYPE, "multipart/form-data; boundary=test")
        .body(Body::from(format!(
            "--test\r\nContent-Disposition: form-data; name=\"file\"; filename=\"notes.txt\"\r\n\
             Content-Type: text/plain\r\n\r\n{data}\r\n--test--\r\n"
        )))?;
    let res = client.clone().oneshot(req).await?;
    let code = res.status().as_u16();
    let body: Value = serde_json::from_slice(&to_bytes(res.into_body(), 4096).await?)?;
    assert_eq!(code, expected, "{body}");
    if expected == 201 {
        return Ok(Some(serde_json::from_value(
            body["contents"]["uuid"].clone(),
        )?));
    }
    if expected == 413 {
        assert_eq!(body["errors"][0]["err_code"], "upload_quota_exceeded");
    }
    Ok(None)
}

// Drive both socket waits explicitly. A timeout only bounds a regression that
// would deadlock the test, it never determines the order of the requests.
async fn during_upload<T>(
    upload: impl Future<Output = Result<Option<Uuid>>>,
    during_put: impl Future<Output = Result<()>>,
    during_get: impl Future<Output = Result<T>>,
) -> Result<(Option<Uuid>, T)> {
    let (gate, mut pending) = mpsc::unbounded_channel();
    r2::mock_paused(gate, async {
        let other = async {
            let (method, resume) = pending.recv().await.context("missing PUT")?;
            assert_eq!(method, Method::PUT);
            during_put.await?;
            resume.send(()).ok().context("PUT cancelled")?;
            let (method, resume) = pending.recv().await.context("missing readback")?;
            assert_eq!(method, Method::GET);
            pending.close();
            let outcome = during_get.await?;
            resume.send(()).ok().context("GET cancelled")?;
            Ok(outcome)
        };
        timeout(Duration::from_secs(5), async {
            tokio::try_join!(upload, other)
        })
        .await?
    })
    .await?
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn r2_upload_releases_locks_and_rechecks_quota_and_reuse() -> Result<()> {
    if env("FILE_STORAGE_MODE", "local") != "r2" {
        let result = std::process::Command::new(std::env::current_exe()?)
            .args([
                "--include-ignored",
                "--exact",
                "community::integration::media::r2_upload_releases_locks_and_rechecks_quota_and_reuse",
            ])
            .env("FILE_STORAGE_MODE", "r2")
            .env("R2_ACCOUNT_ID", "")
            .env("USER_UPLOAD_QUOTA_BYTES", "8")
            .env("UPLOAD_CONCURRENCY", "2")
            .status()?;
        anyhow::ensure!(result.success(), "R2 media concurrency test failed");
        return Ok(());
    }
    // A single connection also proves the upload released its connection,
    // not just the advisory lock. Shadow only the isolated test catalog.
    let mut app = crate::testing::with_temp_tables(&[
        "common_storagestate",
        "common_storageentry",
        "common_uploadedfile",
        "common_resourceuploadrequest",
        "common_about",
        "common_r2dailyusage",
    ])
    .await?;
    app.client = reqwest::Client::builder().no_proxy().build()?;
    query(
        "INSERT INTO common_storagestate(id,authority,mounts,epoch,revision)
           VALUES(1,'r2','{}',gen_random_uuid(),gen_random_uuid())",
    )
    .execute(&app.db)
    .await?;
    let owner = Client::new(&app, false).await?;
    let client = files::routes()
        .layer(Extension(Actor {
            user: owner.user,
            ..Default::default()
        }))
        .with_state(app.clone());
    let writer = Client::new(&app, false).await?;
    let (ids, term) = ratings::courses(&app.db).await?;
    let review = async |course| {
        writer
            .post(REVIEW, ratings::review(course, term, 4), 200)
            .await?;
        Ok(())
    };

    // While the first GET is paused, a second upload wins the same digest.
    let (later, first) = during_upload(upload(&client, "same", 201), review(ids[0]), async {
        review(ids[1]).await?;
        assert_eq!(rows(&app).await?, (0, 0, 0));
        upload(&client, "same", 201).await
    })
    .await?;
    assert_ne!(later, first);
    assert_eq!(rows(&app).await?, (2, 1, 8));

    // Protect one UUID, sweep the unreferenced sibling, then spend
    // the last four bytes during the next upload's GET.
    let id = first.context("missing first upload")?;
    let link = format!("/api/download/{id}/");
    let mut tx = app.db.begin().await?;
    files::check_references(&mut tx, &link, "", Some(owner.user)).await?;
    query(
        "INSERT INTO common_about(content,create_time,update_time,type,weight,title)
           VALUES($1,now(),now(),'test',0,'reference')",
    )
    .bind(&link)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    let report = files::clean_media(&app, true).await?;
    assert_eq!(report["deleted"], 1);
    assert_eq!(rows(&app).await?, (1, 1, 4));
    let (_, duplicate) = during_upload(
        upload(&client, "more", 413),
        async {
            assert_eq!(files::clean_media(&app, true).await?["deleted"], 0);
            Ok(())
        },
        upload(&client, "same", 201),
    )
    .await?;
    assert_ne!(duplicate, Some(id));
    assert_eq!(rows(&app).await?, (2, 1, 8));
    let referenced: i32 = query_scalar("SELECT ref_count FROM common_uploadedfile WHERE id=$1")
        .bind(id)
        .fetch_one(&app.db)
        .await?;
    assert_eq!(referenced, 1);
    let entries: i64 = query_scalar("SELECT count(*) FROM common_storageentry WHERE NOT directory")
        .fetch_one(&app.db)
        .await?;
    assert_eq!(entries, 1);
    // With the fixture offline, both a quota rejection and reuse must
    // still work. The last reference protects the shared catalog entry.
    upload(&client, "over", 413).await?;
    assert_eq!(files::clean_media(&app, true).await?["deleted"], 1);
    upload(&client, "same", 201).await?;
    query("DELETE FROM common_about WHERE content=$1")
        .bind(&link)
        .execute(&app.db)
        .await?;
    assert_eq!(files::clean_media(&app, true).await?["deleted"], 2);
    assert_eq!(rows(&app).await?, (0, 0, 0));

    // A matching immutable key with incorrect bytes cannot be catalogued.
    let key = format!("/primary/blobs/v1/{}", hex::encode(Sha256::digest("same")));
    r2::mock_objects(
        HashMap::from([(key, bytes::Bytes::from_static(b"oops"))]),
        upload(&client, "same", 503),
    )
    .await??;
    assert_eq!(rows(&app).await?, (0, 0, 0));
    assert_eq!(
        query_scalar::<_, i64>("SELECT count(*) FROM common_storageentry WHERE NOT directory")
            .fetch_one(&app.db)
            .await?,
        0
    );
    Ok(())
}

async fn rows(app: &App) -> Result<(i64, i64, i64)> {
    Ok(query_as(
        "SELECT count(*),count(DISTINCT file),coalesce(sum(file_size),0)
                 FROM common_uploadedfile",
    )
    .fetch_one(&app.db)
    .await?)
}
