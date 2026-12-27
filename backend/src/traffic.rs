//! Bidirectional VPS budget. Admission reads a cached decision, never /proc or SQL.
use crate::{App, env, flag};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Datelike, FixedOffset, Months, NaiveDate, TimeZone, Utc};
use serde::Serialize;
use std::{
    collections::HashSet,
    path::PathBuf,
    sync::{Arc, RwLock},
    time::{Duration, Instant},
};
use tokio::task::JoinHandle;

mod counter;
mod ledger;
#[cfg(test)]
mod tests;

const GB: u64 = 1_000_000_000;
const DAY: u64 = 86_400;
const POLL: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Stage {
    Normal,
    Reduced,
    FailureOnly,
    DownloadOnly,
    DirectOnly,
}
impl Stage {
    pub(crate) fn minimum_bps(self) -> u64 {
        match self {
            Self::Normal => 500_000,
            Self::Reduced => 200_000,
            _ => 0,
        }
    }
    pub(crate) fn allows_raw(self) -> bool {
        matches!(self, Self::Normal | Self::Reduced)
    }
    fn label(self) -> &'static str {
        match self {
            Self::Normal => "常规中转",
            Self::Reduced => "慢速接管降至 200 KB/s",
            Self::FailureOnly => "仅大陆直连失败时中转",
            Self::DownloadOnly => "仅大陆主动单文件下载失败时中转",
            Self::DirectOnly => "仅 R2 直连",
        }
    }
}

#[derive(Default)]
pub(crate) struct Guard(RwLock<Option<(Stage, Instant)>>);

impl Guard {
    pub(crate) fn enabled(&self) -> bool {
        self.0.read().unwrap_or_else(|e| e.into_inner()).is_some()
    }
    pub(crate) fn stage(&self) -> Stage {
        match *self.0.read().unwrap_or_else(|e| e.into_inner()) {
            None => Stage::Normal,
            Some((stage, sampled)) if sampled.elapsed() < POLL * 4 => stage,
            Some(_) => Stage::DirectOnly,
        }
    }
    pub(crate) fn set_stage(&self, stage: Stage) {
        *self.0.write().unwrap_or_else(|e| e.into_inner()) = Some((stage, Instant::now()));
    }
    #[cfg(test)]
    pub(crate) fn set_enabled(&self, enabled: bool) {
        *self.0.write().unwrap() = enabled.then(|| (Stage::Normal, Instant::now()));
    }
}

struct Config {
    quota: u64,
    reset: u32,
    offset: FixedOffset,
    thresholds: [u64; 4],
    dynamic: bool,
    interface: String,
    opening: Option<u64>,
    state: PathBuf,
    telegram: bool,
}

fn enabled() -> bool {
    env("FILE_STORAGE_MODE", "local") == "r2"
        && env("R2_ACCOUNT_ID", "") != "local"
        && flag("TRAFFIC_GUARD_ENABLED", true)
}

pub fn validate() -> Result<()> {
    if enabled() {
        Config::load()?;
    }
    Ok(())
}

impl Config {
    fn load() -> Result<Self> {
        let mut config = Self::parse(
            &env("TRAFFIC_MONTHLY_GB", "500"),
            &env("TRAFFIC_RESET_DAY", "1"),
            &env("TRAFFIC_RESET_UTC_OFFSET", "8"),
            &env("TRAFFIC_THRESHOLDS_PERCENT", "60,75,85,90"),
            &env("TRAFFIC_INITIAL_USED_GB", ""),
        )?;
        config.interface = env("TRAFFIC_INTERFACE", "auto");
        config.dynamic = flag("TRAFFIC_DYNAMIC_ENABLED", true);
        config.telegram = flag("TRAFFIC_TELEGRAM_ENABLED", true)
            && !env("TELEGRAM_BOT_API_TOKEN", "").trim().is_empty()
            && !env("TELEGRAM_CHAT_ID", "").trim().is_empty();
        let path = env("TRAFFIC_STATE_FILE", "");
        config.state = if path.trim().is_empty() {
            crate::files::guest_root().join(".nwu-traffic.json")
        } else {
            path.into()
        };
        Ok(config)
    }

    fn parse(quota: &str, day: &str, zone: &str, levels: &str, seed: &str) -> Result<Self> {
        let quota = quota
            .trim()
            .parse::<u64>()
            .ok()
            .and_then(|q| q.checked_mul(GB))
            .filter(|&q| q > 0)
            .context("invalid TRAFFIC_MONTHLY_GB")?;
        let reset = day
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|d| (1..=31).contains(d))
            .context("invalid TRAFFIC_RESET_DAY")?;
        let offset = zone
            .trim()
            .parse::<i32>()
            .ok()
            .filter(|z| (-12..=14).contains(z))
            .and_then(|z| FixedOffset::east_opt(z * 3600))
            .context("invalid TRAFFIC_RESET_UTC_OFFSET")?;
        let thresholds: [u64; 4] = levels
            .split(',')
            .map(|s| s.trim().parse())
            .collect::<Result<Vec<_>, _>>()
            .context("invalid TRAFFIC_THRESHOLDS_PERCENT")?
            .try_into()
            .ok()
            .context("TRAFFIC_THRESHOLDS_PERCENT needs four percentages")?;
        ensure!(
            thresholds[0] > 0 && thresholds[3] <= 100 && thresholds.windows(2).all(|w| w[0] < w[1]),
            "TRAFFIC_THRESHOLDS_PERCENT must increase in 1..=100"
        );
        let opening = if seed.trim().is_empty() {
            None
        } else {
            let gb = seed
                .trim()
                .parse::<f64>()
                .context("invalid TRAFFIC_INITIAL_USED_GB")?;
            ensure!(
                (0.0..u64::MAX as f64 / GB as f64).contains(&gb),
                "invalid TRAFFIC_INITIAL_USED_GB"
            );
            Some((gb * GB as f64).round() as u64)
        };
        Ok(Self {
            quota,
            reset,
            offset,
            thresholds,
            opening,
            dynamic: true,
            telegram: false,
            interface: String::new(),
            state: PathBuf::new(),
        })
    }

    fn period(&self, now: DateTime<Utc>) -> Period {
        let today = now.with_timezone(&self.offset).date_naive();
        let boundary = |first: NaiveDate| {
            let last = (first + Months::new(1)).pred_opt().unwrap();
            let date = first.with_day(self.reset.min(last.day())).unwrap();
            self.offset
                .from_local_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
                .unwrap()
        };
        let first = today.with_day(1).unwrap();
        let this_month = boundary(first);
        if today < this_month.date_naive() {
            Period {
                start: boundary(first - Months::new(1)),
                end: this_month,
            }
        } else {
            Period {
                start: this_month,
                end: boundary(first + Months::new(1)),
            }
        }
    }

    fn evaluate(&self, ledger: &ledger::Ledger, period: &Period) -> Decision {
        let used = ledger.used();
        let limits = self.thresholds.map(|pct| self.quota / 100 * pct);
        let crossed = limits.iter().take_while(|&&limit| used >= limit).count();
        let floor = [
            Stage::Normal,
            Stage::Reduced,
            Stage::FailureOnly,
            Stage::DownloadOnly,
            Stage::DirectOnly,
        ][crossed];
        let remaining = limits[3].saturating_sub(used);
        let seconds = (period.end.timestamp() - ledger.at).max(1) as u64;
        let elapsed = ledger.at.saturating_sub(ledger.observed_from).max(0) as u64;
        let mut stage = floor;
        // Compare rates without rounding near a boundary. A manual opening
        // balance consumes headroom but isn't a burst of observed traffic.
        if self.dynamic && elapsed >= DAY {
            let demand = u128::from(ledger.observed()) * u128::from(seconds);
            let available = u128::from(remaining) * u128::from(elapsed);
            if demand > 2 * available {
                stage = stage.max(Stage::FailureOnly);
            } else if demand > available {
                stage = stage.max(Stage::Reduced);
            }
        }
        Decision {
            used,
            crossed,
            stage,
            early: stage > floor,
            daily_gb: remaining as f64 * DAY as f64 / seconds as f64 / GB as f64,
        }
    }
}

struct Period {
    start: DateTime<FixedOffset>,
    end: DateTime<FixedOffset>,
}

#[derive(Debug, Serialize)]
struct Decision {
    used: u64,
    crossed: usize,
    stage: Stage,
    early: bool,
    daily_gb: f64,
}

pub fn status() -> Result<()> {
    if !enabled() {
        println!(r#"{{"enabled":false}}"#);
        return Ok(());
    }
    let cfg = Config::load()?;
    let state = ledger::load(&cfg.state)?.context("no traffic samples yet")?;
    let now = Utc::now();
    let period = cfg.period(now);
    let stale =
        !(0..60).contains(&(now.timestamp() - state.at)) || state.at < period.start.timestamp();
    let decision = cfg.evaluate(&state, &period);
    println!(
        "{}",
        serde_json::to_string_pretty(&serde_json::json!({
            "enabled":true, "interface":state.last.interface, "telegram_configured":cfg.telegram,
            "sample_time":DateTime::from_timestamp(state.at, 0), "stale":stale,
            "period_start":period.start, "next_reset":period.end, "quota_bytes":cfg.quota,
            "thresholds_percent":cfg.thresholds, "opening_source":state.source,
            "opening_bytes":state.opening, "rx_bytes":state.rx, "tx_bytes":state.tx,
            "decision_at_sample":decision
        }))?
    );
    Ok(())
}

pub fn start(app: &App) -> Result<Option<JoinHandle<()>>> {
    if !enabled() {
        return Ok(None);
    }
    let cfg = Arc::new(Config::load()?);
    if !cfg.telegram {
        tracing::info!("traffic guard active without Telegram notifications");
    }
    let app = app.clone();
    app.traffic.set_stage(Stage::DirectOnly);
    Ok(Some(tokio::spawn(async move {
        let mut sent = HashSet::new();
        let mut timer = tokio::time::interval(POLL);
        timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        loop {
            timer.tick().await;
            tick(&app, &cfg, &mut sent).await;
        }
    })))
}

async fn tick(app: &App, cfg: &Arc<Config>, sent: &mut HashSet<String>) {
    let config = cfg.clone();
    let sample = tokio::task::spawn_blocking(move || ledger::record(&config)).await;
    let (period, notices) = match sample.map_err(anyhow::Error::from).and_then(|s| s) {
        Ok((state, period)) => {
            let d = cfg.evaluate(&state, &period);
            if d.stage != app.traffic.stage() {
                tracing::info!(stage=?d.stage, used=d.used, source=?state.source, interface=%state.last.interface, "traffic budget");
            }
            app.traffic.set_stage(d.stage);
            if !cfg.telegram {
                return;
            }
            let mut notices = alerts(cfg, &period, &d);
            if matches!(
                state.source,
                ledger::Source::Partial | ledger::Source::SinceBoot
            ) {
                notices.push(("opening".into(), "VPS 流量保护未填写面板初始用量，本账期可能少计。请用 traffic-status 核对网卡及已用量。".into()));
            }
            (period, notices)
        }
        Err(err) => {
            app.traffic.set_stage(Stage::DirectOnly);
            tracing::error!(error=%err, "traffic accounting unavailable, blocking relays");
            (
                cfg.period(Utc::now()),
                vec![(
                    "fault".into(),
                    "VPS 流量计量异常，已停用文件中转。请检查网卡和流量状态文件。".into(),
                )],
            )
        }
    };
    // Outbox delays must not stall the next measurement. A retry after a
    // timeout uses the same unique event key even if the insert succeeded.
    if cfg.telegram
        && tokio::time::timeout(Duration::from_secs(4), queue(app, &period, notices, sent))
            .await
            .is_err()
    {
        tracing::warn!("traffic notification queue timed out, retrying");
    }
}

async fn queue(
    app: &App,
    period: &Period,
    notices: Vec<(String, String)>,
    sent: &mut HashSet<String>,
) {
    for (event, message) in notices {
        let key = format!("operator:traffic:{}:{event}", period.start.timestamp());
        if sent.contains(&key) {
            continue;
        }
        match crate::admin::enqueue_operator(app, &key, "traffic_budget", &message).await {
            Ok(()) => {
                sent.insert(key);
            }
            Err(err) => tracing::warn!(error=%err, "could not queue traffic warning, retrying"),
        }
    }
}

fn alerts(cfg: &Config, period: &Period, d: &Decision) -> Vec<(String, String)> {
    let mut events = vec![];
    for pct in &cfg.thresholds[..d.crossed] {
        events.push((pct.to_string(), format!("用量达到 {pct}%")));
    }
    if d.early {
        events.push((
            "pace".into(),
            "按当前日均用量预计将提前耗尽中转预算，已收紧中转".into(),
        ));
    }
    for (_, text) in &mut events {
        *text = format!(
            "VPS 双向流量提醒 · {text}\n已用 {:.2} / {} GB（{:.1}%），剩余 {:.2} GB\n当前策略为{}，至停转阈值日均可用 {:.2} GB\n下次重置 {}",
            d.used as f64 / GB as f64,
            cfg.quota / GB,
            d.used as f64 * 100.0 / cfg.quota as f64,
            cfg.quota.saturating_sub(d.used) as f64 / GB as f64,
            d.stage.label(),
            d.daily_gb,
            period.end.format("%Y-%m-%d %H:%M %:z")
        );
    }
    events
}
