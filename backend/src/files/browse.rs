use super::*;
use std::sync::LazyLock;
use tokio::sync::Mutex;

pub async fn browse(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    Ok(crate::success(
        folder_data(&app, &a, param(&q, "path", "/")).await?,
        "",
    ))
}
fn natural(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(|c: char| c.is_ascii_digit()) {
        out.push_str(&rest[..i]);
        rest = &rest[i..];
        let end = rest
            .find(|c: char| !c.is_ascii_digit())
            .unwrap_or(rest.len());
        let n = rest[..end].trim_start_matches('0');
        out.push_str(&format!("\0{:08}{n}", n.len()));
        rest = &rest[end..];
    }
    out.push_str(rest);
    out
}
fn spelling(s: &str) -> String {
    crate::community::pinyin(s).to_lowercase()
}
fn search_keys(name: &str) -> (String, String) {
    let literal = fold(name);
    let py = spelling(&literal);
    (literal, py)
}
fn order(entries: &mut [Entry]) {
    entries.sort_by_cached_key(|e| {
        let n = name(&e.path);
        (!e.dir, natural(&spelling(n)), fold(n), e.path.clone())
    })
}
#[derive(Serialize)]
struct Folder {
    #[serde(flatten)]
    info: Value,
    #[serde(skip_serializing_if = "Option::is_none")]
    entries: Option<Entries>,
}

struct Entries(Vec<Entry>);
impl Serialize for Entries {
    fn serialize<S: serde::Serializer>(
        &self,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        serializer.collect_seq(self.0.iter().map(Entry::view))
    }
}

pub async fn folder(app: &App, a: &Actor, path: &str) -> Result<Value> {
    Ok(json!(folder_data(app, a, path).await?))
}
async fn folder_data(app: &App, a: &Actor, path: &str) -> Result<Folder> {
    check_path(path, false)?;
    let rules = Rules::load(app, a).await?;
    rules.require(path)?;
    let e = stat(&app.db, path).await?;
    let mut files = list(&app.db, if e.dir { path } else { parent(path) }).await?;
    let (readme, warning) = store::readme(&app.db, &files).await;
    let mut v = e.file();
    v["readme"] = json!(readme);
    v["readme_warning"] = json!(warning);
    v["download_gate_enabled"] = json!(gate_enabled());
    v["indexable"] = json!(rules.mode(path) == Access::Public);
    if e.dir {
        files.retain(|f| check_path(&f.path, false).is_ok() && rules.mode(&f.path) <= rules.level);
        order(&mut files);
        v["page_size"] = json!(100);
    }
    Ok(Folder {
        info: v,
        entries: e.dir.then_some(Entries(files)),
    })
}

// One process-wide immutable snapshot. No per-user results or access rules
// survive a request. A revision or a local root change invalidates the snapshot.
pub struct Index {
    pub entries: Vec<Entry>,
    keys: Vec<(String, String)>,
    pub updated: DateTime<Utc>,
    revision: String,
}
impl Index {
    pub fn summary(&self) -> Value {
        let dirs = self.entries.iter().filter(|e| e.dir).count();
        let size = self.entries.iter().map(|e| e.size).sum::<i64>();
        json!({"updated_at":self.updated,"summary":{"directory_count":dirs,"file_count":self.entries.len()-dirs,"total_file_size":size,"total_file_size_display":display_size(size)}})
    }
}
static INDEX: LazyLock<Mutex<Option<Arc<Index>>>> = LazyLock::new(|| Mutex::new(None));
pub async fn reindex(app: &App) -> Result<()> {
    snapshot(app, true).await.map(drop)
}
pub async fn invalidate() {
    *INDEX.lock().await = None;
}
pub async fn snapshot(app: &App, force: bool) -> Result<Arc<Index>> {
    let revision = if remote() {
        sqlx::query_scalar::<_, String>(
            "SELECT revision::text FROM common_storagestate WHERE id=1 AND authority='r2'",
        )
        .fetch_one(&app.db)
        .await?
    } else {
        if force {
            store::touch_index(&mut *app.db.acquire().await?).await?;
        }
        let revision =
            sqlx::query_scalar::<_, Uuid>("SELECT revision FROM resource_index_revision WHERE id")
                .fetch_optional(&app.db)
                .await?
                .unwrap_or_default();
        let root = storage_root();
        format!(
            "{root:?}:{revision}:{}",
            store::epoch_ns(
                tokio::fs::metadata(&root)
                    .await
                    .map_err(|_| unavailable())?
                    .modified()?
            )
        )
    };
    // The common cache hit only needs the lock for a single Arc clone. The
    // miss path serializes scans so a cold start never fans out full walks.
    let mut cached = INDEX.lock().await;
    if !force
        && let Some(data) = &*cached
        && data.revision == revision
    {
        return Ok(data.clone());
    }
    let mut entries = store::all(&app.db).await?;
    let idx = store::blocking(move || {
        order(&mut entries);
        let keys = entries.iter().map(|e| search_keys(name(&e.path))).collect();
        Ok(Arc::new(Index {
            entries,
            keys,
            updated: Utc::now(),
            revision,
        }))
    })
    .await?;
    *cached = Some(idx.clone());
    Ok(idx)
}
fn filename_matches(name: &str, spelling: &str, q: &str) -> bool {
    if name.contains(q) {
        return true;
    }
    if q.is_ascii() {
        return spelling.contains(q);
    }
    q.bytes().any(|b| b.is_ascii_alphabetic()) && crate::community::mixed_match(name, q)
}
fn matches<'i>(idx: &'i Index, rules: &Rules, keyword: &str, typ: &str) -> Vec<&'i Entry> {
    let q = fold(keyword);
    idx.entries
        .iter()
        .zip(&idx.keys)
        .filter_map(|(e, (n, py))| {
            (e.path != "/"
                && (typ == "all" || (typ == "directory") == e.dir)
                && filename_matches(n, py, &q)
                && rules.level >= rules.mode(&e.path))
            .then_some(e)
        })
        .collect()
}
pub async fn search(app: &App, a: &Actor, keyword: &str, page: i64, size: i64) -> Result<Value> {
    if page < 1 || !(1..=1000).contains(&size) {
        return Err(invalid("page"));
    }
    let rules = Rules::load(app, a).await?;
    rules.require("/")?;
    let idx = snapshot(app, false).await?;
    let mut hits = matches(&idx, &rules, keyword, "all");
    hits.sort_by(|a, b| (!a.dir, parent(&a.path)).cmp(&(!b.dir, parent(&b.path))));
    let count = hits.len() as i64;
    let found:Vec<_>=hits.into_iter().skip((page-1).saturating_mul(size) as usize).take(size as usize).map(|e|{
        json!({"name":name(&e.path),"size":e.size,"path":parent(&e.path),"type":if e.dir{"dir"}else{"file"},"url":"/disk"})
    }).collect();
    Ok(
        json!({"search_result":found,"total_pages":(count+size-1)/size,"current_page":page,"has_next":count>page.saturating_mul(size),"has_previous":page>1,"total_count":count}),
    )
}
pub async fn query(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    Ok(ok(results(&app, &a, &q).await?))
}
pub async fn results(app: &App, a: &Actor, q: &Params) -> Result<Value> {
    let path = param(q, "path", "/");
    check_path(path, false)?;
    let rules = Rules::load(app, a).await?;
    rules.require(path)?;
    let key = param(q, "q", "").trim();
    if key.is_empty() || key.chars().count() > 200 {
        return Err(invalid("q"));
    }
    let typ = param(q, "type", "all");
    if !matches!(typ, "all" | "directory" | "file") {
        return Err(invalid("type"));
    }
    let by = param(q, "sort", "name");
    if !matches!(by, "name" | "size" | "modified") {
        return Err(invalid("sort"));
    }
    let desc = match param(q, "direction", if by == "name" { "asc" } else { "desc" }) {
        "desc" => true,
        "asc" => false,
        _ => return Err(invalid("direction")),
    };
    let mut n = page_number(q)? as usize;
    let idx = snapshot(app, false).await?;
    let current = idx
        .entries
        .iter()
        .find(|e| e.path == path)
        .ok_or_else(missing)?;
    let dir = if current.dir { path } else { parent(path) };
    let mut hits = matches(&idx, &rules, key, typ);
    if desc && by == "name" {
        hits.reverse()
    }
    hits.sort_by(|a, b| {
        let primary = |e: &Entry| (parent(&e.path) != dir, !e.dir);
        primary(a).cmp(&primary(b)).then_with(|| {
            let cmp = match by {
                "size" => a.size.cmp(&b.size),
                "modified" => a.ns.cmp(&b.ns),
                _ => std::cmp::Ordering::Equal,
            };
            if desc { cmp.reverse() } else { cmp }
        })
    });
    match param(q, "clamp_page", "false") {
        "true" | "1" => n = n.min(hits.len().div_ceil(100).max(1)),
        "false" | "0" => {}
        _ => return Err(invalid("clamp_page")),
    }
    let count = hits.len();
    let entries: Vec<_> = hits
        .into_iter()
        .skip((n - 1) * 100)
        .take(100)
        .map(Entry::file)
        .collect();
    Ok(json!({"entries":entries,"total_count":count,"page":n,"page_size":100}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn literal_chinese_and_mixed_file_queries() {
        let find = |name: &str, q: &str| {
            let (literal, py) = search_keys(name);
            filename_matches(&literal, &py, &fold(q))
        };
        assert!(find("Straße数学.pdf", "StraßeShuXue"));
        assert!(find("Straße数学.pdf", "STRASSEshuxue"));
        assert!(find("实验.pdf", "实验"));
        assert!(!find("食盐.pdf", "实验"));
        assert!(!find("机械原理", "计"));
        assert!(find("高等数学.pdf", "ShuXue"));
        assert!(find("高等数学.pdf", "数Xue"));
        assert!(!find("输血.pdf", "数xue"));
        assert!(find("重庆银行", "重qing银hang"));
        assert!(find("重庆银行", "chong庆银行"));
        assert!(find("音乐节", "yin乐"));
        assert!(!find("银行", "yin行长"));
        assert!(!find("音悦节", "yin乐"));
    }
    #[test]
    fn pinyin_and_natural_order() {
        assert!(natural("a9") < natural("a10"));
        assert_eq!(spelling("高数A-1"), "gaoshua-1");
        assert_eq!(spelling("重庆银行音乐节"), "chongqingyinhangyinyuejie");
    }
}
