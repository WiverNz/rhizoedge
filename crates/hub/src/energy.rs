//! Power profiles, power sources, maintenance and the adaptive energy state of
//! Nodes (PRD 210, [ADR-035](../../../docs/adr/035-power-profiles-and-autonomy.md)).
//!
//! Everything here ends in the one existing path: a retained `node.config`
//! published by [`crate::control::config::set_profile`]. There is no second
//! sleep mechanism, no new MQTT topic and no command that wakes a Node. A
//! Node without a `node_power` row keeps exactly the configuration it has.
//!
//! The worker never touches a pump or a light. A profile change leaves the
//! pump disabled like every partial configuration, and sleeping profiles are
//! refused for a Node that declares a pump or lights.
use rhizo_domain::energy::{
    self as e, EnergyState, NodeFacts, Profile, Quality, Settings, SleepKind, Source,
};
use rhizo_mqtt_contract::payload::{ActuatorKind, NodeStatus, PowerMode};
use serde_json::json;
use sqlx::Row as _;

use crate::control::command::Commander;
use crate::node::connectivity::{self, State};

pub mod gauge;

type Result<T> = std::result::Result<T, sqlx::Error>;

/// Longest a maintenance request waits for its Node, beyond two wake intervals.
pub const MAINTENANCE_WAIT_MS: i64 = 30 * 60_000;
/// Shortest time between two adaptive interval changes of one Node.
pub const ADAPTIVE_HOLD_MS: i64 = 60 * 60_000;

/// What the Hub keeps for one Node.
#[derive(Clone, Debug, PartialEq)]
pub struct Stored {
    /// The chosen profile.
    pub profile: Profile,
    /// Its settings (the preset's, or the owner's for a custom profile).
    pub settings: Settings,
    /// The power source, if described.
    pub source: Option<Source>,
    /// The last energy state.
    pub energy_state: EnergyState,
    /// The interval last published, adaptive or not.
    pub applied_interval_seconds: Option<u32>,
    /// When the adaptive interval last changed.
    pub adaptive_changed_at: Option<i64>,
    /// Maintenance requested at, minutes, started at, request expires at.
    pub maintenance: Option<Maintenance>,
}

/// A maintenance request or session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Maintenance {
    /// When it was asked for.
    pub requested_at: i64,
    /// How long it lasts once the Node is there.
    pub minutes: u32,
    /// When the Node was first seen connected after the request.
    pub started_at: Option<i64>,
    /// When an unanswered request lapses.
    pub expires_at: i64,
}

impl Maintenance {
    /// When it ends, once started.
    #[must_use]
    pub fn ends_at(&self) -> Option<i64> {
        self.started_at
            .map(|s| s + i64::from(self.minutes) * 60_000)
    }
}

/// Loads the stored power settings of a Node.
///
/// # Errors
/// Storage only.
pub async fn stored(pool: &sqlx::SqlitePool, node: &str) -> Result<Option<Stored>> {
    let Some(r) = sqlx::query("SELECT * FROM node_power WHERE node_id=?")
        .bind(node)
        .fetch_optional(pool)
        .await?
    else {
        return Ok(None);
    };
    let profile = Profile::parse(r.get("profile")).unwrap_or(Profile::Custom);
    let settings: Settings =
        serde_json::from_str(r.get("settings")).map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let source = r
        .get::<Option<&str>, _>("source")
        .map(serde_json::from_str::<Source>)
        .transpose()
        .map_err(|e| sqlx::Error::Decode(Box::new(e)))?;
    let maintenance = match (
        r.get::<Option<i64>, _>("maintenance_requested_at"),
        r.get::<Option<i64>, _>("maintenance_minutes"),
        r.get::<Option<i64>, _>("maintenance_expires_at"),
    ) {
        (Some(requested_at), Some(minutes), Some(expires_at)) => Some(Maintenance {
            requested_at,
            minutes: u32::try_from(minutes).unwrap_or(5),
            started_at: r.get("maintenance_started_at"),
            expires_at,
        }),
        _ => None,
    };
    Ok(Some(Stored {
        profile,
        settings,
        source,
        energy_state: EnergyState::parse(r.get("energy_state")),
        applied_interval_seconds: r
            .get::<Option<i64>, _>("applied_interval_seconds")
            .and_then(|v| u32::try_from(v).ok()),
        adaptive_changed_at: r.get("adaptive_changed_at"),
        maintenance,
    }))
}

/// One Node as the energy pages need it.
#[derive(Clone, Debug)]
pub struct NodeView {
    /// Node id.
    pub node_id: String,
    /// Its name, if given.
    pub name: Option<String>,
    /// The last accepted status.
    pub status: Option<NodeStatus>,
    /// Hub-derived connectivity.
    pub connectivity: State,
    /// Last time the Hub heard from it.
    pub last_seen_at: Option<i64>,
    /// When a sleeping Node becomes overdue.
    pub overdue_at: Option<i64>,
    /// Desired and applied configuration versions.
    pub desired_config_version: i64,
    /// Applied version, if any.
    pub applied_config_version: Option<i64>,
    /// The declared mode, `always_on` or `battery`.
    pub power_mode: String,
    /// The declared wake interval.
    pub wake_interval_seconds: Option<u32>,
    /// The configured telemetry interval.
    pub telemetry_interval_seconds: u32,
    /// What the Node allows.
    pub facts: NodeFacts,
    /// Chip family, for the board model.
    pub chip: String,
    /// Board id from the manifest.
    pub board: String,
    /// Whether the Node is simulated.
    pub simulated: bool,
}

impl NodeView {
    /// What the Node runs now, whether or not a profile was chosen.
    #[must_use]
    pub fn current_settings(&self) -> Settings {
        let battery = self.power_mode == "battery";
        let interval = if battery {
            self.wake_interval_seconds
                .unwrap_or(self.telemetry_interval_seconds)
        } else {
            self.telemetry_interval_seconds
        };
        Settings {
            measure_interval_seconds: interval,
            transmit_interval_seconds: interval,
            sleep: if battery {
                SleepKind::Deep
            } else {
                SleepKind::None
            },
            awake_budget_seconds: 30,
            sensor_warmup_ms: 0,
            actuators_allowed: !battery,
            adaptive: None,
        }
    }

    /// Whether a desired configuration still waits for the Node.
    #[must_use]
    pub fn pending(&self) -> bool {
        self.desired_config_version > 0
            && self.applied_config_version != Some(self.desired_config_version)
    }

    /// Online, sleeping, wake late, wake overdue, offline or unknown.
    ///
    /// "Wake late" is inside the Hub's tolerance after the expected wake;
    /// "wake overdue" is a battery Node past it. Neither says why: a flat
    /// power bank is one possible cause among several (PRD 210 F-210-09).
    #[must_use]
    pub fn availability(&self, now_ms: i64) -> &'static str {
        if self.last_seen_at.is_none() {
            return "unknown";
        }
        match self.connectivity {
            State::Online | State::Reconciling => "online",
            State::SleepingExpected { expected_until } if now_ms < expected_until => "sleeping",
            State::SleepingExpected { .. } => "wake_late",
            State::OfflineUnexpectedly if self.power_mode == "battery" => "wake_overdue",
            State::OfflineUnexpectedly => "offline",
        }
    }
}

/// Every Node, or one, with what its energy view needs.
///
/// # Errors
/// Storage only.
pub async fn nodes(
    pool: &sqlx::SqlitePool,
    node: Option<&str>,
    now_ms: i64,
) -> Result<Vec<NodeView>> {
    let rows = sqlx::query(
        "SELECT n.node_id,coalesce(s.name,n.name) AS name,n.status_json,n.connectivity_mode,n.expected_wake_at,
                n.overdue_at,n.last_seen_at,n.desired_config_version,n.applied_config_version,n.power_mode,
                n.wake_interval_seconds,n.telemetry_interval_seconds,coalesce(o.simulated,0) AS simulated
         FROM nodes n LEFT JOIN node_setup s USING(node_id) LEFT JOIN observer_nodes o USING(node_id)
         WHERE ?1 IS NULL OR n.node_id=?1 ORDER BY n.node_id",
    )
    .bind(node)
    .fetch_all(pool)
    .await?;
    let actuators: Vec<(String, String)> = sqlx::query_as(
        "SELECT node_id,kinds_json FROM node_capabilities WHERE class='actuator' AND (?1 IS NULL OR node_id=?1)",
    )
    .bind(node)
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| {
            let node_id: String = r.get("node_id");
            let status: Option<NodeStatus> = r
                .get::<Option<&str>, _>("status_json")
                .and_then(|t| serde_json::from_str(t).ok());
            let hardware = status.as_ref().and_then(|s| s.hardware.as_deref());
            let mine = |kind: ActuatorKind| {
                let name = serde_json::to_value(kind).ok();
                actuators.iter().any(|(n, kinds)| {
                    *n == node_id
                        && name
                            .as_ref()
                            .and_then(|v| v.as_str())
                            .is_some_and(|k| kinds.contains(&format!("\"{k}\"")))
                })
            };
            let facts = NodeFacts {
                battery_mode: hardware
                    .and_then(|h| h.power_modes.as_ref())
                    .is_some_and(|m| m.contains(&PowerMode::Battery)),
                max_sleep_seconds: hardware
                    .and_then(|h| h.sleep_limits)
                    .map(|l| l.max_sleep_seconds),
                min_awake_seconds_per_day: hardware
                    .and_then(|h| h.sleep_limits)
                    .map_or(0, |l| l.min_awake_seconds_per_day),
                pump: mine(ActuatorKind::IrrigationPump),
                lights: mine(ActuatorKind::GrowLight),
                batched_telemetry: false,
                light_sleep: false,
            };
            let chip = hardware.map(|h| h.chip.clone()).unwrap_or_default();
            let board = hardware.map(|h| h.board.clone()).unwrap_or_default();
            NodeView {
                connectivity: connectivity::from_projection(
                    r.get("connectivity_mode"),
                    r.get("expected_wake_at"),
                    r.get("overdue_at"),
                    now_ms,
                ),
                name: r.get("name"),
                last_seen_at: r.get("last_seen_at"),
                overdue_at: r.get("overdue_at"),
                desired_config_version: r.get("desired_config_version"),
                applied_config_version: r.get("applied_config_version"),
                power_mode: r.get("power_mode"),
                wake_interval_seconds: r
                    .get::<Option<i64>, _>("wake_interval_seconds")
                    .and_then(|v| u32::try_from(v).ok()),
                telemetry_interval_seconds: u32::try_from(
                    r.get::<i64, _>("telemetry_interval_seconds"),
                )
                .unwrap_or(300),
                simulated: r.get("simulated"),
                facts,
                chip,
                board,
                status,
                node_id,
            }
        })
        .collect())
}

/// The load model of a Node under some settings, with its peripherals.
#[must_use]
pub fn model(view: &NodeView, settings: &Settings) -> e::LoadModel {
    let key = if view.chip.is_empty() {
        view.board.as_str()
    } else {
        view.chip.as_str()
    };
    e::board_model(
        key,
        settings,
        view.facts
            .max_sleep_seconds
            .map(|_| view.facts.min_awake_seconds_per_day),
    )
}

/// `(time_ms, watts)` of a power monitor in a window.
///
/// # Errors
/// Storage only.
pub async fn power_samples(
    pool: &sqlx::SqlitePool,
    node: &str,
    monitor: &str,
    from_ms: i64,
    to_ms: i64,
) -> Result<Vec<(i64, f64)>> {
    sqlx::query_as(
        "SELECT received_at,value_num FROM measurements WHERE node_id=? AND sensor_id=? AND kind='load_power'
         AND quality='ok' AND value_num IS NOT NULL AND received_at>=? AND received_at<? ORDER BY received_at",
    )
    .bind(node)
    .bind(monitor)
    .bind(from_ms)
    .bind(to_ms)
    .fetch_all(pool)
    .await
}

/// Power drawn from the source over a window: the INA260 monitor's load
/// power where there is one, else the fuel gauge's battery power (discharge
/// only), with the quality word the pages show. `None` without either.
///
/// # Errors
/// Storage only.
pub async fn energy_samples(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    from_ms: i64,
    to_ms: i64,
) -> Result<Option<(Vec<(i64, f64)>, &'static str)>> {
    if let Some(monitor) = source.and_then(|s| s.monitor.as_deref()) {
        return Ok(Some((
            power_samples(pool, &view.node_id, monitor, from_ms, to_ms).await?,
            "measured",
        )));
    }
    match gauge::component(view, source) {
        Some((sensor, model, _))
            if rhizo_board_resources::gauges::gauge(&model).is_some_and(|g| {
                g.measures
                    .has(rhizo_board_resources::gauges::Measures::POWER)
            }) =>
        {
            Ok(Some((
                gauge::drawn_samples(pool, &view.node_id, &sensor, from_ms, to_ms).await?,
                "gauge",
            )))
        }
        _ => Ok(None),
    }
}

/// The longest pair of power samples still integrated: three readings.
#[must_use]
pub fn max_gap_ms(view: &NodeView) -> i64 {
    i64::from(view.telemetry_interval_seconds.max(10)) * 3_000
}

/// Energy used since the source was last full: measured where a monitor
/// covers the time, estimated (typical daily energy) for the rest.
///
/// # Errors
/// Storage only.
pub async fn used_since_full(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: &Source,
    typical_daily_wh: f64,
    now_ms: i64,
) -> Result<Option<(f64, Quality)>> {
    let Some(full) = source.full_at_ms.filter(|t| *t <= now_ms) else {
        return Ok(None);
    };
    let span = (now_ms - full) as f64;
    let estimated = |ms: f64| typical_daily_wh * ms / 86_400_000.0;
    let Some((samples, _)) = energy_samples(pool, view, Some(source), full, now_ms).await? else {
        return Ok(Some((estimated(span), Quality::Estimated)));
    };
    let sum = e::integrate(&samples, max_gap_ms(view));
    let missing = (span - sum.covered_ms as f64).max(0.0);
    let quality = if missing <= span * 0.05 {
        Quality::Measured
    } else {
        Quality::Estimated
    };
    Ok(Some((sum.wh + estimated(missing), quality)))
}

/// The Node's estimate: its current settings, its source, its use so far.
///
/// # Errors
/// Storage only.
pub async fn node_estimate(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    settings: &Settings,
    source: Option<&Source>,
    now_ms: i64,
) -> Result<(e::Estimate, Option<f64>)> {
    let model = model(view, settings);
    let first = e::estimate(&model, source, None);
    let Some(src) = source else {
        return Ok((first, None));
    };
    let used = used_since_full(pool, view, src, first.daily_wh.typical, now_ms).await?;
    let mut est = e::estimate(&model, Some(src), used.map(|u| u.0));
    if let Some((_, q)) = used {
        est.confidence = est.confidence.max(q);
    }
    let mut percent = match (est.remaining_wh, est.usable_wh) {
        (Some(left), Some(all)) if all.typical > 0.0 => Some(left.typical / all.typical * 100.0),
        _ => None,
    };
    // A fuel gauge's own state of charge wins over accounting since "full":
    // it follows the battery itself. Still an estimate, labelled `gauge`.
    if let Some(p) = gauge::charge_percent(pool, view, Some(src), now_ms).await? {
        percent = Some(p);
        est.assumptions.push(GAUGE_SHARE);
    }
    Ok((est, percent))
}

/// The assumption code of a remaining share taken from a fuel gauge.
pub const GAUGE_SHARE: &str = "remaining_share_from_gauge";

/// Publishes settings to a Node and records the interval.
///
/// # Errors
/// As [`crate::control::config::set_profile`].
pub async fn publish(
    commander: &Commander,
    node: &str,
    settings: &Settings,
    now: chrono::DateTime<chrono::Utc>,
) -> std::result::Result<
    std::result::Result<u32, crate::control::config::ConfigRejection>,
    crate::error::HubError,
> {
    let (interval, power) = e::wire(settings);
    let out = crate::control::config::set_profile(commander, node, interval, power, now).await?;
    if out.is_ok() {
        let _ = sqlx::query("UPDATE node_power SET applied_interval_seconds=? WHERE node_id=?")
            .bind(i64::from(interval))
            .bind(node)
            .execute(commander.db().pool())
            .await;
    }
    Ok(out)
}

/// The settings maintenance publishes: the profile's interval, always on.
#[must_use]
pub fn maintenance_settings(settings: &Settings) -> Settings {
    Settings {
        sleep: SleepKind::None,
        measure_interval_seconds: settings.measure_interval_seconds.min(300),
        transmit_interval_seconds: settings.measure_interval_seconds.min(300),
        ..*settings
    }
}

/// The settings in force for a stored profile, with the adaptive interval.
#[must_use]
pub fn in_force(stored: &Stored) -> Settings {
    let mut s = stored.settings;
    if let Some(bounds) = s.adaptive {
        let i = e::adaptive_interval(s.measure_interval_seconds, bounds, stored.energy_state);
        s.measure_interval_seconds = i;
        s.transmit_interval_seconds = i;
    }
    s
}

async fn event(
    pool: &sqlx::SqlitePool,
    kind: &str,
    node: &str,
    severity: &str,
    data: serde_json::Value,
    now: i64,
) {
    let key = format!("{kind}:{node}:{now}");
    let fact = crate::notify::Fact::Power {
        kind,
        node,
        severity,
        data,
        key,
    };
    if let Err(error) = crate::notify::record(pool, fact, now).await {
        tracing::warn!(%error, node, kind, "power event not recorded");
    }
}

/// Records a profile change in the journal.
pub async fn record_profile(pool: &sqlx::SqlitePool, node: &str, profile: Profile, now: i64) {
    event(
        pool,
        "power.profile_changed",
        node,
        "info",
        json!({"profile": profile}),
        now,
    )
    .await;
}

/// Journal entries for what a fuel gauge did once (ADR-036): configured,
/// configuration restored after it lost it, low-charge alert. Keyed by the
/// reading's own time, so a reading is recorded once however often this runs.
async fn gauge_journal(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    now_ms: i64,
) -> Result<()> {
    let Some((sensor, model, firmware)) = gauge::component(view, source) else {
        return Ok(());
    };
    let rows: Vec<(f64, i64)> = sqlx::query_as(
        "SELECT value_num,received_at FROM measurements WHERE node_id=? AND sensor_id=? AND kind='battery_gauge_event'
         AND value_num IN (1,2,6) AND received_at>=? ORDER BY received_at",
    )
    .bind(&view.node_id)
    .bind(&sensor)
    .bind(now_ms - 2 * 3_600_000)
    .fetch_all(pool)
    .await?;
    for (code, at) in rows {
        let (kind, severity) = match code as i64 {
            1 => ("power.gauge_restored", "warning"),
            2 => ("power.gauge_configured", "info"),
            _ => ("power.gauge_low_alert", "warning"),
        };
        let fact = crate::notify::Fact::Power {
            kind,
            node: &view.node_id,
            severity,
            data: json!({"component_id": sensor, "model": model, "firmware": firmware}),
            key: format!("{kind}:{}:{at}", view.node_id),
        };
        if let Err(error) = crate::notify::record(pool, fact, at).await {
            tracing::warn!(%error, kind, "gauge event not recorded");
        }
    }
    Ok(())
}

/// Records a maintenance transition in the journal.
pub async fn record_maintenance(
    pool: &sqlx::SqlitePool,
    node: &str,
    stage: &str,
    data: serde_json::Value,
    now: i64,
) {
    event(
        pool,
        &format!("power.maintenance_{stage}"),
        node,
        "info",
        data,
        now,
    )
    .await;
}

async fn ota_active(pool: &sqlx::SqlitePool, node: &str) -> Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM firmware_updates WHERE node_id=? AND finished_at IS NULL
         AND state IN ('accepted','downloading','verified','restarting','trial'))",
    )
    .bind(node)
    .fetch_one(pool)
    .await
}

/// One pass: start and end maintenance, follow the energy state, and move an
/// adaptive interval.
///
/// # Errors
/// Storage only; a publish that fails is retried at the next pass.
pub async fn pass(commander: &Commander, now: chrono::DateTime<chrono::Utc>) -> Result<()> {
    let pool = commander.db().pool();
    let now_ms = now.timestamp_millis();
    let ids: Vec<String> = sqlx::query_scalar("SELECT node_id FROM node_power")
        .fetch_all(pool)
        .await?;
    for id in ids {
        let Some(stored) = stored(pool, &id).await? else {
            continue;
        };
        let Some(view) = nodes(pool, Some(&id), now_ms).await?.pop() else {
            continue;
        };
        if let Some(m) = stored.maintenance {
            maintenance_step(commander, &view, &stored, m, now).await?;
            continue;
        }
        let settings = in_force(&stored);
        let (est, percent) =
            node_estimate(pool, &view, &settings, stored.source.as_ref(), now_ms).await?;
        let src = stored.source.as_ref();
        let stores = src.is_some_and(|s| s.kind.stores_energy());
        let from_gauge = est.assumptions.contains(&GAUGE_SHARE);
        // A UPS HAT cuts its output at a low charge: critical comes 5 points
        // before that, whatever the owner set lower.
        let cut = gauge::component(&view, src)
            .and_then(|(_, model, fw)| rhizo_domain::battery::ups_cutoff(&model, fw.as_deref()));
        let critical = src
            .and_then(|s| s.critical_percent)
            .unwrap_or(10.0)
            .max(cut.as_ref().map_or(0.0, |c| c.critical_at_least));
        let warn = src
            .and_then(|s| s.warn_percent)
            .unwrap_or(25.0)
            .max(critical + 5.0);
        let next = if stores {
            e::next_state(
                stored.energy_state,
                percent,
                if from_gauge {
                    Quality::Gauge
                } else {
                    est.confidence
                },
                warn,
                critical,
            )
        } else {
            EnergyState::Unknown
        };
        if next != stored.energy_state {
            sqlx::query("UPDATE node_power SET energy_state=? WHERE node_id=?")
                .bind(next.id())
                .bind(&id)
                .execute(pool)
                .await?;
            let severity = if matches!(next, EnergyState::Low | EnergyState::Critical) {
                "warning"
            } else {
                "info"
            };
            event(
                pool,
                "power.energy_state",
                &id,
                severity,
                json!({"from": stored.energy_state, "to": next, "remaining_percent": percent, "confidence": est.confidence}),
                now_ms,
            )
            .await;
        }
        gauge_journal(pool, &view, src, now_ms).await?;
        if let Some(bounds) = stored.settings.adaptive {
            let interval =
                e::adaptive_interval(stored.settings.measure_interval_seconds, bounds, next);
            let held = stored
                .adaptive_changed_at
                .is_some_and(|t| now_ms - t < ADAPTIVE_HOLD_MS);
            if stored.applied_interval_seconds != Some(interval) && !held {
                let mut s = stored.settings;
                s.measure_interval_seconds = interval;
                s.transmit_interval_seconds = interval;
                if let Ok(Ok(_)) = publish(commander, &id, &s, now).await {
                    sqlx::query("UPDATE node_power SET adaptive_changed_at=? WHERE node_id=?")
                        .bind(now_ms)
                        .bind(&id)
                        .execute(pool)
                        .await?;
                    event(
                        pool,
                        "power.adaptive_interval",
                        &id,
                        "info",
                        json!({"interval_seconds": interval, "energy_state": next}),
                        now_ms,
                    )
                    .await;
                }
            }
        }
    }
    Ok(())
}

async fn maintenance_step(
    commander: &Commander,
    view: &NodeView,
    stored: &Stored,
    m: Maintenance,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    let pool = commander.db().pool();
    let now_ms = now.timestamp_millis();
    let here = matches!(view.connectivity, State::Online | State::Reconciling) && !view.pending();
    if m.started_at.is_none() {
        if here && view.last_seen_at.is_some_and(|t| t >= m.requested_at) {
            sqlx::query("UPDATE node_power SET maintenance_started_at=? WHERE node_id=?")
                .bind(now_ms)
                .bind(&view.node_id)
                .execute(pool)
                .await?;
            record_maintenance(
                pool,
                &view.node_id,
                "started",
                json!({"minutes": m.minutes}),
                now_ms,
            )
            .await;
        } else if now_ms >= m.expires_at {
            end_maintenance(commander, &view.node_id, stored, "expired", now).await?;
        }
        return Ok(());
    }
    if m.ends_at().is_some_and(|end| now_ms >= end) {
        // An update in progress keeps the Node awake past the end: a sleep
        // mid-download would only waste the download (ADR-035 §5).
        if ota_active(pool, &view.node_id).await? {
            return Ok(());
        }
        end_maintenance(commander, &view.node_id, stored, "ended", now).await?;
    }
    Ok(())
}

/// Ends maintenance and publishes the profile again.
///
/// # Errors
/// Storage only. A failed publish leaves the session open for the next pass.
pub async fn end_maintenance(
    commander: &Commander,
    node: &str,
    stored: &Stored,
    stage: &str,
    now: chrono::DateTime<chrono::Utc>,
) -> Result<()> {
    let pool = commander.db().pool();
    let now_ms = now.timestamp_millis();
    match publish(commander, node, &in_force(stored), now).await {
        Ok(Ok(_)) => {
            sqlx::query("UPDATE node_power SET maintenance_requested_at=NULL,maintenance_minutes=NULL,maintenance_started_at=NULL,maintenance_expires_at=NULL,updated_at=? WHERE node_id=?")
                .bind(now_ms)
                .bind(node)
                .execute(pool)
                .await?;
            record_maintenance(
                pool,
                node,
                stage,
                json!({"profile": stored.profile}),
                now_ms,
            )
            .await;
        }
        Ok(Err(rejection)) => tracing::warn!(
            node,
            code = rejection.code(),
            "profile after maintenance refused"
        ),
        Err(error) => tracing::warn!(node, %error, "profile after maintenance not published"),
    }
    Ok(())
}

/// The worker: one pass a minute (scaled by the simulator's time scale).
///
/// # Errors
/// Never; a failed pass is logged and the next one runs.
pub async fn run(
    commander: Commander,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    interval: std::time::Duration,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> std::result::Result<(), String> {
    let mut ticker = tokio::time::interval(interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { return Ok(()); },
            _ = ticker.tick() => {
                if let Err(error) = pass(&commander, clock.now()).await {
                    tracing::warn!(%error, "energy pass failed");
                }
            }
        }
    }
}

/// Energy over the last 24 hours from the source's monitor: measured Wh and
/// the share of the time the readings cover. `null` without a monitor, never
/// zero: no measurement is not no consumption.
///
/// # Errors
/// Storage only.
pub async fn day_energy(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    now_ms: i64,
) -> Result<serde_json::Value> {
    let from = now_ms - 86_400_000;
    let Some((samples, quality)) = energy_samples(pool, view, source, from, now_ms).await? else {
        return Ok(serde_json::Value::Null);
    };
    let sum = e::integrate(&samples, max_gap_ms(view));
    let (min, max) = samples
        .iter()
        .fold((None::<f64>, None::<f64>), |(lo, hi), &(_, w)| {
            (
                Some(lo.map_or(w, |l| l.min(w))),
                Some(hi.map_or(w, |h| h.max(w))),
            )
        });
    Ok(json!({
        "measured_wh": (sum.samples > 1).then_some(sum.wh),
        "coverage": sum.covered_ms as f64 / 86_400_000.0,
        "samples": sum.samples, "gaps": sum.gaps,
        "min_w": min, "max_w": max,
        "average_w": (sum.covered_ms > 0).then_some(sum.wh * 3_600_000.0 / sum.covered_ms.max(1) as f64),
        "quality": quality,
    }))
}

/// Measured energy per UTC day for the last `days` days, with coverage.
///
/// # Errors
/// Storage only.
pub async fn daily_energy(
    pool: &sqlx::SqlitePool,
    view: &NodeView,
    source: Option<&Source>,
    now_ms: i64,
    days: i64,
) -> Result<Vec<serde_json::Value>> {
    let day = 86_400_000;
    let today = now_ms - now_ms.rem_euclid(day);
    let Some((samples, quality)) =
        energy_samples(pool, view, source, today - (days - 1) * day, now_ms).await?
    else {
        return Ok(vec![]);
    };
    let mut out = Vec::new();
    for d in 0..days {
        let start = today - (days - 1 - d) * day;
        let end = (start + day).min(now_ms);
        let part: Vec<(i64, f64)> = samples
            .iter()
            .copied()
            .filter(|(t, _)| *t >= start && *t < end)
            .collect();
        let sum = e::integrate(&part, max_gap_ms(view));
        out.push(json!({
            "date": chrono::DateTime::from_timestamp_millis(start).map(|t| t.format("%Y-%m-%d").to_string()),
            "measured_wh": (sum.samples > 1).then_some(sum.wh),
            "coverage": if end > start { sum.covered_ms as f64 / (end - start) as f64 } else { 0.0 },
            "quality": quality,
        }));
    }
    Ok(out)
}
