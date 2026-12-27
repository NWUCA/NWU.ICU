use super::*;
mod index;
pub use index::reindex;
pub(super) use index::snapshot;

pub async fn browse(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    let paging = (param(&q, "paged", "") == "1").then_some(&q);
    Ok(crate::success(
        folder_data(&app, &a, param(&q, "path", "/"), paging).await?,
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
pub(super) fn order(entries: &mut [Entry]) {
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

pub(super) const PAGE_SIZE: usize = 100;

pub(super) fn listing_order(q: &Params) -> (&'static str, &'static str) {
    let by = match param(q, "sort", "name") {
        "size" => "size",
        "modified" => "modified",
        _ => "name",
    };
    let direction = match param(q, "direction", "") {
        "asc" => "asc",
        "desc" => "desc",
        _ if by == "name" => "asc",
        _ => "desc",
    };
    (by, direction)
}

// Called after ACL filtering and natural ordering. Small directories keep their
// original order so that the browser can change sort without another request.
fn directory_page(files: &mut Vec<Entry>, info: &mut Value, q: &Params) {
    let count = files.len();
    if count <= PAGE_SIZE {
        return;
    }
    let folders = files.partition_point(|e| e.dir);
    let page = (page_number(q).unwrap_or(1) as usize).min(count.div_ceil(PAGE_SIZE));
    let (by, direction) = listing_order(q);
    let desc = direction == "desc";
    let (dirs, docs) = files.split_at_mut(folders);
    for group in [dirs, docs] {
        if by == "name" {
            if desc {
                group.reverse();
            }
        } else {
            // Stable ties retain natural name order, including equal timestamps
            // at the microsecond precision used by FileView.
            group.sort_by(|a, b| {
                let cmp = if by == "modified" {
                    a.ns.div_euclid(1000).cmp(&b.ns.div_euclid(1000))
                } else {
                    a.size.cmp(&b.size)
                };
                if desc { cmp.reverse() } else { cmp }
            });
        }
    }
    files.truncate(page * PAGE_SIZE);
    files.drain(..(page - 1) * PAGE_SIZE);
    info["total_count"] = json!(count);
    info["directory_count"] = json!(folders);
    info["page"] = json!(page);
}

pub async fn folder(app: &App, a: &Actor, path: &str, q: &Params) -> Result<Value> {
    Ok(json!(folder_data(app, a, path, Some(q)).await?))
}
async fn folder_data(app: &App, a: &Actor, path: &str, paging: Option<&Params>) -> Result<Folder> {
    check_path(path, false)?;
    let rules = Rules::load(app, a).await?;
    rules.require(path)?;
    let e = stat(&app.db, path).await?;
    let mut files = list(&app.db, if e.dir { path } else { parent(path) }).await?;
    let (readme, warning) = store::readme(&app.db, &files).await;
    rules.verify(&app.db).await?;
    let mut v = e.file();
    v["readme"] = json!(readme);
    v["readme_warning"] = json!(warning);
    v["download_gate_enabled"] = json!(gate_enabled());
    v["indexable"] = json!(rules.mode(path) == Access::Public);
    if e.dir {
        files.retain(|f| check_path(&f.path, false).is_ok() && rules.mode(&f.path) <= rules.level);
        order(&mut files);
        v["page_size"] = json!(PAGE_SIZE);
        if let Some(q) = paging {
            directory_page(&mut files, &mut v, q);
        }
    }
    Ok(Folder {
        info: v,
        entries: e.dir.then_some(Entries(files)),
    })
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
pub async fn search(app: &App, a: &Actor, keyword: &str, page: i64, size: i64) -> Result<Value> {
    if page < 1 || !(1..=1000).contains(&size) {
        return Err(invalid("page"));
    }
    let rules = Rules::load(app, a).await?;
    rules.require("/")?;
    let idx = snapshot(app, false).await?;
    idx.verify(&rules)?;
    let hits = idx.matches(&rules, keyword, "all", false, |a, b| {
        (!a.dir, parent(&a.path)).cmp(&(!b.dir, parent(&b.path)))
    });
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
    // The disk API and server-rendered search share this entry point. The
    // global search endpoint charges its own request and calls search() above.
    auth::limit(app, a, "search").await?;
    let rules = Rules::load(app, a).await?;
    rules.require(path)?;
    let idx = snapshot(app, false).await?;
    idx.verify(&rules)?;
    let current = idx.get(path).ok_or_else(missing)?;
    let dir = if current.dir { path } else { parent(path) };
    let hits = idx.matches(&rules, key, typ, desc && by == "name", |a, b| {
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
