use super::*;
use crate::files::store;
use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
};
#[cfg(test)]
tokio::task_local! {
    pub(super) static TEST_ROOT: PathBuf;
}
pub(super) fn base(root: &str) -> PathBuf {
    #[cfg(test)]
    if let Ok(path) = TEST_ROOT.try_with(|dir| dir.join(root)) {
        return path;
    }
    match root {
        "resources" => env("RESOURCE_STORAGE_ROOT", "/resource-storage").into(),
        "guest-uploads" => files::guest_root(),
        _ => env("MEDIA_ROOT", "media").into(),
    }
}
pub fn path(name: &str) -> Result<PathBuf> {
    ensure!(valid(name), "invalid storage path");
    let (root, rest) = name.split_once('/').unwrap_or((name, ""));
    Ok(base(root).join(rest))
}
// Temporary transaction files must never enter a manifest, including after
// a process exits between the filesystem change and its SQL commit.
pub fn unfinished(name: &str) -> bool {
    name.starts_with(".nwu-publish-")
        || legacy_publish_part(name)
        || [".writing-", ".retired-"].iter().any(|prefix| {
            name.strip_prefix(prefix).is_some_and(|suffix| {
                suffix.len() == 32 && suffix.bytes().all(|b| b.is_ascii_hexdigit())
            })
        })
}
// The old publisher wrote .<filename>.nwuicu-<request id>.part next to
// the destination. A crash could leave either a partial copy or a hard link.
fn legacy_publish_part(name: &str) -> bool {
    name.strip_prefix('.')
        .and_then(|s| s.strip_suffix(".part"))
        .and_then(|s| s.rsplit_once(".nwuicu-"))
        .is_some_and(|(file, id)| {
            !file.is_empty()
                && (id == "upload" || !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()))
        })
}
pub(super) fn identity(m: &fs::Metadata) -> [u64; 2] {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        [m.dev(), m.ino()]
    }
    #[cfg(not(unix))]
    {
        let _ = m;
        [0, 0]
    }
}
pub(crate) fn stamp(m: &fs::Metadata) -> Result<String> {
    let [dev, ino] = identity(m);
    #[cfg(unix)]
    let ctime = {
        use std::os::unix::fs::MetadataExt;
        m.ctime() * 1_000_000_000 + m.ctime_nsec()
    };
    #[cfg(not(unix))]
    let ctime = 0;
    Ok(format!(
        "{dev}:{ino}:{}:{}:{ctime}",
        m.len(),
        store::epoch_ns(m.modified()?)
    ))
}
pub struct Disk {
    name: String,
    pub directory: bool,
    pub stamp: String,
    pub size: i64,
    pub ns: i64,
}
impl Disk {
    pub fn new(name: &str) -> Result<Self> {
        let m = fs::symlink_metadata(path(name)?)?;
        ensure!(m.is_dir() || m.is_file(), "unsupported storage entry");
        Ok(Self {
            name: name.into(),
            directory: m.is_dir(),
            stamp: stamp(&m)?,
            size: if m.is_dir() { 0 } else { m.len().try_into()? },
            ns: store::epoch_ns(m.modified()?),
        })
    }
    pub fn check(&self) -> Result<()> {
        ensure!(
            self.stamp == Self::new(&self.name)?.stamp,
            "source changed during scan"
        );
        Ok(())
    }
    pub fn hash(&self, mut out: Option<&mut fs::File>) -> Result<String> {
        let (root, p) = self.name.split_once('/').context("missing file name")?;
        let mut f = store::open(&base(root), &format!("/{p}"))?;
        ensure!(stamp(&f.metadata()?)? == self.stamp, "source replaced");
        let mut sum = Sha256::new();
        let mut buf = vec![0; 128 << 10];
        let mut total = 0;
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            total += n as i64;
            ensure!(total <= self.size, "source file grew");
            sum.update(&buf[..n]);
            if let Some(dst) = &mut out {
                dst.write_all(&buf[..n])?
            }
        }
        ensure!(
            total == self.size && stamp(&f.metadata()?)? == self.stamp,
            "source file changed"
        );
        self.check()?;
        Ok(hex::encode(sum.finalize()))
    }
    pub fn signature(&self) -> Result<Option<(i64, String)>> {
        if self.directory {
            self.check()?;
            Ok(None)
        } else {
            Ok(Some((self.size, self.hash(None)?)))
        }
    }
}

pub struct Tree {
    pub files: BTreeMap<String, Disk>,
    pub mounts: Value,
}
impl Tree {
    pub fn inspect() -> Result<Self> {
        ensure!(
            cfg!(unix),
            "storage reconciliation requires Unix mount identities"
        );
        let mut files = BTreeMap::new();
        let mut mounts = json!({});
        let mut roots: Vec<PathBuf> = Vec::new();
        for prefix in ["resources", "media"] {
            let path = std::path::absolute(base(prefix))?;
            ensure!(
                path.parent().is_some()
                    && path.canonicalize()? == path
                    && path.is_dir()
                    && !roots
                        .iter()
                        .any(|r| r.starts_with(&path) || path.starts_with(r)),
                "storage roots must be disjoint physical directories"
            );
            mounts[prefix] = json!(identity(&path.metadata()?));
            let mut siblings = Vec::<HashSet<String>>::new();
            for row in walkdir::WalkDir::new(&path).follow_links(false) {
                let row = row?;
                let relative = row
                    .path()
                    .strip_prefix(&path)?
                    .to_str()
                    .context("invalid UTF-8 path")?;
                // WalkDir is depth first. Release the previous subtree's set
                // of sibling names as soon as we leave that directory.
                if row.depth() > 0 {
                    let leaf = row.file_name().to_str().context("invalid UTF-8 path")?;
                    ensure!(
                        !unfinished(leaf),
                        "unfinished publication in {prefix}/{relative}"
                    );
                    siblings.resize_with(row.depth(), HashSet::new);
                    ensure!(
                        siblings[row.depth() - 1].insert(files::fold(leaf)),
                        "conflicting file names at {prefix}/{relative}"
                    );
                }
                let name = if relative.is_empty() {
                    prefix.to_string()
                } else {
                    format!("{prefix}/{relative}")
                };
                let entry = Disk::new(&name)?;
                files.insert(name, entry);
            }
            roots.push(path);
        }
        Ok(Self { files, mounts })
    }
    pub fn manifest(&self) -> Result<Manifest> {
        self.files
            .iter()
            .map(|(name, d)| Ok((name.clone(), d.signature()?)))
            .collect()
    }
    pub fn compare(&self, m: &Manifest) -> Result<()> {
        ensure!(self.files.len() == m.len(), "storage path count differs");
        for (name, d) in &self.files {
            ensure!(
                m.get(name) == Some(&d.signature()?),
                "size, type or checksum differs"
            );
        }
        Ok(())
    }
    pub fn scan(&self) -> Result<()> {
        for (name, d) in &self.files {
            let hash = d.signature()?.map(|v| v.1).unwrap_or_default();
            println!(
                "{}",
                json!({"name":name,"size":d.size,"sha256":hash,"version":d.stamp})
            );
        }
        Ok(())
    }
}
pub fn compare_scan(
    src: impl BufRead,
    items: &Index,
    s: &State,
    review: Option<&str>,
) -> Result<()> {
    let mut baseline = BTreeMap::new();
    for line in src.lines() {
        let row: Value = serde_json::from_str(&line?)?;
        let name = row["name"].as_str().context("missing name")?;
        let hash = row["sha256"].as_str().context("missing digest")?;
        ensure!(
            valid(name)
                && (hash.is_empty() || hash_ok(hash))
                && baseline.insert(name.to_owned(), hash.to_owned()).is_none(),
            "invalid or duplicate path"
        );
        if parent(name).is_empty() {
            let id = &s.mounts[name];
            ensure!(
                row["version"]
                    .as_str()
                    .unwrap_or("")
                    .starts_with(&format!("{}:{}:", id[0], id[1])),
                "baseline belongs to another mount"
            );
        }
    }
    ensure!(
        ["media", "resources"]
            .iter()
            .all(|&n| baseline.get(n).is_some_and(String::is_empty)),
        "incomplete baseline"
    );
    let mut diff = json!({});
    for (k, e) in items {
        let old = baseline.remove(k);
        if old.as_ref() != Some(&e.digest) {
            diff[k] = json!([old, e.digest]);
        }
    }
    for (k, old) in baseline {
        diff[k] = json!([old, null])
    }
    ensure!(
        items
            .values()
            .any(|e| !e.directory && e.name.starts_with("resources/")),
        "cannot promote empty storage"
    );
    confirm(s.epoch, diff, review)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legacy_publication_parts_are_not_migration_inputs() {
        for leaf in [
            ".试题.pdf.nwuicu-123.part",
            ".archive.nwuicu-2.tar.gz.nwuicu-7.part",
            ".sample.nwuicu-upload.part",
        ] {
            assert!(unfinished(leaf), "{leaf}");
            assert!(!valid(&format!("resources/group/{leaf}")), "{leaf}");
        }
        for leaf in [
            "download.part",
            ".backup.part",
            "notes.nwuicu-123.part",
            "..nwuicu-123.part",
            ".notes.nwuicu-.part",
            ".notes.nwuicu-12a.part",
            ".notes.nwuicu-12.part.txt",
            ".nwuicu-management",
        ] {
            assert!(!unfinished(leaf), "{leaf}");
            assert!(valid(&format!("resources/group/{leaf}")), "{leaf}");
        }
    }
}
