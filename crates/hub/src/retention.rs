//! Telemetry summaries, bounded retention and the `storage_bytes` sample.
//!
//! One worker, once a minute, in small transactions with pauses between them, so
//! ingestion and the control loop never wait long for the write lock.
//!
//! It never touches `watering_events`, `commands`, `node_events`, annotations
//! or any other record of what happened. A full disk does not change that: only
//! raw telemetry that is already summarized goes early.
use crate::config::RetentionConfig;
use crate::metrics::Metrics;
use rhizo_storage::{HubDb, StorageError, repo::retention, repo::rollup};
use std::time::{Duration, Instant};
use tokio::sync::watch;

const EVERY: Duration = Duration::from_secs(60);
/// Between two transactions, for other writers.
const PAUSE: Duration = Duration::from_millis(20);
/// Transactions per pass and job. The rest waits a minute.
const BATCHES: u32 = 100;
/// Deleting waits until the clock has run evenly for this long. A clock that is
/// wrong at boot and corrected later must not expire a year of samples.
const SETTLED: Duration = Duration::from_secs(600);
const MAX_JUMP_MS: i64 = 120_000;

/// What the disk allows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pressure {
    /// Above the limits.
    None,
    /// Free space is below `low_disk_mb`.
    LowDisk,
    /// The database is larger than `max_database_mb`.
    OverLimit,
}

impl Pressure {
    /// Stable name for the API.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::None => "ok",
            Self::LowDisk => "low_disk",
            Self::OverLimit => "over_limit",
        }
    }
}

/// Bytes in use inside the database file, and bytes free for reuse inside it.
///
/// Deleting makes room inside the file. The file itself does not shrink.
///
/// # Errors
/// If SQLite cannot be read.
pub async fn database_bytes(db: &HubDb) -> Result<(i64, i64), StorageError> {
    let (pages, free, size): (i64, i64, i64) = sqlx::query_as(
        "SELECT p.page_count,f.freelist_count,s.page_size FROM pragma_page_count p,pragma_freelist_count f,pragma_page_size s",
    )
    .fetch_one(db.pool())
    .await
    .map_err(|e| StorageError::Database(e.to_string()))?;
    Ok(((pages - free) * size, free * size))
}

/// Free bytes on the volume that holds `path`. `None` where this is unknown.
#[must_use]
pub fn free_disk_bytes(path: &std::path::Path) -> Option<u64> {
    disk_bytes(path).map(|(free, _)| free)
}

/// Free and total bytes on the volume that holds `path`.
#[must_use]
pub fn disk_bytes(path: &std::path::Path) -> Option<(u64, u64)> {
    #[cfg(unix)]
    {
        let folder = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or(std::path::Path::new("."));
        let stat = rustix::fs::statvfs(folder).ok()?;
        Some((
            stat.f_bavail.saturating_mul(stat.f_frsize),
            stat.f_blocks.saturating_mul(stat.f_frsize),
        ))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        None
    }
}

/// Compares the disk and the database with the configured limits.
#[must_use]
pub fn pressure(config: &RetentionConfig, used: i64, free: Option<u64>) -> Pressure {
    const MB: u64 = 1_000_000;
    if free.is_some_and(|free| free < config.low_disk_mb * MB) {
        Pressure::LowDisk
    } else if config.max_database_mb > 0
        && u64::try_from(used).unwrap_or(0) > config.max_database_mb * MB
    {
        Pressure::OverLimit
    } else {
        Pressure::None
    }
}

/// The retention in force, which is shorter for raw samples under pressure.
#[must_use]
pub fn keep(config: &RetentionConfig, pressure: Pressure) -> rollup::Keep {
    rollup::Keep {
        raw_days: match pressure {
            Pressure::None => config.raw_days,
            Pressure::LowDisk | Pressure::OverLimit => config.low_disk_raw_days,
        },
        minute_days: config.minute_days,
        quarter_hour_days: config.quarter_hour_days,
    }
}

/// Stops the Hub only for a failure that already means it cannot continue.
fn fatal(error: StorageError, doing: &str) -> Result<(), String> {
    if rhizo_telemetry::Classify::classify(&error).is_fatal() {
        return Err(error.to_string());
    }
    tracing::warn!(%error, doing, "storage maintenance failed and will be retried");
    Ok(())
}

async fn summarize(db: &HubDb, stop: &watch::Receiver<bool>) -> Result<bool, StorageError> {
    for _ in 0..BATCHES {
        if *stop.borrow() {
            return Ok(false);
        }
        if rollup::roll_up(db).await? == 0 {
            return Ok(true);
        }
        tokio::time::sleep(PAUSE).await;
    }
    Ok(false)
}

async fn prune(
    db: &HubDb,
    keep: rollup::Keep,
    now: i64,
    metrics: &Metrics,
    stop: &watch::Receiver<bool>,
) -> Result<(), StorageError> {
    let count = |table: &str, n: u64| metrics.rows_pruned.with_label_values(&[table]).inc_by(n);
    for _ in 0..BATCHES {
        // A shutdown waits for one small transaction at most.
        if *stop.borrow() {
            return Ok(());
        }
        let p = retention::run_batch(db, now, 5000).await?;
        let (raw, summaries) = rollup::prune(db, keep, now).await?;
        count("processed_messages", p.processed);
        count("pending_cloud_events", p.outbox);
        count("quarantined_messages", p.quarantine);
        count("measurements", raw);
        count("measurement_rollups", summaries);
        if p.processed + p.outbox + p.quarantine + raw + summaries == 0 {
            break;
        }
        tokio::time::sleep(PAUSE).await;
    }
    Ok(())
}

/// Runs until shutdown.
///
/// # Errors
/// Only for a storage failure that the Hub cannot continue with.
pub async fn run(
    db: HubDb,
    path: std::path::PathBuf,
    config: RetentionConfig,
    time_scale: f64,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut shutdown: watch::Receiver<bool>,
    metrics: Metrics,
) -> Result<(), String> {
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut settled = Instant::now();
    let mut last = (Instant::now(), clock.now().timestamp_millis());
    let mut was = Pressure::None;
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return Ok(());
                }
                continue;
            }
            _ = tick.tick() => {}
        }
        match rhizo_storage::repo::query::storage_bytes(&db).await {
            Ok(bytes) => metrics.storage_bytes.set(bytes),
            Err(error) => fatal(error, "measuring the database")?,
        }
        // Does not depend on the clock, so it runs at once and catches up after
        // an upgrade or an outage.
        let complete = match summarize(&db, &shutdown).await {
            Ok(complete) => complete,
            Err(error) => {
                fatal(error, "summarizing telemetry")?;
                false
            }
        };
        let now = (Instant::now(), clock.now().timestamp_millis());
        let expected = (now.0 - last.0).as_millis() as f64 * time_scale;
        if ((now.1 - last.1) as f64 - expected).abs() > MAX_JUMP_MS as f64 * time_scale.max(1.) {
            tracing::warn!("the clock jumped; telemetry retention pauses until it has settled");
            settled = now.0;
        }
        last = now;
        let used = match database_bytes(&db).await {
            Ok((used, _)) => used,
            Err(error) => {
                fatal(error, "measuring the database")?;
                continue;
            }
        };
        let current = pressure(&config, used, free_disk_bytes(&path));
        if current != was {
            match current {
                Pressure::None => tracing::info!("storage is back within its limits"),
                _ => tracing::warn!(
                    reason = current.name(),
                    raw_days = config.low_disk_raw_days,
                    "storage is short; full resolution telemetry is kept for fewer days, summaries and events stay"
                ),
            }
            was = current;
        }
        if complete
            && settled.elapsed() >= SETTLED
            && let Err(error) = prune(&db, keep(&config, current), now.1, &metrics, &shutdown).await
        {
            fatal(error, "applying retention")?;
        }
    }
}

#[cfg(test)]
#[allow(
    clippy::module_inception,
    reason = "keeps the issue's literal retention:: verification filter"
)]
mod retention_tests {
    use super::*;

    #[test]
    fn ledger_tables_are_not_in_retention_source() {
        let sources = [
            include_str!("../../storage/src/repo/retention.rs"),
            include_str!("../../storage/src/repo/rollup.rs"),
        ];
        for table in [
            "watering_events",
            "commands",
            "node_events",
            "plant_events",
            "plant_lockouts",
            "annotations",
            "annotation_revisions",
            "history_gaps",
        ] {
            for source in sources {
                assert!(!source.contains(&format!("DELETE FROM {table}")), "{table}");
            }
        }
    }

    #[test]
    fn pressure_shortens_raw_retention_and_nothing_else() {
        let config = RetentionConfig {
            raw_days: 30,
            minute_days: 365,
            quarter_hour_days: 0,
            low_disk_mb: 1000,
            low_disk_raw_days: 7,
            max_database_mb: 500,
        };
        let plenty = Some(5_000_000_000);
        assert_eq!(pressure(&config, 1, plenty), Pressure::None);
        assert_eq!(
            pressure(&config, 1, None),
            Pressure::None,
            "unknown is not low"
        );
        assert_eq!(pressure(&config, 1, Some(999_999_999)), Pressure::LowDisk);
        assert_eq!(pressure(&config, 500_000_001, plenty), Pressure::OverLimit);
        let (normal, low) = (
            keep(&config, Pressure::None),
            keep(&config, Pressure::LowDisk),
        );
        assert_eq!((normal.raw_days, low.raw_days), (30, 7));
        assert_eq!(
            (low.minute_days, low.quarter_hour_days),
            (normal.minute_days, normal.quarter_hour_days)
        );
    }

    #[cfg(unix)]
    #[test]
    fn free_space_is_read_from_the_volume() {
        assert!(free_disk_bytes(&std::env::temp_dir().join("hub.sqlite")).is_some());
    }
}
