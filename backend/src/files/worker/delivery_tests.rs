use super::*;
use anyhow::Result;
use sqlx::{query, query_as, query_scalar};

async fn batch() -> Result<App> {
    let app = crate::testing::with_temp_tables(&[
        "common_resourcenotificationoutbox",
        "common_notification",
    ])
    .await?;
    query(
        "INSERT INTO common_resourcenotificationoutbox
        (event_key,channel,recipient_id,body,result_snapshot,subject,aggregation_key,status,
         attempts,available_at,last_error,created_at,updated_at)
        SELECT 'site-'||i,'site_message',1,'item-'||i,'{}','','group','pending',
         0,now(),'',now(),now() FROM generate_series(1,2) i",
    )
    .execute(&app.db)
    .await?;
    Ok(app)
}

async fn notices(conn: &mut PgConnection) -> Result<Vec<(i32, String, bool)>> {
    Ok(query_as(
        "SELECT id,payload->>'content',read_at IS NOT NULL FROM common_notification ORDER BY id",
    )
    .fetch_all(conn)
    .await?)
}

#[tokio::test]
async fn ack_error_rolls_back_the_notice_and_retries_the_whole_batch() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = batch().await?;
    let mut c = app.db.acquire().await?;
    // A genuine PostgreSQL error on the second acknowledgement aborts
    // the inner transaction after the INSERT into common_notification.
    query(
        "ALTER TABLE common_resourcenotificationoutbox ADD CONSTRAINT fail_ack
        CHECK (id <> 2 OR status <> 'sent')",
    )
    .execute(&mut *c)
    .await?;
    assert!(deliver_next(&app, &mut c).await?);
    assert!(notices(&mut c).await?.is_empty());
    let retry: i64 = query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='retry' AND attempts=1 AND sent_at IS NULL AND locked_at IS NULL
        AND available_at>now() AND last_error<>''",
    )
    .fetch_one(&mut *c)
    .await?;
    assert_eq!(retry, 2);
    assert!(!deliver_next(&app, &mut c).await?);
    sqlx::raw_sql(
        "ALTER TABLE common_resourcenotificationoutbox DROP CONSTRAINT fail_ack;
        UPDATE common_resourcenotificationoutbox SET available_at=now()",
    )
    .execute(&mut *c)
    .await?;
    assert!(deliver_next(&app, &mut c).await?);
    assert!(!deliver_next(&app, &mut c).await?);
    let rows = notices(&mut c).await?;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1.contains("item-1") && rows[0].1.contains("item-2"));
    let sent: i64 = query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='sent' AND attempts=1 AND sent_at IS NOT NULL AND last_error=''",
    )
    .fetch_one(&mut *c)
    .await?;
    assert_eq!(sent, 2);
    Ok(())
}

#[tokio::test]
async fn persistent_ack_failure_exhausts_the_retry_budget() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = batch().await?;
    let mut c = app.db.acquire().await?;
    query("ALTER TABLE common_resourcenotificationoutbox ADD CHECK (status<>'sent')")
        .execute(&mut *c)
        .await?;
    for attempt in 1..=5 {
        query("UPDATE common_resourcenotificationoutbox SET available_at=now()")
            .execute(&mut *c)
            .await?;
        assert!(deliver_next(&app, &mut c).await?);
        let status = if attempt == 5 { "failed" } else { "retry" };
        let rows: i64 = query_scalar(
            "SELECT count(*) FROM common_resourcenotificationoutbox
            WHERE attempts=$1 AND status=$2 AND sent_at IS NULL AND available_at>now()",
        )
        .bind(attempt)
        .bind(status)
        .fetch_one(&mut *c)
        .await?;
        assert_eq!(rows, 2);
    }
    query("UPDATE common_resourcenotificationoutbox SET available_at=now()")
        .execute(&mut *c)
        .await?;
    assert!(!deliver_next(&app, &mut c).await?);
    assert!(notices(&mut c).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn reclaiming_a_stale_batch_preserves_the_existing_read_notice() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = batch().await?;
    let mut c = app.db.acquire().await?;
    assert!(deliver_next(&app, &mut c).await?);
    sqlx::raw_sql(
        "UPDATE common_notification SET read_at=now();
       UPDATE common_resourcenotificationoutbox SET status='processing', locked_at=now()",
    )
    .execute(&mut *c)
    .await?;
    let before = notices(&mut c).await?;
    assert_eq!(before.len(), 1);
    assert!(before[0].2);
    assert!(!deliver_next(&app, &mut c).await?);
    query("UPDATE common_resourcenotificationoutbox SET locked_at=now()-interval '16 minutes'")
        .execute(&mut *c)
        .await?;
    assert!(deliver_next(&app, &mut c).await?);
    assert_eq!(notices(&mut c).await?, before);
    assert_eq!(
        query_scalar::<_, i64>(
            "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='sent' AND locked_at IS NULL"
        )
        .fetch_one(&mut *c)
        .await?,
        2
    );
    Ok(())
}

#[tokio::test]
async fn partial_batch_only_sends_remaining_rows() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = batch().await?;
    let mut c = app.db.acquire().await?;
    query("UPDATE common_resourcenotificationoutbox SET available_at=now()+interval '1 day' WHERE id=2")
        .execute(&mut *c).await?;
    assert!(deliver_next(&app, &mut c).await?);
    query("UPDATE common_notification SET read_at=now()")
        .execute(&mut *c)
        .await?;
    let first = "SELECT sent_at FROM common_resourcenotificationoutbox WHERE id=1";
    let stamp: DateTime<Utc> = query_scalar(first).fetch_one(&mut *c).await?;
    query("UPDATE common_resourcenotificationoutbox SET status='processing',locked_at=NULL WHERE id=2")
        .execute(&mut *c).await?;
    assert!(deliver_next(&app, &mut c).await?);
    assert_eq!(
        query_scalar::<_, DateTime<Utc>>(first)
            .fetch_one(&mut *c)
            .await?,
        stamp
    );
    let rows = notices(&mut c).await?;
    assert_eq!(rows.len(), 2);
    assert!(rows[0].2 && !rows[1].2);
    assert!(rows[0].1.contains("item-1") && !rows[0].1.contains("item-2"));
    assert!(!rows[1].1.contains("item-1") && rows[1].1.contains("item-2"));
    assert!(!deliver_next(&app, &mut c).await?);
    Ok(())
}
