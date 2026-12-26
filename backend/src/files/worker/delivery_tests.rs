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

async fn notices(conn: &PgPool) -> Result<Vec<(i32, String, bool)>> {
    Ok(query_as(
        "SELECT id,payload->>'content',read_at IS NOT NULL FROM common_notification ORDER BY id",
    )
    .fetch_all(conn)
    .await?)
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn ack_error_rolls_back_the_notice_and_retries_the_whole_batch() -> Result<()> {
    let app = batch().await?;
    // A genuine PostgreSQL error on the second acknowledgement aborts
    // the inner transaction after the INSERT into common_notification.
    query(
        "ALTER TABLE common_resourcenotificationoutbox ADD CONSTRAINT fail_ack
        CHECK (id <> 2 OR status <> 'sent')",
    )
    .execute(&app.db)
    .await?;
    assert!(notification_step(&app).await?);
    assert!(notices(&app.db).await?.is_empty());
    let retry: i64 = query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='retry' AND attempts=1 AND sent_at IS NULL AND locked_at IS NULL
        AND available_at>now() AND last_error<>''",
    )
    .fetch_one(&app.db)
    .await?;
    assert_eq!(retry, 2);
    assert!(!notification_step(&app).await?);
    sqlx::raw_sql(
        "ALTER TABLE common_resourcenotificationoutbox DROP CONSTRAINT fail_ack;
        UPDATE common_resourcenotificationoutbox SET available_at=now()",
    )
    .execute(&app.db)
    .await?;
    assert!(notification_step(&app).await?);
    assert!(!notification_step(&app).await?);
    let rows = notices(&app.db).await?;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].1.contains("item-1") && rows[0].1.contains("item-2"));
    let sent: i64 = query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='sent' AND attempts=1 AND sent_at IS NOT NULL AND last_error=''",
    )
    .fetch_one(&app.db)
    .await?;
    assert_eq!(sent, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn persistent_ack_failure_exhausts_the_retry_budget() -> Result<()> {
    let app = batch().await?;
    query("ALTER TABLE common_resourcenotificationoutbox ADD CHECK (status<>'sent')")
        .execute(&app.db)
        .await?;
    for attempt in 1..=5 {
        query("UPDATE common_resourcenotificationoutbox SET available_at=now()")
            .execute(&app.db)
            .await?;
        assert!(notification_step(&app).await?);
        let status = if attempt == 5 { "failed" } else { "retry" };
        let rows: i64 = query_scalar(
            "SELECT count(*) FROM common_resourcenotificationoutbox
            WHERE attempts=$1 AND status=$2 AND sent_at IS NULL AND available_at>now()",
        )
        .bind(attempt)
        .bind(status)
        .fetch_one(&app.db)
        .await?;
        assert_eq!(rows, 2);
    }
    query("UPDATE common_resourcenotificationoutbox SET available_at=now()")
        .execute(&app.db)
        .await?;
    assert!(!notification_step(&app).await?);
    assert!(notices(&app.db).await?.is_empty());
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn reclaiming_a_stale_batch_preserves_the_existing_read_notice() -> Result<()> {
    let app = batch().await?;
    assert!(notification_step(&app).await?);
    sqlx::raw_sql(
        "UPDATE common_notification SET read_at=now();
       UPDATE common_resourcenotificationoutbox SET status='processing', locked_at=now()",
    )
    .execute(&app.db)
    .await?;
    let before = notices(&app.db).await?;
    assert_eq!(before.len(), 1);
    assert!(before[0].2);
    assert!(!notification_step(&app).await?);
    query("UPDATE common_resourcenotificationoutbox SET locked_at=now()-interval '16 minutes'")
        .execute(&app.db)
        .await?;
    assert!(notification_step(&app).await?);
    assert_eq!(notices(&app.db).await?, before);
    assert_eq!(
        query_scalar::<_, i64>(
            "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='sent' AND locked_at IS NULL"
        )
        .fetch_one(&app.db)
        .await?,
        2
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn partial_batch_only_sends_remaining_rows() -> Result<()> {
    let app = batch().await?;
    query("UPDATE common_resourcenotificationoutbox SET available_at=now()+interval '1 day' WHERE id=2")
        .execute(&app.db).await?;
    assert!(notification_step(&app).await?);
    query("UPDATE common_notification SET read_at=now()")
        .execute(&app.db)
        .await?;
    let first = "SELECT sent_at FROM common_resourcenotificationoutbox WHERE id=1";
    let stamp: DateTime<Utc> = query_scalar(first).fetch_one(&app.db).await?;
    query("UPDATE common_resourcenotificationoutbox SET status='processing',locked_at=NULL WHERE id=2")
        .execute(&app.db).await?;
    assert!(notification_step(&app).await?);
    assert_eq!(
        query_scalar::<_, DateTime<Utc>>(first)
            .fetch_one(&app.db)
            .await?,
        stamp
    );
    let rows = notices(&app.db).await?;
    assert_eq!(rows.len(), 2);
    assert!(rows[0].2 && !rows[1].2);
    assert!(rows[0].1.contains("item-1") && !rows[0].1.contains("item-2"));
    assert!(!rows[1].1.contains("item-1") && rows[1].1.contains("item-2"));
    assert!(!notification_step(&app).await?);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn paused_email_releases_connection_and_late_success_cannot_erase_retry() -> Result<()> {
    let app = batch().await?;
    sqlx::raw_sql(
        "CREATE TEMP TABLE user_user(id int,email text,college_email text);
        INSERT INTO user_user VALUES(1,'','recipient@example.invalid');
        UPDATE common_resourcenotificationoutbox SET channel='email'",
    )
    .execute(&app.db)
    .await?;
    let (started, wait) = tokio::sync::oneshot::channel();
    let (resume, paused) = tokio::sync::oneshot::channel();
    let send = deliver_with(&app, |message| async move {
        let Outgoing::Email {
            address,
            body,
            html,
            ..
        } = message
        else {
            panic!("expected email")
        };
        assert_eq!(address, "recipient@example.invalid");
        assert!(body.contains("item-1") && body.contains("item-2") && !html.is_empty());
        started.send(()).unwrap();
        paused.await.unwrap();
        Ok(())
    });
    let contender = async {
        wait.await.unwrap();
        // The pool has exactly one connection. All queries here must run
        // before the original sender returns, including another worker pass.
        let count: i64 = query_scalar(
            "SELECT count(*) FROM common_resourcenotificationoutbox
            WHERE status='processing' AND locked_at IS NOT NULL",
        )
        .fetch_one(&app.db)
        .await?;
        assert_eq!(count, 2);
        assert!(!notification_step(&app).await?);
        query("UPDATE common_resourcenotificationoutbox SET locked_at=now()-interval '16 minutes'")
            .execute(&app.db)
            .await?;
        assert!(deliver_with(&app, |_| async { Err(unavailable()) }).await?);
        resume.send(()).unwrap();
        Ok::<_, ApiError>(())
    };
    let (worked, ()) = tokio::time::timeout(Duration::from_secs(5), async {
        tokio::try_join!(send, contender)
    })
    .await??;
    assert!(worked);
    let retry: i64 = query_scalar(
        "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='retry' AND attempts=1 AND locked_at IS NULL AND available_at>now()
        AND sent_at IS NULL",
    )
    .fetch_one(&app.db)
    .await?;
    assert_eq!(retry, 2);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn late_telegram_failure_cannot_reverse_a_new_workers_success() -> Result<()> {
    let app = batch().await?;
    sqlx::raw_sql(
        "DELETE FROM common_resourcenotificationoutbox WHERE id=2;
        UPDATE common_resourcenotificationoutbox SET event_key='operator:alert',
        channel='telegram',aggregation_key='',recipient_id=NULL",
    )
    .execute(&app.db)
    .await?;
    let first = deliver_with(&app, |message| async {
        assert!(matches!(message, Outgoing::Telegram(body) if body == "item-1"));
        assert!(!notification_step(&app).await?);
        query("UPDATE common_resourcenotificationoutbox SET locked_at=NULL")
            .execute(&app.db)
            .await?;
        assert!(deliver_with(&app, |_| async { Ok(()) }).await?);
        Err(unavailable())
    });
    assert!(tokio::time::timeout(Duration::from_secs(5), first).await??);
    assert!(
        query_scalar::<_, bool>(
            "SELECT status='sent' AND attempts=0 AND body=''
        AND sent_at IS NOT NULL AND locked_at IS NULL FROM common_resourcenotificationoutbox"
        )
        .fetch_one(&app.db)
        .await?
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn failed_batch_retries_only_rows_with_budget_remaining() -> Result<()> {
    let app = batch().await?;
    sqlx::raw_sql(
        "UPDATE common_resourcenotificationoutbox SET status='retry',attempts=2+id;
         ALTER TABLE common_resourcenotificationoutbox ADD CONSTRAINT block_sent CHECK(status <> 'sent')",
    ).execute(&app.db).await?;
    assert!(notification_step(&app).await?);
    let rows: Vec<(String, i32, bool)> = query_as(
        "SELECT status,attempts,available_at-updated_at=(CASE id WHEN 1 THEN interval '60 minutes'
             ELSE interval '360 minutes' END)
         FROM common_resourcenotificationoutbox ORDER BY id",
    )
    .fetch_all(&app.db)
    .await?;
    assert_eq!(
        rows,
        [("retry".into(), 4, true), ("failed".into(), 5, true)]
    );
    assert!(notices(&app.db).await?.is_empty());
    sqlx::raw_sql(
        "ALTER TABLE common_resourcenotificationoutbox DROP CONSTRAINT block_sent;
         UPDATE common_resourcenotificationoutbox SET available_at=now()",
    )
    .execute(&app.db)
    .await?;
    assert!(notification_step(&app).await?);
    let messages = notices(&app.db).await?;
    assert_eq!(messages.len(), 1);
    assert!(messages[0].1.contains("item-1"));
    assert!(!messages[0].1.contains("item-2"));
    assert!(!notification_step(&app).await?);
    Ok(())
}
