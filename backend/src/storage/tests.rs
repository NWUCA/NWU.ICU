use super::*;
use sqlx::query;
use std::fs;

fn entry(name: &str, data: Option<&[u8]>) -> Entry {
    Entry {
        token: digest(name),
        name: name.to_owned(),
        parent: digest(parent(name)),
        directory: data.is_none(),
        size: data.map_or(0, |v| v.len() as i64),
        modified_ns: 1_700_000_000_000_000_000,
        digest: data.map(digest).unwrap_or_default(),
        source: String::new(),
        local_only: false,
    }
}

async fn app() -> Result<App> {
    let mut a = crate::testing::app().await?;
    a.client = reqwest::ClientBuilder::new()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()?;
    Ok(a)
}

async fn close_fresh_pool(pool: &sqlx::PgPool) {
    pool.close().await;
    // SQLx 0.8.6 scans idle connections before waiting for the last permits.
    // An in-flight release can finish its ping and enqueue a connection after
    // that scan. All permits are back now, so one final drain is sufficient.
    if pool.size() != 0 {
        pool.close().await;
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn fresh_pool_drains_a_connection_returned_during_close() -> Result<()> {
    let a = app().await?;
    let gate = std::sync::Arc::new(tokio::sync::Barrier::new(2));
    let release = gate.clone();
    let pool = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .after_release(move |_, _| {
            let release = release.clone();
            Box::pin(async move {
                release.wait().await;
                release.wait().await;
                Ok(true)
            })
        })
        .connect_lazy_with(a.db.connect_options().as_ref().clone());
    drop(pool.acquire().await?);
    // Pause SQLx after its closed check, then start closing before allowing
    // the connection to finish returning. No timing assumptions or sleeps.
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        gate.wait().await;
        tokio::join!(biased; close_fresh_pool(&pool), gate.wait());
    })
    .await?;
    assert_eq!(pool.size(), 0);
    Ok(())
}

// Use a distinct template0 database: initialization must inspect the entire
// database, including non-public schemas, and commit its own transaction.
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn fresh_r2_install_rolls_back_and_cannot_adopt_existing_data() -> Result<()> {
    let mut a = app().await?;
    let admin = a.db;
    let name = format!("fresh_test_{}", Uuid::new_v4().simple());
    let tmp = tempfile::tempdir()?;
    for dir in ["media", "resources", "guest-uploads"] {
        fs::create_dir(tmp.path().join(dir))?;
    }
    query(&format!("CREATE DATABASE {name} TEMPLATE template0"))
        .execute(&admin)
        .await?;
    // Keep the admin pool available for cleanup even if the first connection fails.
    a.db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(2)
        .connect_lazy_with(admin.connect_options().as_ref().clone().database(&name));
    let result: Result<()> = tree::TEST_ROOT
        .scope(tmp.path().to_owned(), async {
            query("CREATE EXTENSION pg_trgm WITH SCHEMA public")
                .execute(&a.db)
                .await?;
            query(
                "CREATE FUNCTION public.nwu_admit(bucket text, quota integer, seconds integer)
                   RETURNS integer LANGUAGE sql AS 'SELECT 7'",
            )
            .execute(&a.db)
            .await?;
            let error = crate::db::init_r2(&a).await.expect_err("existing function");
            assert!(error.to_string().contains("empty database"));
            let existing: i32 = sqlx::query_scalar("SELECT public.nwu_admit('',1,1)")
                .fetch_one(&a.db)
                .await?;
            assert_eq!(existing, 7);
            query("DROP FUNCTION public.nwu_admit(text,integer,integer)")
                .execute(&a.db)
                .await?;
            for (key, expected) in [
                ("/primary/other/readme", "R2_BUCKET"),
                ("/staging/unexpected", "R2_UPLOAD_BUCKET"),
            ] {
                let error = r2::mock_with(&[key], crate::db::init_r2(&a))
                    .await?
                    .expect_err("nonempty bucket");
                assert!(error.to_string().contains(expected), "{error:#}");
            }
            r2::mock(async {
                for dir in ["resources", "media", "guest-uploads"] {
                    let path = tmp.path().join(dir).join("existing");
                    fs::write(&path, b"untouched")?;
                    assert!(crate::db::init_r2(&a).await.is_err());
                    assert_eq!(fs::read(&path)?, b"untouched");
                    fs::remove_file(path)?;
                }
                let mut invalid = a.clone();
                invalid.anonymous_avatar = a.default_avatar;
                assert!(crate::db::init_r2(&invalid).await.is_err());
                assert!(tmp.path().join("media").read_dir()?.next().is_none());
                assert!(
                    sqlx::query_scalar::<_, bool>(
                        "SELECT NOT EXISTS(SELECT FROM pg_tables WHERE schemaname='public')"
                    )
                    .fetch_one(&a.db)
                    .await?
                );
                crate::db::init_r2(&a).await?;
                crate::db::migrate(&a, &["--check".to_owned()]).await?;
                let current = state(&a).await?;
                require_authority("r2", Some(&current.authority))?;
                assert_eq!(current.mounts, Tree::inspect()?.mounts);
                let entries = index(&a).await?;
                assert_eq!(entries.len(), 5);
                assert_eq!(entries.values().filter(|e| e.local_only).count(), 2);
                assert!(entries["media/uploads"].directory);
                verify(&a, &entries, &current, Verification::Full).await?;
                assert!(
                    sqlx::query_scalar::<_, bool>(
                        "SELECT EXISTS(SELECT FROM course_assessment_school)
                  AND EXISTS(SELECT FROM course_assessment_semeseter)
                  AND (SELECT count(*) FROM common_uploadedfile)=2"
                    )
                    .fetch_one(&a.db)
                    .await?
                );
                let error = crate::db::init_r2(&a).await.expect_err("already installed");
                assert!(error.to_string().contains("empty database"));
                assert_eq!(state(&a).await?.epoch, current.epoch);
                Ok(())
            })
            .await?
        })
        .await;
    close_fresh_pool(&a.db).await;
    query(&format!("DROP DATABASE {name}"))
        .execute(&admin)
        .await?;
    result
}

// Keep every mirror write inside a session-private schema, even if another
// integration test has already created real rows in its own test database.
#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn mirror_recovers_page_damage_without_reuploading() -> Result<()> {
    let mut a = app().await?;
    a.db = sqlx::postgres::PgPoolOptions::new()
        .max_connections(1)
        .after_connect(|conn,_| Box::pin(async move {
            sqlx::Executor::execute(conn,
                "SET search_path=pg_temp;
                 CREATE TEMP TABLE common_storageentry (LIKE public.common_storageentry INCLUDING INDEXES);
                 CREATE TEMP TABLE common_storagestate (LIKE public.common_storagestate INCLUDING INDEXES);
                 CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING INDEXES);
                 CREATE TEMP TABLE common_storagechange (LIKE public.common_storagechange INCLUDING INDEXES);
                 CREATE TEMP TABLE common_r2dailyusage (LIKE public.common_r2dailyusage INCLUDING INDEXES);
                 CREATE TEMP TABLE common_resourceuploadfile (LIKE public.common_resourceuploadfile);
                 CREATE TEMP TABLE common_uploadedfile (LIKE public.common_uploadedfile);
                 CREATE TEMP TABLE user_user (LIKE public.user_user);
                 CREATE TEMP TABLE course_assessment_teacher (LIKE public.course_assessment_teacher);"
            ).await?;
            Ok(())
        }))
        .connect_with(a.db.connect_options().as_ref().clone()).await?;
    let tmp = tempfile::tempdir()?;
    fs::create_dir_all(tmp.path().join("resources/course"))?;
    fs::create_dir(tmp.path().join("media"))?;
    fs::write(tmp.path().join("media/old.avif"), b"original only")?;
    fs::write(tmp.path().join("resources/course/README.md"), b"guide")?;
    fs::write(tmp.path().join("resources/course/copy.txt"), b"guide")?;
    r2::mock(tree::TEST_ROOT.scope(tmp.path().to_owned(), async {
        let sync = ["sync".to_owned()];
        reconcile(&a, &sync).await?;
        let before = state(&a).await?;
        let items = index(&a).await?;
        assert_eq!(items.len(), 6);
        assert!(items["media/old.avif"].local_only);
        let usage = || {
            sqlx::query_as::<_, (i64, i64)>("SELECT writes,reads FROM common_r2dailyusage")
                .fetch_one(&a.db)
        };
        assert_eq!(usage().await?, (1, 2));
        verify(&a, &items, &before, Verification::Full).await?;
        let verified = usage().await?;
        reconcile(&a, &sync).await?;
        assert_eq!(state(&a).await?.revision, before.revision);
        query("DELETE FROM common_storagepage WHERE kind='readme'")
            .execute(&a.db)
            .await?;
        assert!(
            verify(&a, &items, &before, Verification::Full)
                .await
                .is_err()
        );
        reconcile(&a, &sync).await?;
        assert_eq!(usage().await?, verified);
        let after = state(&a).await?;
        assert_ne!(after.revision, before.revision);
        verify(&a, &index(&a).await?, &after, Verification::Full).await?;
        // Recover a different physical directory. Wrong bytes must not
        // receive fresh stamps even if they match the incoming file list.
        let previous = tmp.path().join("old");
        let resources = tmp.path().join("resources");
        fs::rename(&resources, &previous)?;
        fs::create_dir_all(resources.join("course"))?;
        fs::copy(
            previous.join("course/README.md"),
            resources.join("course/README.md"),
        )?;
        let copy = resources.join("course/copy.txt");
        fs::write(&copy, b"wrong")?;
        let bad = Tree::inspect()?;
        let bad_manifest = bad.manifest()?;
        assert!(
            recovery::rebind_mirror(&a, bad, &bad_manifest)
                .await
                .is_err()
        );
        assert_eq!(state(&a).await?.revision, after.revision);
        fs::write(&copy, b"guide")?;
        let restored = Tree::inspect()?;
        let manifest = restored.manifest()?;
        assert_ne!(restored.mounts, after.mounts);
        let unchanged = usage().await?;
        recovery::rebind_mirror(&a, restored, &manifest).await?;
        assert_eq!(usage().await?, unchanged);
        let rebound = state(&a).await?;
        assert_ne!(rebound.revision, after.revision);
        verify(&a, &index(&a).await?, &rebound, Verification::Full).await?;
        query("UPDATE common_storagestate SET authority='r2'")
            .execute(&a.db)
            .await?;
        assert!(check_authority(&a).await.is_err());
        assert!(reconcile(&a, &sync).await.is_err());
        fs::write(
            tmp.path().join("resources/course/COPY.txt"),
            b"case conflict",
        )?;
        assert!(Tree::inspect().is_err());
        Ok(())
    }))
    .await?
}

#[test]
fn private_transaction_files_are_never_publication_inputs() {
    for p in [
        ".nwu-publish-test",
        ".writing-0123456789abcdef0123456789abcdef",
        ".retired-00000000000000000000000000000000",
    ] {
        assert!(!valid(&format!("resources/group/{p}")));
    }
    assert!(valid("resources/group/.writing-notes"));
    assert!(valid("resources/.nwuicu-management/entry.data"));
}

#[test]
fn r2_snapshot_requires_every_local_image() {
    let mut img = entry("media/uploads/images/one.jpg", Some(b"one"));
    img.local_only = true;
    let rows = Index::from([(img.name.clone(), img)]);
    let mut snapshot = Manifest::new();
    assert!(recovery::local_images(&rows, &snapshot).is_err());
    snapshot.insert(
        "media/uploads/images/one.jpg".to_owned(),
        Some((3, digest(b"one"))),
    );
    assert!(recovery::local_images(&rows, &snapshot).is_ok());
    snapshot.insert("resources/extra".to_owned(), Some((4, digest(b"test"))));
    assert!(recovery::local_images(&rows, &snapshot).is_err());
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn required_pages_must_be_intact() -> Result<()> {
    let a = app().await?;
    let mut tx = a.db.begin().await?;
    query("CREATE TEMP TABLE common_storagepage (LIKE public.common_storagepage INCLUDING ALL) ON COMMIT DROP")
        .execute(&mut *tx).await?;
    let note = "resources/course/README.md";
    let trash = "resources/.nwuicu-management/1.json";
    let rows: Index = [note, trash, "resources/image.jpg", "media/readme.md"]
        .into_iter()
        .map(|name| (name.to_owned(), entry(name, Some(b"{}"))))
        .collect();
    let bad = invalid_pages(&mut tx, &rows).await?;
    assert_eq!(bad, HashSet::from([digest(note), digest(trash)]));
    for (name, kind) in [(note, "readme"), (trash, "trash")] {
        query("INSERT INTO common_storagepage(entry_id,digest,kind,data) VALUES($1,$2,$3,$4)")
            .bind(digest(name))
            .bind(digest(b"{}"))
            .bind(kind)
            .bind(b"{}".as_slice())
            .execute(&mut *tx)
            .await?;
    }
    assert!(invalid_pages(&mut tx, &rows).await?.is_empty());
    query("UPDATE common_storagepage SET data=$1 WHERE kind='readme'")
        .bind(b"[]".as_slice())
        .execute(&mut *tx)
        .await?;
    query("UPDATE common_storagepage SET kind='thumbnail' WHERE kind='trash'")
        .execute(&mut *tx)
        .await?;
    assert_eq!(invalid_pages(&mut tx, &rows).await?, bad);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn export_private_submission_at_original_snapshot() -> Result<()> {
    let a = app().await?;
    r2::mock(async {
        let mut reader = a.db.acquire().await?;
        reader.close_on_drop();
        query("CREATE TEMP TABLE common_storagestate (id integer,authority text)")
            .execute(&mut *reader)
            .await?;
        query("INSERT INTO common_storagestate VALUES (1,'r2')")
            .execute(&mut *reader)
            .await?;
        query("CREATE TEMP TABLE common_resourceuploadfile (LIKE public.common_resourceuploadfile)")
            .execute(&mut *reader)
            .await?;
        let name = Uuid::new_v4().simple().to_string();
        let key = format!("pending/v1/{name}");
        query("INSERT INTO common_resourceuploadfile(id,upload_request_id,file,staging_key,original_name,relative_path,size,content_hash,published_path)
               VALUES (1,1,'',$1,'a','a',4,$2,'')")
            .bind(&key)
            .bind(digest(b"test"))
            .execute(&mut *reader)
            .await?;
        let file = tempfile::NamedTempFile::new()?;
        fs::write(file.path(), b"test")?;
        r2::put(&a, &key, 4, file.path()).await?;

        let mut exporter = a.db.begin().await?;
        query("SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY")
            .execute(&mut *exporter)
            .await?;
        let token: String = sqlx::query_scalar("SELECT pg_export_snapshot()")
            .fetch_one(&mut *exporter)
            .await?;
        // Commit a change after export. A live scan would miss this source.
        query("DELETE FROM common_resourceuploadfile")
            .execute(&mut *reader)
            .await?;
        let stage = tempfile::tempdir()?;
        recovery::Snapshot::parse(&token)?
            .save(&a, &mut reader, stage.path(), "r2")
            .await?;
        assert_eq!(fs::read(stage.path().join(name))?, b"test");

        // A frozen database view cannot keep a private object alive.
        // Both a missing object and an expired snapshot must abort the export.
        r2::delete_pending(&a, &key).await?;
        let retry = tempfile::tempdir()?;
        let save = || recovery::Snapshot::parse(&token);
        assert!(save()?.save(&a, &mut reader, retry.path(), "r2").await.is_err());
        exporter.rollback().await?;
        assert!(save()?.save(&a, &mut reader, retry.path(), "r2").await.is_err());
        assert!(retry.path().read_dir()?.next().is_none());
        Ok(())
    })
    .await?
}

#[test]
fn storage_commands_select_the_expected_read_budget() -> Result<()> {
    use Verification::*;
    let level = |cmd, args: &[&str]| {
        Verification::for_command(
            cmd,
            "r2",
            &args.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
        )
    };
    assert_eq!(level("verify", &[])?, Inventory);
    assert_eq!(level("verify", &["--catalog-only"])?, CatalogOnly);
    assert_eq!(level("check-objects", &[])?, Inventory);
    assert_eq!(
        level("prepare", &["--manifest-stdin", "--verify-staging"])?,
        Sample
    );
    assert_eq!(level("adopt-local", &["--frozen"])?, Full);
    assert_eq!(Verification::for_command("promote", "mirror", &[])?, Full);
    for cmd in ["prepare", "verify", "check-objects"] {
        assert_eq!(level(cmd, &["--sample"])?, Sample);
        assert_eq!(level(cmd, &["--full"])?, Full);
        assert!(level(cmd, &["--sample", "--full"]).is_err());
        assert!(level(cmd, &["--sampel"]).is_err());
    }
    assert!(level("prepare", &["--catalog-only"]).is_err());
    assert!(level("verify", &["--catalog-only", "--sample"]).is_err());
    assert!(level("check-objects", &["--catalog-only"]).is_err());
    assert!(level("promote", &["--sample"]).is_err());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn inventory_and_restore_read_only_referenced_objects() -> Result<()> {
    use Verification::*;
    use bytes::Bytes;
    let app = crate::testing::with_temp_tables(&["common_r2dailyusage", "pending_cleanup"]).await?;
    let usage = || {
        sqlx::query_as::<_,(i64,i64)>(
            "SELECT coalesce(sum(writes),0)::bigint, coalesce(sum(reads),0)::bigint FROM common_r2dailyusage"
        ).fetch_one(&app.db)
    };
    let mut data = std::collections::HashMap::new();
    let mut wanted = BTreeMap::new();
    for i in 0_u32..2365 {
        let value = Bytes::copy_from_slice(&i.to_le_bytes());
        let hash = digest(&value);
        data.insert(format!("/primary/blobs/v1/{hash}"), value);
        wanted.insert(hash, 4);
    }
    // Newer than the restored catalog. Never read or delete it, even during --full.
    let extra = format!("blobs/v1/{}", digest("newer"));
    data.insert(format!("/primary/{extra}"), Bytes::from_static(b"later"));
    let private = format!("pending/v1/{}", Uuid::new_v4().simple());
    data.insert(format!("/staging/{private}"), Bytes::from_static(b"later"));
    r2::mock_objects(data, async {
        objects::check(&app, &wanted, CatalogOnly).await?;
        assert_eq!(usage().await?, (0, 0));
        objects::check(&app, &wanted, Inventory).await?;
        assert_eq!(usage().await?, (3, 0));
        objects::check(&app, &wanted, Sample).await?;
        assert_eq!(usage().await?, (6, 5));
        // A missing object sorting last must abort before the first body GET.
        wanted.insert("f".repeat(64), 4);
        assert!(objects::check(&app, &wanted, Full).await.is_err());
        assert_eq!(usage().await?, (9, 5));
        wanted.remove(&"f".repeat(64));
        let mut small: BTreeMap<_, _> = wanted.into_iter().take(2).collect();
        objects::check(&app, &small, Full).await?;
        assert_eq!(usage().await?, (12, 7));
        *small.last_entry().context("fixture")?.get_mut() = 5;
        assert!(objects::check(&app, &small, Sample).await.is_err());
        assert_eq!(usage().await?, (15, 7));
        assert_eq!(r2::head(&app, &extra).await?, Some(5));
        let corrupt = BTreeMap::from([(digest("newer"), 5)]);
        objects::check(&app, &corrupt, Inventory).await?;
        for level in [Sample, Full] {
            assert!(objects::check(&app, &corrupt, level).await.is_err());
        }
        query("INSERT INTO pending_cleanup(key) VALUES ($1), ('local-path')")
            .bind(&private)
            .execute(&app.db)
            .await?;
        assert_eq!(recovery::cancel_remote_cleanup(&app.db).await?, 1);
        assert_eq!(recovery::cancel_remote_cleanup(&app.db).await?, 0);
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT key FROM pending_cleanup")
                .fetch_one(&app.db)
                .await?,
            "local-path"
        );
        assert_eq!(r2::head(&app, &private).await?, Some(5));
        Ok(())
    })
    .await?
}

#[test]
fn snapshot_only_permits_a_single_online_export() {
    let id = "00000003-0000001B-1";
    let accepts = |cmd: &str, flags: &[&str]| {
        let args = flags.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        snapshot_option(cmd, &args).is_ok()
    };
    assert!(accepts("save-staging", &["--snapshot", id]));
    for cmd in [
        "save-staging",
        "restore-staging",
        "promote",
        "repair",
        "adopt-local",
        "export",
    ] {
        assert!(accepts(cmd, &["--frozen"]));
        assert!(!accepts(cmd, &[]));
        assert!(!accepts(cmd, &["--snapshot", id, "--frozen"]));
        if cmd != "save-staging" {
            assert!(!accepts(cmd, &["--snapshot", id]));
        }
    }
    assert!(!accepts("verify", &["--snapshot", id]));
    assert!(!accepts("save-staging", &["--snapshot"]));
    assert!(!accepts(
        "save-staging",
        &["--snapshot", id, "--snapshot", id]
    ));
    assert!(!accepts(
        "save-staging",
        &["--frozen", "--snapshot=invalid"]
    ));
    for bad in [
        "",
        "00000003-0000001b-1",
        "00000003-0000001B-0",
        "00000003-0000001B-0001",
        "00000003-0000001B-11111111111",
        "00000003-0000001B-1\n",
        "00000003-0000001B-1'; SELECT 1; --",
    ] {
        assert!(!accepts("save-staging", &["--snapshot", bad]));
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn verify_private_staging_is_opt_in() -> Result<()> {
    let a = app().await?;
    r2::mock(async {
        let mut tx = a.db.begin().await?;
        query("CREATE TEMP TABLE common_resourceuploadrequest (id integer,status text) ON COMMIT DROP")
            .execute(&mut *tx).await?;
        query("CREATE TEMP TABLE common_resourceuploadfile (LIKE public.common_resourceuploadfile) ON COMMIT DROP")
            .execute(&mut *tx).await?;
        query("INSERT INTO common_resourceuploadrequest VALUES (1,'pending')").execute(&mut *tx).await?;
        let key = format!("pending/v1/{}",Uuid::new_v4().simple());
        let guest = format!("{}-4/{}",Uuid::new_v4().simple(), Uuid::new_v4().simple());
        query("INSERT INTO common_resourceuploadfile(id,upload_request_id,file,staging_key,original_name,relative_path,size,content_hash,published_path)
            VALUES (1,1,'',$1,'a','a',4,$2,''),(2,1,'',$3,'b','b',4,$2,'')")
            .bind(&key).bind(digest(b"test")).bind(&guest).execute(&mut *tx).await?;
        let report = recovery::staging(&a,&mut tx,false).await?;
        assert_eq!(report["staging_guest"],1);
        assert_eq!(report["staging_private"],1);
        assert_eq!(report["staging_unverified"],2);
        assert!(recovery::staging(&a,&mut tx,true).await.is_err());
        let file = tempfile::NamedTempFile::new()?;
        fs::write(file.path(),b"test")?;
        r2::put(&a,&key,4,file.path()).await?;
        assert!(recovery::staging(&a,&mut tx,true).await.is_err());
        query("DELETE FROM common_resourceuploadfile WHERE id=2").execute(&mut *tx).await?;
        let verified = recovery::staging(&a,&mut tx,true).await?;
        assert_eq!(verified["staging_verified"],1);
        assert_eq!(verified["staging_unverified"],0);
        let stage = tempfile::tempdir()?;
        recovery::private_staging(&a,&mut tx,stage.path(),false).await?;
        assert!(recovery::private_staging(&a,&mut tx,stage.path(),false).await.is_err());
        r2::delete_pending(&a,&key).await?;
        let saved = stage.path().join(key.trim_start_matches("pending/v1/"));
        assert_eq!(fs::read(&saved)?,b"test");
        fs::write(&saved,b"oops")?;
        assert!(recovery::private_staging(&a,&mut tx,stage.path(),true).await.is_err());
        assert!(r2::head(&a,&key).await?.is_none());
        fs::write(&saved,b"test")?;
        recovery::private_staging(&a,&mut tx,stage.path(),true).await?;
        recovery::private_staging(&a,&mut tx,stage.path(),true).await?;
        recovery::staging(&a,&mut tx,true).await?;
        query("UPDATE common_resourceuploadfile SET content_hash=$1").bind(digest(b"else")).execute(&mut *tx).await?;
        assert!(recovery::staging(&a,&mut tx,true).await.is_err());
        tx.rollback().await?;
        Ok(())
    }).await?
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn repair_and_export_are_verified_and_private() -> Result<()> {
    let a = app().await?;
    r2::mock(async {
        let src = tempfile::NamedTempFile::new_in(tree::path("resources")?)?;
        let name = format!(
            "resources/{}",
            src.path()
                .file_name()
                .context("no source file name")?
                .to_string_lossy()
        );
        for bytes in [b"good".as_slice(), b"longer"] {
            let e = entry(&name, Some(bytes));
            let key = format!("blobs/v1/{}", e.digest);
            fs::write(src.path(), b"oops")?;
            assert!(r2::put(&a, &key, 4, src.path()).await.is_err());
            assert!(objects::repair(&a, &e).await.is_err());
            fs::write(src.path(), bytes)?;
            objects::repair(&a, &e).await?;
            objects::repair(&a, &e).await?;
            objects::read(&a, &e.digest, e.size, None).await?;
            let tmp = tempfile::tempdir()?;
            let target = tmp.path().join("export");
            let items = Index::from([
                ("resources".to_owned(), entry("resources", None)),
                (name.clone(), e),
            ]);
            objects::export(&a, &items, &target).await?;
            assert!(objects::export(&a, &items, &target).await.is_err());
            let path = target.join(&name);
            assert_eq!(fs::read(&path)?, bytes);
            assert_eq!(
                files::store::epoch_ns(path.metadata()?.modified()?),
                items[&name].modified_ns
            );
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                for path in [target.clone(), target.join("resources"), path] {
                    assert_eq!(path.metadata()?.permissions().mode() & 0o077, 0);
                }
            }
        }
        Ok(())
    })
    .await?
}
