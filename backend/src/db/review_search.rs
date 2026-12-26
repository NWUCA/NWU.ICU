//! Old binaries can write stale search data after rollback even with current DDL.
use super::*;

const ADD_TEXT: &str = "ALTER TABLE public.course_assessment_review ADD COLUMN visible_text text,
            ADD COLUMN search_indexed_at timestamptz";
const DROP_STALE: &str = "DROP INDEX public.review_stale_search";
const ADD_LAYOUT: &str =
    "ALTER TABLE public.course_assessment_review ADD COLUMN search_layout_at timestamptz";
const INDEX_VISIBLE: &str =
    "CREATE INDEX review_visible_substrings ON public.course_assessment_review
            USING gin (upper(visible_text) gin_trgm_ops) WHERE NOT is_deleted";
const INDEX_STALE: &str = "CREATE INDEX review_stale_search ON public.course_assessment_review (id)
        WHERE visible_text IS NULL OR search_layout_at IS DISTINCT FROM modify_time";

pub(super) const DDL: &[&str] = &[ADD_TEXT, DROP_STALE, ADD_LAYOUT, INDEX_VISIBLE, INDEX_STALE];

/// None means current. Otherwise the existing column count selects the
/// initial install, old layout upgrade, or repair of stale rows only.
pub(super) async fn pending(c: &mut PgConnection) -> Result<Option<i64>> {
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
        return Ok(None);
    }
    Ok(Some(columns))
}

pub(super) async fn apply(c: &mut PgConnection, columns: i64, adopting: bool) -> Result<()> {
    if columns == 3 {
        c.execute("LOCK TABLE public.course_assessment_review IN SHARE ROW EXCLUSIVE MODE")
            .await?;
        community::backfill_reviews(c, false).await?;
        return Ok(());
    }
    if columns == 0 {
        c.execute(ADD_TEXT).await?;
    } else {
        c.execute(DROP_STALE).await?;
    }
    c.execute(ADD_LAYOUT).await?;
    community::backfill_reviews(c, adopting).await?;
    if columns == 0 {
        c.execute(INDEX_VISIBLE).await?;
    }
    c.execute(INDEX_STALE).await?;
    Ok(())
}
