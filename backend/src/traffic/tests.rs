use super::*;
use counter::Sample;
use ledger::Source;

fn sample(rx: u64, tx: u64) -> Sample {
    Sample {
        boot: "first".into(),
        interface: "eth1".into(),
        rx,
        tx,
    }
}

fn config() -> Config {
    Config::parse("500", "1", "8", "60,75,85,90", "").unwrap()
}

fn time(s: &str) -> DateTime<Utc> {
    s.parse().unwrap()
}

#[test]
fn validates_budget_and_month_end_in_billing_timezone() -> Result<()> {
    for bad in [
        "0,60,75,85",
        "1,2,3,101",
        "1,2,3",
        "80,70,90,95",
        "60,60,85,90",
    ] {
        assert!(Config::parse("500", "1", "8", bad, "").is_err());
    }
    for (quota, day, zone, seed) in [
        ("0", "1", "8", ""),
        ("500", "32", "8", ""),
        ("500", "0", "8", ""),
        ("500", "1", "15", ""),
        ("500", "1", "8", "NaN"),
        ("500", "1", "8", "-1"),
    ] {
        assert!(Config::parse(quota, day, zone, "10,20,30,40", seed).is_err());
    }
    let cfg = Config::parse("250", "31", "-5", "10,20,30,40", "32.75")?;
    assert_eq!(cfg.opening, Some(32_750_000_000));
    assert_eq!(
        cfg.period(time("2028-02-29T04:59:59Z")).end,
        time("2028-02-29T05:00:00Z")
    );
    let period = cfg.period(time("2028-02-29T05:00:00Z"));
    assert_eq!(period.start, time("2028-02-29T05:00:00Z"));
    assert_eq!(period.end, time("2028-03-31T05:00:00Z"));
    assert_eq!(
        cfg.period(time("2027-02-28T05:00:00Z")).start,
        time("2027-02-28T05:00:00Z")
    );
    Ok(())
}

#[test]
fn dynamic_pacing_recovers_without_overriding_thresholds() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut cfg = config();
    cfg.state = temp.path().join("ledger");
    let first = time("2026-12-31T16:00:00Z");
    let (mut ledger, p) = ledger::transact(&cfg, || Ok((sample(0, 0), first)), || Ok(100))?;
    assert_eq!(ledger.source, Source::Partial);
    ledger.rx = 40 * GB;
    ledger.at += DAY as i64 - 1;
    assert_eq!(cfg.evaluate(&ledger, &p).stage, Stage::Normal);
    ledger.at += 1;
    assert_eq!(cfg.evaluate(&ledger, &p).stage, Stage::FailureOnly);
    assert!(cfg.evaluate(&ledger, &p).early);
    ledger.at += DAY as i64;
    assert_eq!(cfg.evaluate(&ledger, &p).stage, Stage::Reduced);
    cfg.dynamic = false;
    assert_eq!(cfg.evaluate(&ledger, &p).stage, Stage::Normal);
    cfg.dynamic = true;
    ledger.at += DAY as i64;
    assert_eq!(cfg.evaluate(&ledger, &p).stage, Stage::Normal);
    assert!((cfg.evaluate(&ledger, &p).daily_gb - 410.0 / 28.0).abs() < 0.001);
    for (used, stage) in [
        (300 * GB - 1, Stage::Normal),
        (300 * GB, Stage::Reduced),
        (375 * GB, Stage::FailureOnly),
        (425 * GB, Stage::DownloadOnly),
        (450 * GB, Stage::DirectOnly),
        (u64::MAX, Stage::DirectOnly),
    ] {
        ledger.at = first.timestamp();
        ledger.rx = used;
        assert_eq!(cfg.evaluate(&ledger, &p).stage, stage);
    }
    cfg.quota = 100 * GB;
    cfg.thresholds = [10, 20, 30, 40];
    ledger.rx = 40 * GB;
    let decision = cfg.evaluate(&ledger, &p);
    assert_eq!(decision.stage, Stage::DirectOnly);
    assert_eq!(decision.crossed, 4);
    assert_eq!(decision.daily_gb, 0.);
    Ok(())
}

#[test]
fn restarts_reboots_and_rollover_never_reapply_opening() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut cfg = config();
    cfg.state = temp.path().join("ledger");
    cfg.opening = Some(325 * GB);
    let step = |s, at: &str| ledger::transact(&cfg, || Ok((s, time(at))), || unreachable!());
    let (initial, _) = step(sample(100, 200), "2026-12-31T15:59:30Z")?;
    assert_eq!(initial.used(), 325 * GB);
    let (again, _) = step(sample(105, 206), "2026-12-31T15:59:40Z")?;
    assert_eq!(again.used(), 325 * GB + 11);
    let reboot = |n| Sample {
        boot: "second".into(),
        ..sample(n, 2 * n)
    };
    let (next, _) = step(reboot(10), "2026-12-31T15:59:58Z")?;
    assert_eq!(next.used(), 325 * GB + 41);
    let (new_month, period) = step(reboot(15), "2026-12-31T16:00:00Z")?;
    assert_eq!(new_month.used(), 15);
    assert_eq!(new_month.source, Source::Rollover);
    assert_eq!(period.end, time("2027-01-31T16:00:00Z"));
    assert!(step(reboot(25), "2026-12-31T15:59:59Z").is_err());
    let (last, _) = step(reboot(16), "2026-12-31T16:00:15Z")?;
    assert_eq!(last.used(), 18);
    std::fs::write(&cfg.state, "broken")?;
    assert!(step(reboot(235), "2027-01-01T00:00:00Z").is_err());
    assert_eq!(std::fs::read_to_string(&cfg.state)?, "broken");
    std::fs::remove_file(&cfg.state)?;
    assert!(step(reboot(235), "2027-01-01T00:00:00Z").is_err());
    Ok(())
}

#[test]
fn bad_counter_preserves_saved_totals_and_stale_decisions_expire() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let mut cfg = config();
    cfg.state = temp.path().join("ledger");
    let (state, _) = ledger::transact(
        &cfg,
        || Ok((sample(200 * GB, 100 * GB), Utc::now())),
        || Ok(0),
    )?;
    assert_eq!(state.source, Source::SinceBoot);
    assert_eq!(state.used(), 300 * GB);
    let guard = Guard::default();
    assert!(!guard.enabled());
    guard.set_stage(Stage::Reduced);
    assert_eq!(guard.stage(), Stage::Reduced);
    *guard.0.write().unwrap() = Some((Stage::Normal, Instant::now() - POLL * 5));
    assert_eq!(guard.stage(), Stage::DirectOnly);
    cfg.interface = "lo".into();
    assert!(ledger::record(&cfg).is_err());
    assert_eq!(ledger::load(&cfg.state)?.unwrap().used(), 300 * GB);
    Ok(())
}

#[tokio::test]
#[ignore = "requires isolated PostgreSQL via bash scripts/test.sh"]
async fn telegram_thresholds_are_durable_once_per_cycle() -> Result<()> {
    let app = crate::testing::with_temp_tables(&["common_resourcenotificationoutbox"]).await?;
    let temp = tempfile::tempdir()?;
    let mut cfg = config();
    cfg.state = temp.path().join("ledger");
    cfg.opening = Some(426 * GB);
    let (state, period) = ledger::transact(
        &cfg,
        || Ok((counter::read("auto")?, Utc::now())),
        || unreachable!(),
    )?;
    let d = cfg.evaluate(&state, &period);
    let events = alerts(&cfg, &period, &d);
    assert_eq!(events.len(), 3);
    assert!(events[2].1.contains("85%"));
    assert!(events[2].1.contains("426.00 / 500 GB"));
    assert!(events[2].1.contains("仅大陆主动单文件"));
    let following = cfg.period(period.end.to_utc());
    // New in-memory caches model process restarts.
    for p in [&period, &period, &following] {
        queue(&app, p, events.clone(), &mut HashSet::new()).await;
    }
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM common_resourcenotificationoutbox
        WHERE status='pending' AND channel='telegram' AND subject='traffic_budget'",
        )
    };
    assert_eq!(count().fetch_one(&app.db).await?, 6);
    cfg.interface = "lo".into();
    let mut cfg = Arc::new(cfg);
    tick(&app, &cfg, &mut HashSet::new()).await;
    assert_eq!(app.traffic.stage(), Stage::DirectOnly);
    assert_eq!(count().fetch_one(&app.db).await?, 6);
    Arc::get_mut(&mut cfg).unwrap().telegram = true;
    tick(&app, &cfg, &mut HashSet::new()).await;
    tick(&app, &cfg, &mut HashSet::new()).await;
    assert_eq!(count().fetch_one(&app.db).await?, 7);
    Arc::get_mut(&mut cfg).unwrap().interface = "auto".into();
    tick(&app, &cfg, &mut HashSet::new()).await;
    assert_eq!(app.traffic.stage(), Stage::DownloadOnly);
    assert_eq!(count().fetch_one(&app.db).await?, 7);
    Ok(())
}
