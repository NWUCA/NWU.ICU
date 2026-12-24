//! A publication and its result outbox entries commit in the same transaction.
//! Acquire owner, submission, job, then the shared file-edit lock in that order.
use super::*;
use sqlx::Connection;

pub async fn worker_step(app: &App) -> Result<bool> {
    // Only reserve connections and open transactions when a queue has work.
    let (has_jobs, has_notices): (bool, bool) = sqlx::query_as(&format!(
        "SELECT EXISTS(SELECT FROM common_resourcepublishjob WHERE {READY}),
          EXISTS(SELECT FROM common_resourcenotificationoutbox WHERE {READY})"
    ))
    .fetch_one(&app.db)
    .await?;
    let published = has_jobs && publish(app).await?;
    let notified = (has_notices || published) && deliver(app).await?;
    Ok(published || notified)
}
pub async fn enqueue(c: &mut PgConnection, id: i32, event: &str) -> Result<()> {
    let row=sqlx::query("SELECT revision,uploaded_by_id,target_path,total_size,reviewed_at,reviewed_by_id,rejection_reason,publish_error,
        coalesce((SELECT username FROM user_user WHERE id=uploaded_by_id),'匿名投稿') AS author FROM common_resourceuploadrequest WHERE id=$1")
        .bind(id).fetch_one(&mut *c).await?;
    let rev: i32 = row.try_get("revision")?;
    let owner: Option<i32> = row.try_get("uploaded_by_id")?;
    let reviewer: Option<i32> = row.try_get("reviewed_by_id")?;
    let target: &str = row.try_get("target_path")?;
    let reason: &str = row.try_get("rejection_reason")?;
    let mut key = format!("resource-upload:{id}:revision:{rev}:{event}");
    let outcome = matches!(event, "approved" | "rejected");
    if outcome && owner.is_none() {
        return Ok(());
    }
    let body = match event {
        "approved" => format!(
            "你的资料投稿 #{id}（第 {rev} 版）已审核通过并成功发布到 {target}。\n{}",
            upload::resource_url(target)
        ),
        "rejected" => {
            format!("你的资料投稿 #{id}（第 {rev} 版）未通过审核，已退回修改。理由：{reason}")
        }
        "publish_failed" => {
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
        _ => format!(
            "{} #{id}\n用户：{}\n目标路径：{target}\n总大小：{}",
            if event == "created" {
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
        json!({"id":id,"revision":rev,"result":event,"target_path":target,"rejection_reason":reason})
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
        sqlx::query("INSERT INTO common_resourcenotificationoutbox(event_key,channel,subject,body,status,attempts,available_at,last_error,created_at,updated_at,recipient_id,sender_id,upload_request_id,aggregation_key,result_snapshot)
            VALUES($1,$2,$3,$4,'pending',0,CASE WHEN $8::text='' THEN now() ELSE coalesce((SELECT min(available_at) FROM common_resourcenotificationoutbox WHERE aggregation_key=$8 AND status='pending' AND available_at>now()),now()+interval '10 minutes') END,
            '',now(),now(),$5,$6,$7,$8,$9) ON CONFLICT(event_key) DO NOTHING")
            .bind(format!("{key}:{channel}")).bind(channel).bind(&subject).bind(&body)
            .bind(owner.filter(|_|outcome)).bind(reviewer.filter(|_|outcome)).bind(id).bind(group).bind(&snapshot).execute(&mut *c).await?;
    }
    Ok(())
}

const READY: &str = "((status IN ('pending','retry') AND available_at<=now()) OR
    (status='processing' AND (locked_at IS NULL OR locked_at<now()-interval '15 minutes')))";
async fn deliver(app: &App) -> Result<bool> {
    let mut conn = app.db.acquire().await?;
    deliver_next(app, &mut conn).await
}

async fn deliver_next(app: &App, conn: &mut PgConnection) -> Result<bool> {
    let mut tx = conn.begin().await?;
    let Some((id,key,channel,recipient))=sqlx::query_as::<_,(i32,String,String,Option<i32>)>(&format!("SELECT id,aggregation_key,channel,recipient_id FROM common_resourcenotificationoutbox WHERE {READY} ORDER BY available_at,id LIMIT 1"))
        .fetch_optional(&mut *tx).await? else{return Ok(false)};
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
        return Ok(false);
    }
    // An imported batch key alone must never authorize mixing recipients.
    let rows=sqlx::query_as::<_,notice::Notice>(&format!("SELECT id,event_key,channel,recipient_id,subject,body,result_snapshot FROM common_resourcenotificationoutbox WHERE {READY}
        AND channel=$3 AND recipient_id IS NOT DISTINCT FROM $4
        AND (id=$1 OR ($2::text<>'' AND aggregation_key=$2 AND channel IN ('site_message','email')))
        ORDER BY id LIMIT 50 FOR UPDATE SKIP LOCKED"))
        .bind(id).bind(&key).bind(channel).bind(recipient).fetch_all(&mut *tx).await?;
    let Some(first) = rows.first() else {
        return Ok(false);
    };
    let ids = rows.iter().map(|n| n.id).collect::<Vec<_>>();
    let rendered = (!key.is_empty() && first.channel != "telegram").then(|| notice::batch(&rows));
    let (subject, body, html) = match &rendered {
        Some((subject, body, html)) => (subject.as_str(), body.as_str(), html.as_str()),
        None => (first.subject.as_str(), first.body.as_str(), ""),
    };
    let send = match first.channel.as_str() {
        "site_message" => {
            let mut keys = rows
                .iter()
                .map(|n| n.event_key.as_str())
                .collect::<Vec<_>>();
            keys.sort_unstable();
            let dedupe = format!("resource-upload:result-batch:{}", digest(keys.join("\n")));
            let payload = json!({"title":subject,"content":body,"datetime":Utc::now()});
            let mut sp = tx.begin().await?;
            let sent=sqlx::query("INSERT INTO common_notification(kind,payload,dedupe_key,recipient_id,created_at,updated_at) VALUES('system',$1,$2,$3,now(),now()) ON CONFLICT(dedupe_key) DO NOTHING")
                .bind(payload).bind(dedupe).bind(first.recipient_id).execute(&mut *sp).await;
            if sent.is_ok() {
                sp.commit().await?;
                Ok(())
            } else {
                sp.rollback().await?;
                Err(unavailable())
            }
        }
        "email" => {
            let address = sqlx::query_scalar::<_, String>(
                "SELECT coalesce(nullif(email,''),college_email,'') FROM user_user WHERE id=$1",
            )
            .bind(first.recipient_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or_default();
            if address.is_empty() {
                Err(unavailable())
            } else {
                auth::send_mail(&address, subject, body, html).await
            }
        }
        "telegram" => crate::send_telegram(app, body).await,
        _ => Err(unavailable()),
    };
    let statement = if send.is_ok() {
        "UPDATE common_resourcenotificationoutbox SET status='sent',sent_at=now(),body=CASE WHEN event_key LIKE 'operator:%' THEN '' ELSE body END,last_error='',locked_at=NULL,updated_at=now() WHERE id=ANY($1)"
    } else {
        "UPDATE common_resourcenotificationoutbox SET attempts=attempts+1,status=CASE WHEN attempts>=4 THEN 'failed' ELSE 'retry' END,last_error='通知发送失败',locked_at=NULL,
        available_at=now()+((ARRAY[1,5,15,60,360])[least(attempts+1,5)])*interval '1 minute',updated_at=now() WHERE id=ANY($1)"
    };
    sqlx::query(statement).bind(ids).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(true)
}
async fn publish(app: &App) -> Result<bool> {
    let mut tx = app.db.begin().await?;
    let candidate=sqlx::query_as::<_,(i32,i32)>(&format!("SELECT id,upload_request_id FROM (SELECT id,upload_request_id FROM common_resourcepublishjob
        WHERE {READY} ORDER BY available_at,id LIMIT 16) q WHERE pg_try_advisory_xact_lock(hashtextextended(id::text,13)) LIMIT 1")).fetch_optional(&mut *tx).await?;
    let Some((job, id)) = candidate else {
        return Ok(false);
    };
    upload::lock_owner(&mut tx, id).await?;
    let (rev, status): (i32, String) = sqlx::query_as(
        "SELECT revision,status FROM common_resourceuploadrequest WHERE id=$1 FOR UPDATE",
    )
    .bind(id)
    .fetch_one(&mut *tx)
    .await?;
    let Some((version,target,attempts))=sqlx::query_as::<_,(i32,String,i32)>(&format!("SELECT revision,target_path,attempts FROM common_resourcepublishjob WHERE id=$1 AND {READY} FOR UPDATE SKIP LOCKED")).bind(job).fetch_optional(&mut *tx).await? else{return Ok(false)};
    if status != "publishing" || version != rev {
        sqlx::query("UPDATE common_resourcepublishjob SET status='failed',last_error='投稿版本已变化',locked_at=NULL,updated_at=now() WHERE id=$1").bind(job).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(true);
    }
    let items = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    sqlx::query("SELECT pg_advisory_xact_lock(854733162)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout='16min'")
        .execute(&mut *tx)
        .await?;
    let mut changes = store::Changes::default();
    let mut sp = tx.begin().await?;
    if let Err(error) = publish_files(app, &mut sp, &target, &items, &mut changes).await {
        tracing::warn!(id,job,status=?error.status,"submission publication failed");
        drop(changes);
        sp.rollback().await?;
        let issue = "文件发布失败，请核对存储、目标文件冲突和投稿内容";
        let failed = attempts >= 4;
        sqlx::query("UPDATE common_resourcepublishjob SET attempts=attempts+1,locked_at=NULL,last_error=$2,status=CASE WHEN $3 THEN 'failed' ELSE 'retry' END,updated_at=now(),
            available_at=now()+((ARRAY[1,5,15,60,360])[least(attempts+1,5)])*interval '1 minute' WHERE id=$1")
            .bind(job).bind(issue).bind(failed).execute(&mut *tx).await?;
        sqlx::query("UPDATE common_resourceuploadrequest SET publish_error=$2,status=CASE WHEN $3 THEN 'publish_failed' ELSE 'publishing' END,updated_at=now() WHERE id=$1")
            .bind(id).bind(issue).bind(failed).execute(&mut *tx).await?;
        if failed {
            enqueue(&mut tx, id, "publish_failed").await?
        }
        tx.commit().await?;
        return Ok(true);
    }
    sp.commit().await?;
    sqlx::query("UPDATE common_resourcepublishjob SET status='succeeded',locked_at=NULL,last_error='',updated_at=now() WHERE id=$1").bind(job).execute(&mut *tx).await?;
    sqlx::query("UPDATE common_resourceuploadrequest SET status='approved',publish_error='',updated_at=now() WHERE id=$1").bind(id).execute(&mut *tx).await?;
    enqueue(&mut tx, id, "approved").await?;
    tx.commit().await?;
    changes.commit();
    browse::invalidate().await;
    if clean(app, id).await.is_err() {
        tracing::warn!(id, "staged source cleanup deferred")
    }
    Ok(true)
}
async fn existing(c: &mut PgConnection, path: &str) -> Result<Option<Entry>> {
    if remote() {
        let k = store::key(path);
        let row=sqlx::query_as::<_,(bool,i64,i64,String)>("SELECT directory,size,modified_ns,digest FROM common_storageentry WHERE token=$1 AND name=$2")
            .bind(digest(&k)).bind(k).fetch_optional(c).await?;
        return Ok(row.map(|(dir, size, ns, hash)| Entry {
            path: path.into(),
            dir,
            size,
            ns,
            hash,
        }));
    }
    match store::local_stat(path) {
        Ok(e) => Ok(Some(e)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
async fn publish_files(
    app: &App,
    c: &mut PgConnection,
    target: &str,
    items: &[Source],
    changes: &mut store::Changes,
) -> Result<()> {
    if items.is_empty() {
        return Err(invalid("files"));
    }
    for f in items {
        if !upload::valid_upload(target, &f.relative_path) {
            return Err(invalid("relative_path"));
        }
        let path = join(target, &f.relative_path);
        let mut here = String::new();
        for part in parent(&path)[1..].split('/') {
            here.push('/');
            here.push_str(part);
            match existing(c, &here).await? {
                Some(e) if !e.dir => return Err(invalid("target_path")),
                Some(_) => {}
                None => changes.mkdir(c, &here).await?,
            }
        }
        let hash = if let Some(e) = existing(c, &path).await? {
            // A crash can leave a linked local file without its SQL receipt.
            // Reuse only verified bytes and never overwrite a different object.
            if e.dir
                || e.size != f.size
                || (!f.published_path.is_empty() && f.published_path != path)
            {
                return Err(invalid("target_path"));
            }
            let hash = if let Some(source) = f.local_source()? {
                store::blocking(move || source.copy_checked(&mut io::sink())).await?
            } else {
                f.verified(app, c).await?.1
            };
            let previous = if remote() {
                e.hash
            } else {
                let source = store::LocalSource {
                    base: storage_root(),
                    path: path.clone(),
                    size: f.size,
                    expected: String::new(),
                };
                store::blocking(move || source.copy_checked(&mut io::sink())).await?
            };
            if previous != hash {
                return Err(invalid("target_path"));
            }
            store::mark(c, &store::key(&path)).await?;
            hash
        } else if !remote()
            && let Some(source) = f.local_source()?
        {
            changes
                .install(c, &path, move |out| source.copy_checked(out))
                .await?
        } else {
            let (source, hash) = f.verified(app, c).await?;
            changes
                .create(c, app, &path, &source, f.size, &hash)
                .await?;
            hash
        };
        sqlx::query("UPDATE common_resourceuploadfile SET published_path=$2,content_hash=$3,published_at=coalesce(published_at,now()) WHERE id=$1")
            .bind(f.id).bind(path).bind(hash).execute(&mut *c).await?;
    }
    Ok(())
}
const CLEAN: &str = "files_deleted_at IS NULL AND (status='approved' OR (status='rejected' AND (uploaded_by_id IS NULL OR reviewed_at<=now()-interval '30 days')))";
pub async fn clean(app: &App, id: i32) -> Result<()> {
    let mut tx = app.db.begin().await?;
    if sqlx::query(&format!(
        "SELECT id FROM common_resourceuploadrequest WHERE id=$1 AND {CLEAN} FOR UPDATE SKIP LOCKED"
    ))
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    .is_none()
    {
        return Ok(());
    }
    for item in sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?
    {
        upload::erase(app, &mut tx, item.key()).await?;
    }
    sqlx::query(
        "UPDATE common_resourceuploadfile SET file='',staging_key=NULL WHERE upload_request_id=$1",
    )
    .bind(id)
    .execute(&mut *tx)
    .await?;
    sqlx::query("UPDATE common_resourceuploadrequest SET files_deleted_at=now(),updated_at=now() WHERE id=$1").bind(id).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}
// Consume the journal entry only if the object is still unreferenced. The
// journal deletion rolls back on interruption or storage failure.
async fn discard(app: &App, key: &str) -> Result<()> {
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
        upload::erase(app, &mut tx, key).await?;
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
    for key in abandoned {
        discard(app, &key).await?;
    }
    Ok(())
}

async fn orphans(app: &App) -> Result<()> {
    let keys:Vec<String>=sqlx::query_scalar("SELECT key FROM pending_cleanup WHERE created_at<now()-interval '24 hours' ORDER BY created_at LIMIT 100").fetch_all(&app.db).await?;
    for key in keys {
        if discard(app, &key).await.is_err() {
            tracing::warn!("staged object cleanup will retry");
        }
    }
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
        let live: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM common_resourceuploadfile WHERE staging_key LIKE $1)",
        )
        .bind(format!("{batch}/%"))
        .fetch_one(&app.db)
        .await?;
        if live {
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

#[tokio::test]
async fn result_delivery_keeps_events_scoped_and_retries_missing_recipient() -> anyhow::Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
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
    assert!(deliver_next(&app, &mut tx).await?);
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
    assert!(deliver_next(&app, &mut tx).await?);
    let retried: bool = sqlx::query_scalar("SELECT status='retry' AND attempts=1 AND available_at>now() FROM common_resourcenotificationoutbox WHERE id=5").fetch_one(&mut *tx).await?;
    assert!(retried);
    tx.rollback().await?;
    Ok(())
}
