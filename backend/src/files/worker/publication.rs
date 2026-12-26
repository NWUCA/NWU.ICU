//! Claim briefly, verify and transfer immutable objects without a transaction,
//! then revalidate the exact claim and install the entire batch atomically.
use super::*;

struct Publication {
    job: i32,
    id: i32,
    revision: i32,
    owner: Option<i32>,
    target: String,
    items: Vec<Source>,
}

const LOCK_REQUEST: &str = "SELECT revision,status,uploaded_by_id,target_path
    FROM common_resourceuploadrequest WHERE id=$1 FOR UPDATE";

async fn claim_publication(app: &App) -> Result<Step<(Publication, DateTime<Utc>)>> {
    let mut tx = app.db.begin().await?;
    let candidate = sqlx::query_as::<_, (i32, i32)>(&format!(
        "SELECT id,upload_request_id FROM (
            SELECT id,upload_request_id FROM common_resourcepublishjob
            WHERE {READY} ORDER BY available_at,id LIMIT 16
        ) q WHERE pg_try_advisory_xact_lock(hashtextextended(id::text,13)) LIMIT 1"
    ))
    .fetch_optional(&mut *tx)
    .await?;
    let Some((job, id)) = candidate else {
        return Ok(Step::Idle);
    };
    upload::lock_owner(&mut tx, id).await?;
    let (rev, status, owner, requested): (i32, String, Option<i32>, String) =
        sqlx::query_as(LOCK_REQUEST)
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    let Some((version, target)) = sqlx::query_as::<_, (i32, String)>(&format!(
        "SELECT revision,target_path FROM common_resourcepublishjob
         WHERE id=$1 AND upload_request_id=$2 AND {READY} FOR UPDATE SKIP LOCKED"
    ))
    .bind(job)
    .bind(id)
    .fetch_optional(&mut *tx)
    .await?
    else {
        return Ok(Step::Idle);
    };
    if status != UploadStatus::Publishing.as_str() || version != rev || requested != target {
        sqlx::query("UPDATE common_resourcepublishjob SET status=$2,last_error='投稿版本已变化',locked_at=NULL,updated_at=now() WHERE id=$1").bind(job).bind(PublishStatus::Failed.as_str()).execute(&mut *tx).await?;
        tx.commit().await?;
        return Ok(Step::Handled);
    }
    let items = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    let locked_at = sqlx::query_scalar(
        "UPDATE common_resourcepublishjob
        SET status=$2,locked_at=clock_timestamp(),updated_at=now()
        WHERE id=$1 RETURNING locked_at",
    )
    .bind(job)
    .bind(PublishStatus::Processing.as_str())
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Step::Claimed((
        Publication {
            job,
            id,
            revision: rev,
            owner,
            target,
            items,
        },
        locked_at,
    )))
}

pub(super) async fn publish(app: &App, mut stop: tokio::sync::watch::Receiver<()>) -> Result<bool> {
    let (claim, mut stamp) = match claim_publication(app).await? {
        Step::Idle => return Ok(false),
        Step::Handled => return Ok(true),
        Step::Claimed(work) => work,
    };
    // Several large transfers may outlive the crash recovery interval. Each
    // renewal is a single conditional statement. Losing the lease cancels I/O.
    let prepared = {
        let work = prepare(app, &claim);
        tokio::pin!(work);
        loop {
            tokio::select! {
                biased;
                _ = stop.changed() => break None,
                prepared = &mut work => break Some(prepared),
                _ = tokio::time::sleep(Duration::from_secs(60)) => {
                    let next = sqlx::query_scalar("UPDATE common_resourcepublishjob
                        SET locked_at=clock_timestamp(),updated_at=now()
                        WHERE id=$1 AND status=$3 AND locked_at=$2 RETURNING locked_at")
                        .bind(claim.job).bind(stamp).bind(PublishStatus::Processing.as_str()).fetch_optional(&app.db).await?;
                    let Some(next) = next else { return Ok(true) };
                    stamp = next;
                }
            }
        }
    };
    let Some(prepared) = prepared else {
        // Preparation was dropped before reacquiring a connection. A completed
        // PUT is immutable and reusable. No visible paths have been installed.
        let released = sqlx::query(
            "UPDATE common_resourcepublishjob SET status=$3,locked_at=NULL,
             available_at=now(),updated_at=now()
             WHERE id=$1 AND status=$4 AND locked_at=$2",
        )
        .bind(claim.job)
        .bind(stamp)
        .bind(PublishStatus::Retry.as_str())
        .bind(PublishStatus::Processing.as_str())
        .execute(&app.db)
        .await?;
        if released.rows_affected() == 1 {
            tracing::info!(
                job = claim.job,
                "publication returned to queue for shutdown"
            );
        }
        return Ok(true);
    };
    // Once installation starts, always finish the commit or rollback.
    finish_publication(app, &claim, stamp, prepared, &mut stop).await
}

async fn record_result(
    c: &mut PgConnection,
    id: i32,
    outcome: PublicationResult,
    issue: &str,
) -> Result<()> {
    sqlx::query("UPDATE common_resourceuploadrequest SET publish_error=$2,status=$3,updated_at=now() WHERE id=$1")
        .bind(id).bind(issue).bind(outcome.upload.as_str()).execute(&mut *c).await?;
    if let Some(event) = outcome.event {
        enqueue(c, id, event).await?;
    }
    Ok(())
}

async fn finish_publication(
    app: &App,
    claim: &Publication,
    stamp: DateTime<Utc>,
    prepared: std::result::Result<Vec<Prepared>, PublishIssue>,
    stop: &mut tokio::sync::watch::Receiver<()>,
) -> Result<bool> {
    let (job, id, rev) = (claim.job, claim.id, claim.revision);
    let target = &claim.target;
    let mut tx = app.db.begin().await?;
    upload::lock_owner(&mut tx, id).await?;
    let request = sqlx::query_as::<_, (i32, String, Option<i32>, String)>(LOCK_REQUEST)
        .bind(id)
        .fetch_optional(&mut *tx)
        .await?;
    let attempts: Option<i32> = sqlx::query_scalar(
        "SELECT attempts FROM common_resourcepublishjob WHERE id=$1 AND upload_request_id=$2
        AND revision=$3 AND target_path=$4 AND status=$6 AND locked_at=$5 FOR UPDATE",
    )
    .bind(job)
    .bind(id)
    .bind(rev)
    .bind(target)
    .bind(stamp)
    .bind(PublishStatus::Processing.as_str())
    .fetch_optional(&mut *tx)
    .await?;
    let Some(attempts) = attempts else {
        return Ok(true);
    };
    let items = sqlx::query_as::<_, Source>(upload::SOURCES)
        .bind(id)
        .fetch_all(&mut *tx)
        .await?;
    if !matches!(request, Some((version, status, owner, path))
        if version == rev && status == UploadStatus::Publishing.as_str() && owner == claim.owner && path == *target)
        || items != claim.items
    {
        // Nothing has been installed. Let the next claim inspect current state.
        sqlx::query(
            "UPDATE common_resourcepublishjob SET status=$2,locked_at=NULL,
            available_at=now(),updated_at=now() WHERE id=$1",
        )
        .bind(job)
        .bind(PublishStatus::Retry.as_str())
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;
        return Ok(true);
    }
    sqlx::query("SELECT pg_advisory_xact_lock(854733162)")
        .execute(&mut *tx)
        .await?;
    // Local no-clobber installation and crash recovery may include a slow
    // disk copy. Never extend the transaction timeout for network transfers.
    if !remote() {
        sqlx::query("SET LOCAL idle_in_transaction_session_timeout='16min'")
            .execute(&mut *tx)
            .await?;
    }
    let mut changes = store::Changes::default();
    let mut sp = tx.begin().await?;
    let result = match prepared {
        Ok(files) => publish_files(&mut sp, claim, files, &mut changes).await,
        Err(error) => Err(error),
    };
    if let Err(error) = result {
        drop(changes);
        sp.rollback().await?;
        // A prior process may have linked files before its SQL commit. The
        // current attempt can fail even before seeing those paths. Do not
        // let a new target or rejection orphan links from the old attempt.
        let restored = remote() || withdraw_interrupted(&mut tx, id, rev, target, &items).await?;
        let (issue, conflict) = match error {
            // Only disclose the submission's own validated relative path,
            // never a server path or another user's file name.
            PublishIssue::Conflict(relative) => {
                tracing::warn!(id, job, "submission path conflict");
                (
                    format!("目标文件或上级目录存在名称冲突，未覆盖：{relative}"),
                    true,
                )
            }
            PublishIssue::Temporary(error) => {
                tracing::warn!(id,job,status=?error.status,"submission publication failed");
                ("文件发布失败，请核对存储和投稿内容".to_owned(), false)
            }
        };
        let outcome = PublicationResult::failure(attempts, conflict, restored);
        sqlx::query("UPDATE common_resourcepublishjob SET attempts=attempts+1,locked_at=NULL,last_error=$2,status=$3,updated_at=now(),
            available_at=now()+((ARRAY[1,5,15,60,360])[least(attempts+1,5)])*interval '1 minute' WHERE id=$1")
            .bind(job).bind(&issue).bind(outcome.job.as_str()).execute(&mut *tx).await?;
        record_result(&mut tx, id, outcome, &issue).await?;
        tx.commit().await?;
        return Ok(true);
    }
    sp.commit().await?;
    let outcome = PublicationResult::SUCCESS;
    sqlx::query("UPDATE common_resourcepublishjob SET status=$2,locked_at=NULL,last_error='',updated_at=now() WHERE id=$1")
        .bind(job).bind(outcome.job.as_str()).execute(&mut *tx).await?;
    record_result(&mut tx, id, outcome, "").await?;
    let pending = detach(&mut tx, id, rev).await?;
    // A lost commit reply is ambiguous. Leave the linked files in place:
    // on rollback this job can resume, on commit cleanup removes the links.
    changes.commit();
    tx.commit().await?;
    let remote = match discard_local(app, pending).await {
        Ok(keys) if keys.is_empty() => return Ok(true),
        Ok(keys) => keys,
        Err(_) => {
            tracing::warn!(id, "local publication cleanup deferred");
            return Ok(true);
        }
    };
    // Only remote staging can be deferred on shutdown. The time budget is
    // shared by the entire batch so a slow DELETE cannot stall publication.
    tokio::select! {
        biased;
        _ = stop.changed() => tracing::info!(id, "staged source cleanup deferred on shutdown"),
        result = tokio::time::timeout(Duration::from_secs(2), discard_batch(app, remote)) => {
            if !matches!(result, Ok(Ok(()))) {
                tracing::warn!(id, "staged source cleanup deferred")
            }
        }
    }
    Ok(true)
}
enum PublishIssue {
    Conflict(String),
    Temporary(ApiError),
}
impl<E: Into<ApiError>> From<E> for PublishIssue {
    fn from(value: E) -> Self {
        Self::Temporary(value.into())
    }
}

async fn withdraw_interrupted(
    c: &mut PgConnection,
    id: i32,
    revision: i32,
    target: &str,
    items: &[Source],
) -> Result<bool> {
    let mut complete = true;
    for item in items {
        // A failed legacy job may retain published_path even after undoing
        // its files. Only a receipt for *this* revision and destination can
        // authorize withdrawing a link. Never follow the old path here.
        if !upload::valid_upload(target, &item.relative_path) {
            continue;
        }
        let path = join(target, &item.relative_path);
        let marker = receipt(id, revision, item, &path);
        match store::local_stat(&marker) {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                continue;
            }
            Err(error) => {
                tracing::error!(id,file=item.id,%error,"cannot inspect publication receipt, will retry");
                complete = false;
                continue;
            }
            Ok(_) => {}
        }
        let verified = match item.local_source()? {
            Some(source) => store::blocking(move || source.copy_checked(&mut io::sink()))
                .await
                .ok(),
            // A remote private copy cannot be confirmed while rolling back.
            // Preserve the receipt in quarantine before withdrawing its link.
            None => None,
        };
        let backup = store::LocalSource {
            base: storage_root(),
            path: marker,
            size: item.size,
            expected: verified
                .clone()
                .unwrap_or_else(|| item.content_hash.clone()),
        };
        let dest = path.clone();
        let outcome = store::blocking(move || {
            if verified.is_none() {
                backup.quarantine()?;
            }
            // A different inode (even one holding identical bytes) belongs
            // to somebody else. Never remove that target or a modified file.
            let linked = match store::linked_receipt(&dest, &backup.path) {
                Ok(linked) => linked,
                Err(e) if e.kind() == io::ErrorKind::NotFound => false,
                Err(e) => return Err(e),
            };
            if linked && !backup.expected.is_empty() {
                match backup.copy_checked(&mut io::sink()) {
                    Ok(_) if store::linked_receipt(&dest, &backup.path)? => {
                        store::unlink(&backup.base, &dest)?
                    }
                    Ok(_) => {}
                    Err(e) if e.kind() == io::ErrorKind::InvalidData => {}
                    Err(e) => return Err(e),
                }
            }
            store::unlink(&backup.base, &backup.path)
        })
        .await;
        if let Err(error) = outcome {
            tracing::error!(id,file=item.id,%error,"interrupted publication rollback will retry");
            complete = false;
        } else {
            store::mark(c, &store::key(&path)).await?;
        }
    }
    Ok(complete)
}

struct Destination<'a> {
    item: &'a Source,
    path: String,
    receipt: Option<String>,
}
impl Destination<'_> {
    fn conflict(&self) -> PublishIssue {
        PublishIssue::Conflict(self.item.relative_path.clone())
    }
}

struct Plan<'a> {
    directories: Vec<&'a str>,
    resume: HashSet<i32>,
}

// Share the file edit lock with management operations. Validate every parent
// and leaf before the first PUT, including collisions between proposed paths.
// Sorted parents put ancestors first. Only list each existing directory once.
async fn preflight<'a>(
    c: &mut PgConnection,
    batch: &'a [Destination<'_>],
) -> std::result::Result<Plan<'a>, PublishIssue> {
    let mut requested = std::collections::BTreeMap::new();
    for dest in batch {
        let path = dest.path.as_str();
        for end in path
            .match_indices('/')
            .skip(1)
            .map(|(i, _)| i)
            .chain([path.len()])
        {
            let prefix = &path[..end];
            let children = requested.entry(parent(prefix)).or_insert_with(HashMap::new);
            if let Some((previous, other)) = children.insert(fold(name(prefix)), (prefix, dest))
                && (previous != prefix || previous == other.path || prefix == path)
            {
                return Err(dest.conflict());
            }
        }
    }

    let mut directories = Vec::new();
    let mut resume = HashSet::new();
    let mut existing = HashSet::from(["/"]);
    for (dir, children) in requested {
        if existing.contains(dir) {
            for entry in list(&mut *c, dir).await? {
                let Some(&(prefix, dest)) = children.get(&fold(name(&entry.path))) else {
                    continue;
                };
                let directory = prefix != dest.path;
                if prefix != entry.path || directory != entry.dir {
                    return Err(dest.conflict());
                }
                if directory {
                    existing.insert(prefix);
                    continue;
                }
                // R2 catalog entries and job state commit atomically. Only
                // local files can survive the rollback of a publication.
                let Some(marker) = &dest.receipt else {
                    return Err(dest.conflict());
                };
                let item = dest.item;
                let recorded =
                    item.published_path == prefix && r2::valid_hex(&item.content_hash, 64);
                if item.size != entry.size || !(recorded || store::linked_receipt(prefix, marker)?)
                {
                    return Err(dest.conflict());
                }
                resume.insert(item.id);
            }
        }
        for (prefix, dest) in children.values() {
            if *prefix != dest.path && !existing.contains(prefix) {
                directories.push(*prefix);
            }
        }
    }
    Ok(Plan {
        directories,
        resume,
    })
}

fn destinations(claim: &Publication) -> std::result::Result<Vec<Destination<'_>>, PublishIssue> {
    let (items, target) = (&claim.items, &claim.target);
    let (id, revision) = (claim.id, claim.revision);
    if items.is_empty() || items.len() > COUNT {
        return Err(invalid("files").into());
    }
    let mut batch = Vec::with_capacity(items.len());
    for item in items {
        if !upload::valid_upload(target, &item.relative_path) {
            return Err(invalid("relative_path").into());
        }
        let path = join(target, &item.relative_path);
        batch.push(Destination {
            receipt: (!remote()).then(|| receipt(id, revision, item, &path)),
            item,
            path,
        });
    }
    Ok(batch)
}

enum Prepared {
    Local(store::LocalSource),
    Downloaded(tempfile::TempPath, String),
    Blob {
        hash: String,
        page: Option<(&'static str, Vec<u8>)>,
    },
}

async fn prepare(
    app: &App,
    claim: &Publication,
) -> std::result::Result<Vec<Prepared>, PublishIssue> {
    let batch = destinations(claim)?;
    if remote() {
        // Avoid any PUT for an already conflicting batch. Another edit can
        // still win during I/O, so the installing transaction repeats this.
        let mut tx = app.db.begin().await?;
        sqlx::query("SELECT pg_advisory_xact_lock(854733162)")
            .execute(&mut *tx)
            .await?;
        preflight(&mut tx, &batch).await?;
        tx.commit().await?;
    }
    let mut prepared = Vec::with_capacity(batch.len());
    for dest in batch {
        let item = dest.item;
        if !remote()
            && let Some(source) = item.local_source()?
        {
            prepared.push(Prepared::Local(source));
            continue;
        }
        let (source, hash) = item.verified(app, &app.db).await?;
        if remote() {
            r2::put(app, &format!("blobs/v1/{hash}"), item.size, &source).await?;
            let page = r2::page(&source, &dest.path, item.size).await?;
            prepared.push(Prepared::Blob { hash, page });
        } else {
            prepared.push(Prepared::Downloaded(source, hash));
        }
    }
    Ok(prepared)
}

async fn publish_files(
    c: &mut PgConnection,
    claim: &Publication,
    files: Vec<Prepared>,
    changes: &mut store::Changes,
) -> std::result::Result<(), PublishIssue> {
    let batch = destinations(claim)?;
    if batch.len() != files.len() {
        return Err(unavailable().into());
    }
    let plan = preflight(c, &batch).await?;
    for dir in plan.directories {
        changes.mkdir(c, dir).await?;
    }
    for (dest, file) in batch.iter().zip(files) {
        let f = dest.item;
        let path = &dest.path;
        let hash = if plan.resume.contains(&f.id) {
            let hash = match file {
                Prepared::Local(source) => {
                    store::blocking(move || source.copy_checked(&mut io::sink())).await?
                }
                Prepared::Downloaded(_, hash) => hash,
                Prepared::Blob { .. } => return Err(dest.conflict()),
            };
            let source = store::LocalSource {
                base: storage_root(),
                path: path.clone(),
                size: f.size,
                expected: String::new(),
            };
            let previous = store::blocking(move || source.copy_checked(&mut io::sink())).await?;
            if previous != hash {
                return Err(dest.conflict());
            }
            store::mark(c, &store::key(path)).await?;
            hash
        } else if let Some(marker) = &dest.receipt {
            match file {
                Prepared::Local(source) => {
                    // Do not replace an orphaned link if its staged source has
                    // also gone missing. Failure handling will first preserve it.
                    let source = if store::local_stat(marker).is_ok() {
                        store::blocking(move || {
                            source.copy_checked(&mut io::sink())?;
                            Ok(source)
                        })
                        .await?
                    } else {
                        source
                    };
                    changes
                        .install(c, path, Some(marker.clone()), move |out| {
                            source.copy_checked(out)
                        })
                        .await?
                }
                Prepared::Downloaded(source, hash) => {
                    changes
                        .install(c, path, Some(marker.clone()), move |out| {
                            io::copy(&mut std::fs::File::open(source)?, out)?;
                            Ok(hash)
                        })
                        .await?
                }
                Prepared::Blob { .. } => return Err(unavailable().into()),
            }
        } else {
            let Prepared::Blob { hash, page } = file else {
                return Err(unavailable().into());
            };
            if f.staging_key.is_empty() && f.legacy_digest(&mut *c).await? != hash {
                return Err(unavailable().into());
            }
            store::catalog(
                c,
                &store::key(path),
                &hash,
                f.size,
                store::epoch_ns(std::time::SystemTime::now()),
                false,
            )
            .await?;
            store::write_page(c, path, &hash, page).await?;
            hash
        };
        sqlx::query("UPDATE common_resourceuploadfile SET published_path=$2,content_hash=$3,published_at=coalesce(published_at,now()) WHERE id=$1")
            .bind(f.id).bind(path).bind(hash).execute(&mut *c).await?;
    }
    Ok(())
}
