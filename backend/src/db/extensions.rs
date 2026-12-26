//! Keep the single v1 marker readable by old binaries. Record additive versions
//! separately in the same transaction as their DDL and data repairs.
use super::*;
use std::collections::BTreeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Mode {
    Plan,
    Check,
    Apply,
}

struct Migration {
    version: i32,
    name: &'static str,
    requires_metrics: bool,
    change: Change,
}

enum Change {
    Table {
        relation: &'static str,
        ddl: &'static str,
        probe: &'static str,
    },
    ReviewSearch,
    CourseClassification,
    CourseIndexes,
    ResourceIndex,
}

enum Action {
    ApplySql(&'static str),
    RepairSearch(i64),
}
use Action::*;
use Change::*;

// Append only. Optional versions can be installed after later versions.
// The order matches the original upgrade path on both adopted and blank sites.
const MIGRATIONS: &[Migration] = &[
    Migration {
        version: 2,
        name: "download metrics",
        requires_metrics: true,
        change: Table {
            relation: "public.nwu_download_metrics",
            ddl: include_str!("../../migrations/download_metrics.ddl"),
            probe: "SELECT id,started_at,client_ip,resource_key,size,initial,reason,trigger_at,trigger_ms,range_start,resume_at,direct_bytes,direct_ms,relay_bytes,relay_ms,status,server_start,server_bytes,server_requests,server_incomplete,server_ms FROM public.nwu_download_metrics LIMIT 0",
        },
    },
    Migration {
        version: 3,
        name: "review search",
        requires_metrics: false,
        change: ReviewSearch,
    },
    Migration {
        version: 4,
        name: "submission receipts",
        requires_metrics: false,
        change: Table {
            relation: "public.nwu_submission_receipts",
            ddl: include_str!("../../migrations/submission_receipts.ddl"),
            probe: "SELECT user_id,kind,submission_id,target_id,parent_id,content_hash,result FROM public.nwu_submission_receipts LIMIT 0",
        },
    },
    Migration {
        version: 5,
        name: "upload edit receipts",
        requires_metrics: false,
        change: Table {
            relation: "public.nwu_upload_edit_receipts",
            ddl: include_str!("../../migrations/upload_edit_receipts.ddl"),
            probe: "SELECT user_id,edit_request_id,upload_request_id,revision,fingerprint FROM public.nwu_upload_edit_receipts LIMIT 0",
        },
    },
    Migration {
        version: 6,
        name: "course classification",
        requires_metrics: false,
        change: CourseClassification,
    },
    Migration {
        version: 7,
        name: "course indexes",
        requires_metrics: false,
        change: CourseIndexes,
    },
    Migration {
        version: 8,
        name: "resource index changes",
        requires_metrics: false,
        change: ResourceIndex,
    },
];
const CLASSIFICATION: &str = include_str!("../../migrations/course_classification.ddl");
const INDEXES: &str = include_str!("../../migrations/course_indexes.ddl");
const RESOURCE: &str = include_str!("../../migrations/resource_index.ddl");

impl Change {
    fn statements(&self) -> &[&str] {
        match self {
            Table { ddl, .. } => std::slice::from_ref(ddl),
            ReviewSearch => review_search::DDL,
            CourseClassification => &[CLASSIFICATION],
            CourseIndexes => &[INDEXES],
            ResourceIndex => &[RESOURCE],
        }
    }

    fn digest(&self) -> String {
        let mut hash = Sha256::new();
        for ddl in self.statements() {
            hash.update(ddl.replace("\r\n", "\n"));
            hash.update([0]);
        }
        hex::encode(hash.finalize())
    }

    // A ledger cannot prove that a restore was complete, or that old writers
    // kept derived data current. Always check the actual database as well.
    async fn pending(&self, c: &mut PgConnection) -> Result<Option<Action>> {
        match self {
            Table {
                relation,
                ddl,
                probe,
            } => {
                if !exists(c, relation).await? {
                    return Ok(Some(ApplySql(ddl)));
                }
                c.execute(*probe).await?;
            }
            CourseClassification => {
                let (table, index): (bool, bool) = sqlx::query_as(
                    "SELECT to_regclass('public.nwu_course_classification_requests') IS NOT NULL,
                     EXISTS(SELECT FROM pg_index WHERE indexrelid=to_regclass('public.nwu_course_names')
                         AND indrelid='public.course_assessment_course'::regclass AND indisvalid)",
                )
                .fetch_one(&mut *c)
                .await?;
                ensure!(table == index, "incomplete course classification schema");
                if !table {
                    return Ok(Some(ApplySql(CLASSIFICATION)));
                }
                c.execute("SELECT id,course_id,original,proposed,requested_by_id,created_at FROM public.nwu_course_classification_requests LIMIT 0").await?;
            }
            CourseIndexes => {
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
                return match (parts, indexes) {
                    (true, 5) => Ok(None),
                    (false, 0) => Ok(Some(ApplySql(INDEXES))),
                    _ => anyhow::bail!("incomplete course indexes"),
                };
            }
            ResourceIndex => {
                if !exists(c, "public.nwu_resource_index_change").await? {
                    return Ok(Some(ApplySql(RESOURCE)));
                }
                c.execute("SELECT seq,previous,revision,path,destination FROM public.nwu_resource_index_change LIMIT 0").await?;
                let seeded: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.resource_index_revision
                     WHERE id AND directory_revision IS NOT NULL)",
                )
                .fetch_one(c)
                .await?;
                ensure!(seeded, "missing resource index revision");
            }
            ReviewSearch => return Ok(review_search::pending(c).await?.map(RepairSearch)),
        }
        Ok(None)
    }
}

async fn exists(c: &mut PgConnection, name: &str) -> Result<bool> {
    Ok(sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
        .bind(name)
        .fetch_one(c)
        .await?)
}

pub(super) async fn run(c: &mut PgConnection, mode: Mode, adopting: bool) -> Result<()> {
    migrate(
        c,
        mode,
        adopting,
        crate::flag("DOWNLOAD_STATS_ENABLED", false),
    )
    .await
}

async fn migrate(c: &mut PgConnection, mode: Mode, adopting: bool, metrics: bool) -> Result<()> {
    let installed = exists(c, "public.nwu_rust_migrations").await?;
    let mut recorded = BTreeSet::new();
    if installed {
        let rows: Vec<(i32, String, String, bool)> = sqlx::query_as(
            "SELECT version,name,digest,recorded_at IS NOT NULL FROM public.nwu_rust_migrations ORDER BY version",
        )
        .fetch_all(&mut *c)
        .await?;
        for (version, name, digest, stamped) in rows {
            let known = MIGRATIONS.iter().find(|m| m.version == version);
            ensure!(
                stamped
                    && known.is_some_and(|m| m.name == name && m.change.digest() == digest)
                    && recorded.insert(version),
                "unsupported or altered migration history at version {version}"
            );
        }
        let last = recorded.last().context("empty migration history")?;
        for step in MIGRATIONS {
            ensure!(
                step.requires_metrics || step.version > *last || recorded.contains(&step.version),
                "incomplete migration history at version {}",
                step.version
            );
        }
    } else if mode == Mode::Apply {
        c.execute(include_str!("../../migrations/ledger.ddl"))
            .await?;
    }

    let mut needs_record = !installed;
    for migration in MIGRATIONS {
        let Migration {
            version,
            name,
            change,
            ..
        } = migration;
        if migration.requires_metrics && !metrics {
            continue;
        }
        let pending = change.pending(c).await?;
        if let Some(action) = pending {
            match mode {
                Mode::Plan => println!("[ ] {name}"),
                Mode::Check => anyhow::bail!("{name} migration required"),
                Mode::Apply => {
                    match action {
                        ApplySql(ddl) => {
                            c.execute(ddl).await?;
                        }
                        RepairSearch(columns) => review_search::apply(c, columns, adopting).await?,
                    }
                    ensure!(
                        change.pending(c).await?.is_none(),
                        "incomplete {name} migration"
                    );
                }
            }
        }
        if !recorded.contains(version) {
            // Adopt verified, pre-ledger objects without rerunning their DDL.
            needs_record = true;
            if mode == Mode::Apply {
                sqlx::query(
                    "INSERT INTO public.nwu_rust_migrations(version,name,digest) VALUES($1,$2,$3)",
                )
                .bind(version)
                .bind(name)
                .bind(change.digest())
                .execute(&mut *c)
                .await?;
            }
        }
    }
    if needs_record {
        match mode {
            Mode::Plan => println!("[ ] migration ledger"),
            Mode::Check => anyhow::bail!("migration required for extension ledger"),
            Mode::Apply => {}
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let oid_sql = "SELECT 'public.nwu_upload_edit_receipts'::regclass::oid::bigint";
        let oid: i64 = sqlx::query_scalar(oid_sql).fetch_one(&mut *tx).await?;
        migrate(&mut tx, Mode::Plan, false, false).await?;
        assert!(migrate(&mut tx, Mode::Check, false, false).await.is_err());
        assert!(!exists(&mut tx, "public.nwu_rust_migrations").await?);
        migrate(&mut tx, Mode::Apply, false, false).await?;
        migrate(&mut tx, Mode::Check, false, false).await?;
        assert_eq!(
            sqlx::query_scalar::<_, i64>(oid_sql)
                .fetch_one(&mut *tx)
                .await?,
            oid
        );
        assert!(!exists(&mut tx, "public.nwu_download_metrics").await?);
        let rows =
            "SELECT version,ctid::text,digest FROM public.nwu_rust_migrations ORDER BY version";
        let before: Vec<(i32, String, String)> = sqlx::query_as(rows).fetch_all(&mut *tx).await?;
        assert_eq!(
            before.iter().map(|r| r.0).collect::<Vec<_>>(),
            [3, 4, 5, 6, 7, 8]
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
    async fn rejects_changed_unknown_or_gapped_history_before_ddl() -> Result<()> {
        let app = crate::testing::app().await?;
        for change in [
            "UPDATE public.nwu_rust_migrations SET digest=repeat('x',64) WHERE version=4",
            "INSERT INTO public.nwu_rust_migrations(version,name,digest) VALUES(999,'unknown',repeat('a',64))",
            "DELETE FROM public.nwu_rust_migrations WHERE version=4",
        ] {
            let mut tx = app.db.begin().await?;
            tx.execute(change).await?;
            tx.execute("DROP TABLE public.nwu_upload_edit_receipts")
                .await?;
            for mode in [Mode::Plan, Mode::Check, Mode::Apply] {
                let error = run(&mut tx, mode, false).await.unwrap_err();
                assert!(error.to_string().contains("migration history"));
            }
            assert!(!exists(&mut tx, "public.nwu_upload_edit_receipts").await?);
            tx.rollback().await?;
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
    async fn later_failure_rolls_back_ddl_and_ledger_together() -> Result<()> {
        use sqlx::Connection;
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
        assert!(exists(&mut savepoint, "public.nwu_upload_edit_receipts").await?);
        savepoint.rollback().await?;
        assert!(!exists(&mut tx, "public.nwu_rust_migrations").await?);
        assert!(!exists(&mut tx, "public.nwu_upload_edit_receipts").await?);
        tx.rollback().await?;
        Ok(())
    }
}
