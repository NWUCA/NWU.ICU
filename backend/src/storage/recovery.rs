//! Recovery requires frozen writes. Online export reads private submissions
//! from the same PostgreSQL snapshot as the database dump.
use super::*;
use sqlx::{Connection, Executor, PgConnection};

pub(super) struct Snapshot<'a>(&'a str);

impl<'a> Snapshot<'a> {
    pub(super) fn parse(id: &'a str) -> Result<Self> {
        // SET TRANSACTION SNAPSHOT requires a string literal, not a parameter.
        // Match only the PostgreSQL 17 pg_export_snapshot() representation.
        ensure!(
            regex::Regex::new(r"\A[0-9A-F]{8}-[0-9A-F]{8}-[1-9][0-9]{0,9}\z")?.is_match(id),
            "invalid PostgreSQL snapshot ID"
        );
        Ok(Self(id))
    }

    pub(super) async fn save(
        self,
        a: &App,
        conn: &mut PgConnection,
        target: &Path,
        mode: &str,
    ) -> Result<()> {
        let mut tx = conn.begin().await?;
        // Import before any query. A large private download may exceed the
        // application's one-minute idle transaction limit between batches.
        let setup = format!(
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY;
             SET TRANSACTION SNAPSHOT '{}';
             SET LOCAL idle_in_transaction_session_timeout = '30min'",
            self.0
        );
        (&mut *tx).execute(setup.as_str()).await?;
        let authority: Option<String> =
            sqlx::query_scalar("SELECT authority FROM common_storagestate WHERE id=1")
                .fetch_optional(&mut *tx)
                .await?;
        require_authority(mode, authority.as_deref())?;
        private_staging(a, &mut tx, target, false).await?;
        tx.commit().await?;
        Ok(())
    }
}

// Publication removes the private object. Preserve the bytes, not just the
// key, so earlier database snapshots can still recover a pending submission.
pub(super) async fn private_staging(
    a: &App,
    conn: &mut PgConnection,
    target: &Path,
    restore: bool,
) -> Result<()> {
    ensure!(
        target.is_dir()
            && target.canonicalize()? == target
            && target.parent() == Some(std::env::temp_dir().canonicalize()?.as_path()),
        "use a private physical directory directly below TMPDIR"
    );
    if !restore {
        ensure!(
            target.read_dir()?.next().is_none(),
            "staging destination not empty"
        );
    }
    let mut last = i32::MIN;
    loop {
        let rows = sqlx::query_as::<_, files::Source>(
            "SELECT id,file,staging_key,original_name,relative_path,content_hash,size,published_path
             FROM common_resourceuploadfile WHERE id>$1 AND staging_key LIKE 'pending/v1/%'
             ORDER BY id LIMIT 64",
        )
        .bind(last)
        .fetch_all(&mut *conn)
        .await?;
        if rows.is_empty() {
            return Ok(());
        }
        for row in rows {
            last = row.id;
            let key = &row.staging_key;
            let name = key
                .strip_prefix("pending/v1/")
                .context("invalid staging prefix")?;
            ensure!(
                row.file.is_empty()
                    && name.len() == 32
                    && name.bytes().all(|c| c.is_ascii_hexdigit())
                    && hash_ok(&row.content_hash)
                    && row.size >= 0,
                "invalid staging record {last}"
            );
            let path = target.join(name);
            if restore {
                // Never replace a different or damaged live object. The final
                // storage prepare --verify-staging also reads back every PUT.
                let meta = path.symlink_metadata()?;
                ensure!(
                    meta.is_file() && meta.len() == row.size as u64,
                    "wrong staging file size or type"
                );
                let mut source = tokio::fs::File::open(&path).await?;
                let mut hash = Sha256::new();
                let mut buf = vec![0; 128 << 10];
                loop {
                    let n = tokio::io::AsyncReadExt::read(&mut source, &mut buf).await?;
                    if n == 0 {
                        break;
                    }
                    hash.update(&buf[..n]);
                }
                ensure!(
                    hex::encode(hash.finalize()) == row.content_hash,
                    "staging checksum mismatch"
                );
                if r2::head(a, key).await?.is_none() {
                    r2::put(a, key, row.size, &path).await?;
                }
            } else {
                let (file, _) = row.verified(a, &mut *conn).await?;
                file.persist_noclobber(path)?;
            }
        }
    }
}

pub(super) async fn staging(a: &App, conn: &mut PgConnection, verify: bool) -> Result<Value> {
    let (guest, private, missing): (i64,i64,i64) = sqlx::query_as(
        "SELECT count(*) FILTER (WHERE f.staging_key<>'' AND f.staging_key NOT LIKE 'pending/v1/%'),
                count(*) FILTER (WHERE f.staging_key LIKE 'pending/v1/%'),
                count(*) FILTER (WHERE coalesce(f.staging_key,'')='' AND f.file=''
                    AND r.status IN ('pending','publishing','publish_failed'))
         FROM common_resourceuploadfile f
         JOIN common_resourceuploadrequest r ON r.id=f.upload_request_id"
    ).fetch_one(&mut *conn).await?;
    let mut checked = 0_i64;
    if verify {
        ensure!(
            missing == 0,
            "{missing} active uploads have no source reference"
        );
        let mut last = i32::MIN;
        loop {
            let rows:Vec<files::Source> = sqlx::query_as(
                "SELECT id,file,staging_key,original_name,relative_path,content_hash,size,published_path
                 FROM common_resourceuploadfile WHERE id>$1 AND staging_key<>'' ORDER BY id LIMIT 64"
            ).bind(last).fetch_all(&mut *conn).await?;
            if rows.is_empty() {
                break;
            }
            for row in rows {
                last = row.id;
                ensure!(
                    row.file.is_empty(),
                    "ambiguous source for upload file {last}"
                );
                row.verified(a, &mut *conn)
                    .await
                    .with_context(|| format!("staged file {last} failed verification"))?;
                checked += 1;
            }
        }
        ensure!(
            checked == guest + private,
            "staged files changed during verification"
        );
    }
    Ok(
        json!({"staging_guest":guest,"staging_private":private,"staging_missing":missing,
        "staging_unverified":guest+private-checked,"staging_verified":checked}),
    )
}

pub(super) async fn require_local(a: &App) -> Result<()> {
    ensure!(
        !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM common_storagestate WHERE authority<>'local')"
        )
        .fetch_one(&a.db)
        .await?,
        "authority mismatch"
    );
    Ok(())
}

pub(super) fn local_images(items: &Index, snapshot: &Manifest) -> Result<()> {
    let mut n = 0;
    for (name, e) in items.iter().filter(|(_, e)| e.local_only) {
        ensure!(
            snapshot.get(name) == Some(&e.signature()),
            "local image absent or changed in snapshot"
        );
        n += 1;
    }
    ensure!(
        snapshot.values().flatten().count() == n,
        "unexpected files in R2 snapshot"
    );
    Ok(())
}

pub(super) async fn rebind_mirror(a: &App, tree: Tree, snapshot: &Manifest) -> Result<()> {
    let s = state(a).await?;
    ensure!(s.authority == "local", "authority mismatch");
    let items = index(a).await?;
    ensure!(
        items.len() == snapshot.len()
            && items
                .iter()
                .all(|(name, entry)| snapshot.get(name) == Some(&entry.signature())),
        "mirror catalog differs from snapshot"
    );
    bind_tree(a, tree, &s, false).await
}

pub(super) async fn prepare(
    a: &App,
    args: &[String],
    mode: &str,
    level: Verification,
) -> Result<()> {
    let manifest = if args.iter().any(|v| v == "--manifest-stdin") {
        let mut data: Value = serde_json::from_reader(std::io::stdin().lock())?;
        let files = data.as_object_mut().context("invalid manifest")?;
        files.retain(|k, _| matches!(k.split('/').next(), Some("media" | "resources")));
        ensure!(files.keys().all(|k| valid(k)), "invalid snapshot path");
        Some(serde_json::from_value::<Manifest>(data)?)
    } else {
        None
    };
    let tree = if mode == "r2" {
        let s = state(a).await?;
        ensure!(s.authority == "r2", "authority mismatch");
        let items = index(a).await?;
        if let Some(m) = &manifest {
            local_images(&items, m)?;
        }
        verify(a, &items, &s, level).await?;
        None
    } else {
        require_local(a).await?;
        let m = manifest.as_ref().context("verified manifest required")?;
        let tree = Tree::inspect()?;
        tree.compare(m)?;
        references(a, m).await?;
        Some((tree, m))
    };
    files::reindex(a).await?;
    let mut counts:Value=sqlx::query_scalar("SELECT jsonb_build_object(
        'publication_waiting',(SELECT count(*) FROM common_resourcepublishjob WHERE status IN ('pending','retry','processing')),
        'notices_waiting',(SELECT count(*) FROM common_resourcenotificationoutbox WHERE status IN ('pending','retry','processing')))").fetch_one(&a.db).await?;
    // Only rebind the catalog after all recovery checks have passed.
    if let Some((tree, snapshot)) = tree {
        if mode == "mirror" {
            rebind_mirror(a, tree, snapshot).await?;
        } else {
            for d in tree.files.values() {
                d.check()?;
            }
            sqlx::query("UPDATE common_storagestate SET mounts=$1,epoch=gen_random_uuid(),revision=gen_random_uuid()
            WHERE authority='local' AND mounts IS DISTINCT FROM $1")
            .bind(tree.mounts).execute(&a.db).await?;
        }
    }
    // A snapshot can fall between a private PUT and the submission commit.
    // Its old cleanup journal cannot prove the remote object is still orphaned.
    if manifest.is_some() && matches!(mode, "r2" | "mirror") {
        counts["pending_cleanup_cancelled"] = json!(cancel_remote_cleanup(&a.db).await?);
    }
    println!("{counts}");
    Ok(())
}

pub(super) async fn cancel_remote_cleanup(db: &sqlx::PgPool) -> Result<u64> {
    Ok(
        sqlx::query("DELETE FROM pending_cleanup WHERE key LIKE 'pending/v1/%'")
            .execute(db)
            .await?
            .rows_affected(),
    )
}
