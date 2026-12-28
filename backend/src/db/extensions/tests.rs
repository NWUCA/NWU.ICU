use super::*;
use sqlx::Connection;

#[test]
fn ordered_unique_versions() {
    let mut names = BTreeSet::new();
    let mut last = 1;
    for migration in MIGRATIONS {
        assert!(migration.version > last);
        assert!(names.insert(migration.name));
        last = migration.version;
    }
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn adopts_legacy_extensions_once_and_leaves_v1_readable() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    tx.execute(
        "DROP TABLE public.nwu_rust_migrations;
         DROP TABLE IF EXISTS public.nwu_download_metrics",
    )
    .await?;
    // Older releases and restored backups may have additional columns and
    // different names for the same constraints.
    tx.execute(
        "ALTER TABLE public.nwu_upload_edit_receipts ADD COLUMN legacy_note text;
         ALTER TABLE public.nwu_upload_edit_receipts RENAME CONSTRAINT
            nwu_upload_edit_receipts_pkey TO legacy_edit_key",
    )
    .await?;
    let oid_sql = "SELECT 'public.nwu_upload_edit_receipts'::regclass::oid::bigint";
    let oid: i64 = sqlx::query_scalar(oid_sql).fetch_one(&mut *tx).await?;
    migrate(&mut tx, Mode::Plan, false, false).await?;
    assert!(migrate(&mut tx, Mode::Check, false, false).await.is_err());
    assert!(!schema::LEDGER.present(&mut tx).await?);
    migrate(&mut tx, Mode::Apply, false, false).await?;
    migrate(&mut tx, Mode::Check, false, false).await?;
    assert_eq!(
        sqlx::query_scalar::<_, i64>(oid_sql)
            .fetch_one(&mut *tx)
            .await?,
        oid
    );
    assert!(!schema::METRICS.present(&mut tx).await?);
    let rows = "SELECT version,ctid::text,digest FROM public.nwu_rust_migrations ORDER BY version";
    let before: Vec<(i32, String, String)> = sqlx::query_as(rows).fetch_all(&mut *tx).await?;
    assert_eq!(
        before.iter().map(|r| r.0).collect::<Vec<_>>(),
        [3, 4, 5, 6, 7, 8, 9, 10]
    );
    assert!(migrate(&mut tx, Mode::Check, false, true).await.is_err());
    migrate(&mut tx, Mode::Apply, false, true).await?;
    migrate(&mut tx, Mode::Apply, false, true).await?;
    migrate(&mut tx, Mode::Check, false, false).await?;
    let after: Vec<(i32, String, String)> = sqlx::query_as(rows).fetch_all(&mut *tx).await?;
    assert_eq!(after[0].0, 2);
    assert_eq!(after[1..], before);
    // The previous binary compares every row against exactly this pair.
    let marker: Vec<(i32, String)> =
        sqlx::query_as("SELECT version,digest FROM public.nwu_rust_schema ORDER BY version")
            .fetch_all(&mut *tx)
            .await?;
    assert_eq!(marker, [(1, fingerprint())]);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn monitoring_upgrades_v8_without_rewriting_prior_steps_or_events() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    tx.execute(
        "DELETE FROM public.nwu_rust_migrations WHERE version>=9;
         DROP TABLE public.nwu_frontend_events",
    )
    .await?;
    let old = ledger(&mut tx).await?;
    run(&mut tx, Mode::Plan, false).await?;
    assert!(run(&mut tx, Mode::Check, false).await.is_err());
    assert!(!schema::FRONTEND_EVENTS.present(&mut tx).await?);
    run(&mut tx, Mode::Apply, false).await?;
    let installed = ledger(&mut tx).await?;
    assert_eq!(installed.len(), old.len() + 2);
    assert!(installed.starts_with(&old));
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO public.nwu_frontend_events (id, occurred_at, release, page, browser, kind, ms)
         VALUES (gen_random_uuid(), now(), 'unknown', '/', 'Other', 'load', 10) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    run(&mut tx, Mode::Apply, false).await?;
    run(&mut tx, Mode::Check, false).await?;
    assert_eq!(ledger(&mut tx).await?, installed);
    sqlx::query("SELECT id FROM public.nwu_frontend_events WHERE id=$1")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn frontend_diagnostics_upgrades_v9_and_rejects_missing_recorded_column() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    tx.execute(
        "DELETE FROM public.nwu_rust_migrations WHERE version=10;
         ALTER TABLE public.nwu_frontend_events DROP COLUMN error_context",
    )
    .await?;
    let id: Uuid = sqlx::query_scalar(
        "INSERT INTO public.nwu_frontend_events
         (id, occurred_at, release, page, browser, kind, error_type, chunk, line, col)
         VALUES (gen_random_uuid(), now(), 'unknown', '/', 'Other', 'error',
                 'Error', 'unknown', 0, 0) RETURNING id",
    )
    .fetch_one(&mut *tx)
    .await?;
    let old = ledger(&mut tx).await?;
    run(&mut tx, Mode::Plan, false).await?;
    assert!(run(&mut tx, Mode::Check, false).await.is_err());
    run(&mut tx, Mode::Apply, false).await?;
    run(&mut tx, Mode::Apply, false).await?;
    run(&mut tx, Mode::Check, false).await?;
    let new = ledger(&mut tx).await?;
    assert!(new.starts_with(&old) && new.len() == old.len() + 1);
    sqlx::query("SELECT id FROM public.nwu_frontend_events WHERE id=$1 AND error_context IS NULL")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    tx.execute("ALTER TABLE public.nwu_frontend_events DROP COLUMN error_context")
        .await?;
    for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
        let err = run(&mut tx, mode, false).await.unwrap_err();
        assert!(err.to_string().contains("recorded migration 10"));
    }
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn rejects_changed_unknown_or_gapped_history_before_ddl() -> Result<()> {
    let app = crate::testing::app().await?;
    for change in [
        "UPDATE public.nwu_rust_migrations SET digest=repeat('x',64) WHERE version=4",
        "INSERT INTO public.nwu_rust_migrations(version,name,digest) VALUES(999,'unknown',repeat('a',64))",
        "DELETE FROM public.nwu_rust_migrations WHERE version=4",
        "DELETE FROM public.nwu_rust_migrations WHERE version=8",
        "DELETE FROM public.nwu_rust_migrations WHERE version=9",
        "DELETE FROM public.nwu_rust_migrations WHERE version>=6",
    ] {
        let mut tx = app.db.begin().await?;
        tx.execute(change).await?;
        let before = ledger(&mut tx).await?;
        tx.execute("DROP TABLE public.nwu_upload_edit_receipts")
            .await?;
        for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
            let error = run(&mut tx, mode, false).await.unwrap_err();
            assert!(error.to_string().contains("migration history"));
        }
        assert_eq!(ledger(&mut tx).await?, before);
        assert!(!schema::EDITS.present(&mut tx).await?);
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn later_failure_rolls_back_ddl_and_ledger_together() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    tx.execute(
        "DROP TABLE public.nwu_rust_migrations, public.nwu_upload_edit_receipts;
         DROP INDEX public.nwu_course_short",
    )
    .await?;
    let mut savepoint = tx.begin().await?;
    assert!(
        run(&mut savepoint, Mode::Apply, false)
            .await
            .unwrap_err()
            .to_string()
            .contains("incomplete course indexes")
    );
    assert!(schema::EDITS.present(&mut savepoint).await?);
    savepoint.rollback().await?;
    assert!(!schema::LEDGER.present(&mut tx).await?);
    assert!(!schema::EDITS.present(&mut tx).await?);
    tx.rollback().await?;
    Ok(())
}

async fn ledger(c: &mut PgConnection) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT row_to_json(m)::text FROM public.nwu_rust_migrations m ORDER BY version",
    )
    .fetch_all(c)
    .await?)
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn missing_recorded_tables_are_not_recreated() -> Result<()> {
    let app = crate::testing::app().await?;
    for (table, version, extra) in [
        ("nwu_submission_receipts", 4, ""),
        ("nwu_upload_edit_receipts", 5, ""),
        ("nwu_resource_index_change", 8, ""),
        ("nwu_frontend_events", 9, ""),
        ("nwu_download_metrics", 2, ""),
        (
            "nwu_course_classification_requests",
            6,
            "DROP INDEX public.nwu_course_names; DROP FUNCTION public.nwu_course_name(text)",
        ),
    ] {
        let mut tx = app.db.begin().await?;
        migrate(&mut tx, Mode::Apply, false, true).await?;
        let before = ledger(&mut tx).await?;
        tx.execute(format!("DROP TABLE public.{table}; {extra}").as_str())
            .await?;
        // A previously enabled metrics table must also survive disabling it.
        for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
            let error = migrate(&mut tx, mode, false, false).await.unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains(&format!("recorded migration {version}")),
                "{error}"
            );
        }
        assert_eq!(ledger(&mut tx).await?, before);
        assert!(
            sqlx::query_scalar::<_, bool>("SELECT to_regclass($1) IS NULL")
                .bind(format!("public.{table}"))
                .fetch_one(&mut *tx)
                .await?
        );
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn malformed_tables_fail_before_and_after_adoption() -> Result<()> {
    let app = crate::testing::app().await?;
    for (damage, expected) in [
        (
            "ALTER TABLE public.course_assessment_review
             ALTER COLUMN search_indexed_at TYPE text USING search_indexed_at::text",
            "incomplete review search schema",
        ),
        (
            "ALTER TABLE public.course_assessment_review DROP COLUMN search_indexed_at",
            "incomplete review search schema",
        ),
        (
            "ALTER TABLE public.nwu_upload_edit_receipts
             ALTER COLUMN edit_request_id TYPE text USING edit_request_id::text",
            "edit_request_id uuid",
        ),
        (
            "ALTER TABLE public.nwu_upload_edit_receipts
             DROP CONSTRAINT nwu_upload_edit_receipts_pkey,
             ADD PRIMARY KEY (user_id, edit_request_id, revision)",
            "PRIMARY KEY (user_id, edit_request_id)",
        ),
        (
            "ALTER TABLE public.nwu_upload_edit_receipts
             DROP CONSTRAINT nwu_upload_edit_receipts_upload_request_id_fkey,
             ADD FOREIGN KEY (upload_request_id) REFERENCES public.common_resourceuploadrequest(id)",
            "ON DELETE CASCADE",
        ),
        (
            "ALTER TABLE public.nwu_submission_receipts
             DROP CONSTRAINT nwu_submission_receipts_kind_check",
            "CHECK ((kind",
        ),
        (
            "ALTER TABLE public.nwu_submission_receipts ALTER COLUMN result DROP NOT NULL",
            "result jsonb NOT NULL",
        ),
        (
            "ALTER TABLE public.nwu_course_classification_requests
             DROP CONSTRAINT nwu_course_classification_requests_course_id_proposed_key",
            "UNIQUE (course_id, proposed)",
        ),
        (
            "ALTER TABLE public.nwu_resource_index_change
             DROP CONSTRAINT nwu_resource_index_change_previous_key",
            "UNIQUE (previous)",
        ),
        (
            "ALTER TABLE public.resource_index_revision ALTER COLUMN directory_revision DROP DEFAULT",
            "directory_revision uuid NOT NULL DEFAULT",
        ),
        (
            "ALTER TABLE public.nwu_download_metrics ALTER COLUMN server_requests TYPE bigint",
            "server_requests integer",
        ),
        (
            "ALTER TABLE public.nwu_frontend_events DROP CONSTRAINT nwu_frontend_events_pkey",
            "PRIMARY KEY (id)",
        ),
        (
            "ALTER TABLE public.nwu_frontend_events ALTER COLUMN error_context TYPE text",
            "error_context jsonb",
        ),
    ] {
        let mut tx = app.db.begin().await?;
        migrate(&mut tx, Mode::Apply, false, true).await?;
        let before = ledger(&mut tx).await?;
        tx.execute(damage).await?;
        for installed in [true, false] {
            if !installed {
                tx.execute("DROP TABLE public.nwu_rust_migrations").await?;
            }
            for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
                let mut attempt = tx.begin().await?;
                let error = migrate(&mut attempt, mode, false, true).await.unwrap_err();
                assert!(error.to_string().contains(expected), "{damage}: {error}");
                attempt.rollback().await?;
            }
            if installed {
                assert_eq!(ledger(&mut tx).await?, before);
            } else {
                assert!(!schema::LEDGER.present(&mut tx).await?);
            }
        }
        tx.rollback().await?;
    }
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn pre_ledger_two_column_search_layout_still_upgrades() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    tx.execute(
        "DROP TABLE public.nwu_rust_migrations;
         DROP INDEX public.review_stale_search;
         ALTER TABLE public.course_assessment_review DROP COLUMN search_layout_at;
         CREATE INDEX review_stale_search ON public.course_assessment_review (id)
           WHERE visible_text IS NULL OR search_indexed_at IS DISTINCT FROM modify_time",
    )
    .await?;
    migrate(&mut tx, Mode::Plan, false, false).await?;
    assert!(!schema::LEDGER.present(&mut tx).await?);
    migrate(&mut tx, Mode::Apply, false, false).await?;
    migrate(&mut tx, Mode::Check, false, false).await?;
    assert!(schema::LEDGER.present(&mut tx).await?);
    tx.rollback().await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn ledger_requires_its_keys_even_when_rows_are_intact() -> Result<()> {
    let app = crate::testing::app().await?;
    let mut tx = app.db.begin().await?;
    let before = ledger(&mut tx).await?;
    tx.execute("ALTER TABLE public.nwu_rust_migrations DROP CONSTRAINT nwu_rust_migrations_pkey")
        .await?;
    for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
        let error = run(&mut tx, mode, false).await.unwrap_err();
        assert!(
            error.to_string().contains("PRIMARY KEY (version)"),
            "{error}"
        );
    }
    assert_eq!(ledger(&mut tx).await?, before);
    tx.rollback().await?;
    Ok(())
}
