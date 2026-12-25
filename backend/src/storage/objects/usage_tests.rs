use super::*;
use chrono::NaiveDate;
use sqlx::{PgPool, query_scalar};
use std::cell::RefCell;

async fn fixture() -> Result<App> {
    crate::testing::with_temp_tables(&["common_r2dailyusage", "common_r2usagealert"]).await
}

async fn markers(db: &PgPool) -> Result<Vec<String>> {
    Ok(
        query_scalar("SELECT key FROM common_r2usagealert ORDER BY key")
            .fetch_all(db)
            .await?,
    )
}

#[tokio::test]
async fn utc_rollover_limits_days_but_includes_the_whole_previous_month() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = fixture().await?;
    sqlx::query(
        "INSERT INTO common_r2dailyusage(day,writes,reads,node_reads) VALUES
       ('2026-11-30',1,2,3),('2026-12-01',775000,7750000,0),
       ('2026-12-31',25000,249998,2),('2027-01-01',24999,249999,0),
       ('2027-01-02',900000,9000000,0)",
    )
    .execute(&app.db)
    .await?;
    let rows = totals(
        &app.db,
        NaiveDate::from_ymd_opt(2027, 1, 1).context("date")?,
        2,
    )
    .await?;
    assert_eq!(
        rows.iter()
            .map(|r| (
                r.period.as_str(),
                r.day.as_str(),
                r.writes,
                r.reads,
                r.node_reads
            ))
            .collect::<Vec<_>>(),
        [
            ("DAILY", "2026-12-31", 25000, 250000, 2),
            ("DAILY", "2027-01-01", 24999, 249999, 0),
            ("MONTHLY", "2026-12", 800000, 8000000, 2),
            ("MONTHLY", "2027-01", 24999, 249999, 0),
        ]
    );
    let messages = RefCell::new(Vec::new());
    for _ in 0..2 {
        alert(&app.db, &rows, |message| {
            messages.borrow_mut().push(message);
            std::future::ready(Ok(()))
        })
        .await?;
    }
    assert_eq!(
        markers(&app.db).await?,
        ["2026-12-31-A", "2026-12-31-B", "2026-12-A", "2026-12-B"]
    );
    assert_eq!(messages.borrow().len(), 4);
    assert!(messages.borrow()[1].contains("2026-12-31 B 类请求估计已达 250000"));
    Ok(())
}

#[tokio::test]
async fn failed_alert_is_retryable_without_repeating_successful_classes() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = fixture().await?;
    let rows = [Usage {
        period: "DAILY".into(),
        day: "2026-12-31".into(),
        writes: 25000,
        reads: 250000,
        node_reads: 0,
    }];
    let first = alert(&app.db, &rows, |message| async move {
        ensure!(!message.contains(" A "), "delivery unavailable");
        Ok(())
    })
    .await;
    assert!(first.is_err());
    assert_eq!(markers(&app.db).await?, ["2026-12-31-B"]);
    alert(&app.db, &rows, |message| async move {
        assert!(message.contains(" A "));
        Ok(())
    })
    .await?;
    assert_eq!(markers(&app.db).await?, ["2026-12-31-A", "2026-12-31-B"]);
    Ok(())
}

#[tokio::test]
async fn cancelled_send_never_commits_a_marker() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = fixture().await?;
    let rows = [Usage {
        period: "DAILY".into(),
        day: "2027-01-01".into(),
        writes: 25000,
        reads: 0,
        node_reads: 0,
    }];
    let started = tokio::sync::Notify::new();
    tokio::select! {
        result = alert(&app.db,&rows,|_| {
            started.notify_one();
            std::future::pending()
        }) => bail!("unexpected completion: {result:?}"),
        _ = started.notified() => (),
    }
    assert!(markers(&app.db).await?.is_empty());
    alert(&app.db, &rows, |_| async { Ok(()) }).await?;
    assert_eq!(markers(&app.db).await?, ["2027-01-01-A"]);
    Ok(())
}

#[tokio::test]
async fn reporting_is_read_only_and_unconfigured_alerts_are_logged_once() -> Result<()> {
    if std::env::var_os("NWU_INTEGRATION").is_none() {
        return Ok(());
    }
    let app = fixture().await?;
    r2::usage(&app, 25000, 249998, 2).await;
    for days in ["0", "367", "invalid"] {
        assert!(usage(&app, &["--days".into(), days.into()]).await.is_err());
    }
    usage(&app, &["--days".into(), "1".into()]).await?;
    assert!(markers(&app.db).await?.is_empty());
    for _ in 0..2 {
        usage(&app, &["--notify".into()]).await?;
        assert_eq!(markers(&app.db).await?.len(), 2);
    }
    Ok(())
}
