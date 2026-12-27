use crate::{App, community, env, files, number, storage};
use anyhow::{Result, ensure};
use chrono::{DateTime, Utc};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::{io::Write, path::Path, time::Duration};

pub fn bootstrap(publish: bool) -> Result<()> {
    let data = crate::bootstrap();
    if !publish {
        print!("{data}");
        return Ok(());
    }
    let digest = hex::encode(Sha256::digest(&data));
    let dir = Path::new("/app/staticfiles/.site-bootstrap");
    std::fs::create_dir_all(dir)?;
    let mut f = tempfile::NamedTempFile::new_in(dir)?;
    f.write_all(data.as_bytes())?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        f.as_file()
            .set_permissions(std::fs::Permissions::from_mode(0o644))?;
    }
    f.as_file().sync_all()?;
    f.persist(dir.join(format!("{digest}.html")))?;
    println!("{digest}");
    Ok(())
}
pub async fn health(endpoint: &str, site: Option<url::Url>) -> Result<()> {
    let mut req = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(3))
        .build()?
        .get(endpoint);
    if let Some(u) = site {
        req = req
            .header("Host", u.authority())
            .header("X-Forwarded-Proto", u.scheme());
    }
    ensure!(req.send().await?.status() == 200, "listener not ready");
    Ok(())
}
pub fn option<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|w| w[0] == name)
        .map(|w| w[1].as_str())
}
pub async fn queues(app: &App, args: &[String]) -> Result<()> {
    let time = |name| {
        option(args, name)
            .map(str::parse::<DateTime<Utc>>)
            .transpose()
    };
    let (since, observation) = (time("--since")?, time("--observation")?);
    let mut tx = app.db.begin().await?;
    sqlx::query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY")
        .execute(&mut *tx)
        .await?;
    let now: DateTime<Utc> = sqlx::query_scalar("SELECT now()")
        .fetch_one(&mut *tx)
        .await?;
    let mut result = json!({"at":now});
    let schedule="count(*) FILTER(WHERE due_at<=now()) due,count(*) FILTER(WHERE due_at>now()) future,
        min(due_at) FILTER(WHERE due_at<=now()) oldest_due,min(due_at) FILTER(WHERE due_at>now()) next_scheduled,
        count(*) FILTER(WHERE due_at<=now() AND due_at<=$1) due_since_observation";
    for (key, table) in [
        ("publish", "common_resourcepublishjob"),
        ("notify", "common_resourcenotificationoutbox"),
    ] {
        let sql=format!("SELECT to_jsonb(q) FROM (SELECT {schedule},count(*) FILTER(WHERE status='retry') retry,
          count(*) FILTER(WHERE status='processing') active,count(*) FILTER(WHERE status='processing' AND (locked_at IS NULL OR locked_at<now()-interval '15 min')) stale,
          count(*) FILTER(WHERE status='failed') failed,count(*) FILTER(WHERE status='failed' AND updated_at>=coalesce($2,now())) recent_failed
          FROM (SELECT status,locked_at,updated_at,CASE WHEN status IN ('pending','retry') THEN available_at END due_at FROM {table}
          WHERE status IN ('pending','retry','processing','failed')) jobs) q");
        result[key] = sqlx::query_scalar(&sql)
            .bind(observation)
            .bind(since)
            .fetch_one(&mut *tx)
            .await?;
    }
    // Keep the top-level snapshot compatible with existing release verifiers.
    result["publish"]["cleanup"] = cleanup_counts(&mut tx).await?;
    tx.commit().await?;
    println!("{result}");
    Ok(())
}

pub(crate) async fn cleanup_counts(db: &mut sqlx::PgConnection) -> Result<serde_json::Value> {
    // The release baseline also runs this binary against pre-adoption Django
    // databases, which have neither the cleanup journal nor staging_key.
    if !sqlx::query_scalar::<_, bool>("SELECT to_regclass('pending_cleanup') IS NOT NULL")
        .fetch_one(&mut *db)
        .await?
    {
        return Ok(serde_json::Value::Null);
    }
    Ok(sqlx::query_scalar(&format!(
        "SELECT to_jsonb(q) FROM (
             SELECT count(*) AS due,min(p.created_at+interval '24 hours') AS oldest_due,
                    count(live.key) AS referenced,
                    count(*) FILTER(WHERE p.key LIKE 'receipt/%') AS receipts_due,
                    (SELECT count(*) FROM common_resourceuploadrequest WHERE {}) AS requests_due
             FROM pending_cleanup p LEFT JOIN (
                 SELECT staging_key AS key FROM common_resourceuploadfile WHERE staging_key IS NOT NULL
                 UNION SELECT file FROM common_resourceuploadfile WHERE file<>''
             ) live USING (key)
             WHERE p.created_at<now()-interval '24 hours'
         ) q", files::CLEAN,
    ))
    .fetch_one(db)
    .await?)
}

// Bound the work per cleanup slot even after a long shutdown. Use the event
// time so offline delivery does not extend the retention period.
async fn prune_frontend_events(c: &mut sqlx::PgConnection) -> Result<u64> {
    Ok(sqlx::query(
        "DELETE FROM nwu_frontend_events WHERE id IN (
            SELECT id FROM nwu_frontend_events
            WHERE occurred_at < now() - interval '30 days'
            ORDER BY occurred_at LIMIT 2000
        )",
    )
    .execute(c)
    .await?
    .rows_affected())
}

/// Persist the last successful UTC slot, so restarting cron catches up missed work.
/// The dedicated connection closes on cancellation, releasing its advisory lock.
pub async fn scheduled(app: &App, force: bool) -> Result<()> {
    let mut c = app.db.acquire().await?;
    c.close_on_drop();
    if !sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(854733167)")
        .fetch_one(&mut *c)
        .await?
    {
        return Ok(());
    }
    let mode = env("FILE_STORAGE_MODE", "local");
    let mut failed = false;
    for (job, period, offset) in [
        ("semester", 86400, 0),
        ("upload", 86400, 11700),
        ("cleanup", 600, 0),
        ("mirror", 300, 0),
        ("usage", 900, 0),
        ("upload-delete", 600, 0),
    ] {
        if job == "mirror" && mode != "mirror"
            || matches!(job, "usage" | "upload-delete") && mode == "local"
        {
            continue;
        }
        let slot = (Utc::now().timestamp() + 8 * 3600 - offset) / period;
        if !force
            && sqlx::query_scalar::<_, i64>("SELECT slot FROM nwu_schedule WHERE name=$1")
                .bind(job)
                .fetch_optional(&mut *c)
                .await?
                == Some(slot)
        {
            continue;
        }
        let result:Result<()>=async{
            match job{
                "semester"=>community::ensure_semesters(&app.db,number("SEMESTER_START_YEAR",2017) as i32).await?,
                "upload"=>files::cleanup_submissions(app).await?,
                "upload-delete"=>files::sweep_remote(app).await?,
                "mirror"=>storage::run(app,&["drain".into()]).await?,
                "usage"=>storage::run(app,&["usage".into(),"--notify".into()]).await?,
                _=>{
                    for table in ["nwu_sessions","nwu_actions","nwu_captcha","nwu_proofs","nwu_limit","nwu_login_state","nwu_ceremonies","resource_capability"]{
                        sqlx::query(&format!("DELETE FROM {table} WHERE expires_at<=now()")).execute(&mut *c).await?;
                    }
                    sqlx::query("DELETE FROM resource_gate WHERE accepted_at < now()-$1::bigint*interval '1 second'").bind(number("RESOURCE_DOWNLOAD_DEDUPE_TTL",300)).execute(&mut *c).await?;
                    sqlx::query("DELETE FROM common_r2downloadwindow WHERE minute < floor(extract(epoch from now())/60)-5").execute(&mut *c).await?;
                    prune_frontend_events(&mut c).await?;
                }
            }
            Ok(())
        }.await;
        if let Err(error) = result {
            tracing::error!(job, cause=%crate::diagnostics::causes(error.as_ref()), "scheduled job failed");
            failed = true;
            continue;
        }
        sqlx::query("INSERT INTO nwu_schedule(name,slot) VALUES($1,$2) ON CONFLICT(name) DO UPDATE SET slot=excluded.slot").bind(job).bind(slot).execute(&mut *c).await?;
    }
    ensure!(!failed, "scheduled job failed");
    Ok(())
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn monitoring_cleanup_is_bounded_and_preserves_the_cutoff() -> Result<()> {
    let app = crate::testing::with_temp_tables(&["nwu_frontend_events"]).await?;
    let mut tx = app.db.begin().await?;
    sqlx::query(
        "INSERT INTO nwu_frontend_events (id, occurred_at, release, page, browser, kind, ms)
         SELECT gen_random_uuid(), now() - interval '30 days' - n * interval '1 second',
                'unknown', '/', 'Other', 'load', 20 FROM generate_series(-1, 2001) n",
    )
    .execute(&mut *tx)
    .await?;
    assert_eq!(prune_frontend_events(&mut tx).await?, 2000);
    assert_eq!(prune_frontend_events(&mut tx).await?, 1);
    assert_eq!(prune_frontend_events(&mut tx).await?, 0);
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM nwu_frontend_events WHERE occurred_at >= now() - interval '30 days'",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(kept, 2);
    tx.rollback().await?;
    Ok(())
}
