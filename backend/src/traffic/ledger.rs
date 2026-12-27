use super::{
    Config, Period,
    counter::{self, Sample},
};
use anyhow::{Context, Result, ensure};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::{fs, io::ErrorKind, path::Path};

#[derive(Debug, Copy, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Source {
    Panel,
    SinceBoot,
    Partial,
    Rollover,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Ledger {
    pub(super) at: i64,
    pub(super) last: Sample,
    pub(super) observed_from: i64,
    pub(super) source: Source,
    pub(super) opening: u64,
    pub(super) rx: u64,
    pub(super) tx: u64,
}

impl Ledger {
    pub(super) fn observed(&self) -> u64 {
        self.rx.saturating_add(self.tx)
    }

    pub(super) fn used(&self) -> u64 {
        self.opening.saturating_add(self.observed())
    }

    fn update(&mut self, sample: Sample, at: i64, start: i64) -> Result<()> {
        ensure!(
            at >= self.at,
            "clock moved backwards since last traffic sample"
        );
        let (rx, tx) = sample.delta(&self.last);
        if self.at < start {
            // Keep the boundary interval on the new bill. Even when offline
            // during a reset, never charge less than the post-reset delta.
            self.source = Source::Rollover;
            self.opening = 0;
            self.observed_from = start;
            self.rx = 0;
            self.tx = 0;
        }
        self.rx = self.rx.saturating_add(rx);
        self.tx = self.tx.saturating_add(tx);
        self.at = at;
        self.last = sample;
        Ok(())
    }
}

pub(super) fn load(path: &Path) -> Result<Option<Ledger>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    ensure!(file.metadata()?.len() <= 16384, "oversized traffic ledger");
    let state: Ledger = serde_json::from_reader(file).context("invalid traffic ledger")?;
    ensure!(
        state.at >= state.observed_from
            && state.observed_from > 0
            && !state.last.interface.is_empty()
            && !state.last.boot.is_empty(),
        "inconsistent traffic ledger"
    );
    Ok(Some(state))
}

fn uptime() -> Result<u64> {
    fs::read_to_string("/proc/uptime")?
        .split('.')
        .next()
        .context("missing uptime")?
        .parse()
        .context("invalid uptime")
}

pub(super) fn record(cfg: &Config) -> Result<(Ledger, Period)> {
    transact(
        cfg,
        || Ok((counter::read(&cfg.interface)?, Utc::now())),
        uptime,
    )
}

pub(super) fn transact(
    cfg: &Config,
    read: impl FnOnce() -> Result<(Sample, DateTime<Utc>)>,
    uptime: impl FnOnce() -> Result<u64>,
) -> Result<(Ledger, Period)> {
    let path = &cfg.state;
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    // Lock a stable inode, not the JSON file we atomically replace.
    let mut lock_name = path.as_os_str().to_owned();
    lock_name.push(".lock");
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(lock_name)?;
    fs2::FileExt::lock_exclusive(&lock)?;
    let previous = load(path)?;
    let (sample, now) = read()?;
    let period = cfg.period(now);
    let start = period.start.timestamp();
    let at = now.timestamp();
    let state = if let Some(mut state) = previous {
        state.update(sample, at, start)?;
        state
    } else {
        ensure!(
            lock.metadata()?.len() == 0,
            "traffic ledger lost after initialization"
        );
        let (source, opening) = match cfg.opening {
            Some(value) => (Source::Panel, value),
            None if uptime()? <= (at - start) as u64 => (Source::SinceBoot, sample.total()),
            None => (Source::Partial, 0),
        };
        Ledger {
            at,
            last: sample,
            source,
            opening,
            rx: 0,
            tx: 0,
            observed_from: at,
        }
    };
    let file = tempfile::NamedTempFile::new_in(parent)?;
    serde_json::to_writer(file.as_file(), &state)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    if lock.metadata()?.len() == 0 {
        lock.set_len(1)?;
        lock.sync_all()?;
    }
    #[cfg(unix)]
    fs::File::open(parent)?.sync_all()?;
    Ok((state, period))
}
