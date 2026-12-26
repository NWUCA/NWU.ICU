//! One transaction upgrades either a blank database or a restored business schema.
//! Never execute the table creation script on an unrecognised nonempty database.
use crate::{App, auth, community, env, number, storage};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use sqlx::{Executor, PgConnection};
use uuid::Uuid;

const BASE: &str = include_str!("../migrations/schema.ddl");
const IMPORT: &str = include_str!("../migrations/import.ddl");
const PERMISSIONS: &str = include_str!("../migrations/import_permissions.ddl");
const STEPS: &[&str] = &[
    include_str!("../migrations/schema_auth.ddl"),
    include_str!("../migrations/schema_storage.ddl"),
    include_str!("../migrations/schema_web.ddl"),
    include_str!("../migrations/console_schema.ddl"),
    include_str!("../migrations/schema_002.ddl"),
];
fn fingerprint() -> String {
    let mut hash = Sha256::new();
    for ddl in [BASE, IMPORT, PERMISSIONS]
        .into_iter()
        .chain(STEPS.iter().copied())
    {
        hash.update(ddl.replace("\r\n", "\n"));
    }
    hex::encode(hash.finalize())
}

async fn state(c: &mut PgConnection) -> Result<(bool, bool)> {
    let (marked,existing,other):(bool,bool,bool)=sqlx::query_as(
        "SELECT to_regclass('public.nwu_rust_schema') IS NOT NULL,
        to_regclass('public.user_user') IS NOT NULL, EXISTS(SELECT FROM pg_tables WHERE schemaname='public')"
    ).fetch_one(&mut *c).await?;
    ensure!(
        existing || !other,
        "unrecognized database, refusing initialization"
    );
    if marked {
        let rows: Vec<(i32, String)> =
            sqlx::query_as("SELECT version,digest FROM nwu_rust_schema ORDER BY version")
                .fetch_all(&mut *c)
                .await?;
        ensure!(
            rows == [(1, fingerprint())],
            "unsupported or altered migration history"
        );
    }
    Ok((marked, existing))
}
/// Check all columns against the canonical schema in one catalog query. Additional
/// columns and old authentication records remain available for offline reconciliation.
async fn validate(c: &mut PgConnection) -> Result<()> {
    let cols:std::collections::HashSet<String>=sqlx::query_scalar("SELECT table_name||'.'||column_name FROM information_schema.columns WHERE table_schema='public'").fetch_all(&mut *c).await?.into_iter().collect();
    let mut missing = Vec::new();
    for section in BASE.split("CREATE TABLE public.").skip(1) {
        let (table, fields) = section.split_once(" (").context("malformed schema")?;
        for line in fields.lines().skip(1).take_while(|s| s.starts_with("    ")) {
            let Some(field) = line.split_whitespace().next() else {
                continue;
            };
            if field == "CONSTRAINT" {
                continue;
            }
            let expected = format!("{table}.{}", field.trim_matches('"'));
            if !cols.contains(&expected) {
                missing.push(expected);
            }
        }
    }
    // Fail startup before serving traffic if a post-import relation was
    // removed or a restore omitted new columns or uniqueness guarantees.
    for (table, fields) in [
        ("user_user", "suspended"),
        ("management_panel_adminpasskeycredential", "backup_eligible"),
        ("common_resourceuploadsubmission", "guest_key"),
        ("common_resourceuploadfile", "staging_key"),
        (
            "nwu_sessions",
            "digest user_id expires_at elevated_until credential_id revision",
        ),
        ("nwu_actions", "user_id purpose digest email expires_at"),
        ("nwu_captcha", "id answer expires_at"),
        ("nwu_proofs", "digest actor scope expires_at"),
        ("nwu_limit", "id hits expires_at"),
        (
            "nwu_login_state",
            "id failures grants grant_until blocked_until level expires_at",
        ),
        ("nwu_permissions", "user_id permission"),
        (
            "nwu_ceremonies",
            "session_digest kind session_data enrollment_id name expires_at",
        ),
        (
            "nwu_console_audit",
            "actor_id section object_id action created_at",
        ),
        (
            "common_storageentry",
            "token name parent directory size modified_ns digest source local_only",
        ),
        ("common_storagepage", "entry_id digest kind data"),
        ("common_storagestate", "id authority mounts epoch revision"),
        ("common_storagechange", "token name generation"),
        (
            "common_r2downloadwindow",
            "minute client requests small_ranges",
        ),
        ("common_r2dailyusage", "day writes reads node_reads"),
        ("common_r2usagealert", "key created_at"),
        ("resource_capability", "token expires_at payload"),
        ("resource_gate", "actor path_digest accepted_at"),
        ("resource_index_revision", "id revision"),
        ("pending_cleanup", "key created_at"),
        ("nwu_schedule", "name slot"),
    ] {
        for field in fields.split_whitespace() {
            let expected = format!("{table}.{field}");
            if !cols.contains(&expected) {
                missing.push(expected)
            }
        }
    }
    ensure!(
        missing.is_empty(),
        "incomplete source schema: {}",
        missing.join(",")
    );
    let complete:bool=sqlx::query_scalar("SELECT to_regprocedure('public.nwu_admit(text,integer,integer)') IS NOT NULL
        AND (SELECT count(*)=2 FROM pg_constraint WHERE conrelid='common_resourceuploadsubmission'::regclass
        AND convalidated AND conname IN ('unique_guest_upload_submission','upload_submission_has_one_owner'))
        AND (SELECT count(*)=3 FROM pg_index WHERE indisvalid AND indexrelid IN
        (to_regclass('teacher_substrings'),to_regclass('course_substrings'),to_regclass('review_substrings')))")
        .fetch_one(&mut *c).await?;
    ensure!(
        complete,
        "incomplete indexes, functions or upload constraints"
    );
    Ok(())
}
// Additive extension of v1. Keep the original fingerprint and indexes intact.
async fn review_search(c: &mut PgConnection, args: &[String], adopting: bool) -> Result<()> {
    let (columns, indexes): (i64, i64) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM information_schema.columns WHERE table_schema='public'
         AND table_name='course_assessment_review' AND (column_name,data_type) IN
            (('visible_text','text'),('search_indexed_at','timestamp with time zone'),
             ('search_layout_at','timestamp with time zone'))),
         (SELECT count(*) FROM pg_index WHERE indexrelid IN
            (to_regclass('public.review_visible_substrings'),to_regclass('public.review_stale_search'))
         AND indrelid='public.course_assessment_review'::regclass AND indisvalid)",
    ).fetch_one(&mut *c).await?;
    match (columns, indexes) {
        (0, 0) | (2, 2) | (3, 2) => {}
        _ => anyhow::bail!("incomplete review search schema"),
    };
    // Older writers advance modify_time and possibly search_indexed_at,
    // but never search_layout_at (paragraph-aware visible text).
    // The partial index stays empty during normal operation.
    if columns == 3
        && !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT FROM course_assessment_review
         WHERE visible_text IS NULL OR search_layout_at IS DISTINCT FROM modify_time)",
        )
        .fetch_one(&mut *c)
        .await?
    {
        return Ok(());
    }
    if args == ["--plan"] {
        println!("[ ] review search");
        return Ok(());
    }
    ensure!(args.is_empty(), "review search migration required");
    if columns == 3 {
        c.execute("LOCK TABLE public.course_assessment_review IN SHARE ROW EXCLUSIVE MODE")
            .await?;
        community::backfill_reviews(c, false).await?;
        return Ok(());
    }
    if columns == 0 {
        c.execute(
            "ALTER TABLE public.course_assessment_review ADD COLUMN visible_text text,
            ADD COLUMN search_indexed_at timestamptz",
        )
        .await?;
    } else {
        c.execute("DROP INDEX public.review_stale_search").await?;
    }
    c.execute(
        "ALTER TABLE public.course_assessment_review ADD COLUMN search_layout_at timestamptz",
    )
    .await?;
    community::backfill_reviews(c, adopting).await?;
    if columns == 0 {
        c.execute(
            "CREATE INDEX review_visible_substrings ON public.course_assessment_review
            USING gin (upper(visible_text) gin_trgm_ops) WHERE NOT is_deleted",
        )
        .await?;
    }
    c.execute(
        "CREATE INDEX review_stale_search ON public.course_assessment_review (id)
        WHERE visible_text IS NULL OR search_layout_at IS DISTINCT FROM modify_time",
    )
    .await?;
    Ok(())
}

async fn submission_receipts(c: &mut PgConnection, args: &[String]) -> Result<()> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.nwu_submission_receipts') IS NOT NULL",
    )
    .fetch_one(&mut *c)
    .await?
    {
        if args == ["--plan"] {
            println!("[ ] submission receipts");
            return Ok(());
        }
        ensure!(args.is_empty(), "submission receipts migration required");
        c.execute(include_str!("../migrations/submission_receipts.ddl"))
            .await?;
    }
    c.execute("SELECT user_id,kind,submission_id,target_id,parent_id,content_hash,result FROM public.nwu_submission_receipts LIMIT 0").await?;
    Ok(())
}

async fn upload_edit_receipts(c: &mut PgConnection, args: &[String]) -> Result<()> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.nwu_upload_edit_receipts') IS NOT NULL",
    )
    .fetch_one(&mut *c)
    .await?
    {
        if args == ["--plan"] {
            println!("[ ] upload edit receipts");
            return Ok(());
        }
        ensure!(args.is_empty(), "upload edit receipts migration required");
        c.execute(include_str!("../migrations/upload_edit_receipts.ddl"))
            .await?;
    }
    c.execute("SELECT user_id,edit_request_id,upload_request_id,revision,fingerprint FROM public.nwu_upload_edit_receipts LIMIT 0").await?;
    Ok(())
}

async fn course_classification(c: &mut PgConnection, args: &[String]) -> Result<()> {
    let (table, index): (bool, bool) = sqlx::query_as(
        "SELECT to_regclass('public.nwu_course_classification_requests') IS NOT NULL,
         EXISTS(SELECT FROM pg_index WHERE indexrelid=to_regclass('public.nwu_course_names')
             AND indrelid='public.course_assessment_course'::regclass AND indisvalid)",
    )
    .fetch_one(&mut *c)
    .await?;
    ensure!(table == index, "incomplete course classification schema");
    if !table {
        if args == ["--plan"] {
            println!("[ ] course classification");
            return Ok(());
        }
        ensure!(args.is_empty(), "course classification migration required");
        c.execute(include_str!("../migrations/course_classification.ddl"))
            .await?;
    }
    c.execute("SELECT id,course_id,original,proposed,requested_by_id,created_at FROM public.nwu_course_classification_requests LIMIT 0").await?;
    Ok(())
}

async fn course_indexes(c: &mut PgConnection, args: &[String]) -> Result<()> {
    let (parts, indexes): (bool, i64) = sqlx::query_as(
        "SELECT to_regprocedure('public.nwu_course_parts(text)') IS NOT NULL, count(*)
         FROM pg_index WHERE indrelid='public.course_assessment_course'::regclass
         AND indisvalid AND indexrelid IN (
            to_regclass('public.nwu_course_short'), to_regclass('public.nwu_course_normalized'),
            to_regclass('public.nwu_course_code'), to_regclass('public.nwu_course_rating'),
            to_regclass('public.nwu_course_popular'))",
    )
    .fetch_one(&mut *c)
    .await?;
    match (parts, indexes) {
        (true, 5) => return Ok(()),
        (false, 0) => {}
        _ => anyhow::bail!("incomplete course indexes"),
    }
    if args == ["--plan"] {
        println!("[ ] course indexes");
        return Ok(());
    }
    ensure!(args.is_empty(), "course indexes migration required");
    c.execute(include_str!("../migrations/course_indexes.ddl"))
        .await?;
    Ok(())
}

async fn resource_index(c: &mut PgConnection, args: &[String]) -> Result<()> {
    if !sqlx::query_scalar::<_, bool>(
        "SELECT to_regclass('public.nwu_resource_index_change') IS NOT NULL",
    )
    .fetch_one(&mut *c)
    .await?
    {
        if args == ["--plan"] {
            println!("[ ] resource index changes");
            return Ok(());
        }
        ensure!(args.is_empty(), "resource index migration required");
        c.execute(include_str!("../migrations/resource_index.ddl"))
            .await?;
    }
    c.execute("SELECT seq,previous,revision,path,destination FROM public.nwu_resource_index_change LIMIT 0").await?;
    ensure!(
        sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM public.resource_index_revision WHERE id AND directory_revision IS NOT NULL)").fetch_one(c).await?,
        "missing resource index revision"
    );
    Ok(())
}

// Optional additive table, independent of the v1 business data fingerprint.
// Previous releases can start against this database during rollback.
async fn download_metrics(c: &mut PgConnection, args: &[String]) -> Result<()> {
    if !crate::flag("DOWNLOAD_STATS_ENABLED", false) {
        return Ok(());
    }
    let exists: bool =
        sqlx::query_scalar("SELECT to_regclass('public.nwu_download_metrics') IS NOT NULL")
            .fetch_one(&mut *c)
            .await?;
    if !exists {
        if args == ["--plan"] {
            println!("[ ] download metrics");
            return Ok(());
        }
        ensure!(args.is_empty(), "download metrics migration required");
        c.execute(include_str!("../migrations/download_metrics.ddl"))
            .await?;
    }
    c.execute("SELECT id,started_at,client_ip,resource_key,size,initial,reason,trigger_at,trigger_ms,range_start,resume_at,direct_bytes,direct_ms,relay_bytes,relay_ms,status,server_start,server_bytes,server_requests,server_incomplete,server_ms FROM public.nwu_download_metrics LIMIT 0").await?;
    Ok(())
}
pub async fn migrate(app: &App, args: &[String]) -> Result<()> {
    let mut tx = app.db.begin().await?;
    match args {
        [] => {
            tx.execute("SELECT pg_advisory_xact_lock(854733160)")
                .await?;
        }
        [v] if v == "--check" || v == "--plan" => {
            tx.execute("SET TRANSACTION READ ONLY").await?;
        }
        _ => anyhow::bail!("migrate [--check|--plan]"),
    }
    let (applied, existing) = state(&mut tx).await?;
    if applied {
        validate(&mut tx).await?;
        println!("[X] 001");
        download_metrics(&mut tx, args).await?;
        review_search(&mut tx, args, false).await?;
        submission_receipts(&mut tx, args).await?;
        upload_edit_receipts(&mut tx, args).await?;
        course_classification(&mut tx, args).await?;
        course_indexes(&mut tx, args).await?;
        resource_index(&mut tx, args).await?;
        tx.commit().await?;
        return Ok(());
    }
    if let Some(v) = args.first() {
        ensure!(v == "--plan", "schema migration required");
        println!(
            "[ ] 001 {}",
            if existing {
                "adopt business tables"
            } else {
                "initialize database"
            }
        );
        return Ok(());
    }
    install(&mut tx, existing).await?;
    tx.commit().await?;
    Ok(())
}

async fn install(tx: &mut PgConnection, existing: bool) -> Result<()> {
    if existing {
        tx.execute(IMPORT).await?;
    } else {
        tx.execute(BASE).await?;
    }
    for sql in STEPS {
        tx.execute(*sql).await?;
    }
    if existing
        && sqlx::query_scalar::<_, bool>("SELECT to_regclass('public.auth_permission') IS NOT NULL")
            .fetch_one(&mut *tx)
            .await?
    {
        tx.execute(PERMISSIONS).await?;
    }
    validate(tx).await?;
    download_metrics(tx, &[]).await?;
    review_search(tx, &[], existing).await?;
    submission_receipts(tx, &[]).await?;
    upload_edit_receipts(tx, &[]).await?;
    course_classification(tx, &[]).await?;
    course_indexes(tx, &[]).await?;
    resource_index(tx, &[]).await?;
    tx.execute("CREATE TABLE nwu_rust_schema(version integer PRIMARY KEY,digest text NOT NULL,applied_at timestamptz NOT NULL DEFAULT now())").await?;
    sqlx::query("INSERT INTO nwu_rust_schema(version,digest) VALUES(1,$1)")
        .bind(fingerprint())
        .execute(&mut *tx)
        .await?;
    Ok(())
}

/// Only the explicit first-install CLI can grant a new catalog R2 authority.
/// A failed preflight, migration or seed leaves no partial schema behind.
pub async fn init_r2(app: &App) -> Result<()> {
    let mut tx = app.db.begin().await?;
    tx.execute("SELECT pg_advisory_xact_lock(854733160)")
        .await?;
    // Debian preinstalls pg_trgm as the DBA. Allow its routines and types,
    // but never replace a pre-existing application function on a blank install.
    let empty: bool = sqlx::query_scalar(
        "SELECT NOT EXISTS(SELECT FROM pg_namespace WHERE nspname !~ '^pg_'
                           AND nspname NOT IN ('public','information_schema'))
         AND NOT EXISTS(SELECT FROM pg_extension WHERE extname NOT IN ('plpgsql','pg_trgm'))
         AND NOT EXISTS(SELECT FROM pg_class WHERE relnamespace='public'::regnamespace)
         AND NOT EXISTS(SELECT FROM pg_proc p WHERE pronamespace='public'::regnamespace
             AND NOT EXISTS(SELECT FROM pg_depend d WHERE d.objid=p.oid
                 AND d.classid='pg_proc'::regclass AND d.deptype='e'))
         AND NOT EXISTS(SELECT FROM pg_type t WHERE typnamespace='public'::regnamespace
             AND typcategory <> 'A' AND NOT EXISTS(SELECT FROM pg_depend d WHERE d.objid=t.oid
                 AND d.classid='pg_type'::regclass AND d.deptype='e'))",
    )
    .fetch_one(&mut *tx)
    .await?;
    ensure!(empty, "R2 initialization requires an empty database");
    install(&mut tx, false).await?;
    let uploads = storage::init_empty_r2(app, &mut tx).await?;
    let staged = tempfile::Builder::new()
        .prefix(".nwu-init-")
        .tempdir_in(uploads.parent().context("missing media root")?)?;
    seed_in(app, &mut tx, staged.path(), true).await?;
    ensure!(
        !uploads.try_exists()?,
        "media changed during initialization"
    );
    std::fs::rename(staged.path(), uploads)?;
    tx.commit().await?;
    Ok(())
}

pub async fn seed(app: &App) -> Result<()> {
    let mut tx = app.db.begin().await?;
    tx.execute("SELECT pg_advisory_xact_lock(854733160)")
        .await?;
    let uploads = std::path::PathBuf::from(env("MEDIA_ROOT", "media")).join("uploads");
    seed_in(
        app,
        &mut tx,
        &uploads,
        env("FILE_STORAGE_MODE", "local") == "r2",
    )
    .await?;
    tx.commit().await?;
    Ok(())
}

async fn seed_in(
    app: &App,
    tx: &mut PgConnection,
    uploads: &std::path::Path,
    r2: bool,
) -> Result<()> {
    community::ensure_semesters_in(tx, number("SEMESTER_START_YEAR", 2017) as i32).await?;
    if !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM course_assessment_school)")
        .fetch_one(&mut *tx)
        .await?
    {
        sqlx::query("INSERT INTO course_assessment_school(id,name) SELECT key::int,value FROM jsonb_each_text($1::jsonb)").bind(include_str!("../assets/schools.json")).execute(&mut *tx).await?;
        tx.execute("SELECT setval(pg_get_serial_sequence('course_assessment_school','id'),max(id)) FROM course_assessment_school").await?;
    }
    let username = env("DEFAULT_SUPER_USER_USERNAME", "");
    let password = env("DEFAULT_SUPER_USER_PASSWORD", "");
    if !username.is_empty()
        && !password.is_empty()
        && !sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT FROM user_user WHERE is_superuser)")
            .fetch_one(&mut *tx)
            .await?
    {
        ensure!(
            username.trim() == username && password.trim() == password && password.len() <= 4096,
            "initial credentials must be usable by the login form"
        );
        let hash = auth::hash_password(&password).await?;
        sqlx::query("INSERT INTO user_user(id,password,is_superuser,username,first_name,last_name,email,is_staff,is_active,date_joined,nickname,avatar_uuid,college_email_verified,private_reply,private_review,uuid)
        VALUES($1,$2,true,$3,'','',$4,true,true,now(),$3,$5,false,0,0,$6)").bind(i32::try_from(number("DEFAULT_SUPER_USER_ID",2147483000))?).bind(hash).bind(username).bind(env("DEFAULT_SUPER_USER_EMAIL","")).bind(app.default_avatar).bind(Uuid::new_v4()).execute(&mut *tx).await?;
    }
    ensure!(
        app.default_avatar != app.anonymous_avatar,
        "duplicate avatar UUID"
    );
    std::fs::create_dir_all(uploads)?;
    for (id, name, data) in [
        (
            app.default_avatar,
            env("DEFAULT_USER_AVATAR_FILE_NAME", "default_avatar.jpg"),
            include_bytes!("../assets/avatars/default_avatar.jpg").as_slice(),
        ),
        (
            app.anonymous_avatar,
            env("ANONYMOUS_USER_AVATAR_FILE_NAME", "annoymous_avatar.jpg"),
            include_bytes!("../assets/avatars/annoymous_avatar.jpg").as_slice(),
        ),
    ] {
        ensure!(
            !name.contains(['/', '\\', ':']) && !name.starts_with('.') && !name.is_empty(),
            "invalid default avatar path"
        );
        let hash = hex::encode(Sha256::digest(data));
        let file = format!("uploads/{name}");
        let current: Option<(String, Option<String>)> =
            sqlx::query_as("SELECT file,file_hash FROM common_uploadedfile WHERE id=$1")
                .bind(id)
                .fetch_optional(&mut *tx)
                .await?;
        if let Some((old, digest)) = current
            && (old != file || digest.as_deref() != Some(hash.as_str()))
        {
            continue;
        }
        let target = uploads.join(&name);
        if target.try_exists()? {
            ensure!(std::fs::read(&target)? == data, "avatar path in use");
        } else {
            use std::io::Write;
            let mut f = tempfile::NamedTempFile::new_in(uploads)?;
            f.write_all(data)?;
            f.persist_noclobber(&target)?;
        }
        sqlx::query("INSERT INTO common_uploadedfile(id,file,uploaded_at,file_hash,file_size,file_type,file_name,ref_count)
        VALUES($1,$2,now(),$3,$4,'avatar',$5,0) ON CONFLICT DO NOTHING")
            .bind(id).bind(&file).bind(&hash).bind(data.len() as i32).bind(name).execute(&mut *tx).await?;
        if r2 {
            let key = format!("media/{file}");
            sqlx::query("INSERT INTO common_storageentry(token,name,parent,directory,size,modified_ns,digest,source,local_only)
              VALUES($1,$2,$3,false,$4,(extract(epoch FROM now())*1e9)::bigint,$5,'',true) ON CONFLICT DO NOTHING")
            .bind(hex::encode(Sha256::digest(&key))).bind(key).bind(hex::encode(Sha256::digest("media/uploads"))).bind(data.len() as i64).bind(hash).execute(&mut *tx).await?;
        }
    }
    Ok(())
}
#[cfg(test)]
mod tests {
    use sqlx::Executor;

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn imports_only_authorized_direct_and_group_grants() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        // The legacy tables need not exist on new installs. Isolate even the
        // destination so a fixture cannot grant a real account new rights.
        tx.execute("
            CREATE TEMP TABLE user_user_user_permissions(user_id bigint,permission_id int);
            CREATE TEMP TABLE user_user_groups(user_id bigint,group_id int);
            CREATE TEMP TABLE auth_group_permissions(group_id int,permission_id int);
            CREATE TEMP TABLE auth_permission(id int,content_type_id int,codename text);
            CREATE TEMP TABLE django_content_type(id int,app_label text);
            CREATE TEMP TABLE nwu_permissions(LIKE public.nwu_permissions INCLUDING INDEXES);
            SET LOCAL search_path=pg_temp;
            INSERT INTO django_content_type VALUES(1,'guestbook'),(2,'common'),(3,'management_panel');
            INSERT INTO auth_permission VALUES
                (1,1,'moderate_reports'),(2,1,'publish_announcements'),
                (3,2,'review_resource_uploads'),(4,2,'manage_resource_files'),
                (5,3,'change_telegramnotificationsettings'),(6,1,'manage_resource_files'),
                (7,2,'delete_uploadedfile');
            INSERT INTO user_user_user_permissions VALUES(10,1),(10,2),(11,6),(11,7);
            INSERT INTO user_user_groups VALUES(10,1),(10,2),(12,2);
            INSERT INTO auth_group_permissions VALUES(1,1),(1,3),(1,4),(2,5),(2,6),(3,2);
        ").await?;
        for _ in 0..2 {
            tx.execute(super::PERMISSIONS).await?;
        }
        let grants: Vec<(i64,String)> = sqlx::query_as(
            "SELECT user_id,permission FROM nwu_permissions ORDER BY user_id,permission COLLATE \"C\""
        ).fetch_all(&mut *tx).await?;
        tx.rollback().await?;
        let telegram = "management_panel.change_telegramnotificationsettings";
        assert_eq!(
            grants,
            vec![
                (10, "common.manage_resource_files".into()),
                (10, "common.review_resource_uploads".into()),
                (10, "guestbook.moderate_reports".into()),
                (10, "guestbook.publish_announcements".into()),
                (10, telegram.into()),
                (12, telegram.into())
            ]
        );
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn review_search_preserves_unverified_django_columns_and_upgrades_rust_keys()
    -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        tx.execute(
            "CREATE TEMP TABLE course_assessment_review(
            id int PRIMARY KEY,content text,visible_text text,pinyin text,search_vector tsvector,
            modify_time timestamptz DEFAULT now(),search_indexed_at timestamptz,search_layout_at timestamptz);
            INSERT INTO course_assessment_review(id,content,pinyin)
            SELECT i,'重<strong>庆</strong>银行','old' FROM generate_series(1,130) i",
        )
        .await?;
        super::community::backfill_reviews(&mut tx, true).await?;
        let preserved: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM course_assessment_review
            WHERE visible_text='重庆银行' AND pinyin='old' AND search_vector IS NULL",
        )
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(preserved, 130);
        // Simulate v1 updates and a v1 insert after a rollback. Plan/check
        // must detect them even though both indexes already exist.
        tx.execute(
            "UPDATE course_assessment_review SET modify_time=now()+interval '1 second',
            search_indexed_at=now()+interval '1 second'
            WHERE id>1;
            INSERT INTO course_assessment_review(id,content,pinyin)
            VALUES(131,'重<strong>庆</strong>银行','old')",
        )
        .await?;
        super::review_search(&mut tx, &["--plan".into()], false).await?;
        assert!(
            super::review_search(&mut tx, &["--check".into()], false)
                .await
                .is_err()
        );
        super::review_search(&mut tx, &[], false).await?;
        super::review_search(&mut tx, &["--check".into()], false).await?;
        let untouched: String =
            sqlx::query_scalar("SELECT pinyin FROM course_assessment_review WHERE id=1")
                .fetch_one(&mut *tx)
                .await?;
        assert_eq!(untouched, "old");
        let indexed: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM course_assessment_review
            WHERE content='重<strong>庆</strong>银行' AND visible_text='重庆银行'
            AND pinyin='chongqingyinhang' AND search_vector @@ plainto_tsquery('chongqingyinhang')",
        )
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(indexed, 130);
        tx.rollback().await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn edit_receipt_upgrade_preserves_the_base_schema() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        tx.execute("DROP TABLE public.nwu_upload_edit_receipts")
            .await?;
        let check = ["--check".into()];
        super::upload_edit_receipts(&mut tx, &["--plan".into()]).await?;
        assert!(super::upload_edit_receipts(&mut tx, &check).await.is_err());
        super::upload_edit_receipts(&mut tx, &[]).await?;
        super::upload_edit_receipts(&mut tx, &[]).await?;
        super::upload_edit_receipts(&mut tx, &check).await?;
        assert_eq!(super::state(&mut tx).await?, (true, true));
        tx.rollback().await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn resource_index_upgrade_preserves_existing_revision() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        let revision = "SELECT revision FROM public.resource_index_revision WHERE id";
        let before: uuid::Uuid = sqlx::query_scalar(revision).fetch_one(&mut *tx).await?;
        tx.execute(
            "DROP TABLE public.nwu_resource_index_change;
            ALTER TABLE public.resource_index_revision DROP COLUMN directory_revision",
        )
        .await?;
        let check = ["--check".into()];
        super::resource_index(&mut tx, &["--plan".into()]).await?;
        assert!(super::resource_index(&mut tx, &check).await.is_err());
        super::resource_index(&mut tx, &[]).await?;
        super::resource_index(&mut tx, &[]).await?;
        super::resource_index(&mut tx, &check).await?;
        let after: uuid::Uuid = sqlx::query_scalar(revision).fetch_one(&mut *tx).await?;
        assert_eq!(before, after);
        tx.rollback().await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn course_indexes_upgrade_is_atomic_and_repeatable() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        let check = ["--check".to_owned()];
        super::course_indexes(&mut tx, &check).await?;
        tx.execute("DROP INDEX public.nwu_course_short").await?;
        assert!(super::course_indexes(&mut tx, &check).await.is_err());
        tx.execute(
            "DROP FUNCTION public.nwu_course_parts(text);
            DROP INDEX public.nwu_course_code, public.nwu_course_normalized,
                       public.nwu_course_rating, public.nwu_course_popular;
            ALTER TABLE public.course_assessment_course RESET (fillfactor);
            CREATE INDEX course_assessment_course_normalized_rating_467f65e7
                ON public.course_assessment_course (normalized_rating)",
        )
        .await?;
        super::course_indexes(&mut tx, &["--plan".to_owned()]).await?;
        assert!(super::course_indexes(&mut tx, &check).await.is_err());
        super::course_indexes(&mut tx, &[]).await?;
        super::course_indexes(&mut tx, &[]).await?;
        super::course_indexes(&mut tx, &check).await?;
        let hot_eligible: bool = sqlx::query_scalar(
            "SELECT to_regclass('public.course_assessment_course_normalized_rating_467f65e7') IS NULL
             AND 'fillfactor=60'=ANY(reloptions) FROM pg_class
             WHERE oid='public.course_assessment_course'::regclass",
        ).fetch_one(&mut *tx).await?;
        assert!(hot_eligible);
        let matched: bool = sqlx::query_scalar(
            "SELECT public.nwu_course_parts('高 等　数 学（上）') @> ARRAY['高','学','上','等数','数学','(上','上)']"
        ).fetch_one(&mut *tx).await?;
        assert!(matched);
        tx.rollback().await?;
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn incomplete_restore_is_detected() -> anyhow::Result<()> {
        let app = crate::testing::app().await?;
        let mut tx = app.db.begin().await?;
        sqlx::query("ALTER TABLE nwu_schedule RENAME COLUMN slot TO broken")
            .execute(&mut *tx)
            .await?;
        assert!(super::validate(&mut tx).await.is_err());
        tx.rollback().await?;
        super::migrate(&app, &["--check".to_string()]).await
    }
}
