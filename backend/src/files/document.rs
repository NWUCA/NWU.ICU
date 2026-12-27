use super::*;
use percent_encoding::percent_decode_str;
use std::sync::LazyLock;

fn origin() -> String {
    text(&crate::site_config()["site_origin"]).to_owned()
}
fn redirect(url: String) -> Result {
    Response::builder()
        .status(301)
        .header(header::LOCATION, url)
        .body(Body::empty())
        .map_err(|_| invalid("path"))
}
fn legacy_location(raw: &str) -> Result<Option<String>> {
    let (p, q) = raw.split_once('?').unwrap_or((raw, ""));
    let decoded = percent_decode_str(p)
        .decode_utf8()
        .map_err(|_| invalid("path"))?;
    if !decoded.starts_with('/') || decoded.starts_with("//") {
        return Err(invalid("path"));
    }
    if matches!(decoded.split('/').nth(1), Some("api" | "assets" | "static")) {
        return Ok(None);
    }
    let file = decoded.starts_with("/d/") || decoded.starts_with("/p/");
    let mut p = if file { &decoded[2..] } else { &decoded };
    if p == "/local" {
        p = "/"
    } else if p.starts_with("/local/") {
        p = &p[6..]
    }
    if p.len() > 1 {
        p = p.strip_suffix('/').unwrap_or(p)
    }
    check_path(p, false)?;
    let mut path = p.to_owned();
    if let Some(rest) = p.strip_prefix("/【3】学院课程/") {
        let (part, tail) = rest.split_once('/').unwrap_or((rest, ""));
        let map: HashMap<String, String> = serde_json::from_str(include_str!("aliases.json"))?;
        if let Some(alias) = map.get(part) {
            path = format!("/【3】学院课程/{alias}");
            if !tail.is_empty() {
                path.push('/');
                path.push_str(tail)
            }
        }
    }
    let dest = if file {
        let inline = if decoded.starts_with("/p/") {
            "&inline=1"
        } else {
            ""
        };
        format!(
            "{}/api/resources/file/legacy/?path={}{inline}",
            origin(),
            encoded(&path)
        )
    } else {
        let query = q
            .split('&')
            .filter(|kv| {
                let k = kv.split('=').next().unwrap_or_default();
                !kv.is_empty()
                    && !matches!(
                        percent_decode_str(k)
                            .decode_utf8_lossy()
                            .to_ascii_lowercase()
                            .as_str(),
                        "sign" | "signature" | "token" | "access" | "password"
                    )
            })
            .collect::<Vec<_>>()
            .join("&");
        let mut dest = origin() + &disk_url(&path);
        if !query.is_empty() {
            dest.push('?');
            dest.push_str(&query)
        }
        dest
    };
    Ok(Some(dest))
}
pub async fn legacy(h: HeaderMap) -> Result {
    let raw = h
        .get("x-legacy-uri")
        .and_then(|v| std::str::from_utf8(v.as_bytes()).ok())
        .ok_or_else(|| invalid("path"))?;
    match legacy_location(raw)? {
        Some(url) => redirect(url),
        None => Ok(StatusCode::GONE.into_response()),
    }
}
pub async fn robots() -> Response {
    ([(header::CACHE_CONTROL,"public, max-age=300")],format!("User-agent: *\nAllow: /\nDisallow: /admin/\nDisallow: /manage\nSitemap: {}/sitemap.xml\n",origin())).into_response()
}
pub async fn sitemap(State(app): State<App>, Query(q): Query<Params>) -> Result {
    let idx = browse::snapshot(&app, false).await?;
    let rules = Rules::load(&app, &Actor::default()).await?;
    idx.verify(&rules)?;
    let xml = sitemap_xml(idx.entries(), &rules, &q)?;
    Ok((
        [(header::CONTENT_TYPE, "application/xml; charset=utf-8")],
        xml,
    )
        .into_response())
}
fn sitemap_xml<'a>(
    entries: impl IntoIterator<Item = &'a Entry>,
    rules: &Rules,
    q: &Params,
) -> Result<String> {
    use std::fmt::Write;
    const SIZE: usize = 10_000;
    let mut rows = entries
        .into_iter()
        .filter(|e| rules.mode(&e.path) == Access::Public)
        .collect::<Vec<_>>();
    let pages = rows.len().div_ceil(SIZE).max(1);
    let site = origin()
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let mut xml = String::from(r#"<?xml version="1.0" encoding="utf-8"?>"#);
    if q.contains_key("page") {
        let page = page_number(q).map_err(|_| missing())? as usize;
        if page > pages {
            return Err(missing());
        }
        rows.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        xml.push_str(r#"<urlset xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#);
        for item in rows.into_iter().skip((page - 1) * SIZE).take(SIZE) {
            let _ = write!(
                xml,
                "<url><loc>{site}{}</loc><lastmod>{}</lastmod></url>",
                disk_url(&item.path),
                DateTime::from_timestamp_nanos(item.ns).to_rfc3339()
            );
        }
        xml.push_str("</urlset>");
    } else {
        xml.push_str(r#"<sitemapindex xmlns="http://www.sitemaps.org/schemas/sitemap/0.9">"#);
        for n in 1..=pages {
            let _ = write!(
                xml,
                "<sitemap><loc>{site}/sitemap.xml?page={n}</loc></sitemap>"
            );
        }
        xml.push_str("</sitemapindex>");
    }
    Ok(xml)
}
static TEMPLATES: LazyLock<std::result::Result<minijinja::Environment<'static>, minijinja::Error>> =
    LazyLock::new(|| {
        let mut env = minijinja::Environment::new();
        env.add_template("page.html", include_str!("document.html"))?;
        Ok(env)
    });
fn render(data: &Value) -> Result<String> {
    let failed = |e: &minijinja::Error| {
        tracing::error!(line=?e.line(),"resource template rendering failed");
        ApiError::internal()
    };
    let env = TEMPLATES.as_ref().map_err(failed)?;
    env.get_template("page.html")
        .and_then(|template| template.render(data))
        .map_err(|e| failed(&e))
}
fn row(e: &Value) -> Value {
    let p = text(&e["path"]);
    let day = DateTime::parse_from_rfc3339(text(&e["modified_at"]))
        .ok()
        .map(|dt| {
            (dt.to_utc() + chrono::Duration::hours(8))
                .format("%Y/%m/%d")
                .to_string()
        })
        .unwrap_or_else(|| "—".into());
    json!({"name":e["name"],"url":disk_url(p),"type":e["type"],"size_label":e["size"].as_i64().map(display_size).unwrap_or_else(||"—".into()),"modified_at":e["modified_at"],"date":day})
}
fn file_actions(ctx: &mut Value, content: &Value, path: &str, q: &Params) {
    let supported = delivery::inline_type(path).is_some();
    let preview = supported && param(q, "preview", "") == "1";
    if preview {
        ctx["preview"] = json!(true);
        ctx["noindex"] = json!(true);
    }
    if content["download_gate_enabled"] != false {
        return;
    }
    let download = format!("/api/resources/file/?path={}", encoded(path));
    if preview {
        if content["indexable"] == true {
            ctx["fallback_url"] = json!(format!("{download}&inline=1"));
        }
    } else {
        ctx["download_url"] = json!(download);
        if supported {
            ctx["preview_url"] = json!(format!("{}?preview=1", disk_url(path)));
        }
    }
}
async fn document_rows(
    app: &App,
    a: &Actor,
    dir: &str,
    q: &Params,
    content: &Value,
    ctx: &mut Value,
) -> Option<i32> {
    let rows = content["entries"].as_array()?;
    let folders = rows
        .iter()
        .filter(|item| item["type"] == "directory")
        .count();
    ctx["folders"] = json!(folders);
    ctx["files"] = json!(rows.len() - folders);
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
    let keyword = param(q, "q", "")
        .trim()
        .chars()
        .take(200)
        .collect::<String>();
    let mut page = page_number(q).unwrap_or(1) as usize;
    let mut link = format!("{}?sort={by}&direction={direction}", disk_url(dir));
    let entries;
    let count;
    if !keyword.is_empty() {
        ctx["keyword"] = json!(keyword);
        ctx["clear_url"] = json!(link);
        link.push_str(&format!("&q={}", encoded(&keyword)));
        let args = Params::from([
            ("sort".into(), by.into()),
            ("direction".into(), direction.into()),
            ("q".into(), keyword.clone()),
            ("path".into(), dir.into()),
            ("clamp_page".into(), "true".into()),
            ("page".into(), page.to_string()),
        ]);
        let query = json!({"page":page,"sort":by,"direction":direction,"q":keyword,"path":dir});
        let hits = match browse::results(app, a, &args).await {
            Ok(hits) => hits,
            Err(error) if error.status == StatusCode::TOO_MANY_REQUESTS => {
                let seconds = error.retry.unwrap_or(1);
                ctx["search_error"] = json!(format!("搜索过于频繁，请在 {seconds} 秒后重试。"));
                ctx["pages"] = json!(1);
                // Let the client hydrate the error without submitting the search again.
                ctx["search_bootstrap"] = json!({"query":query,"retry_after":seconds});
                return Some(seconds);
            }
            Err(_) => {
                ctx["search_error"] = json!("搜索暂时不可用，请稍后重试。");
                ctx["pages"] = json!(1);
                return None;
            }
        };
        count = hits["total_count"].as_u64().unwrap_or_default() as usize;
        entries = hits["entries"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|e| {
                let mut v = row(e);
                let p = parent(text(&e["path"]));
                v["parent"] = json!(if p == dir { "当前目录" } else { p });
                v
            })
            .collect::<Vec<_>>();
        ctx["search_bootstrap"] = json!({"query":query,"contents":hits});
    } else {
        count = rows.len();
        page = page.min(count.div_ceil(100).max(1));
        let mut sorted = rows.iter().collect::<Vec<_>>();
        let desc = direction == "desc";
        if by == "name" && desc {
            sorted.reverse()
        }
        sorted.sort_by(|a, b| {
            text(&a["type"]).cmp(text(&b["type"])).then_with(|| {
                let ord = match by {
                    "modified" => text(&a["modified_at"]).cmp(text(&b["modified_at"])),
                    "size" => a["size"].as_i64().cmp(&b["size"].as_i64()),
                    _ => std::cmp::Ordering::Equal,
                };
                if desc { ord.reverse() } else { ord }
            })
        });
        entries = sorted
            .into_iter()
            .skip((page - 1) * 100)
            .take(100)
            .map(row)
            .collect();
    }
    let pages = count.div_ceil(100).max(1);
    page = page.min(pages);
    ctx["entries"] = Value::Array(entries);
    ctx["page"] = json!(page);
    ctx["pages"] = json!(pages);
    if page > 1 {
        ctx["previous_url"] = json!(format!("{link}&page={}", page - 1))
    }
    if page < pages {
        ctx["next_url"] = json!(format!("{link}&page={}", page + 1))
    }
    None
}
pub async fn page(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    h: HeaderMap,
) -> Result {
    let raw = uri.path().strip_prefix("/disk").unwrap_or_default();
    let decoded = percent_decode_str(raw)
        .decode_utf8()
        .map_err(|_| invalid("path"))?;
    let path = if decoded.len() <= 1 {
        "/"
    } else {
        decoded.strip_suffix('/').unwrap_or(&decoded)
    };
    let mut q = Params::new();
    for (k, v) in url::form_urlencoded::parse(uri.query().unwrap_or_default().as_bytes()) {
        q.entry(k.into_owned())
            .and_modify(String::clear)
            .or_insert(v.into_owned());
    }
    let site = env("WEBSITE_NAME", "本站");
    let request = uri.path_and_query().map_or("/disk", |v| v.as_str());
    let mut ctx = json!({"site_name":site,"site_config":crate::site_config(),"request_url":request,"escaped_url":encoded(request),"noindex":true,
        "css":include_str!("document.css"),"readme_collapsed":header_value(&h,"cookie").split(';').any(|part|part.trim()=="resource_readme_collapsed=true")});
    let mut code = StatusCode::OK;
    let mut retry_after = None;
    match browse::folder(&app, &a, path).await {
        Err(error) => {
            let (status, title, reason) = match error.status {
                StatusCode::UNAUTHORIZED => (401, "资料需要登录", "此目录需要登录后访问。"),
                s if s.is_server_error() => (503, "资料暂不可用", "资料暂时无法读取，请稍后重试。"),
                _ => (404, "资料未找到", "这个资料不存在、已移动或无权访问。"),
            };
            code = StatusCode::from_u16(status).map_err(|_| ApiError::internal())?;
            ctx["title"] = json!(format!("{title} - {site}"));
            ctx["error"] = json!(reason);
            ctx["status"] = json!(status);
            ctx["contents"] = json!({});
        }
        Ok(content) => {
            if raw.ends_with('/') {
                let url = disk_url(path);
                return redirect(if let Some(query) = uri.query() {
                    format!("{url}?{query}")
                } else {
                    url
                });
            }
            let mut crumbs = vec![json!({"name":"全部资料","url":"/disk"})];
            let mut current = String::new();
            for n in path.split('/').filter(|s| !s.is_empty()) {
                current.push('/');
                current.push_str(n);
                crumbs.push(json!({"name":n,"url":disk_url(&current)}));
            }
            ctx["breadcrumbs"] = Value::Array(crumbs);
            ctx["canonical"] = json!(origin() + &disk_url(path));
            ctx["noindex"] = json!(content["indexable"] != true);
            let title = name(path);
            if content["type"] == "directory" {
                if path == "/" {
                    ctx["title"] = json!(format!("资料下载 - {site}"));
                    ctx["description"] = json!(format!("浏览和下载 {site} 公开学习资料。"));
                } else {
                    ctx["title"] = json!(format!("{title} - 资料下载 - {site}"));
                    ctx["description"] = json!(format!("{title}，浏览目录中的学习资料和文件。"));
                    ctx["parent_url"] = json!(disk_url(parent(path)));
                }
                retry_after = document_rows(&app, &a, path, &q, &content, &mut ctx).await;
                if retry_after.is_some() {
                    code = StatusCode::TOO_MANY_REQUESTS;
                }
            } else {
                let folder = if parent(path) == "/" {
                    "资料下载"
                } else {
                    name(parent(path))
                };
                ctx["title"] = json!(format!("{title} - {folder} - {site}"));
                ctx["description"] = json!(format!(
                    "{title}，所属目录：{folder}。查看文件信息与下载入口。"
                ));
                ctx["file"] = row(&content);
                file_actions(&mut ctx, &content, path, &q);
            }
            ctx["contents"] = content;
        }
    }
    let mut response = (code, axum::response::Html(render(&ctx)?)).into_response();
    if let Some(seconds) = retry_after {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, seconds.into());
    }
    if code == StatusCode::SERVICE_UNAVAILABLE {
        response
            .headers_mut()
            .insert(header::RETRY_AFTER, header::HeaderValue::from_static("300"));
    } else if ctx["noindex"] == true {
        response.headers_mut().insert(
            "x-robots-tag",
            header::HeaderValue::from_static("noindex, follow"),
        );
    }
    Ok(response)
}
#[cfg(test)]
mod tests {
    use super::*;

    fn file_page(path: &str, preview: &str, gated: bool, public: bool) -> Result<String> {
        let content = json!({"path":path,"name":name(path),"type":"file",
            "download_gate_enabled":gated,"indexable":public});
        let mut ctx = json!({"site_config":{},"contents":content,"file":row(&content)});
        let q = Params::from([("preview".into(), preview.into())]);
        file_actions(&mut ctx, &content, path, &q);
        render(&ctx)
    }

    #[test]
    fn preview_uses_the_document_entry_and_scopes_blob_frames() -> Result<()> {
        let path = "/course/a #1%.PDF";
        let detail = file_page(path, "", false, true)?;
        assert!(detail.contains("a%20%231%25.PDF?preview=1"));
        assert!(detail.contains(r#"rel="nofollow noopener noreferrer" target="_blank""#));
        assert!(!detail.contains("inline=1"));
        assert!(detail.contains("frame-src 'none';"));

        let preview = file_page(path, "1", false, true)?;
        assert!(preview.contains("frame-src blob:;"));
        assert!(preview.contains("object-src 'none';"));
        assert!(preview.contains("noindex, follow"));
        assert!(preview.contains("正在打开预览"));
        assert!(preview.contains("resource-bootstrap"));
        assert!(preview.contains("site-config-bootstrap"));
        assert!(preview.contains("/resource-entry.js"));
        assert!(!preview.contains("下载文件"));
        let (before, rest) = preview.split_once("<noscript>").unwrap();
        let (fallback, after) = rest.split_once("</noscript>").unwrap();
        assert!(fallback.contains("path=%2Fcourse%2Fa%20%231%25.PDF&amp;inline=1"));
        assert!(!before.contains("inline=1") && !after.contains("inline=1"));
        Ok(())
    }

    #[test]
    fn preview_respects_access_and_format_checks() -> Result<()> {
        for (gated, public) in [(true, true), (false, false)] {
            let page = file_page("/example.txt", "1", gated, public)?;
            assert!(page.contains("正在打开预览"));
            assert!(!page.contains("inline=1"));
        }
        for (path, value) in [("/test.html", "1"), ("/test.pdf", "0")] {
            let page = file_page(path, value, false, true)?;
            assert!(page.contains("frame-src 'none';"));
            assert!(!page.contains("正在打开预览"));
        }
        Ok(())
    }

    #[test]
    fn sitemap_paginates_public_entries_only_in_path_order() -> Result<()> {
        let entries: Vec<Entry> = (0..=10_000)
            .rev()
            .map(|i| Entry {
                path: format!("/{i:05}.pdf"),
                dir: false,
                size: 1,
                ns: 0,
                hash: String::new(),
                local_identity: None,
            })
            .collect();
        let all = Rules::from_rows(Access::Public, vec![]);
        let limited = Rules::from_rows(Access::Public, vec![("/00000.pdf".into(), "login".into())]);
        let index = |rules| sitemap_xml(&entries, rules, &Params::new());
        assert_eq!(index(&limited)?.matches("<sitemap>").count(), 1);
        assert_eq!(index(&all)?.matches("<sitemap>").count(), 2);
        let page = |rules, n: &str| {
            sitemap_xml(&entries, rules, &Params::from([("page".into(), n.into())]))
        };
        let first = page(&all, "1")?;
        let second = page(&all, "2")?;
        assert_eq!(first.matches("<url>").count(), 10_000);
        assert!(first.contains("/disk/09999.pdf</loc>"));
        assert!(!first.contains("/disk/10000.pdf</loc>"));
        assert_eq!(second.matches("<url>").count(), 1);
        assert!(second.contains("/disk/10000.pdf</loc>"));
        for invalid in ["0", "2", "-1", "bad"] {
            assert_eq!(
                page(&limited, invalid).unwrap_err().status,
                StatusCode::NOT_FOUND
            );
        }
        Ok(())
    }

    #[test]
    fn one_decode_and_no_credentials() -> Result<()> {
        assert!(
            legacy_location("/d/local/foo%2523.txt?sign=old")?
                .is_some_and(|s| s.ends_with("path=%2Ffoo%2523.txt"))
        );
        assert!(
            legacy_location("/local/目录?%73ign=old&page=2")?
                .is_some_and(|s| s.ends_with("?page=2"))
        );
        assert!(legacy_location("/api/download")?.is_none());
        assert!(legacy_location("/%2e%2e/x").is_err());
        Ok(())
    }
    #[test]
    fn json_bootstrap_cannot_close_script() -> Result<()> {
        let page = render(
            &json!({"site_config":{},"contents":{"path":"/","type":"directory","readme":"</script><script>bad()"},"pages":1}),
        )?;
        assert!(page.contains("resource-bootstrap"));
        assert!(!page.contains("</script><script>bad()"));
        Ok(())
    }
}
