//! Keep the single v1 marker readable by old binaries. Record additive versions
//! separately in the same transaction as their DDL and data repairs.
use super::*;
use std::collections::BTreeSet;

mod schema;

// The first ledger release installed all mandatory steps through v8 in one
// transaction. Only later releases can have a legitimate pending suffix.
const FIRST_LEDGER_VERSION: i32 = 8;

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
        schema: schema::Table,
        ddl: &'static str,
    },
    ReviewSearch,
    CourseClassification,
    CourseIndexes,
    ResourceIndex,
    FrontendDiagnostics,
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
            schema: schema::METRICS,
            ddl: include_str!("../../migrations/download_metrics.ddl"),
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
            schema: schema::SUBMISSIONS,
            ddl: include_str!("../../migrations/submission_receipts.ddl"),
        },
    },
    Migration {
        version: 5,
        name: "upload edit receipts",
        requires_metrics: false,
        change: Table {
            schema: schema::EDITS,
            ddl: include_str!("../../migrations/upload_edit_receipts.ddl"),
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
    Migration {
        version: 9,
        name: "frontend monitoring",
        requires_metrics: false,
        change: Table {
            schema: schema::FRONTEND_EVENTS,
            ddl: include_str!("../../migrations/frontend_monitoring.ddl"),
        },
    },
    Migration {
        version: 10,
        name: "frontend diagnostics",
        requires_metrics: false,
        change: FrontendDiagnostics,
    },
];
const DIAGNOSTICS: &str = include_str!("../../migrations/frontend_diagnostics.ddl");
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
            FrontendDiagnostics => &[DIAGNOSTICS],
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
            Table { schema, ddl } => {
                if !schema.present(c).await? {
                    return Ok(Some(ApplySql(ddl)));
                }
            }
            CourseClassification => {
                let table = schema::CLASSIFICATION.present(c).await?;
                let (function, index): (bool, bool) = sqlx::query_as(
                    "SELECT to_regprocedure('public.nwu_course_name(text)') IS NOT NULL,
                     EXISTS(SELECT FROM pg_index WHERE indexrelid=to_regclass('public.nwu_course_names')
                         AND indrelid='public.course_assessment_course'::regclass AND indisvalid)",
                )
                .fetch_one(&mut *c)
                .await?;
                ensure!(
                    table == index && table == function,
                    "incomplete course classification schema"
                );
                if !table {
                    return Ok(Some(ApplySql(CLASSIFICATION)));
                }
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
                if !schema::CHANGES.present(c).await? {
                    return Ok(Some(ApplySql(RESOURCE)));
                }
                ensure!(
                    schema::REVISION.present(c).await?,
                    "missing resource index revision"
                );
                let seeded: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM public.resource_index_revision
                     WHERE id AND directory_revision IS NOT NULL)",
                )
                .fetch_one(c)
                .await?;
                ensure!(seeded, "missing resource index revision");
            }
            FrontendDiagnostics => {
                // A plan for a pre-v9 site can also lack the entire table.
                let present: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT FROM pg_attribute
                     WHERE attrelid=to_regclass('public.nwu_frontend_events')
                     AND attname='error_context' AND NOT attisdropped)",
                )
                .fetch_one(&mut *c)
                .await?;
                if !present {
                    return Ok(Some(ApplySql(DIAGNOSTICS)));
                }
                schema::FRONTEND_DIAGNOSTICS.present(c).await?;
            }
            ReviewSearch => return Ok(review_search::pending(c).await?.map(RepairSearch)),
        }
        Ok(None)
    }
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
    let installed = schema::LEDGER.present(c).await?;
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
        let last = (*recorded.last().context("empty migration history")?).max(FIRST_LEDGER_VERSION);
        for step in MIGRATIONS {
            ensure!(
                step.requires_metrics || step.version > last || recorded.contains(&step.version),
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
        let applied = recorded.contains(version);
        if migration.requires_metrics && !metrics && !applied {
            continue;
        }
        let pending = change.pending(c).await?;
        if let Some(action) = pending {
            // Old writers can leave derived search data stale. Never treat
            // missing durable data as an unapplied migration after a restore.
            ensure!(
                !applied || matches!(change, ReviewSearch | CourseIndexes),
                "missing schema for recorded migration {version} ({name}), verify the backup"
            );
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
        if !applied {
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
mod tests;
