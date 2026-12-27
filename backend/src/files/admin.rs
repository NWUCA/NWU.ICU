use super::*;
use store::Changes;
mod rename;

fn file_error(status: u16, msg: &str) -> ApiError {
    ApiError::new(status, "files", "resource_file_operation", msg)
}
fn conflict() -> ApiError {
    file_error(409, "文件已被修改或命名冲突，请刷新列表后重试。")
}
pub(super) fn filename(n: &str) -> Result<()> {
    let base = n
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (base.len() == 4
            && (base.starts_with("COM") || base.starts_with("LPT"))
            && matches!(base.as_bytes()[3], b'1'..=b'9'));
    if n.is_empty()
        || n.chars().count() > 255
        || n.contains(['/', '\\', '<', '>', ':', '"', '|', '?', '*'])
        || device
        || check_path(&format!("/{n}"), true).is_err()
    {
        return Err(file_error(
            400,
            "文件名不合法或无法在 Windows 与 Linux 间通用。",
        ));
    }
    Ok(())
}
async fn audit(
    c: &mut PgConnection,
    a: &Actor,
    action: &str,
    p: &str,
    dest: &str,
    detail: Value,
) -> Result<()> {
    sqlx::query(
        "INSERT INTO common_resourceauditevent(actor,action,path,destination,detail,created_at)
        SELECT username,$2,$3,$4,$5,now() FROM user_user WHERE id=$1",
    )
    .bind(a.user)
    .bind(action)
    .bind(p)
    .bind(dest)
    .bind(detail)
    .execute(c)
    .await?;
    Ok(())
}
async fn children(db: &mut PgConnection, p: &str) -> Result<Vec<Entry>> {
    check_path(p, false)?;
    list_directory(db, p).await
}
async fn list_directory(db: &mut PgConnection, p: &str) -> Result<Vec<Entry>> {
    if !stat(&mut *db, p).await?.dir {
        return Err(file_error(400, "请选择文件夹。"));
    }
    list(db, p).await
}
async fn destination(
    db: &mut PgConnection,
    dir: &str,
    n: &str,
    rename_from: Option<&Entry>,
) -> Result<String> {
    filename(n)?;
    let dest = join(dir, n);
    let key = fold(n);
    // Only the exact, version-checked source can be exempt from collision
    // detection. Another equivalent name in a legacy directory still blocks it.
    if rename_from.is_some_and(|e| e.path == dest) {
        return Err(conflict());
    }
    let old_folder = rename_from.filter(|e| e.dir).map(|e| fold(name(&e.path)));
    for e in children(db, dir).await? {
        if rename_from.is_some_and(|old| old.path == e.path) {
            continue;
        }
        let other = fold(name(&e.path));
        // A legacy sibling can share the original folded ACL. Moving the
        // rule to just one of them would silently relax the other's access.
        if other == key || (e.dir && old_folder.as_ref() == Some(&other)) {
            return Err(conflict());
        }
    }
    Ok(dest)
}
pub async fn directory(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let dir = param(&q, "path", "/");
    // Legacy README.md directories may be inspected and emptied, never used as destinations.
    check_path(dir, true)?;
    let mut items = list_directory(&mut *app.db.acquire().await?, dir).await?;
    items.retain(|e| check_path(&e.path, true).is_ok());
    items.sort_by_cached_key(|e| (!e.dir, fold(&e.path)));
    let entries: Vec<_> = items
        .iter()
        .map(|e| {
            let mut row = e.file();
            row["version"] = row
                .as_object_mut()
                .and_then(|o| o.remove("revision"))
                .unwrap_or_else(|| json!(e.version()));
            row
        })
        .collect();
    Ok(ok(
        json!({"path":dir,"max_file_size":SINGLE,"max_files":COUNT,"entries":entries}),
    ))
}
pub async fn access(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let p = param(&q, "path", "/");
    check_path(p, true)?;
    if !stat(&app.db, p).await?.dir {
        return Err(missing());
    }
    let rows:Vec<Value>=sqlx::query_scalar("SELECT jsonb_build_object('path',path,'mode',mode) FROM common_resourceaccessrule ORDER BY path").fetch_all(&app.db).await?;
    let mode = rows
        .iter()
        .find(|r| r["path"] == p)
        .map_or("public", |r| text(&r["mode"]));
    let rules = Rules::load(&app, &a).await?;
    Ok(ok(
        json!({"path":p,"rules":rows,"mode":mode,"effective":rules.mode(p)}),
    ))
}
pub async fn access_change(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let p = text(&data["path"]);
    check_path(p, true)?;
    let mut tx = edit_tx(&app.db).await?;
    if p.chars().count() > 2048 || !stat(&mut *tx, p).await?.dir {
        return Err(invalid("path"));
    }
    let mode = text(&data["mode"]);
    match mode {
        "public" => {
            sqlx::query("DELETE FROM common_resourceaccessrule WHERE path=$1")
                .bind(p)
                .execute(&mut *tx)
                .await?;
        }
        "login" | "admin" => {
            sqlx::query("INSERT INTO common_resourceaccessrule(path,mode) VALUES($1,$2) ON CONFLICT(path) DO UPDATE SET mode=excluded.mode").bind(p).bind(mode).execute(&mut *tx).await?;
        }
        _ => return Err(invalid("mode")),
    }
    audit(&mut tx, &a, "access", p, "", json!({"mode":mode})).await?;
    tx.commit().await?;
    let rules = Rules::load(&app, &a).await?;
    Ok(ok(json!({"effective":rules.mode(p)})))
}
pub async fn index(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    method: Method,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let force = method == Method::POST;
    let idx = browse::snapshot(&app, force).await?;
    if force {
        audit(
            &mut *app.db.acquire().await?,
            &a,
            "reindex",
            "/",
            "",
            json!({}),
        )
        .await?;
    }
    Ok(ok(idx.summary()))
}
async fn current(db: &mut PgConnection, dir: &str) -> Result<Vec<Entry>> {
    let mut files = children(db, dir).await?;
    files.retain(|f| name(&f.path).eq_ignore_ascii_case("readme.md"));
    if files.len() > 1 || files.iter().any(|e| e.dir) {
        return Err(file_error(409, "目录说明冲突，请先整理为一个文件。"));
    }
    Ok(files)
}
async fn show_readme(db: &PgPool, dir: &str) -> Result {
    let rows = current(&mut *db.acquire().await?, dir).await?;
    let version = rows.first().map(Entry::version).unwrap_or_default();
    let (content, warning) = store::readme(db, &rows).await;
    Ok(ok(
        json!({"path":dir,"content":content,"warning":warning,"version":version}),
    ))
}
pub async fn readme(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    show_readme(&app.db, param(&q, "path", "/")).await
}
async fn manifest(db: &PgPool, id: Uuid) -> Result<Value> {
    let key = join(TRASH, &id.to_string());
    let e = stat(db, &format!("{key}.json")).await?;
    if e.size > 1 << 20 {
        return Err(missing());
    }
    let mut rec: Value = serde_json::from_slice(&store::read_page(db, &e, "trash").await?)?;
    let file = stat(db, &format!("{key}.data")).await?;
    if file.dir || check_path(text(&rec["path"]), true).is_err() {
        return Err(missing());
    }
    rec["size"] = json!(file.size);
    rec["id"] = json!(id);
    Ok(rec)
}
pub async fn trash(State(app): State<App>, Extension(a): Extension<Actor>) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let mut items = Vec::new();
    if stat(&app.db, TRASH).await.is_ok() {
        for e in list(&app.db, TRASH).await? {
            if let Some(id) = name(&e.path)
                .strip_suffix(".json")
                .and_then(|s| s.parse::<Uuid>().ok())
                && let Ok(rec) = manifest(&app.db, id).await
            {
                items.push(rec)
            }
        }
    }
    items.sort_by(|a, b| text(&b["deleted_at"]).cmp(text(&a["deleted_at"])));
    Ok(ok(json!({"entries":items})))
}
pub(super) async fn edit_tx(db: &PgPool) -> Result<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = db.begin().await?;
    sqlx::query("SELECT pg_advisory_xact_lock(854733162)")
        .execute(&mut *tx)
        .await?;
    sqlx::query("SET LOCAL idle_in_transaction_session_timeout='16min'")
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}
async fn create_data(
    ch: &mut Changes,
    c: &mut PgConnection,
    app: &App,
    path: &str,
    data: &[u8],
) -> Result<()> {
    let tmp = tempfile::NamedTempFile::new()?;
    tokio::fs::write(tmp.path(), data).await?;
    ch.create(c, app, path, tmp.path(), data.len() as i64, &digest(data))
        .await
}
async fn purge_one(app: &App, a: &Actor, id: Uuid) -> Result<()> {
    let mut tx = edit_tx(&app.db).await?;
    let mut changes = Changes::default();
    let record = manifest(&app.db, id).await?;
    let key = join(TRASH, &id.to_string());
    changes.remove(&mut tx, &format!("{key}.data")).await?;
    changes.remove(&mut tx, &format!("{key}.json")).await?;
    audit(
        &mut tx,
        a,
        "purge",
        text(&record["path"]),
        "",
        json!({"trash_id":id}),
    )
    .await?;
    tx.commit().await?;
    changes.commit();
    Ok(())
}
async fn purge(app: &App, a: &Actor, data: &Value) -> Result {
    let ids = serde_json::from_value::<Vec<Uuid>>(data["trash_ids"].clone())
        .map_err(|_| invalid("trash_ids"))?;
    if ids.is_empty() || ids.len() > 10_000 || data["confirmation"] != "永久删除" {
        return Err(file_error(
            400,
            "请输入“永久删除”确认，并指定要删除的回收站文件。",
        ));
    }
    let mut seen = HashSet::new();
    let mut failed = Vec::new();
    for id in ids {
        if seen.insert(id) && purge_one(app, a, id).await.is_err() {
            failed.push(id)
        }
    }
    Ok(ok(
        json!({"completed":seen.len()-failed.len(),"failed":failed}),
    ))
}
static EDIT: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);
pub async fn change(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Input(data): Input,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let action = if uri.path().ends_with("/readme/") {
        "readme"
    } else {
        text(&data["action"])
    };
    let _permit = EDIT.acquire().await.map_err(|_| unavailable())?;
    if action == "purge" {
        return purge(&app, &a, &data).await;
    }
    let p = text(&data["path"]);
    let mut tx = edit_tx(&app.db).await?;
    let mut changes = Changes::default();
    match action {
        "readme" => {
            let content = data["content"]
                .as_str()
                .filter(|v| !v.contains('\0') && v.len() <= 1 << 20)
                .ok_or_else(|| invalid("content"))?;
            let old = current(&mut tx, p).await?.pop();
            if data["version"] != old.as_ref().map(Entry::version).unwrap_or_default() {
                return Err(conflict());
            }
            let dst = if let Some(e) = old {
                if e.size > 1 << 20 {
                    return Err(file_error(
                        400,
                        "原目录说明超过 1 MiB，请通过文件管理整理后再编辑。",
                    ));
                }
                changes.remove(&mut tx, &e.path).await?;
                e.path
            } else {
                join(p, "readme.md")
            };
            create_data(&mut changes, &mut tx, &app, &dst, content.as_bytes()).await?;
            audit(&mut tx, &a, action, &dst, "", json!({})).await?;
        }
        "mkdir" => {
            let n = text(&data["name"]);
            if n.eq_ignore_ascii_case("readme.md") {
                return Err(invalid("name"));
            }
            let dst = destination(&mut tx, p, n, None).await?;
            changes.mkdir(&mut tx, &dst).await?;
            audit(&mut tx, &a, action, &dst, "", json!({})).await?;
        }
        "restore" => {
            let id = text(&data["trash_id"])
                .parse::<Uuid>()
                .map_err(|_| invalid("trash_id"))?;
            let original = manifest(&app.db, id).await?;
            let path = text(&original["path"]);
            let restored_name = match data.get("name") {
                Some(n) => n.as_str().ok_or_else(|| invalid("name"))?,
                None => name(path),
            };
            let dst = destination(&mut tx, parent(path), restored_name, None).await?;
            let key = join(TRASH, &id.to_string());
            let e = stat(&app.db, &format!("{key}.data")).await?;
            changes.move_entry(&mut tx, &app, &e, &dst).await?;
            changes.remove(&mut tx, &format!("{key}.json")).await?;
            audit(&mut tx, &a, action, &dst, "", json!({"trash_id":id})).await?;
        }
        "rename" | "move" | "delete" => {
            check_path(p, true)?;
            let e = stat(&mut *tx, p).await?;
            if p == "/" {
                return Err(file_error(400, "不能修改根目录。"));
            }
            if e.dir && action != "rename" {
                return Err(file_error(400, "此操作仅支持文件。"));
            }
            if data["version"] != e.version() {
                return Err(conflict());
            }
            if e.dir {
                check_path(p, false)?;
                if text(&data["name"]).eq_ignore_ascii_case("readme.md") {
                    return Err(file_error(400, "文件夹不能命名为 README.md。"));
                }
            }
            let dst = match action {
                "rename" => destination(&mut tx, parent(p), text(&data["name"]), Some(&e)).await?,
                "move" => destination(&mut tx, text(&data["destination"]), name(p), None).await?,
                _ => {
                    if let Err(error) = stat(&mut *tx, TRASH).await {
                        if error.status != StatusCode::NOT_FOUND {
                            return Err(error);
                        }
                        changes.mkdir(&mut tx, TRASH).await?;
                    }
                    let key = join(TRASH, &Uuid::new_v4().to_string());
                    let record = json!({"path":p,"name":name(p),"deleted_at":Utc::now(),"deleted_by":a.user});
                    create_data(
                        &mut changes,
                        &mut tx,
                        &app,
                        &format!("{key}.json"),
                        &serde_json::to_vec(&record)?,
                    )
                    .await?;
                    format!("{key}.data")
                }
            };
            if e.dir {
                if check_path(&dst, false).is_err() {
                    return Err(invalid("name"));
                }
                rename::references(&mut tx, p, &dst).await?;
                changes.rename_directory(&mut tx, p, &dst).await?;
            } else {
                changes.move_entry(&mut tx, &app, &e, &dst).await?;
            }
            audit(
                &mut tx,
                &a,
                action,
                p,
                if action == "delete" { "" } else { &dst },
                json!({}),
            )
            .await?;
        }
        _ => return Err(invalid("action")),
    }
    tx.commit().await?;
    changes.commit();
    match action {
        "readme" => show_readme(&app.db, p).await,
        "mkdir" => Ok(ok(json!({"completed":1,"failed":[]}))),
        _ => Ok(ok(json!({"action":action}))),
    }
}
pub async fn upload(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    m: Multipart,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let _receiver = intake::admit()?;
    let batch = upload::receive(m, "files", SINGLE, COUNT, None).await?;
    if batch.files.is_empty() {
        return Err(invalid("files"));
    }
    let dir = if batch.val("path").is_empty() {
        "/"
    } else {
        batch.val("path")
    };
    let _permit = EDIT.acquire().await.map_err(|_| unavailable())?;
    let mut tx = edit_tx(&app.db).await?;
    let mut changes = Changes::default();
    let mut occupied = children(&mut tx, dir)
        .await?
        .into_iter()
        .map(|e| fold(name(&e.path)))
        .collect::<HashSet<_>>();
    for f in &batch.files {
        filename(&f.name)?;
        if !occupied.insert(fold(&f.name)) {
            return Err(conflict());
        }
    }
    for f in &batch.files {
        let dst = join(dir, &f.name);
        changes
            .create(&mut tx, &app, &dst, &f.path, f.size, &f.hash)
            .await?;
        audit(&mut tx, &a, "upload", &dst, "", json!({})).await?;
    }
    tx.commit().await?;
    changes.commit();
    Ok((
        StatusCode::CREATED,
        ok(json!({"uploaded":batch.files.len()})),
    )
        .into_response())
}
pub async fn report(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    OriginalUri(uri): OriginalUri,
    Query(q): Query<Params>,
) -> Result {
    auth::require_admin(&app, &a, MANAGE).await?;
    let page = page_number(&q)?;
    let term = param(&q, "search", "").trim().to_lowercase();
    if term.chars().count() > 200 {
        return Err(invalid("search"));
    }
    if uri.path().ends_with("/audit/") {
        let result:Value=sqlx::query_scalar("WITH audit AS (SELECT * FROM common_resourceauditevent WHERE ($1='' OR action=$1)
           AND (strpos(lower(path),$2)>0 OR strpos(lower(destination),$2)>0 OR strpos(lower(actor),$2)>0))
           SELECT jsonb_build_object('page',$3::bigint,'count',(SELECT count(*) FROM audit),
           'results',coalesce((SELECT jsonb_agg(x) FROM (SELECT * FROM audit ORDER BY id DESC LIMIT 50 OFFSET (($3::bigint-1)*50)) x),'[]'))")
            .bind(param(&q,"action","")).bind(term).bind(page).fetch_one(&app.db).await?;
        return Ok(ok(result));
    }
    let days = param(&q, "days", "30")
        .parse::<i32>()
        .map_err(|_| invalid("days"))?;
    if !matches!(days, 7 | 30 | 90) {
        return Err(invalid("days"));
    }
    let ip = param(&q, "ip", "").trim();
    if q.contains_key("ip") && ip.parse::<std::net::IpAddr>().is_err() {
        return Err(invalid("ip"));
    }
    let user = param(&q, "user_id", "0")
        .parse::<i64>()
        .map_err(|_| invalid("user_id"))?;
    if q.contains_key("user_id") && user < 1 {
        return Err(invalid("user_id"));
    }
    let ua = param(&q, "ua", "").trim().to_lowercase();
    if ua.chars().count() > 2048 {
        return Err(invalid("ua"));
    }
    let mut result: Value = sqlx::query_scalar(include_str!("statistics.query"))
        .bind(days)
        .bind(ip)
        .bind(user)
        .bind(ua)
        .bind(term)
        .bind(page)
        .fetch_one(&app.db)
        .await?;
    app.ip_locations.annotate(&mut result, ip).await;
    Ok(ok(result))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn cross_platform_names() {
        for n in [
            "nul.pdf", "../p", "read:me", "name.", "a?", "CON", "com1", "foo\\bar",
        ] {
            assert!(filename(n).is_err())
        }
        assert!(filename("第 1 章.pdf").is_ok());
    }
}
