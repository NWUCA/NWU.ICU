use super::*;

pub async fn lock_file_lifecycle(c: &mut PgConnection) -> Result<()> {
    sqlx::query("SELECT pg_advisory_xact_lock($1,$2)")
        .bind(0x4e575549i32)
        .bind(0x46494c45i32)
        .execute(c)
        .await?;
    Ok(())
}
fn refs(content: &str, img: bool) -> HashSet<Uuid> {
    static RE: std::sync::LazyLock<[regex::Regex; 2]> = std::sync::LazyLock::new(|| {
        [
            r#"(?i)/api/download/([a-f0-9-]{36})(?:[/?#\s"'<>)\]]|$)"#,
            r#"(?i)<img\s[^>]*\bsrc=["']/api/download/([a-f0-9-]{36})/?(?:[?#][^"']*)?["']"#,
        ]
        .map(|pattern| regex::Regex::new(pattern).expect("valid file reference regex"))
    });
    let re = &RE[usize::from(img)];
    re.captures_iter(content)
        .filter_map(|m| Uuid::parse_str(&m[1]).ok())
        .collect()
}
pub async fn check_references(
    c: &mut PgConnection,
    new: &str,
    old: &str,
    owner: Option<i32>,
) -> Result<()> {
    if !new.to_ascii_lowercase().contains("/api/download/")
        && !old.to_ascii_lowercase().contains("/api/download/")
    {
        return Ok(());
    }
    lock_file_lifecycle(c).await?;
    for img in [false, true] {
        if img && owner.is_none() {
            break;
        }
        let (prev, next) = (refs(old, img), refs(new, img));
        let added = next.difference(&prev).copied().collect::<Vec<_>>();
        if !added.is_empty() {
            let count:i64=sqlx::query_scalar("SELECT count(*) FROM common_uploadedfile WHERE id=ANY($1) AND ($2::int IS NULL OR created_by_id=$2) AND (NOT $3 OR file_type='img')")
                .bind(&added).bind(owner).bind(img).fetch_one(&mut *c).await?;
            if count != added.len() as i64 {
                return Err(ApiError::new(
                    400,
                    "content",
                    "invalid",
                    "引用的附件不存在、类型错误或没有使用权限，请重新上传。",
                ));
            }
        }
        if owner.is_some() && !img {
            let removed = prev.difference(&next).copied().collect::<Vec<_>>();
            sqlx::query("UPDATE common_uploadedfile SET ref_count=greatest(0,ref_count+CASE WHEN id=ANY($1) THEN 1 ELSE -1 END) WHERE id=ANY($1) OR id=ANY($2)")
                .bind(added).bind(removed).execute(&mut *c).await?;
        }
    }
    Ok(())
}
const CONTENT: [&str; 6] = [
    "course_assessment_review",
    "course_assessment_reviewhistory",
    "guestbook_guestbookentry",
    "common_announcement",
    "common_bulletin",
    "common_about",
];
async fn referenced(c: &mut PgConnection, app: &App, id: Uuid) -> Result<bool> {
    if id == app.default_avatar || id == app.anonymous_avatar {
        return Ok(true);
    }
    let used:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM user_user WHERE avatar_uuid=$1) OR EXISTS(SELECT 1 FROM course_assessment_teacher WHERE avatar_uuid=$1)")
        .bind(id).fetch_one(&mut *c).await?;
    if used {
        return Ok(true);
    }
    let pattern = format!(r#"/api/download/{id}([/?#[:space:]"'<>)\]]|$)"#);
    for table in CONTENT {
        if sqlx::query_scalar::<_, bool>(&format!(
            "SELECT EXISTS(SELECT 1 FROM {table} WHERE content ~* $1)"
        ))
        .bind(&pattern)
        .fetch_one(&mut *c)
        .await?
        {
            return Ok(true);
        }
    }
    Ok(false)
}
/// Manual maintenance only. A stale ref_count is never grounds for deletion.
/// Recompute from all historical and soft-deleted content in one snapshot.
pub async fn clean_media(app: &App, apply: bool) -> Result<Value> {
    let mut tx = app.db.begin().await?;
    if apply {
        lock_file_lifecycle(&mut tx).await?;
    }
    let sources = CONTENT
        .iter()
        .map(|table| format!("SELECT content FROM {table} WHERE content ILIKE '%/api/download/%'"))
        .collect::<Vec<_>>()
        .join(" UNION ALL ");
    let pattern = r#"/api/download/([0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12})(?=[/?#[:space:]"'<>)\]]|$)"#;
    sqlx::query(&format!("CREATE TEMP TABLE media_counts ON COMMIT DROP AS
        WITH links AS (
            SELECT unnest($1::uuid[]) AS id
            UNION ALL SELECT avatar_uuid FROM user_user
            UNION ALL SELECT avatar_uuid FROM course_assessment_teacher
            UNION ALL SELECT ref.id FROM ({sources}) doc
            CROSS JOIN LATERAL (SELECT DISTINCT (m[1])::uuid AS id FROM regexp_matches(doc.content,$2,'gi') m) ref
        ), counts AS (SELECT id,count(*)::int AS n FROM links GROUP BY id)
        SELECT f.id,f.file,f.file_size,coalesce(c.n,0) AS n FROM common_uploadedfile f LEFT JOIN counts c USING (id)"))
            .bind([app.default_avatar,app.anonymous_avatar].as_slice()).bind(pattern).execute(&mut *tx).await?;
    let total: i64 = sqlx::query_scalar("SELECT count(*) FROM media_counts WHERE n=0")
        .fetch_one(&mut *tx)
        .await?;
    let reclaim: Vec<(String,i32)>=sqlx::query_as("SELECT file,coalesce(max(file_size),0) FROM media_counts
            WHERE file<>'' AND NOT EXISTS (SELECT 1 FROM common_resourceuploadfile x WHERE x.file=media_counts.file)
            GROUP BY file HAVING max(n)=0")
            .fetch_all(&mut *tx).await?;
    let bytes: i64 = reclaim.iter().map(|(_, n)| i64::from(*n)).sum();
    let mut removed = 0;
    let mut failed = 0;
    if apply {
        sqlx::query(
            "UPDATE common_uploadedfile f SET ref_count=c.n FROM media_counts c
            WHERE c.id=f.id AND c.n>0 AND c.n<>f.ref_count",
        )
        .execute(&mut *tx)
        .await?;
        removed = sqlx::query(
            "DELETE FROM common_uploadedfile f USING media_counts c WHERE c.id=f.id AND c.n=0",
        )
        .execute(&mut *tx)
        .await?
        .rows_affected();
        let mut unlink = Vec::new();
        for (key, _) in &reclaim {
            let k = format!("media/{key}");
            if !remote() || sqlx::query_scalar::<_,bool>(
                "DELETE FROM common_storageentry WHERE token=$1 AND name=$2 AND NOT directory RETURNING local_only"
            ).bind(digest(&k)).bind(&k).fetch_optional(&mut *tx).await?.unwrap_or(false) {
                unlink.push(key);
            }
            store::mark(&mut tx, &k).await?;
        }
        tx.commit().await?;
        for key in unlink {
            if let Err(e) = store::unlink(&media_root(), &format!("/{key}"))
                && e.kind() != io::ErrorKind::NotFound
            {
                tracing::warn!(%e,"unused file needs manual cleanup");
                failed += 1;
            }
        }
    } else {
        tx.rollback().await?;
    }
    Ok(
        json!({"dry_run":!apply,"unused":total,"unreferenced_bytes":bytes,"deleted":removed,"unlink_errors":failed}),
    )
}

// Lock the lifecycle before the owner, as in profile edits. Cleanup cannot
// remove a reusable path until the caller has registered the new UUID.
async fn lock_and_check_upload(
    app: &App,
    user: i32,
    file: &upload::Received,
    initial_size: i64,
    image: bool,
) -> Result<(sqlx::Transaction<'static, sqlx::Postgres>, Option<String>)> {
    let mut tx = app.db.begin().await?;
    lock_file_lifecycle(&mut tx).await?;
    upload::lock_user(&mut tx, user).await?;
    if let Some(excess) = upload::quota_exceeded(&mut tx, user, file.size.max(initial_size)).await?
    {
        tx.rollback().await?;
        return Err(excess.reject(app, "POST /api/upload/").await);
    }
    let candidates = sqlx::query_as::<_, (String, String)>(
        "SELECT DISTINCT file,file_type FROM common_uploadedfile WHERE file_hash=$1 AND file_size=$2",
    )
    .bind(&file.hash)
    .bind(file.size as i32)
    .fetch_all(&mut *tx)
    .await?;
    for (stored, ty) in candidates {
        if (ty != "file" || r2::local_image(&stored)) != image {
            continue;
        }
        if remote() {
            let k = format!("media/{stored}");
            let valid: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM common_storageentry
                 WHERE token=$1 AND name=$2 AND digest=$3 AND local_only=$4 AND size=$5 AND NOT directory
                 AND EXISTS(SELECT 1 FROM common_storagestate WHERE id=1 AND authority='r2'))",
            )
            .bind(digest(&k))
            .bind(k)
            .bind(&file.hash)
            .bind(image)
            .bind(file.size)
            .fetch_one(&mut *tx)
            .await?;
            if !valid {
                continue;
            }
        }
        if (!remote() || image)
            && !store::open(&media_root(), &format!("/{stored}"))
                .and_then(|fd| fd.metadata())
                .is_ok_and(|m| m.len() == file.size as u64)
        {
            continue;
        }
        return Ok((tx, Some(stored)));
    }
    Ok((tx, None))
}

pub async fn upload(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    m: Multipart,
) -> Result {
    a.login()?;
    let _receiver = intake::admit()?;
    let mut batch = upload::receive(m, "file", 25 << 20, 1, None).await?;
    let kind = match batch.val("file_type") {
        "" | "file" => "file",
        "avatar" => "avatar",
        "img" => "img",
        _ => return Err(invalid("file_type")),
    };
    let mut f = batch.files.pop().ok_or_else(|| invalid("file"))?;
    if f.size < 1 || f.name.chars().count() > 256 {
        return Err(invalid("file"));
    }
    let initial = f.size;
    if kind != "file" {
        if !f.mime.starts_with("image/") {
            return Err(invalid("file"));
        }
        if let Some(data) = r2::picture(&f.path, kind).await? {
            tokio::fs::write(&f.path, &data).await?;
            f.name = format!(
                "{}.webp",
                f.name
                    .rsplit_once('.')
                    .map_or(f.name.as_str(), |(base, _)| base)
                    .chars()
                    .take(251)
                    .collect::<String>()
            );
            f.size = data.len() as i64;
            f.hash = digest(data);
        }
    }
    let image = kind != "file" || r2::local_image(&f.name);
    let id = Uuid::new_v4();
    let suffix = ext(&f.name);
    let mut key = format!("uploads/{id}");
    if !suffix.is_empty() && suffix.len() <= 12 && suffix.bytes().all(|b| b.is_ascii_alphanumeric())
    {
        key.push('.');
        key.push_str(&suffix)
    }
    if image && !r2::local_image(&key) {
        key = format!("uploads/images/{id}")
    }
    let check = || lock_and_check_upload(&app, a.user, &f, initial, image);
    let (mut tx, mut reuse) = check().await?;
    if remote() && !image && reuse.is_none() {
        // Release both locks and the connection before the conditional PUT
        // and full readback. Another upload can win the path or spend quota.
        tx.rollback().await?;
        r2::put(&app, &format!("blobs/v1/{}", f.hash), f.size, &f.path).await?;
        (tx, reuse) = check().await?;
    }
    let mut cleanup = None;
    if let Some(stored) = reuse {
        key = stored;
    } else {
        if !remote() || image {
            let dir = media_root();
            tokio::fs::create_dir_all(dir.join("uploads/images")).await?;
            if (fs2::available_space(&dir)? as i64) - f.size
                < number("MEDIA_MIN_FREE_BYTES", 1 << 30)
            {
                return Err(ApiError::new(
                    507,
                    "file",
                    "image_storage_full",
                    "图片存储空间不足，请稍后重试。",
                ));
            }
            let (p, src) = (format!("/{key}"), f.path.to_path_buf());
            store::blocking(move || store::write_local(&dir, &p, &src)).await?;
            cleanup = Some(Rollback(key.clone()));
        }
        let k = format!("media/{key}");
        if remote() {
            for parent in ["media/uploads", "media/uploads/images"] {
                if !k.starts_with(&format!("{parent}/")) {
                    continue;
                }
                sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source,local_only) VALUES($1,$2,$3,true,0,$4,'','',false) ON CONFLICT DO NOTHING")
                    .bind(digest(parent)).bind(parent).bind(digest(super::parent(parent))).bind(store::epoch_ns(std::time::SystemTime::now())).execute(&mut *tx).await?;
            }
            store::catalog(
                &mut tx,
                &k,
                &f.hash,
                f.size,
                store::epoch_ns(std::time::SystemTime::now()),
                image,
            )
            .await?;
        } else {
            store::mark(&mut tx, &k).await?
        }
    }
    sqlx::query("INSERT INTO common_uploadedfile(id,file,uploaded_at,created_by_id,file_hash,file_name,file_size,file_type,ref_count) VALUES($1,$2,now(),$3,$4,$5,$6,$7,0)")
        .bind(id).bind(&key).bind(a.user).bind(&f.hash).bind(f.name).bind(f.size as i32).bind(kind).execute(&mut *tx).await?;
    tx.commit().await?;
    if let Some(mut guard) = cleanup {
        guard.0.clear()
    }
    Ok((StatusCode::CREATED, ok(json!({"uuid":id}))).into_response())
}
struct Rollback(String);
impl Drop for Rollback {
    fn drop(&mut self) {
        if !self.0.is_empty() {
            let _ = store::unlink(&media_root(), &format!("/{}", self.0));
        }
    }
}
pub async fn remove(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<Uuid>,
) -> Result {
    a.login()?;
    let mut tx = app.db.begin().await?;
    lock_file_lifecycle(&mut tx).await?;
    let (owner, key): (Option<i32>, String) =
        sqlx::query_as("SELECT created_by_id,file FROM common_uploadedfile WHERE id=$1 FOR UPDATE")
            .bind(id)
            .fetch_one(&mut *tx)
            .await?;
    if !a.staff && owner != Some(a.user) {
        return Err(ApiError::new(403, "auth", "auth_error", "权限不足"));
    }
    if referenced(&mut tx, &app, id).await? {
        return Err(ApiError::new(
            409,
            "file",
            "file_in_use",
            "文件正在被内容引用，不能删除",
        ));
    }
    sqlx::query("DELETE FROM common_uploadedfile WHERE id=$1")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    let used: bool =
        sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM common_uploadedfile WHERE file=$1)")
            .bind(&key)
            .fetch_one(&mut *tx)
            .await?;
    let mut unlink = !used;
    if !used {
        let k = format!("media/{key}");
        if remote() {
            unlink = sqlx::query_scalar::<_, bool>(
                "DELETE FROM common_storageentry WHERE token=$1 AND name=$2 RETURNING local_only",
            )
            .bind(digest(&k))
            .bind(&k)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(false);
        }
        store::mark(&mut tx, &k).await?;
    }
    tx.commit().await?;
    if unlink {
        let _ = store::unlink(&media_root(), &format!("/{key}"));
    }
    Ok(StatusCode::NO_CONTENT.into_response())
}
pub async fn download(
    State(app): State<App>,
    Extension(a): Extension<Actor>,
    Path(id): Path<Uuid>,
    method: Method,
    h: HeaderMap,
) -> Result {
    let (key, title, kind): (String, Option<String>, String) =
        sqlx::query_as("SELECT file,file_name,file_type FROM common_uploadedfile WHERE id=$1")
            .bind(id)
            .fetch_one(&app.db)
            .await?;
    let title = title
        .as_deref()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| name(&key));
    if remote() {
        let k = format!("media/{key}");
        let (hash,local,size):(String,bool,i64)=sqlx::query_as("SELECT digest,local_only,size FROM common_storageentry WHERE token=$1 AND name=$2 AND NOT directory AND EXISTS(SELECT 1 FROM common_storagestate WHERE id=1 AND authority='r2')")
            .bind(digest(&k)).bind(&k).fetch_one(&app.db).await?;
        if !local {
            let body = if method == Method::HEAD {
                Body::empty()
            } else {
                if kind != "file"
                    || matches!(
                        header_value(&h, "sec-fetch-dest"),
                        "image" | "audio" | "video" | "track" | "embed" | "object"
                    )
                {
                    return Err(missing());
                }
                delivery::limit_read(&app, &a).await?;
                let object = format!("blobs/v1/{hash}");
                if !app.traffic.stage().allows_raw()
                    || app.network.direct_only(a.route_ip, &h).await
                {
                    if !flag("R2_BROWSER_DIRECT_ENABLED", true) {
                        return Err(delivery::denied());
                    }
                    let url = r2::signed(&object, 300)?;
                    // The local S3 rehearsal endpoint is never a public target.
                    if url.scheme() != "https" {
                        return Err(delivery::denied());
                    }
                    r2::usage(&app, 0, 0, 1).await;
                    return Ok(crate::network::direct_redirect(url.as_str()));
                }
                let key = delivery::client(&app, &a)?;
                Body::from_stream(
                    r2::stream_download(&app, key, &hash, size, 0, size, false).await?,
                )
            };
            return delivery::media_response(body, title, size);
        }
    }
    let file = store::open(&media_root(), &format!("/{key}")).map_err(|_| missing())?;
    let len = file.metadata()?.len() as i64;
    let body = if method == Method::HEAD {
        Body::empty()
    } else {
        Body::from_stream(ReaderStream::with_capacity(File::from_std(file), 64 << 10))
    };
    let mut response = delivery::media_response(body, title, len)?;
    if kind != "file" || r2::local_image(title) {
        response.headers_mut().insert(
            header::CACHE_CONTROL,
            header::HeaderValue::from_static("public, max-age=31536000, immutable"),
        );
    }
    Ok(response)
}
#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn crawler_attachment_redirect_requires_an_authorized_remote_file() -> anyhow::Result<()>
    {
        use axum::http::Request;
        use tower::ServiceExt;

        crate::testing::require_integration()?;
        if !remote() {
            for enabled in ["true", "false"] {
                let status = std::process::Command::new(std::env::current_exe()?)
                    .args(["--include-ignored","--exact",
                        "files::media::tests::crawler_attachment_redirect_requires_an_authorized_remote_file"])
                    .env("FILE_STORAGE_MODE", "r2")
                    .env("R2_ACCOUNT_ID", "0".repeat(32))
                    .env("R2_BUCKET", "fixture")
                    .env("R2_ACCESS_KEY_ID", "fixture")
                    .env("R2_SECRET_ACCESS_KEY", "fixture")
                    .env("R2_ENDPOINT", "")
                    .env("R2_BROWSER_DIRECT_ENABLED", enabled)
                    .env("R2_CRAWLER_DIRECT_ONLY", "true")
                    .env("R2_MAINLAND_RELAY_ONLY", "false")
                    .status()?;
                anyhow::ensure!(status.success(), "remote attachment test failed");
            }
            return Ok(());
        }
        let mut app = crate::testing::with_temp_tables(&[
            "common_storagestate",
            "common_storageentry",
            "common_uploadedfile",
            "common_r2downloadwindow",
            "common_r2dailyusage",
        ])
        .await?;
        // Sign locally. Even an accidental read must never reach an object service.
        app.client = reqwest::Client::builder()
            .proxy(reqwest::Proxy::all("http://127.0.0.1:1")?)
            .build()?;
        let id = Uuid::new_v4();
        let hash = digest("text");
        sqlx::query("INSERT INTO common_storagestate VALUES(1,'r2','{}',gen_random_uuid(),gen_random_uuid())")
            .execute(&app.db).await?;
        sqlx::query(
            "INSERT INTO common_uploadedfile(id,file,uploaded_at,file_type,ref_count)
                     VALUES($1,'guide.txt',now(),'file',1)",
        )
        .bind(id)
        .execute(&app.db)
        .await?;
        sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source)
                     VALUES($1,'media/guide.txt','',false,4,1,$2,'')")
            .bind(digest("media/guide.txt")).bind(&hash).execute(&app.db).await?;
        let client = routes()
            .layer(Extension(Actor::default()))
            .with_state(app.clone());
        let get = || {
            Request::get(format!("/api/download/{id}/")).header(header::USER_AGENT, "ClaudeBot/1.0")
        };
        for (req, status) in [
            (get().method(Method::HEAD), 200),
            (get().header("sec-fetch-dest", "image"), 404),
        ] {
            let res = client.clone().oneshot(req.body(Body::empty())?).await?;
            assert_eq!(res.status(), status);
            assert!(!res.headers().contains_key(header::LOCATION));
        }
        let res = client.clone().oneshot(get().body(Body::empty())?).await?;
        if flag("R2_BROWSER_DIRECT_ENABLED", true) {
            assert_eq!(res.status(), 307);
            let url = url::Url::parse(res.headers()[header::LOCATION].to_str()?)?;
            assert_eq!(url.scheme(), "https");
            assert_eq!(url.path(), format!("/fixture/blobs/v1/{hash}"));
            assert!(url.query_pairs().any(|(name, _)| name == "X-Amz-Signature"));
        } else {
            assert_eq!(res.status(), 403);
            assert!(!res.headers().contains_key(header::LOCATION));
        }
        app.traffic.set_enabled(true);
        app.traffic.set_stage(crate::traffic::Stage::FailureOnly);
        let req = Request::get(format!("/api/download/{id}/")).body(Body::empty())?;
        let res = client.clone().oneshot(req).await?;
        if flag("R2_BROWSER_DIRECT_ENABLED", true) {
            assert_eq!(res.status(), 307);
            assert!(res.headers()[header::LOCATION].is_sensitive());
        } else {
            assert_eq!(res.status(), 403);
            assert!(!res.headers().contains_key(header::LOCATION));
        }
        let res = r2::mock(client.oneshot(get().body(Body::empty())?)).await??;
        assert_eq!(res.status(), 403);
        assert!(!res.headers().contains_key(header::LOCATION));
        Ok(())
    }

    #[test]
    fn only_exact_references_count() {
        let id = Uuid::new_v4();
        let html = format!(r#"<img src="/api/download/{id}/"> /api/download/{id}0"#);
        assert_eq!(refs(&html, true), HashSet::from([id]));
        for suffix in ["", "?name=photo", "/?name=photo"] {
            let html = format!(r#"<img src="/api/download/{id}{suffix}">"#);
            assert_eq!(refs(&html, true), HashSet::from([id]));
        }
        assert!(refs(&format!("/api/download/{id}0"), false).is_empty());
    }
}
