//! Grow lights as Components of the owner's hardware (ADR-029, PRD 170).
//!
//! A lamp is a piece of hardware of category `grow_light` with a row in
//! `grow_lights`: how it is integrated, how it is lit, which sensors see it and
//! the Hub's own limits. This module reads that and does three things for
//! [`crate::lighting`] and the API:
//!
//! - **Adaptive Eco**: the level a lamp in that mode should have now, from the
//!   plants' confirmed light targets and the linked sensors
//!   ([`rhizo_domain::lighting::adaptive`]).
//! - **Hub limits**: continuous and daily on-time, the dark period and the time
//!   between automatic switches, before any command. The Node applies its own
//!   limits as well, and the Hub cannot change those.
//! - **Verification**: desired, reported and observed state compared every
//!   minute, with a warning event when they disagree.
//!
//! Nothing here reaches a pump, a water gate or a plant binding.

#![allow(missing_docs)]
use rhizo_domain::lighting::{
    self as light, AdaptiveInput, LightQuantity, LightingTargets, PowerView, Reading, SensorView,
    Verification, VerificationStatus, VerifyInput,
};
use serde_json::{Value, json};
use sqlx::Row as _;

use crate::error::HubError;

const DAY_MS: i64 = 86_400_000;

fn storage(e: sqlx::Error) -> HubError {
    HubError::Storage(rhizo_storage::StorageError::Database(e.to_string()))
}

/// One lamp and its setup.
#[derive(Clone, Debug, PartialEq)]
pub struct Lamp {
    pub equipment_id: String,
    pub name: String,
    pub integration: String,
    pub strategy: String,
    pub lamp_type: Option<String>,
    pub control_methods: Vec<String>,
    pub supply_equipment_id: Option<String>,
    pub controller_equipment_id: Option<String>,
    pub node_id: Option<String>,
    pub actuator_id: Option<String>,
    /// On minute, off minute, level.
    pub schedule: Option<(u16, u16, u8)>,
    pub day_start_minute: u16,
    pub utc_offset_minutes: i16,
    pub max_on_minutes: Option<i64>,
    pub max_day_minutes: Option<i64>,
    pub min_dark_minutes: Option<i64>,
    pub min_switch_seconds: i64,
    pub hysteresis_percent: i64,
    pub adaptive_confirmed_at: Option<i64>,
    /// From the piece of hardware: `power_w`, `dimmable`, `spectrum`,
    /// `distance_cm`.
    pub specs: Value,
    pub plant_ids: Vec<String>,
}

impl Lamp {
    /// Nominal power at full output, W.
    #[must_use]
    pub fn nominal_w(&self) -> Option<f64> {
        let watts = self.specs["power_w"].as_f64()?;
        let count = self.specs["lamp_count"].as_f64().unwrap_or(1.0);
        Some(watts * count)
    }

    /// Whether the lamp may be dimmed: the owner said so and a dimming method
    /// is listed. Otherwise any level above 0 is full.
    #[must_use]
    pub fn dimmable(&self) -> bool {
        self.specs["dimmable"].as_bool() == Some(true)
            && self
                .control_methods
                .iter()
                .any(|m| m == "pwm_dimming" || m == "analog_dimming")
    }

    /// The level when lit.
    #[must_use]
    pub fn on_level(&self) -> u8 {
        if self.dimmable() {
            self.schedule.map_or(100, |s| s.2)
        } else {
            100
        }
    }

    /// The Hub's daily on-time budget, minutes.
    #[must_use]
    pub fn day_budget_minutes(&self, targets: Option<&LightingTargets>) -> i64 {
        let mut budget = self.max_day_minutes.unwrap_or(1440);
        if let Some(dark) = self.min_dark_minutes {
            budget = budget.min(1440 - dark);
        }
        if let Some(t) = targets {
            budget = budget.min((t.max_light_h() * 60.0).round() as i64);
        }
        budget.max(0)
    }
}

macro_rules! lamp_sql {
    ($rest:literal) => {
        concat!(
            "SELECT g.*, e.name, e.specs_json FROM grow_lights g JOIN equipment e ON e.equipment_id=g.equipment_id",
            $rest
        )
    };
}

async fn lamp_from_row(
    db: &rhizo_storage::HubDb,
    r: &sqlx::sqlite::SqliteRow,
) -> Result<Lamp, HubError> {
    let id: String = r.get("equipment_id");
    let plant_ids: Vec<String> = sqlx::query_scalar(
        "SELECT plant_id FROM equipment_plants WHERE equipment_id=? ORDER BY plant_id",
    )
    .bind(&id)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    let schedule = match (
        r.get::<Option<i64>, _>("schedule_on_minute"),
        r.get::<Option<i64>, _>("schedule_off_minute"),
    ) {
        (Some(on), Some(off)) => Some((
            on.clamp(0, 1439) as u16,
            off.clamp(0, 1439) as u16,
            r.get::<i64, _>("schedule_output").clamp(1, 100) as u8,
        )),
        _ => None,
    };
    Ok(Lamp {
        equipment_id: id,
        name: r.get("name"),
        integration: r.get("integration"),
        strategy: r.get("strategy"),
        lamp_type: r.get("lamp_type"),
        control_methods: serde_json::from_str(r.get::<&str, _>("control_methods_json"))
            .unwrap_or_default(),
        supply_equipment_id: r.get("supply_equipment_id"),
        controller_equipment_id: r.get("controller_equipment_id"),
        node_id: r.get("node_id"),
        actuator_id: r.get("actuator_id"),
        schedule,
        day_start_minute: r.get::<i64, _>("day_start_minute").clamp(0, 1439) as u16,
        utc_offset_minutes: r.get::<i64, _>("utc_offset_minutes").clamp(-720, 840) as i16,
        max_on_minutes: r.get("max_on_minutes"),
        max_day_minutes: r.get("max_day_minutes"),
        min_dark_minutes: r.get("min_dark_minutes"),
        min_switch_seconds: r.get("min_switch_seconds"),
        hysteresis_percent: r.get("hysteresis_percent"),
        adaptive_confirmed_at: r.get("adaptive_confirmed_at"),
        specs: serde_json::from_str(r.get::<&str, _>("specs_json")).unwrap_or_default(),
        plant_ids,
    })
}

/// One lamp, if it has a setup.
///
/// # Errors
/// On a storage failure.
pub async fn load(db: &rhizo_storage::HubDb, id: &str) -> Result<Option<Lamp>, HubError> {
    let row = sqlx::query(lamp_sql!(" WHERE g.equipment_id=?"))
        .bind(id)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
    match row {
        Some(r) => Ok(Some(lamp_from_row(db, &r).await?)),
        None => Ok(None),
    }
}

/// Every lamp with a setup.
///
/// # Errors
/// On a storage failure.
pub async fn all(db: &rhizo_storage::HubDb) -> Result<Vec<Lamp>, HubError> {
    let rows = sqlx::query(lamp_sql!(" ORDER BY e.name"))
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
    let mut out = Vec::new();
    for r in &rows {
        out.push(lamp_from_row(db, r).await?);
    }
    Ok(out)
}

/// The lamp a Node channel drives, if one is set up.
///
/// # Errors
/// On a storage failure.
pub async fn for_channel(
    db: &rhizo_storage::HubDb,
    node: &str,
    actuator: &str,
) -> Result<Option<Lamp>, HubError> {
    let row = sqlx::query(lamp_sql!(" WHERE g.node_id=? AND g.actuator_id=?"))
        .bind(node)
        .bind(actuator)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
    match row {
        Some(r) => Ok(Some(lamp_from_row(db, &r).await?)),
        None => Ok(None),
    }
}

/// A sensor linked to a lamp.
#[derive(Clone, Debug, PartialEq)]
pub struct Linked {
    pub node_id: String,
    pub sensor_id: String,
    pub point: String,
    pub kind: String,
    pub off_reading: Option<f64>,
    pub on_reading: Option<f64>,
    pub on_delta: Option<f64>,
    pub calibrated_at: Option<i64>,
    pub ppfd_per_klux: Option<f64>,
}

impl Linked {
    fn quantity(&self) -> Option<LightQuantity> {
        match self.kind.as_str() {
            "ppfd" => Some(LightQuantity::Ppfd),
            "illuminance" => Some(LightQuantity::Illuminance),
            _ => None,
        }
    }
    /// A reading in µmol/m²/s: PPFD itself, or lux with the owner's factor.
    /// `None` for lux without a factor.
    fn as_ppfd(&self, value: f64) -> Option<f64> {
        match self.kind.as_str() {
            "ppfd" => Some(value),
            "illuminance" => self.ppfd_per_klux.map(|f| value / 1000.0 * f),
            _ => None,
        }
    }
    /// The highest value the sensor reports, from the catalog figures.
    fn saturation(&self) -> Option<f64> {
        match self.kind.as_str() {
            "ppfd" => Some(2500.0),
            "illuminance" => Some(120_000.0),
            _ => None,
        }
    }
}

/// The sensors linked to a lamp.
///
/// # Errors
/// On a storage failure.
pub async fn sensors(db: &rhizo_storage::HubDb, id: &str) -> Result<Vec<Linked>, HubError> {
    let mut conn = db.pool().acquire().await.map_err(storage)?;
    sensors_on(&mut conn, id).await
}

/// [`sensors`] on a connection the caller holds, such as its own write
/// transaction (seventh review P2-03: no second pooled connection while the
/// write lock is held).
///
/// # Errors
/// On a storage failure.
pub async fn sensors_on(
    conn: &mut sqlx::SqliteConnection,
    id: &str,
) -> Result<Vec<Linked>, HubError> {
    let rows = sqlx::query("SELECT * FROM grow_light_sensors WHERE equipment_id=? ORDER BY kind,node_id,sensor_id,point")
        .bind(id)
        .fetch_all(conn)
        .await
        .map_err(storage)?;
    Ok(rows
        .iter()
        .map(|r| Linked {
            node_id: r.get("node_id"),
            sensor_id: r.get("sensor_id"),
            point: r.get("point"),
            kind: r.get("kind"),
            off_reading: r.get("off_reading"),
            on_reading: r.get("on_reading"),
            on_delta: r.get("on_delta"),
            calibrated_at: r.get("calibrated_at"),
            ppfd_per_klux: r.get("ppfd_per_klux"),
        })
        .collect())
}

/// Valid readings of one stream since `since`, oldest first.
///
/// # Errors
/// On a storage failure.
pub async fn readings(
    db: &rhizo_storage::HubDb,
    node: &str,
    sensor: Option<&str>,
    point: &str,
    kind: &str,
    since: i64,
) -> Result<Vec<Reading>, HubError> {
    let rows = sqlx::query(
        "SELECT received_at,value_num FROM measurements WHERE node_id=?1 AND (?2 IS NULL OR sensor_id=?2) AND point=?3 AND kind=?4
         AND received_at>=?5 AND value_num IS NOT NULL AND quality IN ('ok','uncalibrated') ORDER BY received_at",
    )
    .bind(node)
    .bind(sensor)
    .bind(point)
    .bind(kind)
    .bind(since)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    Ok(rows
        .iter()
        .map(|r| Reading {
            at_ms: r.get("received_at"),
            value: r.get("value_num"),
        })
        .collect())
}

/// Level changes of a channel since `since`, oldest first. The level in
/// force at `since` comes first, dated `since`.
///
/// # Errors
/// On a storage failure.
pub async fn changes(
    db: &rhizo_storage::HubDb,
    node: &str,
    actuator: &str,
    since: i64,
) -> Result<Vec<(i64, u8)>, HubError> {
    let before: Option<i64> = sqlx::query_scalar(
        "SELECT level FROM light_switch_log WHERE node_id=? AND actuator_id=? AND at<? ORDER BY at DESC, id DESC LIMIT 1",
    )
    .bind(node)
    .bind(actuator)
    .bind(since)
    .fetch_optional(db.pool())
    .await
    .map_err(storage)?;
    let rows = sqlx::query(
        "SELECT at,level FROM light_switch_log WHERE node_id=? AND actuator_id=? AND at>=? ORDER BY at, id",
    )
    .bind(node)
    .bind(actuator)
    .bind(since)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    let mut out: Vec<(i64, u8)> = before
        .map(|l| (since, l.clamp(0, 100) as u8))
        .into_iter()
        .collect();
    out.extend(rows.iter().map(|r| {
        (
            r.get::<i64, _>("at"),
            r.get::<i64, _>("level").clamp(0, 100) as u8,
        )
    }));
    Ok(out)
}

/// Records a change of a commanded level.
///
/// # Errors
/// On a storage failure.
pub async fn log_change(
    db: &rhizo_storage::HubDb,
    node: &str,
    actuator: &str,
    at: i64,
    level: u8,
    source: &str,
    reason: Option<&str>,
) -> Result<(), HubError> {
    sqlx::query("INSERT INTO light_switch_log(node_id,actuator_id,at,level,source,reason) VALUES(?,?,?,?,?,?)")
        .bind(node)
        .bind(actuator)
        .bind(at)
        .bind(i64::from(level))
        .bind(source)
        .bind(reason)
        .execute(db.pool())
        .await
        .map_err(storage)?;
    Ok(())
}

async fn node_event(
    db: &rhizo_storage::HubDb,
    node: &str,
    kind: &str,
    severity: &str,
    detail: &Value,
    at: i64,
) -> Result<(), HubError> {
    sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,?,?,?,?,?,'hub')")
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(node)
        .bind(kind)
        .bind(severity)
        .bind(detail.to_string())
        .bind(at)
        .bind(at)
        .execute(db.pool())
        .await
        .map_err(storage)?;
    Ok(())
}

/// The merged light targets of the lamp's plants whose owner confirmed them:
/// the most demanding minimum and the strictest maximum of each.
///
/// # Errors
/// On a storage failure.
pub async fn confirmed_targets(
    db: &rhizo_storage::HubDb,
    plants: &[String],
) -> Result<Option<LightingTargets>, HubError> {
    let mut merged: Option<LightingTargets> = None;
    for plant in plants {
        let text: Option<String> = sqlx::query_scalar(
            "SELECT targets_json FROM plant_lighting WHERE plant_id=? AND confirmed_at IS NOT NULL",
        )
        .bind(plant)
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
        let Some(t) = text.and_then(|t| serde_json::from_str::<LightingTargets>(&t).ok()) else {
            continue;
        };
        let hi = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        let lo = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        merged = Some(match merged {
            None => t,
            Some(m) => LightingTargets {
                dli_min: hi(m.dli_min, t.dli_min),
                dli_max: lo(m.dli_max, t.dli_max),
                ppfd_min: hi(m.ppfd_min, t.ppfd_min),
                ppfd_max: lo(m.ppfd_max, t.ppfd_max),
                photoperiod_min_h: hi(m.photoperiod_min_h, t.photoperiod_min_h),
                photoperiod_max_h: lo(m.photoperiod_max_h, t.photoperiod_max_h),
                min_dark_h: hi(m.min_dark_h, t.min_dark_h),
            },
        });
    }
    Ok(merged)
}

async fn interval_ms(db: &rhizo_storage::HubDb, node: &str) -> i64 {
    let s: Option<i64> =
        sqlx::query_scalar("SELECT telemetry_interval_seconds FROM nodes WHERE node_id=?")
            .bind(node)
            .fetch_optional(db.pool())
            .await
            .ok()
            .flatten();
    s.unwrap_or(300).max(1) * 1000
}

/// A reading older than this is stale: three telemetry intervals, at least
/// 15 minutes.
async fn stale_ms(db: &rhizo_storage::HubDb, node: &str) -> i64 {
    (interval_ms(db, node).await * 3).max(15 * 60_000)
}

fn local_midnight(now: i64, offset: i16) -> i64 {
    let o = i64::from(offset) * 60_000;
    (now + o).div_euclid(DAY_MS) * DAY_MS - o
}

fn on_ms(changes: &[(i64, u8)], from: i64, to: i64) -> i64 {
    light::intervals(changes, to)
        .iter()
        .map(|i| (i.end_ms.min(to) - i.start_ms.max(from)).max(0))
        .sum()
}

/// What Adaptive Eco says, with the inputs it used.
#[derive(Clone, Debug)]
pub struct Eco {
    pub level: u8,
    pub decision: light::AdaptiveDecision,
    pub dli_so_far: Option<f64>,
    pub dli_is_estimate: bool,
    pub natural_ppfd: Option<f64>,
    pub target_dli: Option<f64>,
    pub warning: Option<&'static str>,
}

/// The level of a lamp in Adaptive Eco now.
///
/// # Errors
/// On a storage failure.
pub async fn adaptive_level(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    now: i64,
) -> Result<Eco, HubError> {
    let targets = confirmed_targets(db, &lamp.plant_ids).await?;
    let (Some(node), Some(actuator)) = (&lamp.node_id, &lamp.actuator_id) else {
        return Ok(Eco {
            level: 0,
            decision: light::AdaptiveDecision {
                on: false,
                reason: light::AdaptiveReason::NoTarget,
                fallback: false,
            },
            dli_so_far: None,
            dli_is_estimate: false,
            natural_ppfd: None,
            target_dli: None,
            warning: Some("not_controlled"),
        });
    };
    let midnight = local_midnight(now, lamp.utc_offset_minutes);
    let history = changes(db, node, actuator, now - 2 * DAY_MS).await?;
    let level_now = history.last().map_or(0, |c| c.1);
    let last_switch = history
        .iter()
        .rev()
        .find(|c| c.0 > now - 2 * DAY_MS)
        .map(|c| c.0);
    let stale = stale_ms(db, node).await;
    let max_gap = stale;
    // The first light sensor that can give PPFD.
    let linked = sensors(db, &lamp.equipment_id).await?;
    let mut dli = None;
    let mut estimate = false;
    let mut natural = None;
    let mut lamp_ppfd = None;
    let mut valid = false;
    let mut warning = None;
    for s in linked.iter().filter(|s| s.quantity().is_some()) {
        let Some(factor_ok) = s.as_ppfd(1.0) else {
            warning = Some("lux_needs_ppfd_factor");
            continue;
        };
        let _ = factor_ok;
        // A usable sensor: an earlier lux sensor without a factor is not news.
        warning = None;
        let r = readings(
            db,
            &s.node_id,
            Some(&s.sensor_id),
            &s.point,
            &s.kind,
            midnight.min(now - 3_600_000),
        )
        .await?;
        let today: Vec<(i64, f64)> = r
            .iter()
            .filter(|x| x.at_ms >= midnight)
            .filter_map(|x| Some((x.at_ms, s.as_ppfd(x.value)?)))
            .collect();
        dli = Some(rhizo_domain::environment::dli_mol_m2(&today, max_gap).value_seconds);
        estimate = s.kind != "ppfd";
        lamp_ppfd = s.on_delta.and_then(|d| s.as_ppfd(d));
        let latest = r.last().filter(|x| now - x.at_ms <= stale);
        natural = match (latest, level_now) {
            (Some(x), 0) => s.as_ppfd(x.value),
            (Some(x), level) => lamp_ppfd
                .and_then(|d| Some((s.as_ppfd(x.value)? - d * f64::from(level) / 100.0).max(0.0))),
            (None, _) => None,
        };
        valid = natural.is_some();
        if latest.is_none() {
            warning = Some("light_readings_stale");
        } else if natural.is_none() {
            warning = Some("lamp_not_calibrated");
        }
        break;
    }
    if linked.iter().all(|s| s.quantity().is_none()) {
        warning = Some("no_light_sensor");
    }
    let targets_known = targets.clone().unwrap_or_default();
    if targets.is_none() {
        warning = Some("no_confirmed_targets");
    }
    let fallback = lamp.schedule.map_or_else(
        || {
            let hours = targets_known
                .photoperiod_min_h
                .unwrap_or(12.0)
                .min(targets_known.max_light_h());
            let end = (i64::from(lamp.day_start_minute) + (hours * 60.0) as i64).rem_euclid(1440);
            (lamp.day_start_minute, end as u16)
        },
        |s| (s.0, s.1),
    );
    let input = AdaptiveInput {
        now_ms: now,
        utc_offset_minutes: lamp.utc_offset_minutes,
        day_start_minute: lamp.day_start_minute,
        targets: targets_known.clone(),
        dli_so_far: dli,
        dli_is_estimate: estimate,
        natural_ppfd: natural,
        lamp_ppfd,
        hysteresis: lamp.hysteresis_percent as f64 / 100.0,
        on_today_ms: on_ms(&history, midnight, now),
        max_on_per_day_ms: lamp.day_budget_minutes(targets.as_ref()) * 60_000,
        currently_on: level_now > 0,
        last_switch_ms: last_switch,
        min_switch_interval_ms: lamp.min_switch_seconds * 1000,
        readings_valid: valid && targets.is_some(),
        fallback_on_minute: fallback.0,
        fallback_off_minute: fallback.1,
    };
    let decision = light::adaptive(&input);
    Ok(Eco {
        level: if decision.on { lamp.on_level() } else { 0 },
        decision,
        dli_so_far: dli,
        dli_is_estimate: estimate,
        natural_ppfd: natural,
        target_dli: targets_known.target_dli(),
        warning,
    })
}

/// The Hub's limits on a level about to be sent. Returns the level allowed
/// and, when a limit lowered it, its name.
///
/// # Errors
/// On a storage failure.
pub async fn limit(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    node: &str,
    actuator: &str,
    level: u8,
    automatic: bool,
    now: i64,
) -> Result<(u8, Option<&'static str>), HubError> {
    if level == 0 {
        return Ok((0, None));
    }
    let history = changes(db, node, actuator, now - DAY_MS).await?;
    let current = history.last().copied();
    let on_24h = on_ms(&history, now - DAY_MS, now);
    let targets = confirmed_targets(db, &lamp.plant_ids).await?;
    if on_24h >= lamp.day_budget_minutes(targets.as_ref()) * 60_000 {
        return Ok((0, Some("daily_limit")));
    }
    if let (Some((since, l)), Some(max)) = (current, lamp.max_on_minutes)
        && l > 0
    {
        // The run began at the last change from off.
        let start = history
            .iter()
            .rev()
            .take_while(|c| c.1 > 0)
            .last()
            .map_or(since, |c| c.0);
        if now - start >= max * 60_000 {
            return Ok((0, Some("continuous_limit")));
        }
    }
    if automatic
        && current.is_none_or(|c| c.1 == 0)
        && current.is_some_and(|c| c.0 > now - DAY_MS && now - c.0 < lamp.min_switch_seconds * 1000)
    {
        return Ok((0, Some("switch_interval")));
    }
    Ok((level, None))
}

/// Raises a `light_limit` event.
///
/// # Errors
/// On a storage failure.
pub async fn limit_event(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    node: &str,
    limit: &str,
    now: i64,
) -> Result<(), HubError> {
    node_event(
        db,
        node,
        "light_limit",
        "warning",
        &json!({"equipment_id": lamp.equipment_id, "name": lamp.name, "limit": limit, "quantity": "light_output"}),
        now,
    )
    .await
}

/// The desired level of a lamp now and when it last changed, where the Hub
/// knows it: the commanded level of a controlled lamp, the stated schedule of
/// a scheduled one. `None` for a lamp a person switches.
///
/// # Errors
/// On a storage failure.
pub async fn desired(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    now: i64,
) -> Result<Option<(u8, Option<i64>)>, HubError> {
    if lamp.integration == "controlled"
        && let (Some(node), Some(actuator)) = (&lamp.node_id, &lamp.actuator_id)
    {
        let history = changes(db, node, actuator, now - 2 * DAY_MS).await?;
        let last = history.last().copied();
        return Ok(Some((
            last.map_or(0, |c| c.1),
            last.map(|c| c.0).filter(|t| *t > now - 2 * DAY_MS),
        )));
    }
    if lamp.strategy == "scheduled"
        && let Some((on, off, level)) = lamp.schedule
    {
        let offset = i64::from(lamp.utc_offset_minutes);
        let minute = |t: i64| (t.div_euclid(60_000) + offset).rem_euclid(1440);
        let open = |t: i64| {
            let m = minute(t);
            let (on, off) = (i64::from(on), i64::from(off));
            if on < off {
                (on..off).contains(&m)
            } else if on > off {
                m >= on || m < off
            } else {
                false
            }
        };
        let state = open(now);
        // The last boundary: step back minute by minute, at most a day.
        let mut t = now.div_euclid(60_000) * 60_000;
        let mut since = None;
        for _ in 0..1440 {
            if open(t - 60_000) != state {
                since = Some(t);
                break;
            }
            t -= 60_000;
        }
        return Ok(Some((if state { level } else { 0 }, since)));
    }
    Ok(None)
}

/// Verifies one lamp now.
///
/// # Errors
/// On a storage failure.
pub async fn verify(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    now: i64,
) -> Result<Option<(Verification, u8)>, HubError> {
    let Some((want, switched)) = desired(db, lamp, now).await? else {
        return Ok(None);
    };
    let linked = sensors(db, &lamp.equipment_id).await?;
    let home = lamp
        .node_id
        .clone()
        .or_else(|| linked.first().map(|s| s.node_id.clone()));
    let Some(home) = home else {
        return Ok(None);
    };
    let stale = stale_ms(db, &home).await;
    let settle = (interval_ms(db, &home).await * 2).max(120_000);
    let reported = match (&lamp.node_id, &lamp.actuator_id) {
        (Some(node), Some(actuator)) if lamp.integration == "controlled" => {
            readings(db, node, None, actuator, "light_output", now - 2 * stale)
                .await?
                .last()
                .map(|r| (r.at_ms, r.value))
        }
        _ => None,
    };
    let since = now - 2 * 3_600_000;
    let mut streams = Vec::new();
    let mut shared = Vec::new();
    let mut near = Vec::new();
    for s in linked.iter().filter(|s| s.quantity().is_some()) {
        streams.push(readings(db, &s.node_id, Some(&s.sensor_id), &s.point, &s.kind, since).await?);
        let others: Vec<String> = sqlx::query_scalar(
            "SELECT equipment_id FROM grow_light_sensors WHERE node_id=? AND sensor_id=? AND point=? AND kind=? AND equipment_id<>?",
        )
        .bind(&s.node_id)
        .bind(&s.sensor_id)
        .bind(&s.point)
        .bind(&s.kind)
        .bind(&lamp.equipment_id)
        .fetch_all(db.pool())
        .await
        .map_err(storage)?;
        let mut switched_near = false;
        if let Some(t) = switched {
            for other in &others {
                if let Some(o) = load(db, other).await?
                    && let Some((_, Some(ot))) = desired(db, &o, now).await?
                    && (ot - t).abs() <= settle + 120_000
                {
                    switched_near = true;
                }
            }
        }
        shared.push(others.len());
        near.push(switched_near);
    }
    let power = match linked.iter().find(|s| s.kind == "load_power") {
        Some(p) => {
            let w = readings(
                db,
                &p.node_id,
                Some(&p.sensor_id),
                &p.point,
                "load_power",
                now - stale,
            )
            .await?;
            let v = readings(db, &p.node_id, None, &p.point, "load_voltage", now - stale).await?;
            w.last().map(|w| PowerView {
                at_ms: w.at_ms,
                watts: w.value,
                volts: v.last().map(|v| v.value),
            })
        }
        None => None,
    };
    let views: Vec<SensorView<'_>> = linked
        .iter()
        .filter(|s| s.quantity().is_some())
        .zip(&streams)
        .enumerate()
        .map(|(i, (s, r))| SensorView {
            quantity: s.quantity().unwrap_or(LightQuantity::Ppfd),
            readings: r,
            on_delta: s.on_delta,
            saturation: s.saturation(),
            shared_with: shared[i],
            other_switched_near: near[i],
        })
        .collect();
    let input = VerifyInput {
        now_ms: now,
        desired: want,
        switched_at_ms: switched,
        reported,
        stale_after_ms: stale,
        settle_ms: settle,
        sensors: views,
        power,
        nominal_w: lamp.nominal_w(),
    };
    Ok(Some((light::verify(&input), want)))
}

fn status_text(s: VerificationStatus) -> String {
    serde_json::to_value(s)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_default()
}

/// Checks every lamp, stores the result and warns once per problem, again
/// after six hours if it stays.
pub async fn verify_pass(db: &rhizo_storage::HubDb, now: i64) {
    let lamps = match all(db).await {
        Ok(l) => l,
        Err(error) => {
            tracing::warn!(%error, "could not read grow lights");
            return;
        }
    };
    for lamp in lamps {
        if let Err(error) = verify_and_store(db, &lamp, now).await {
            tracing::warn!(%error, lamp = lamp.equipment_id, "grow light check failed");
        }
    }
}

async fn verify_and_store(
    db: &rhizo_storage::HubDb,
    lamp: &Lamp,
    now: i64,
) -> Result<(), HubError> {
    let Some((v, desired)) = verify(db, lamp, now).await? else {
        sqlx::query("DELETE FROM grow_light_status WHERE equipment_id=?")
            .bind(&lamp.equipment_id)
            .execute(db.pool())
            .await
            .map_err(storage)?;
        return Ok(());
    };
    let previous: Option<(String, Option<i64>)> =
        sqlx::query_as("SELECT status, warned_at FROM grow_light_status WHERE equipment_id=?")
            .bind(&lamp.equipment_id)
            .fetch_optional(db.pool())
            .await
            .map_err(storage)?;
    let status = if v.warns() && v.status != VerificationStatus::NotConfirmed {
        "reported_differs".to_owned()
    } else {
        status_text(v.status)
    };
    let mut warned_at = previous.as_ref().and_then(|p| p.1);
    let node = lamp.node_id.clone().or(sensors(db, &lamp.equipment_id)
        .await?
        .first()
        .map(|s| s.node_id.clone()));
    if let Some(node) = &node {
        let detail = json!({
            "equipment_id": lamp.equipment_id, "name": lamp.name, "status": status,
            "desired_output_percent": desired, "reported": v.reported, "causes": v.causes,
            "ambiguous": v.ambiguous, "quantity": "light_output",
        });
        if v.warns() && warned_at.is_none_or(|w| now - w >= 6 * 3_600_000) {
            node_event(db, node, "light_not_confirmed", "warning", &detail, now).await?;
            warned_at = Some(now);
        } else if !v.warns() && v.status == VerificationStatus::Confirmed && warned_at.is_some() {
            node_event(db, node, "light_verified", "info", &detail, now).await?;
            warned_at = None;
        }
    }
    let mut stored = serde_json::to_value(&v).unwrap_or_default();
    stored["desired_output_percent"] = json!(desired);
    sqlx::query(
        "INSERT INTO grow_light_status(equipment_id,status,verification_json,checked_at,warned_at) VALUES(?,?,?,?,?)
         ON CONFLICT(equipment_id) DO UPDATE SET status=excluded.status,verification_json=excluded.verification_json,checked_at=excluded.checked_at,warned_at=excluded.warned_at",
    )
    .bind(&lamp.equipment_id)
    .bind(&status)
    .bind(stored.to_string())
    .bind(now)
    .bind(warned_at)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}
