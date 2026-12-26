//! A publication and its result outbox entries commit in the same transaction.
//! Acquire owner, submission, job, then the shared file-edit lock in that order.
use super::*;
use sqlx::Connection;
use status::{
    MAX_RETRIES, NoticeStatus, PublicationResult, PublishStatus, READY, UploadEvent, UploadStatus,
};

mod publication;
mod receipts;
pub use receipts::recover_publication_receipts;

// A single diagnostic pass still delivers results from the job it publishes.
// The long-running worker polls the two queues independently.
pub async fn worker_step(app: &App) -> Result<bool> {
    let published = publication_step(app).await?;
    let notified = notification_step(app).await?;
    Ok(published || notified)
}

enum Step<T> {
    Idle,
    Handled,
    Claimed(T),
}

pub async fn publication_step(app: &App) -> Result<bool> {
    let (_running, stop) = tokio::sync::watch::channel(());
    publication_step_until(app, stop).await
}

pub async fn publication_step_until(
    app: &App,
    stop: tokio::sync::watch::Receiver<()>,
) -> Result<bool> {
    let ready: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT FROM common_resourcepublishjob WHERE {READY})"
    ))
    .fetch_one(&app.db)
    .await?;
    Ok(ready && matches!(stop.has_changed(), Ok(false)) && publication::publish(app, stop).await?)
}

pub async fn notification_step(app: &App) -> Result<bool> {
    let ready: bool = sqlx::query_scalar(&format!(
        "SELECT EXISTS(SELECT FROM common_resourcenotificationoutbox WHERE {READY})"
    ))
    .fetch_one(&app.db)
    .await?;
    Ok(ready
        && deliver_with(app, |message| async move {
            match message {
                Outgoing::Email {
                    address,
                    subject,
                    body,
                    html,
                } => auth::send_mail(&address, &subject, &body, &html).await,
                Outgoing::Telegram(body) => crate::send_telegram(app, &body).await,
            }
        })
        .await?)
}

pub(super) async fn enqueue(c: &mut PgConnection, id: i32, event: UploadEvent) -> Result<()> {
    let row=sqlx::query("SELECT revision,uploaded_by_id,target_path,total_size,reviewed_at,reviewed_by_id,rejection_reason,publish_error,
        coalesce((SELECT username FROM user_user WHERE id=uploaded_by_id),'匿名投稿') AS author FROM common_resourceuploadrequest WHERE id=$1")
        .bind(id).fetch_one(&mut *c).await?;
    let rev: i32 = row.try_get("revision")?;
    let owner: Option<i32> = row.try_get("uploaded_by_id")?;
    let reviewer: Option<i32> = row.try_get("reviewed_by_id")?;
    let target: &str = row.try_get("target_path")?;
    let reason: &str = row.try_get("rejection_reason")?;
    let mut key = format!("resource-upload:{id}:revision:{rev}:{}", event.as_str());
    let outcome = event.is_result();
    if outcome && owner.is_none() {
        return Ok(());
    }
    let body = match event {
        UploadEvent::Approved => format!(
            "你的资料投稿 #{id}（第 {rev} 版）已审核通过并成功发布到 {target}。\n{}",
            upload::resource_url(target)
        ),
        UploadEvent::Rejected => {
            format!("你的资料投稿 #{id}（第 {rev} 版）未通过审核，已退回修改。理由：{reason}")
        }
        UploadEvent::PublishFailed => {
            let reviewed: Option<DateTime<Utc>> = row.try_get("reviewed_at")?;
            key.push_str(&format!(
                ":review:{}",
                reviewed.map_or(0, |t| t.timestamp_micros())
            ));
            format!(
                "资料投稿 #{id} 发布失败，请在后台处理。\n错误：{}",
                row.try_get::<&str, _>("publish_error")?
            )
        }
        UploadEvent::Created | UploadEvent::Updated => format!(
            "{} #{id}\n用户：{}\n目标路径：{target}\n总大小：{}",
            if event == UploadEvent::Created {
                "收到新的资料上传请求"
            } else {
                "资料投稿已更新"
            },
            row.try_get::<&str, _>("author")?,
            display_size(row.try_get("total_size")?)
        ),
    };
    let channels: &[&str] = if outcome {
        &["site_message", "email"]
    } else {
        &["telegram"]
    };
    let subject = if outcome {
        format!("{} 资料投稿审核结果", env("WEBSITE_NAME", "本站"))
    } else {
        String::new()
    };
    let snapshot = if outcome {
        json!({"id":id,"revision":rev,"result":event.as_str(),"target_path":target,"rejection_reason":reason})
    } else {
        json!({})
    };
    for &channel in channels {
        let group = if outcome {
            format!(
                "resource-upload:result:{}:{channel}",
                owner.unwrap_or_default()
            )
        } else {
            String::new()
        };
        sqlx::query(
            "INSERT INTO common_resourcenotificationoutbox(event_key,channel,subject,body,status,
             attempts,available_at,last_error,created_at,updated_at,recipient_id,sender_id,
             upload_request_id,aggregation_key,result_snapshot)
             VALUES($1,$2,$3,$4,$10,0,CASE WHEN $8::text='' THEN now()
               ELSE coalesce((SELECT min(available_at) FROM common_resourcenotificationoutbox
                              WHERE aggregation_key=$8 AND status=$10 AND available_at>now()),
                             now()+interval '10 minutes') END,
               '',now(),now(),$5,$6,$7,$8,$9) ON CONFLICT(event_key) DO NOTHING",
        )
        .bind(format!("{key}:{channel}"))
        .bind(channel)
        .bind(&subject)
        .bind(&body)
        .bind(owner.filter(|_| outcome))
        .bind(reviewer.filter(|_| outcome))
        .bind(id)
        .bind(group)
        .bind(&snapshot)
        .bind(NoticeStatus::Pending.as_str())
        .execute(&mut *c)
        .await?;
    }
    Ok(())
}

enum Outgoing {
    Email {
        address: String,
        subject: String,
        body: String,
        html: String,
    },
    Telegram(String),
}

struct Delivery {
    ids: Vec<i32>,
    locked_at: DateTime<Utc>,
    message: Outgoing,
}

async fn deliver_with<F: Future<Output = Result<()>>>(
    app: &App,
    send: impl FnOnce(Outgoing) -> F,
) -> Result<bool> {
    let delivery = {
        let mut conn = app.db.acquire().await?;
        match claim_notice(&mut conn).await? {
            Step::Idle => return Ok(false),
            Step::Handled => return Ok(true),
            Step::Claimed(delivery) => delivery,
        }
    };
    // No transaction or pooled connection crosses the external send. Keep
    // the total timeout below the 15-minute crash recovery threshold.
    let sent = matches!(
        tokio::time::timeout(Duration::from_secs(120), send(delivery.message)).await,
        Ok(Ok(()))
    );
    let mut tx = app.db.begin().await?;
    let owned = sqlx::query_scalar::<_, i32>(
        "SELECT id FROM common_resourcenotificationoutbox
         WHERE id=ANY($1) AND status=$3 AND locked_at=$2 ORDER BY id FOR UPDATE",
    )
    .bind(&delivery.ids)
    .bind(delivery.locked_at)
    .bind(NoticeStatus::Processing.as_str())
    .fetch_all(&mut *tx)
    .await?;
    if owned != delivery.ids {
        tracing::warn!("lost notification claim before acknowledgement");
        return Ok(true);
    }
    if sent {
        mark_sent(&mut tx, &delivery.ids).await?;
    } else {
        retry_notices(&mut tx, &delivery.ids).await?;
    }
    tx.commit().await?;
    Ok(true)
}

async fn retry_notices(conn: &mut PgConnection, ids: &[i32]) -> Result<()> {
    sqlx::query(
        "UPDATE common_resourcenotificationoutbox SET attempts=attempts+1,
         status=CASE WHEN attempts>=$2 THEN $3::text ELSE $4::text END,
         last_error='通知发送失败',locked_at=NULL,
         available_at=now()+((ARRAY[1,5,15,60,360])[least(attempts+1,5)])*interval '1 minute',
         updated_at=now() WHERE id=ANY($1)",
    )
    .bind(ids)
    .bind(MAX_RETRIES)
    .bind(NoticeStatus::Failed.as_str())
    .bind(NoticeStatus::Retry.as_str())
    .execute(conn)
    .await?;
    Ok(())
}

async fn mark_sent(conn: &mut PgConnection, ids: &[i32]) -> Result<()> {
    let updated = sqlx::query("UPDATE common_resourcenotificationoutbox
        SET status=$2,sent_at=now(),body=CASE WHEN event_key LIKE 'operator:%' THEN '' ELSE body END,
        last_error='',locked_at=NULL,updated_at=now() WHERE id=ANY($1)")
        .bind(ids).bind(NoticeStatus::Sent.as_str()).execute(conn).await?;
    if updated.rows_affected() != ids.len() as u64 {
        return Err(unavailable());
    }
    Ok(())
}

async fn claim_notice(conn: &mut PgConnection) -> Result<Step<Delivery>> {
    let mut tx = conn.begin().await?;
    let next = sqlx::query_as::<_, (i32, String, String, Option<i32>)>(&format!(
        "SELECT id,aggregation_key,channel,recipient_id FROM common_resourcenotificationoutbox
         WHERE {READY} ORDER BY available_at,id LIMIT 1"
    ))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((id, key, channel, recipient)) = next else {
        return Ok(Step::Idle);
    };
    let locked: bool =
        sqlx::query_scalar("SELECT pg_try_advisory_xact_lock(hashtextextended($1,3))")
            .bind(if key.is_empty() {
                format!("notice-{id}")
            } else {
                key.clone()
            })
            .fetch_one(&mut *tx)
            .await?;
    if !locked {
        return Ok(Step::Idle);
    }
    // An imported batch key alone must never authorize mixing recipients.
    let rows=sqlx::query_as::<_,notice::Notice>(&format!("SELECT id,event_key,channel,recipient_id,subject,body,result_snapshot FROM common_resourcenotificationoutbox WHERE {READY}
        AND channel=$3 AND recipient_id IS NOT DISTINCT FROM $4
        AND (id=$1 OR ($2::text<>'' AND aggregation_key=$2 AND channel IN ('site_message','email')))
        ORDER BY id LIMIT 50 FOR UPDATE SKIP LOCKED"))
        .bind(id).bind(&key).bind(channel).bind(recipient).fetch_all(&mut *tx).await?;
    let Some(first) = rows.first() else {
        return Ok(Step::Idle);
    };
    let ids = rows.iter().map(|n| n.id).collect::<Vec<_>>();
    let rendered = (!key.is_empty() && first.channel != "telegram").then(|| notice::batch(&rows));
    let (subject, body, html) = match &rendered {
        Some((subject, body, html)) => (subject.as_str(), body.as_str(), html.as_str()),
        None => (first.subject.as_str(), first.body.as_str(), ""),
    };
    let message = match first.channel.as_str() {
        "site_message" => {
            let mut keys = rows
                .iter()
                .map(|n| n.event_key.as_str())
                .collect::<Vec<_>>();
            keys.sort_unstable();
            let dedupe = format!("resource-upload:result-batch:{}", digest(keys.join("\n")));
            let payload = json!({"title":subject,"content":body,"datetime":Utc::now()});
            // Keep the claim locks outside the savepoint. If acknowledgement
            // fails, roll back the notice and record backoff on the same rows.
            let mut sp = tx.begin().await?;
            let sent = async {
                sqlx::query("INSERT INTO common_notification(kind,payload,dedupe_key,recipient_id,created_at,updated_at) VALUES('system',$1,$2,$3,now(),now()) ON CONFLICT(dedupe_key) DO NOTHING")
                    .bind(payload).bind(dedupe).bind(first.recipient_id).execute(&mut *sp).await?;
                mark_sent(&mut sp, &ids).await
            }.await;
            if sent.is_ok() {
                sp.commit().await?;
            } else {
                sp.rollback().await?;
            }
            if sent.is_err() {
                retry_notices(&mut tx, &ids).await?;
            }
            tx.commit().await?;
            return Ok(Step::Handled);
        }
        "email" => {
            let address = sqlx::query_scalar::<_, String>(
                "SELECT coalesce(nullif(email,''),college_email,'') FROM user_user WHERE id=$1",
            )
            .bind(first.recipient_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or_default();
            (!address.is_empty()).then(|| Outgoing::Email {
                address,
                subject: subject.to_owned(),
                body: body.to_owned(),
                html: html.to_owned(),
            })
        }
        "telegram" => Some(Outgoing::Telegram(body.to_owned())),
        _ => None,
    };
    let Some(message) = message else {
        retry_notices(&mut tx, &ids).await?;
        tx.commit().await?;
        return Ok(Step::Handled);
    };
    // One database timestamp identifies the whole batch, including a retry
    // reclaimed after a previous worker stopped responding.
    let locked_at = sqlx::query_scalar("SELECT clock_timestamp()")
        .fetch_one(&mut *tx)
        .await?;
    let update = sqlx::query(
        "UPDATE common_resourcenotificationoutbox SET status=$3,
        locked_at=$2,updated_at=now() WHERE id=ANY($1)",
    )
    .bind(&ids)
    .bind(locked_at)
    .bind(NoticeStatus::Processing.as_str())
    .execute(&mut *tx)
    .await?;
    if update.rows_affected() != ids.len() as u64 {
        return Err(unavailable());
    }
    tx.commit().await?;
    Ok(Step::Claimed(Delivery {
        ids,
        locked_at,
        message,
    }))
}

// The filename binds the hidden inode to this job and staged source. The
// database receipt, target path and file digest are committed together.
pub(super) fn receipt(id: i32, revision: i32, item: &Source, path: &str) -> String {
    let token = digest(format!("{id}:{revision}:{}:{}:{path}", item.id, item.key()));
    join(parent(path), &format!(".nwu-publish-{token}"))
}

pub async fn clean(app: &App, id: i32) -> Result<()> {
    let mut tx = app.db.begin().await?;
    let Some(revision) = sqlx::query_scalar::<_, i32>(&format!(
        "SELECT revision FROM common_resourceuploadrequest WHERE id=$1 AND {CLEAN} FOR UPDATE SKIP LOCKED"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(());
    };
    let pending = detach(&mut tx, id, revision).await?;
    tx.commit().await?;
    // Cron handles all remote deletes in a separate bounded pass.
    discard_local(app, pending).await?;
    Ok(())
}

async fn detach(c: &mut PgConnection, id: i32, revision: i32) -> Result<Vec<String>> {
    let mut pending = Vec::new();
    for item in sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&mut *c)
        .await?
    {
        if !remote() && !item.published_path.is_empty() && store::safe(&item.published_path) {
            let marker = receipt(id, revision, &item, &item.published_path);
            // Save the original link name, but look up its directory at deletion
            // time: an administrator may rename the folder after this commit.
            pending.push(format!("receipt/{}/{}", item.id, name(&marker)));
        }
        if !item.key().is_empty() {
            pending.push(item.key().to_owned());
        }
    }
    // Detach and journal every source together. Even a lost COMMIT reply must
    // leave either intact originals or a durable, idempotent deletion request.
    sqlx::query(
        "INSERT INTO pending_cleanup(key,created_at)
         SELECT unnest($1::text[]),now()-interval '25 hours' ON CONFLICT DO NOTHING",
    )
    .bind(&pending)
    .execute(&mut *c)
    .await?;
    sqlx::query(
        "UPDATE common_resourceuploadfile SET file='',staging_key=NULL WHERE upload_request_id=$1",
    )
    .bind(id)
    .execute(&mut *c)
    .await?;
    sqlx::query("UPDATE common_resourceuploadrequest SET files_deleted_at=now(),updated_at=now() WHERE id=$1").bind(id).execute(c).await?;
    Ok(pending)
}

// Local receipts would prevent storage verification after a clean shutdown.
// Never put them behind an R2 call or cancel them on an ordinary stop.
async fn discard_local(app: &App, keys: Vec<String>) -> Result<Vec<String>> {
    let (remote, local) = keys.into_iter().partition(|key| r2::pending(key));
    discard_batch(app, local).await?;
    Ok(remote)
}

async fn remove_receipt(c: &mut PgConnection, key: &str) -> Result<()> {
    let (id, marker) = key.split_once('/').ok_or_else(unavailable)?;
    let id = id.parse::<i32>().map_err(|_| unavailable())?;
    if !marker
        .strip_prefix(".nwu-publish-")
        .is_some_and(|hash| r2::valid_hex(hash, 64))
    {
        return Err(unavailable());
    }
    sqlx::query("SELECT pg_advisory_xact_lock_shared(854733162)")
        .execute(&mut *c)
        .await?;
    let path: String = sqlx::query_scalar(
        "SELECT f.published_path FROM common_resourceuploadfile f
         JOIN common_resourceuploadrequest r ON r.id=f.upload_request_id
         WHERE f.id=$1 AND f.file='' AND f.staging_key IS NULL AND f.published_path<>''
           AND r.status=$2 AND r.files_deleted_at IS NOT NULL",
    )
    .bind(id)
    .bind(UploadStatus::Approved.as_str())
    .fetch_one(c)
    .await?;
    receipts::unlink_linked(&path, marker)
}

// Fresh random staging keys can be attached only while the journal row
// is less than 24 hours old. Lock it briefly to serialize with attachment.
// A repeated DELETE after interruption is safe (404 is also success).
async fn discard(app: &App, key: &str) -> Result<()> {
    if r2::pending(key) {
        let eligible = sqlx::query(
            "SELECT key FROM pending_cleanup
            WHERE key=$1 AND created_at<now()-interval '24 hours'
            AND NOT EXISTS(SELECT FROM common_resourceuploadfile WHERE staging_key=$1 OR file=$1)
            FOR UPDATE SKIP LOCKED",
        )
        .bind(key)
        .fetch_optional(&app.db)
        .await?;
        if eligible.is_some() {
            r2::delete_pending(app, key).await?;
            sqlx::query(
                "DELETE FROM pending_cleanup WHERE key=$1 AND created_at<now()-interval '24 hours'",
            )
            .bind(key)
            .execute(&app.db)
            .await?;
        }
        return Ok(());
    }
    let mut tx = app.db.begin().await?;
    if sqlx::query(
        "DELETE FROM pending_cleanup WHERE key=$1 AND created_at<now()-interval '24 hours'
          AND NOT EXISTS(SELECT 1 FROM common_resourceuploadfile WHERE staging_key=$1 OR file=$1)",
    )
    .bind(key)
    .execute(&mut *tx)
    .await?
    .rows_affected()
        == 1
    {
        if let Some(receipt) = key.strip_prefix("receipt/") {
            remove_receipt(&mut tx, receipt).await?;
        } else {
            upload::erase(&mut tx, key).await?;
        }
    }
    tx.commit().await?;
    Ok(())
}

pub(super) async fn abandon(app: &App, keys: &[&str]) -> Result<()> {
    // A successful submission removes its journal rows in the same transaction
    // as the new file references. A lost commit response cannot recreate them.
    let abandoned: Vec<String> = sqlx::query_scalar(
        "UPDATE pending_cleanup SET created_at=now()-interval '25 hours'
         WHERE key=ANY($1) RETURNING key",
    )
    .bind(keys)
    .fetch_all(&app.db)
    .await?;
    discard_batch(app, abandoned).await
}

async fn discard_batch(app: &App, keys: Vec<String>) -> Result<()> {
    let mut result = Ok(());
    for key in keys {
        if let Err(error) = discard(app, &key).await {
            result = Err(error);
        }
    }
    result
}

// Advance past failed or still-referenced keys, even if a whole page is stuck.
// Retry on the next scheduled sweep. Never change created_at to defer a failed
// deletion: that would make an expired key eligible for attachment again.
async fn sweep_pending(app: &App) -> Result<()> {
    let cutoff: DateTime<Utc> = sqlx::query_scalar("SELECT now()-interval '24 hours'")
        .fetch_one(&app.db)
        .await?;
    let mut cursor = None;
    loop {
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT key FROM pending_cleanup WHERE created_at<$1 AND key NOT LIKE 'pending/v1/%'
             AND ($2::text IS NULL OR key>$2) ORDER BY key LIMIT 100",
        )
        .bind(cutoff)
        .bind(&cursor)
        .fetch_all(&app.db)
        .await?;
        cursor = keys.last().cloned();
        if cursor.is_none() {
            return Ok(());
        }
        if discard_batch(app, keys).await.is_err() {
            tracing::warn!("local staged file cleanup deferred until next sweep");
        }
    }
}

pub(crate) async fn sweep_remote(app: &App) -> Result<()> {
    remote_pass(app, Duration::from_secs(15), Duration::from_secs(5)).await
}

async fn cleanup_tx(app: &App) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = app.db.begin().await?;
    // Also bound server-side work if the caller drops a pending SQL future.
    sqlx::query("SET LOCAL statement_timeout='2s'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn remote_pass(app: &App, budget: Duration, per_key: Duration) -> Result<()> {
    let deadline = tokio::time::Instant::now() + budget;
    // Include pool waits in the deadline and reserve time to save progress.
    let deletes_until = deadline - (budget / 8).min(Duration::from_secs(2));
    tokio::time::timeout_at(deadline, remote_page(app, deletes_until, per_key))
        .await
        .map_err(|_| unavailable())?
}

async fn remote_page(
    app: &App,
    deletes_until: tokio::time::Instant,
    per_key: Duration,
) -> Result<()> {
    // Use a circular ordering and remember the last attempted position across
    // restarts. Advancing created_at instead could reopen an expired upload.
    // Page the journal first. discard() rechecks age and both references for
    // each visited key, so an entirely referenced page also advances the cursor.
    let mut tx = cleanup_tx(app).await?;
    let rows: Vec<(String, i64)> = sqlx::query_as(
        "WITH due AS (
             SELECT key,hashtextextended(key,0) AS pos FROM pending_cleanup
             WHERE key LIKE 'pending/v1/%' AND created_at<now()-interval '24 hours'
         ) SELECT key,pos FROM due
         ORDER BY pos <= (SELECT slot FROM nwu_schedule WHERE name='upload-delete-cursor'),
                  pos,key LIMIT 100",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    let mut cursor = None;
    let mut failed = 0;
    for (key, pos) in rows {
        // Never advance past a key with a truncated attempt. Otherwise the
        // same slow predecessors can leave it only milliseconds on every lap.
        let until = tokio::time::Instant::now() + per_key;
        if until > deletes_until {
            break;
        }
        if !matches!(
            tokio::time::timeout_at(until, discard(app, &key)).await,
            Ok(Ok(()))
        ) {
            failed += 1;
        }
        cursor = Some(pos);
    }
    if let Some(pos) = cursor {
        let mut tx = cleanup_tx(app).await?;
        sqlx::query(
            "INSERT INTO nwu_schedule(name,slot) VALUES('upload-delete-cursor',$1)
             ON CONFLICT(name) DO UPDATE SET slot=excluded.slot",
        )
        .bind(pos)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
    }
    if failed > 0 {
        tracing::warn!(failed, "private staging deletes deferred until next sweep");
    }
    Ok(())
}

async fn orphans(app: &App) -> Result<()> {
    if !guest_root().is_dir() {
        return Ok(());
    }
    let mut batches = tokio::fs::read_dir(guest_root()).await?;
    while let Some(dir) = batches.next_entry().await? {
        let batch = dir.file_name().to_string_lossy().to_string();
        if !dir.file_type().await?.is_dir()
            || upload::batch_size(&batch).is_none()
            || dir
                .metadata()
                .await?
                .modified()?
                .elapsed()
                .unwrap_or_default()
                < Duration::from_secs(86400)
        {
            continue;
        }
        // An upload can still be receiving data long after the directory
        // itself was last modified. Lock the same file across processes, then
        // check the marker's age and committed references in that order.
        let marker = format!("/{batch}/.receiving");
        let guard = match store::open(&guest_root(), &marker) {
            Ok(file) => {
                match file.try_lock() {
                    Ok(()) => {}
                    Err(std::fs::TryLockError::WouldBlock) => continue,
                    Err(std::fs::TryLockError::Error(error)) => return Err(error.into()),
                }
                if file.metadata()?.modified()?.elapsed().unwrap_or_default()
                    < Duration::from_secs(86400)
                {
                    continue;
                }
                Some(file)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM common_resourceuploadfile WHERE staging_key LIKE $1)",
        )
        .bind(format!("{batch}/%"))
        .fetch_one(&app.db)
        .await?;
        if live {
            // A process can die after COMMIT but before removing this flag.
            if guard.is_some() {
                let _ = store::unlink(&guest_root(), &marker);
            }
            continue;
        }
        let mut children = tokio::fs::read_dir(dir.path()).await?;
        while let Some(child) = children.next_entry().await? {
            let n = child.file_name().to_string_lossy().to_string();
            if n == ".receiving" || r2::valid_hex(&n, 32) {
                let _ = store::unlink(&guest_root(), &format!("/{batch}/{n}"));
            }
        }
        let _ = tokio::fs::remove_dir(dir.path()).await;
    }
    Ok(())
}
pub async fn cleanup(app: &App) -> Result<()> {
    cleanup_submissions(app).await?;
    sweep_remote(app).await
}

pub(crate) async fn cleanup_submissions(app: &App) -> Result<()> {
    sqlx::query("DELETE FROM resource_capability WHERE expires_at<=now()")
        .execute(&app.db)
        .await?;
    sqlx::query(
        "DELETE FROM resource_gate WHERE accepted_at<=now()-$1::bigint*interval '1 second'",
    )
    .bind(number("RESOURCE_DOWNLOAD_DEDUPE_TTL", 300))
    .execute(&app.db)
    .await?;
    sqlx::query("DELETE FROM common_r2downloadwindow WHERE minute<$1")
        .bind(Utc::now().timestamp() / 60 - 2)
        .execute(&app.db)
        .await?;
    // Sweep old requests before issuing new ones, so failures in clean()
    // are not retried twice in the same cron pass.
    sweep_pending(app).await?;
    let mut cursor = 0i32;
    loop {
        let ids:Vec<i32>=sqlx::query_scalar(&format!("SELECT id FROM common_resourceuploadrequest WHERE id>$1 AND {CLEAN} ORDER BY id LIMIT 100")).bind(cursor).fetch_all(&app.db).await?;
        if ids.is_empty() {
            break;
        }
        for id in ids {
            cursor = id;
            if clean(app, id).await.is_err() {
                tracing::warn!(id, "cannot remove staged source")
            }
        }
    }
    orphans(app).await
}

#[cfg(test)]
mod delivery_tests;

#[cfg(test)]
mod cleanup_tests;

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn result_delivery_keeps_events_scoped_and_retries_missing_recipient() -> anyhow::Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    sqlx::raw_sql(r#"
        CREATE TEMP TABLE common_resourcenotificationoutbox (LIKE public.common_resourcenotificationoutbox INCLUDING DEFAULTS);
        CREATE TEMP TABLE common_notification (LIKE public.common_notification INCLUDING IDENTITY INCLUDING INDEXES);
        INSERT INTO common_resourcenotificationoutbox(id,event_key,channel,recipient_id,body,result_snapshot,subject,aggregation_key,status,attempts,available_at,last_error,created_at,updated_at)
        SELECT id,k,ch,u,b,s::jsonb,'','same','pending',0,now(),'',now(),now() FROM (VALUES
        (1,'notice:rejected:site_message','site_message',1,'历史理由','{}'),
        (2,'notice:approved:site_message','site_message',1,'未分版','{"id":4,"revision":2,"result":"approved","target_path":"/new"}'),
        (3,'other','site_message',2,'其他收件人','{}'),
        (4,'email','email',1,'仅邮件','{}'),
        (5,'missing','site_message',NULL,'无收件人','{}')) AS t(id,k,ch,u,b,s);
    "#).execute(&mut *tx).await?;
    assert!(matches!(claim_notice(&mut tx).await?, Step::Handled));
    let msg: String = sqlx::query_scalar(
        "SELECT payload->>'content' FROM common_notification WHERE recipient_id=1",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert!(
        msg.contains("历史理由") && msg.contains("#4（第 2 版） 已审核通过并成功发布到 /new。")
    );
    assert!(!msg.contains("其他收件人") && !msg.contains("仅邮件"));
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox WHERE status='pending'",
    )
    .fetch_one(&mut *tx)
    .await?;
    assert_eq!(pending, 3);
    sqlx::query("UPDATE common_resourcenotificationoutbox SET available_at=now()-interval '1 day' WHERE id=5").execute(&mut *tx).await?;
    assert!(matches!(claim_notice(&mut tx).await?, Step::Handled));
    let retried: bool = sqlx::query_scalar("SELECT status='retry' AND attempts=1 AND available_at>now() FROM common_resourcenotificationoutbox WHERE id=5").fetch_one(&mut *tx).await?;
    assert!(retried);
    tx.rollback().await?;
    Ok(())
}
