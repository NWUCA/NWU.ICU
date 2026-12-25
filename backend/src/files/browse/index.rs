//! Process-local search and sitemap data. Access rules are always read separately.
use super::*;
use std::{collections::BTreeMap, sync::LazyLock};
use tokio::sync::Mutex;

#[derive(Clone)]
struct Indexed {
    entry: Entry,
    literal: String,
    pinyin: String,
    natural: String,
}
impl Indexed {
    fn new(entry: Entry) -> Self {
        let n = name(&entry.path);
        let (literal, pinyin) = search_keys(n);
        let natural = natural(&spelling(n));
        Self {
            entry,
            literal,
            pinyin,
            natural,
        }
    }
}

#[derive(Clone, PartialEq)]
struct Version {
    revision: Uuid,
    directory_revision: Uuid,
    epoch: Option<Uuid>,
    root: Option<(PathBuf, i64)>,
}
impl Version {
    async fn read(c: &mut PgConnection) -> Result<Self> {
        if remote() {
            let (revision, directory_revision, epoch) = sqlx::query_as(
                "SELECT r.revision,r.directory_revision,s.epoch FROM resource_index_revision r, common_storagestate s
                 WHERE r.id AND s.id=1 AND s.authority='r2'",
            )
            .fetch_one(c)
            .await?;
            Ok(Self {
                revision,
                directory_revision,
                epoch: Some(epoch),
                root: None,
            })
        } else {
            let (revision, directory_revision) = sqlx::query_as(
                "SELECT revision,directory_revision FROM resource_index_revision WHERE id",
            )
            .fetch_one(c)
            .await?;
            let root = storage_root();
            let ns = store::epoch_ns(
                tokio::fs::metadata(&root)
                    .await
                    .map_err(|_| unavailable())?
                    .modified()?,
            );
            Ok(Self {
                revision,
                directory_revision,
                epoch: None,
                root: Some((root, ns)),
            })
        }
    }
}

#[derive(Clone)]
pub(in crate::files) struct Index {
    rows: BTreeMap<String, Arc<Indexed>>,
    updated: DateTime<Utc>,
    version: Version,
}
impl Index {
    pub(in crate::files) fn verify(&self, rules: &Rules) -> Result<()> {
        rules.check_revision(self.version.directory_revision)
    }
    #[cfg(test)]
    pub(in crate::files) fn shares_entry(&self, other: &Self, path: &str) -> bool {
        Arc::ptr_eq(&self.rows[path], &other.rows[path])
    }

    pub(in crate::files) fn entries(&self) -> impl Iterator<Item = &Entry> {
        self.rows.values().map(|row| &row.entry)
    }
    pub(super) fn get(&self, path: &str) -> Option<&Entry> {
        self.rows.get(path).map(|row| &row.entry)
    }
    pub(in crate::files) fn summary(&self) -> Value {
        let dirs = self.entries().filter(|e| e.dir).count();
        let size = self.entries().map(|e| e.size).sum::<i64>();
        json!({"updated_at":self.updated,"summary":{"directory_count":dirs,"file_count":self.rows.len()-dirs,"total_file_size":size,"total_file_size_display":display_size(size)}})
    }
    pub(super) fn matches(
        &self,
        rules: &Rules,
        keyword: &str,
        typ: &str,
        reverse_name: bool,
        primary: impl Fn(&Entry, &Entry) -> std::cmp::Ordering,
    ) -> Vec<&Entry> {
        let q = fold(keyword);
        let mut hits: Vec<_> = self
            .rows
            .values()
            .filter(|row| {
                let e = &row.entry;
                e.path != "/"
                    && (typ == "all" || (typ == "directory") == e.dir)
                    && filename_matches(&row.literal, &row.pinyin, &q)
                    && rules.level >= rules.mode(&e.path)
            })
            .collect();
        // Apply the requested order and the cached natural-name tiebreaker
        // in one sort, only over the matching rows.
        hits.sort_unstable_by(|a, b| {
            primary(&a.entry, &b.entry).then_with(|| {
                let cmp = (&a.natural, &a.literal, &a.entry.path).cmp(&(
                    &b.natural,
                    &b.literal,
                    &b.entry.path,
                ));
                if reverse_name { cmp.reverse() } else { cmp }
            })
        });
        hits.into_iter().map(|row| &row.entry).collect()
    }

    // Move only descendants. The renamed entry gets new keys from its new name.
    fn relocate(&mut self, src: &str, dst: &str) {
        let prefix = format!("{src}/");
        let paths: Vec<_> = self
            .rows
            .range(prefix.clone()..)
            .take_while(|(p, _)| p.starts_with(&prefix))
            .map(|(p, _)| p.clone())
            .collect();
        self.rows.remove(src);
        for path in paths {
            if let Some(mut row) = self.rows.remove(&path) {
                let target = format!("{dst}{}", &path[src.len()..]);
                if check_path(&target, false).is_ok() {
                    Arc::make_mut(&mut row).entry.path.clone_from(&target);
                    self.rows.insert(target, row);
                }
            }
        }
    }
}

#[derive(Default)]
struct Delta {
    paths: HashSet<String>,
    moves: Vec<(String, String)>,
}
impl Delta {
    async fn read(c: &mut PgConnection, old: &Version, new: &Version) -> Result<Option<Self>> {
        if old.epoch != new.epoch
            || old.root.as_ref().map(|r| &r.0) != new.root.as_ref().map(|r| &r.0)
        {
            return Ok(None);
        }
        let changes = sqlx::query_as::<_, (Uuid,Uuid,String,Option<String>)>(
            "SELECT previous,revision,path,destination FROM nwu_resource_index_change
             WHERE seq >= (SELECT seq FROM nwu_resource_index_change WHERE previous=$1) ORDER BY seq"
        ).bind(old.revision).fetch_all(c).await?;
        let mut cursor = old.revision;
        let mut delta = Self::default();
        for (previous, revision, src, dest) in changes {
            if previous != cursor {
                return Ok(None);
            }
            cursor = revision;
            if new.root.is_some() {
                delta.paths.insert(parent(&src).to_owned());
            }
            if let Some(dst) = dest {
                // Earlier writes may have been inside a subsequently renamed folder.
                let prefix = format!("{src}/");
                delta.paths = delta
                    .paths
                    .into_iter()
                    .map(|p| {
                        if p == src || p.starts_with(&prefix) {
                            format!("{dst}{}", &p[src.len()..])
                        } else {
                            p
                        }
                    })
                    .collect();
                if new.root.is_some() {
                    delta.paths.insert(parent(&dst).to_owned());
                }
                delta.paths.insert(dst.clone());
                delta.moves.push((src, dst));
            } else {
                delta.paths.insert(src);
            }
        }
        // Missing history, explicit reindex, and unmanaged root changes require a full scan.
        if cursor != new.revision || (old.root != new.root && !delta.paths.contains("/")) {
            return Ok(None);
        }
        delta.paths.retain(|p| check_path(p, false).is_ok());
        Ok(Some(delta))
    }
}

static INDEX: LazyLock<Mutex<Option<Arc<Index>>>> = LazyLock::new(|| Mutex::new(None));

pub async fn reindex(app: &App) -> Result<()> {
    snapshot(app, true).await.map(drop)
}

pub(in crate::files) async fn snapshot(app: &App, force: bool) -> Result<Arc<Index>> {
    let version = Version::read(&mut *app.db.acquire().await?).await?;
    let mut cached = INDEX.lock().await;
    if !force
        && let Some(idx) = &*cached
        && idx.version == version
    {
        return Ok(idx.clone());
    }
    // Re-read the head after acquiring both locks. The shared lock excludes
    // uncommitted local filesystem changes as well as publications in other processes.
    let mut tx = app.db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock_shared(854733162)")
        .execute(&mut *tx)
        .await?;
    if force {
        store::touch_index(&mut tx).await?;
    }
    let version = Version::read(&mut tx).await?;
    let delta = match &*cached {
        Some(idx) if !force && idx.version == version => return Ok(idx.clone()),
        Some(idx) if !force => Delta::read(&mut tx, &idx.version, &version).await?,
        _ => None,
    };
    let entries = if let Some(d) = &delta {
        store::changed(&mut tx, d.paths.clone()).await?
    } else {
        store::all(&mut tx).await?
    };
    tx.commit().await?;
    let rows = store::blocking(move || {
        Ok(entries
            .into_iter()
            .map(|e| (e.path.clone(), Arc::new(Indexed::new(e))))
            .collect::<BTreeMap<_, _>>())
    })
    .await?;
    if let Some(delta) = delta
        && let Some(idx) = cached.as_mut()
    {
        // The usual case has a single owner. An in-flight reader keeps its
        // previous immutable snapshot and shares all unchanged entries.
        let index = Arc::make_mut(idx);
        for (src, dst) in delta.moves {
            index.relocate(&src, &dst);
        }
        for path in delta.paths {
            index.rows.remove(&path);
        }
        index.rows.extend(rows);
        index.updated = Utc::now();
        index.version = version;
        return Ok(idx.clone());
    }
    let idx = Arc::new(Index {
        rows,
        updated: Utc::now(),
        version,
    });
    *cached = Some(idx.clone());
    Ok(idx)
}
