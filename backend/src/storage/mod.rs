//! The database owns the namespace. Content-addressed blobs are immutable.
//! Scan metadata once, stream one object at a time. A generation is acknowledged
//! only by the process which observed it before reading the corresponding path.
mod objects;
mod recovery;
#[cfg(test)]
mod tests;
mod tree;
use crate::{
    App, env,
    files::{self, r2},
    number,
    ops::option,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::FromRow;
use std::{
    collections::{BTreeMap, HashSet},
    io::BufRead,
    path::Path,
};
pub(crate) use tree::stamp;
use tree::{Disk, Tree};
use uuid::Uuid;

type Index = BTreeMap<String, Entry>;
type Manifest = BTreeMap<String, Option<(i64, String)>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
enum Verification {
    CatalogOnly,
    Inventory,
    Sample,
    Full,
}

impl Verification {
    fn for_command(command: &str, mode: &str, flags: &[String]) -> Result<Self> {
        if !matches!(command, "prepare" | "verify" | "check-objects") {
            ensure!(
                !flags
                    .iter()
                    .any(|v| matches!(v.as_str(), "--sample" | "--catalog-only")),
                "verification option not supported for {command}"
            );
            return Ok(match command {
                "promote" | "adopt-local" => Self::Full,
                _ => Self::Inventory,
            });
        }
        let mut level = None;
        for flag in flags {
            let selected = match flag.as_str() {
                "--full" => Self::Full,
                "--sample" if mode == "r2" => Self::Sample,
                "--catalog-only" if command == "verify" && mode == "r2" => Self::CatalogOnly,
                "--verify-staging" if command != "check-objects" => continue,
                "--manifest-stdin" if command == "prepare" => continue,
                _ => bail!("unsupported option for storage {command}: {flag}"),
            };
            ensure!(
                level.replace(selected).is_none(),
                "choose only one verification level"
            );
        }
        Ok(level.unwrap_or(if command == "prepare" && mode == "r2" {
            Self::Sample
        } else {
            Self::Inventory
        }))
    }
}

fn digest(s: impl AsRef<[u8]>) -> String {
    hex::encode(Sha256::digest(s))
}
fn parent(s: &str) -> &str {
    s.rsplit_once('/').map_or("", |p| p.0)
}
fn valid(s: &str) -> bool {
    matches!(s.split('/').next(), Some("resources" | "media"))
        && !s.contains(['\\', '\0', ':'])
        && s.split('/')
            .all(|p| !matches!(p, "" | "." | "..") && !tree::unfinished(p))
}
fn hash_ok(s: &str) -> bool {
    s.len() == 64
        && s.bytes()
            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
}
#[derive(FromRow)]
struct Entry {
    token: String,
    name: String,
    parent: String,
    directory: bool,
    size: i64,
    modified_ns: i64,
    digest: String,
    source: String,
    local_only: bool,
}
impl Entry {
    fn signature(&self) -> Option<(i64, String)> {
        (!self.directory).then(|| (self.size, self.digest.clone()))
    }
}
#[derive(FromRow)]
struct State {
    authority: String,
    epoch: Uuid,
    revision: Uuid,
    mounts: Value,
}
/// Migration and reconciliation run separately. Refuse normal traffic or
/// background writes on a disk that has already ceded authority to R2.
pub async fn check_authority(a: &App) -> Result<()> {
    let authority: Option<String> =
        sqlx::query_scalar("SELECT authority FROM common_storagestate WHERE id=1")
            .fetch_optional(&a.db)
            .await?;
    require_authority(&env("FILE_STORAGE_MODE", "local"), authority.as_deref())
}
fn require_authority(mode: &str, authority: Option<&str>) -> Result<()> {
    ensure!(
        matches!(
            (mode, authority),
            ("local" | "mirror", None | Some("local")) | ("r2", Some("r2"))
        ),
        "FILE_STORAGE_MODE conflicts with database storage authority"
    );
    Ok(())
}

// Called only inside first installation, before the new schema is committed.
// Mirror promotion remains subject to its independent scan and confirmation.
pub(crate) async fn init_empty_r2(
    a: &App,
    tx: &mut sqlx::PgConnection,
) -> Result<std::path::PathBuf> {
    let mut roots = HashSet::new();
    for name in ["media", "resources", "guest-uploads"] {
        let path = std::path::absolute(tree::base(name))?;
        ensure!(
            path.canonicalize()? == path
                && path.read_dir()?.next().is_none()
                && roots.insert(tree::identity(&path.metadata()?)),
            "R2 initialization requires a separate empty {name} directory"
        );
    }
    let tree = Tree::inspect()?;
    ensure!(
        tree.files.len() == 2,
        "storage changed during initialization"
    );
    objects::require_empty(a, false)
        .await
        .context("R2_BUCKET must be empty and listable")?;
    objects::require_empty(a, true)
        .await
        .context("R2_UPLOAD_BUCKET must be empty and listable")?;
    for root in tree.files.values() {
        root.check()?;
    }
    sqlx::query(
        "INSERT INTO common_storagestate(id,authority,mounts,epoch,revision)
        VALUES(1,'r2',$1,gen_random_uuid(),gen_random_uuid())",
    )
    .bind(tree.mounts)
    .execute(&mut *tx)
    .await?;
    for name in ["resources", "media", "media/uploads"] {
        sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source,local_only)
            VALUES($1,$2,$3,true,0,(extract(epoch FROM now())*1e9)::bigint,'','',false)")
            .bind(digest(name)).bind(name).bind(digest(parent(name))).execute(&mut *tx).await?;
    }
    tree::path("media/uploads")
}

async fn state(a: &App) -> Result<State> {
    Ok(
        sqlx::query_as(
            "SELECT authority,epoch,revision,mounts FROM common_storagestate WHERE id=1",
        )
        .fetch_one(&a.db)
        .await?,
    )
}
async fn index(a: &App) -> Result<Index> {
    use futures_util::TryStreamExt;
    let mut items = Index::new();
    let mut rows = sqlx::query_as::<_, Entry>(
        "SELECT token,name,parent,directory,size,modified_ns,digest,source,local_only FROM common_storageentry",
    )
    .fetch(&a.db);
    while let Some(e) = rows.try_next().await? {
        ensure!(
            valid(&e.name)
                && e.token == digest(&e.name)
                && e.parent == digest(parent(&e.name))
                && e.size >= 0
                && (e.directory && e.digest.is_empty() || !e.directory && hash_ok(&e.digest))
                && (!e.local_only || e.name.starts_with("media/") && !e.directory),
            "invalid storage entry"
        );
        items.insert(e.name.clone(), e);
    }
    Ok(items)
}
async fn references(a: &App, items: &Manifest) -> Result<()> {
    let rows:Vec<(String,Option<i64>,Option<String>)>=sqlx::query_as("SELECT 'media/'||file,file_size::bigint,file_hash FROM common_uploadedfile WHERE file<>'' UNION ALL SELECT 'media/'||file,size,content_hash FROM common_resourceuploadfile WHERE file<>''").fetch_all(&a.db).await?;
    for (name, n, hash) in rows {
        let (bytes, sum) = items
            .get(&name)
            .and_then(Option::as_ref)
            .context("missing media file")?;
        ensure!(
            n.is_none_or(|n| n == *bytes) && hash.as_ref().is_none_or(|h| h.is_empty() || h == sum),
            "media reference mismatch"
        );
    }
    Ok(())
}
async fn images(a: &App) -> Result<HashSet<String>> {
    Ok(sqlx::query_scalar::<_,String>("SELECT 'media/'||file FROM common_uploadedfile WHERE file<>'' AND
       (file_type IN ('avatar','img') OR id IN(SELECT avatar_uuid FROM user_user UNION SELECT avatar_uuid FROM course_assessment_teacher) OR id IN ($1,$2))")
       .bind(a.default_avatar).bind(a.anonymous_avatar).fetch_all(&a.db).await?.into_iter().collect())
}
fn local(name: &str, images: &HashSet<String>) -> bool {
    images.contains(name)
        || name
            .strip_prefix("media/")
            .is_some_and(|p| !p.starts_with("resource_uploads/") && r2::local_image(p))
}

// Only README and trash metadata are mandatory. A missing thumbnail is
// permitted, e.g. for an unsupported image or an exhausted thumbnail budget.
// Verify on PostgreSQL so even a large set of pages costs one round trip
// and does not copy megabytes of page bodies into the CLI.
async fn invalid_pages(conn: &mut sqlx::PgConnection, items: &Index) -> Result<HashSet<String>> {
    let mut tokens = Vec::new();
    let mut kinds = Vec::new();
    let mut hashes = Vec::new();
    let mut sizes = Vec::new();
    for e in items.values().filter(|e| !e.directory) {
        if let Some(path) = e.name.strip_prefix("resources")
            && let Some(kind) = r2::required_page(path, e.size)
        {
            tokens.push(e.token.as_str());
            kinds.push(kind);
            hashes.push(e.digest.as_str());
            sizes.push(e.size);
        }
    }
    if tokens.is_empty() {
        return Ok(HashSet::new());
    }
    Ok(sqlx::query_scalar(
        "SELECT e.token FROM unnest($1::text[],$2::text[],$3::text[],$4::bigint[]) AS e(token,kind,hash,bytes)
         LEFT JOIN common_storagepage p ON p.entry_id=e.token
         WHERE p.entry_id IS NULL OR p.kind<>e.kind OR p.digest<>e.hash
            OR octet_length(p.data)<>e.bytes OR encode(sha256(p.data),'hex')<>e.hash"
    ).bind(tokens).bind(kinds).bind(hashes).bind(sizes).fetch_all(conn).await?
     .into_iter().collect())
}

async fn verify(a: &App, items: &Index, s: &State, level: Verification) -> Result<Manifest> {
    let manifest: Manifest = items
        .iter()
        .map(|(k, e)| (k.clone(), e.signature()))
        .collect();
    for name in ["resources", "media"] {
        ensure!(manifest.get(name) == Some(&None), "missing catalog root")
    }
    ensure!(
        sqlx::query_scalar::<_, bool>("SELECT NOT EXISTS(SELECT FROM common_storagechange)")
            .fetch_one(&a.db)
            .await?,
        "pending mirror changes"
    );
    references(a, &manifest).await?;
    let broken = invalid_pages(&mut *a.db.acquire().await?, items).await?;
    ensure!(
        broken.is_empty(),
        "{} missing or corrupt README/trash pages; resync the mirror or restore the catalog",
        broken.len()
    );
    let images = images(a).await?;
    let mut objects = BTreeMap::new();
    for (name, e) in items {
        ensure!(
            parent(name).is_empty() || manifest.get(parent(name)) == Some(&None),
            "invalid parent"
        );
        if e.directory {
            continue;
        }
        if e.local_only {
            ensure!(
                local(name, &images)
                    && (s.authority == "local" || Disk::new(name)?.signature()? == e.signature()),
                "local image differs"
            );
        } else {
            ensure!(!local(name, &images), "local image policy mismatch");
            if let Some(prior) = objects.insert(e.digest.clone(), e.size) {
                ensure!(prior == e.size, "conflicting object sizes")
            }
        }
    }
    if s.authority == "local" {
        let t = Tree::inspect()?;
        ensure!(t.mounts == s.mounts, "storage mount changed");
        ensure!(
            t.files.len() == items.len()
                && t.files.iter().all(|(name, d)| items
                    .get(name)
                    .is_some_and(|e| e.source == d.stamp
                        && e.directory == d.directory
                        && e.size == d.size)),
            "mirror is out of sync"
        );
        if level == Verification::Full {
            t.compare(&manifest)?;
        }
    }
    objects::check(a, &objects, level).await?;
    let current = state(a).await?;
    ensure!(
        s.epoch == current.epoch && s.revision == current.revision,
        "catalog changed during verification"
    );
    Ok(manifest)
}
fn confirm(epoch: Uuid, changes: Value, token: Option<&str>) -> Result<()> {
    if changes.as_object().is_some_and(|o| o.is_empty()) {
        return Ok(());
    }
    let expected = digest(format!("{epoch}\n{changes}"));
    ensure!(
        token == Some(expected.as_str()),
        "review changes before --confirm {expected} {changes}"
    );
    Ok(())
}
async fn reconcile(a: &App, args: &[String]) -> Result<()> {
    let drain = args[0] == "drain";
    let frozen = args.iter().any(|v| v == "--frozen");
    let full = args.iter().any(|v| v == "--full");
    let changes: BTreeMap<String, Uuid> = sqlx::query_as::<_, (String, Uuid)>(
        "SELECT name,generation FROM common_storagechange ORDER BY name",
    )
    .fetch_all(&a.db)
    .await?
    .into_iter()
    .collect();
    if drain && changes.is_empty() {
        return Ok(());
    }
    let t = Tree::inspect()?;
    sqlx::query("INSERT INTO common_storagestate(id,authority,mounts,epoch,revision) VALUES(1,'local',$1,gen_random_uuid(),gen_random_uuid()) ON CONFLICT DO NOTHING")
        .bind(&t.mounts).execute(&a.db).await?;
    let s = state(a).await?;
    ensure!(
        s.authority == "local" && s.mounts == t.mounts,
        "refusing import from a different mount or authority"
    );
    let prior = index(a).await?;
    let broken = if full || drain {
        HashSet::new()
    } else {
        invalid_pages(&mut *a.db.acquire().await?, &prior).await?
    };
    let images = images(a).await?;
    let mut stale = BTreeMap::new();
    let mut wanted = HashSet::new();
    for k in changes.keys() {
        ensure!(valid(k), "invalid change path");
        let mut p = k.as_str();
        while !p.is_empty() {
            wanted.insert(p);
            p = parent(p)
        }
    }
    for (name, e) in &prior {
        if (frozen || changes.contains_key(name)) && !t.files.contains_key(name) {
            stale.insert(name, &e.source);
        }
    }
    if !stale.is_empty()
        && (stale.len() > 1
            || stale.keys().any(|k| {
                !changes.contains_key(*k)
                    || prior[*k].directory
                    || !t.files.keys().any(|name| parent(name) == parent(k))
            }))
    {
        ensure!(frozen, "bulk removal requires a frozen sync");
        confirm(s.epoch, json!(stale), option(args, "--confirm"))?;
    }
    let mut checked = HashSet::new();
    for (name, d) in &t.files {
        if drain && !wanted.contains(name.as_str()) {
            continue;
        }
        let old = prior.get(name);
        let local_only = !d.directory && local(name, &images);
        if !full
            && old.is_some_and(|e| {
                e.source == d.stamp
                    && e.directory == d.directory
                    && e.size == d.size
                    && e.local_only == local_only
                    && !broken.contains(&e.token)
            })
        {
            if let Some(generation) = changes.get(name) {
                d.check()?;
                sqlx::query("DELETE FROM common_storagechange WHERE name=$1 AND generation=$2")
                    .bind(name)
                    .bind(generation)
                    .execute(&a.db)
                    .await?;
            }
            continue;
        }
        let token = digest(name);
        let generation = changes.get(name).copied().unwrap_or_else(Uuid::new_v4);
        if !changes.contains_key(name) {
            sqlx::query("INSERT INTO common_storagechange(token,name,generation) VALUES($1,$2,$3) ON CONFLICT DO NOTHING").bind(&token).bind(name).bind(generation).execute(&a.db).await?;
        }
        let mut page = None;
        let mut sum = String::new();
        if !d.directory {
            if local_only {
                sum = d.hash(None)?
            } else {
                let mut snapshot = tempfile::NamedTempFile::new()?;
                sum = d.hash(Some(snapshot.as_file_mut()))?;
                if (full || old.is_none_or(|e| e.digest != sum || e.local_only))
                    && checked.insert(sum.clone())
                {
                    let key = format!("blobs/v1/{sum}");
                    if r2::head(a, &key).await?.is_none() {
                        r2::put(a, &key, d.size, snapshot.path()).await?;
                    } else {
                        objects::read(a, &sum, d.size, None).await?;
                    }
                }
                if let Some(path) = name.strip_prefix("resources") {
                    page = r2::page(snapshot.path(), path, d.size).await?;
                }
            }
        }
        d.check()?;
        let mut tx = a.db.begin().await?;
        sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source,local_only)
           VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(token) DO UPDATE SET directory=excluded.directory,size=excluded.size,
           modified_ns=excluded.modified_ns,digest=excluded.digest,source=excluded.source,local_only=excluded.local_only")
            .bind(&token).bind(name).bind(digest(parent(name))).bind(d.directory).bind(d.size).bind(d.ns).bind(&sum).bind(&d.stamp).bind(local_only).execute(&mut *tx).await?;
        sqlx::query("DELETE FROM common_storagepage WHERE entry_id=$1")
            .bind(&token)
            .execute(&mut *tx)
            .await?;
        if let Some((kind, data)) = page {
            sqlx::query("INSERT INTO common_storagepage(entry_id,digest,kind,data) SELECT $1,$2,$3,$4 WHERE $3::text<>'thumbnail' OR
             (SELECT coalesce(sum(octet_length(data)),0) FROM common_storagepage WHERE kind='thumbnail')+octet_length($4::bytea)<=$5")
                .bind(&token).bind(sum).bind(kind).bind(data).bind(number("RESOURCE_THUMBNAIL_MAX_BYTES",256<<20)).execute(&mut *tx).await?;
        }
        sqlx::query("DELETE FROM common_storagechange WHERE token=$1 AND generation=$2")
            .bind(token)
            .bind(generation)
            .execute(&mut *tx)
            .await?;
        sqlx::query("UPDATE common_storagestate SET revision=gen_random_uuid() WHERE id=1")
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
    }
    if stale.is_empty() && changes.keys().all(|k| t.files.contains_key(k)) {
        return Ok(());
    }
    let mut tx = a.db.begin().await?;
    for k in stale.keys() {
        ensure!(
            std::fs::symlink_metadata(tree::path(k)?)
                .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound),
            "path reappeared during reconciliation"
        );
        let token = digest(k);
        sqlx::query("DELETE FROM common_storagepage WHERE entry_id=$1")
            .bind(&token)
            .execute(&mut *tx)
            .await?;
        sqlx::query("DELETE FROM common_storageentry WHERE token=$1")
            .bind(token)
            .execute(&mut *tx)
            .await?;
    }
    for (k, g) in &changes {
        if !t.files.contains_key(k) {
            sqlx::query("DELETE FROM common_storagechange WHERE name=$1 AND generation=$2")
                .bind(k)
                .bind(g)
                .execute(&mut *tx)
                .await?;
        }
    }
    let result=sqlx::query("UPDATE common_storagestate SET revision=gen_random_uuid() WHERE id=1 AND authority='local' AND epoch=$1 AND mounts=$2").bind(s.epoch).bind(t.mounts).execute(&mut *tx).await?;
    ensure!(result.rows_affected() == 1, "storage authority changed");
    tx.commit().await?;
    Ok(())
}
fn snapshot_option<'a>(
    command: &str,
    args: &'a [String],
) -> Result<Option<recovery::Snapshot<'a>>> {
    let frozen = args.iter().any(|v| v == "--frozen");
    let mut flags = args
        .iter()
        .enumerate()
        .filter(|(_, v)| *v == "--snapshot" || v.starts_with("--snapshot="));
    if let Some((i, flag)) = flags.next() {
        ensure!(
            command == "save-staging" && !frozen && flag == "--snapshot" && flags.next().is_none(),
            "use one --snapshot ID only with save-staging, without --frozen"
        );
        let id = args.get(i + 1).context("missing PostgreSQL snapshot ID")?;
        return Ok(Some(recovery::Snapshot::parse(id)?));
    }
    if matches!(
        command,
        "adopt-local" | "export" | "promote" | "repair" | "save-staging" | "restore-staging"
    ) {
        ensure!(frozen, "freeze writes first")
    }
    Ok(None)
}
pub async fn run(a: &App, args: &[String]) -> Result<()> {
    let command = args.first().context("storage command required")?.as_str();
    let mode = env("FILE_STORAGE_MODE", "local");
    let level = Verification::for_command(command, &mode, &args[1..])?;
    let snapshot = snapshot_option(command, args)?;
    match command {
        "scan" => return Tree::inspect()?.scan(),
        "usage" => return objects::usage(a, args).await,
        "check-objects" => {
            ensure!(mode == "r2", "expected R2");
            let wanted: BTreeMap<String, i64> = serde_json::from_reader(std::io::stdin().lock())?;
            ensure!(
                wanted.iter().all(|(key, &size)| hash_ok(key) && size >= 0),
                "invalid object manifest"
            );
            return objects::check(a, &wanted, level).await;
        }
        "sync" | "drain" | "promote" | "repair" => {
            ensure!(mode == "mirror", "expected mirror mode")
        }
        "adopt-local" | "export" => ensure!(mode == "r2", "expected R2"),
        "save-staging" | "restore-staging" => {
            ensure!(
                matches!(mode.as_str(), "r2" | "mirror"),
                "expected private staging"
            );
            check_authority(a).await?;
        }
        "prepare" | "verify" => {}
        _ => bail!("unknown storage command"),
    }
    let mut lock = a.db.acquire().await?;
    lock.close_on_drop();
    ensure!(
        sqlx::query_scalar::<_, bool>("SELECT pg_try_advisory_lock(931650015)")
            .fetch_one(&mut *lock)
            .await?,
        "storage operation in progress"
    );
    if matches!(command, "save-staging" | "restore-staging") {
        let target =
            Path::new(option(args, "--target").context("missing private staging directory")?);
        if let Some(snapshot) = snapshot {
            return snapshot.save(a, &mut lock, target, &mode).await;
        }
        return recovery::private_staging(a, &mut lock, target, command == "restore-staging").await;
    }
    if matches!(command, "drain" | "sync") {
        return reconcile(a, args).await;
    }
    if matches!(command, "prepare" | "verify") {
        let report =
            recovery::staging(a, &mut lock, args.iter().any(|v| v == "--verify-staging")).await?;
        println!("{report}");
    }
    if command == "prepare" {
        return recovery::prepare(a, args, &mode, level).await;
    }
    if mode == "local" {
        recovery::require_local(a).await?;
        let tree = Tree::inspect()?;
        return references(a, &tree.manifest()?).await;
    }
    let s = state(a).await?;
    ensure!(
        (mode == "mirror" && s.authority == "local") || (mode == "r2" && s.authority == "r2"),
        "storage authority mismatch"
    );
    let items = index(a).await?;
    if command == "repair" {
        let name = option(args, "--target").context("supply --target")?;
        ensure!(Tree::inspect()?.mounts == s.mounts, "storage mount changed");
        let e = items.get(name).context("unknown repair target")?;
        return objects::repair(a, e).await;
    }
    let manifest = verify(a, &items, &s, level).await?;
    match command {
        "verify" => return Ok(()),
        "export" => {
            objects::export(
                a,
                &items,
                Path::new(option(args, "--target").context("supply --target")?),
            )
            .await?;
            let current = state(a).await?;
            ensure!(
                s.epoch == current.epoch && s.revision == current.revision,
                "catalog changed during export"
            );
            return Ok(());
        }
        "promote" => {
            let source = option(args, "--baseline").context("supply --baseline")?;
            let reader: Box<dyn BufRead> = if source == "-" {
                Box::new(std::io::stdin().lock())
            } else {
                Box::new(std::io::BufReader::new(std::fs::File::open(source)?))
            };
            tree::compare_scan(reader, &items, &s, option(args, "--confirm"))?;
        }
        "adopt-local" => {}
        _ => bail!("unknown storage command"),
    }
    let t = Tree::inspect()?;
    t.compare(&manifest)?;
    bind_tree(a, t, &s, command == "promote").await
}

// A restored mirror and an R2 export both have new inode and ctime stamps.
// Never commit new stamps separately from the authority and mount identities.
async fn bind_tree(a: &App, t: Tree, s: &State, promote: bool) -> Result<()> {
    let mut tx = a.db.begin().await?;
    if !promote {
        let mut rows = t.files.iter();
        loop {
            let (tokens, stamps): (Vec<_>, Vec<_>) = rows
                .by_ref()
                .take(1024)
                .map(|(name, d)| (digest(name), d.stamp.as_str()))
                .unzip();
            if tokens.is_empty() {
                break;
            }
            let n = sqlx::query(
                "UPDATE common_storageentry e SET source=s.stamp
                FROM unnest($1::text[],$2::text[]) AS s(token,stamp) WHERE e.token=s.token",
            )
            .bind(&tokens)
            .bind(&stamps)
            .execute(&mut *tx)
            .await?;
            ensure!(
                n.rows_affected() == tokens.len() as u64,
                "catalog changed during adoption"
            );
        }
    }
    for d in t.files.values() {
        d.check()?
    }
    let n=sqlx::query("UPDATE common_storagestate SET authority=$1,mounts=$2,epoch=gen_random_uuid(),revision=gen_random_uuid()
         WHERE id=1 AND epoch=$3 AND revision=$4 AND authority=$5 AND NOT EXISTS(SELECT FROM common_storagechange)")
      .bind(if promote{"r2"}else{"local"}).bind(t.mounts).bind(s.epoch).bind(s.revision).bind(&s.authority).execute(&mut *tx).await?;
    ensure!(n.rows_affected() == 1, "catalog changed during cutover");
    tx.commit().await?;
    Ok(())
}
