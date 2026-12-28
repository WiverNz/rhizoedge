//! Grow lights as Components (PRD 170, ADR-029).
//!
//! - `GET /grow-lights?plant_id=&node_id=`, `GET /grow-lights/{id}`: every lamp
//!   of category `grow_light` with its setup, linked sensors, desired,
//!   reported and observed state, verification and today's figures.
//! - `PUT /grow-lights/{id}`: integration, control, limits, sensors and the
//!   lighting strategy. A controlled lamp's channel is set and applied at once.
//! - `POST /grow-lights/{id}/calibration`: `{"step":"off"}` then `{"step":"on"}`
//!   records each linked light sensor and stores the lamp's contribution.
//! - `GET /grow-lights/{id}/stats?period=day|week|month|year`: on-time, light
//!   and dark periods, switches, estimated and measured energy, cost, light
//!   received and savings against a fixed schedule.
//! - `GET`/`PUT /plants/{id}/lighting`: a plant's light targets, suggested from
//!   the catalog with sources, changed and confirmed by the owner.
//! - `GET`/`PUT /energy/tariff`.
//!
//! Only declared `grow_light` actuators are ever commanded, through
//! [`crate::lighting`]. No path here reaches a pump.
#![allow(missing_docs)]
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_domain::lighting::{self as light, Confidence, LightingTargets};
use rhizo_storage::BeginWrite as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;

use super::ApiState;
use super::support::{error, storage_error, timestamp};
use crate::grow_lights::{self as lamps, Lamp};
use crate::lighting::{self, Mode, Schedule};

const DAY: i64 = 86_400_000;
const STRATEGIES: [&str; 4] = ["manual", "scheduled", "adaptive_eco", "monitoring_only"];
const INTEGRATIONS: [&str; 3] = ["manual", "monitored", "controlled"];
const METHODS: [&str; 6] = [
    "on_off",
    "pwm_dimming",
    "analog_dimming",
    "mains_timer",
    "smart_plug",
    "none",
];
const LAMP_TYPES: [&str; 6] = [
    "led_bar",
    "led_panel",
    "led_bulb",
    "fluorescent",
    "hid",
    "other",
];

fn invalid(message: &str) -> Response {
    error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_grow_light",
        message,
    )
}

fn hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn parse_hhmm(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

async fn equipment(
    state: &ApiState,
    id: &str,
) -> Result<Option<(String, String, Value)>, sqlx::Error> {
    let row = sqlx::query("SELECT name, category, specs_json FROM equipment WHERE equipment_id=?")
        .bind(id)
        .fetch_optional(state.db.pool())
        .await?;
    Ok(row.map(|r| {
        (
            r.get("name"),
            r.get("category"),
            serde_json::from_str(r.get::<&str, _>("specs_json")).unwrap_or_default(),
        )
    }))
}

async fn tariff(state: &ApiState) -> Option<(f64, String)> {
    sqlx::query_as("SELECT price_per_kwh, currency FROM energy_tariff WHERE singleton=1")
        .fetch_optional(state.db.pool())
        .await
        .ok()
        .flatten()
}

/// A lamp without a setup row: manual, not checked.
fn unset(id: &str, name: String, specs: Value, plants: Vec<String>) -> Lamp {
    Lamp {
        equipment_id: id.into(),
        name,
        integration: "manual".into(),
        strategy: "manual".into(),
        lamp_type: None,
        control_methods: Vec::new(),
        supply_equipment_id: None,
        controller_equipment_id: None,
        node_id: None,
        actuator_id: None,
        schedule: None,
        day_start_minute: 360,
        utc_offset_minutes: 0,
        max_on_minutes: None,
        max_day_minutes: None,
        min_dark_minutes: None,
        min_switch_seconds: 900,
        hysteresis_percent: 20,
        adaptive_confirmed_at: None,
        specs,
        plant_ids: plants,
    }
}

async fn lamp_or_unset(state: &ApiState, id: &str) -> Result<Option<Lamp>, Response> {
    match lamps::load(&state.db, id).await {
        Ok(Some(l)) => return Ok(Some(l)),
        Ok(None) => {}
        Err(_) => return Err(storage_error()),
    }
    match equipment(state, id).await {
        Ok(Some((name, category, specs))) if category == "grow_light" => {
            let plants: Vec<String> = sqlx::query_scalar(
                "SELECT plant_id FROM equipment_plants WHERE equipment_id=? ORDER BY plant_id",
            )
            .bind(id)
            .fetch_all(state.db.pool())
            .await
            .map_err(|_| storage_error())?;
            Ok(Some(unset(id, name, specs, plants)))
        }
        Ok(_) => Ok(None),
        Err(_) => Err(storage_error()),
    }
}

async fn view(state: &ApiState, lamp: &Lamp, now: i64) -> Result<Value, Response> {
    let db = &state.db;
    let fail = |_| storage_error();
    let sensors = lamps::sensors(db, &lamp.equipment_id).await.map_err(fail)?;
    let mut sensor_views = Vec::new();
    for s in &sensors {
        let latest = lamps::readings(
            db,
            &s.node_id,
            Some(&s.sensor_id),
            &s.point,
            &s.kind,
            now - DAY,
        )
        .await
        .map_err(fail)?
        .last()
        .copied();
        sensor_views.push(json!({
            "node_id": s.node_id, "sensor_id": s.sensor_id, "point": s.point, "kind": s.kind,
            "latest": latest.map(|r| r.value), "latest_at": latest.map(|r| timestamp(r.at_ms)),
            "off_reading": s.off_reading, "on_reading": s.on_reading, "on_delta": s.on_delta,
            "calibrated_at": s.calibrated_at.map(timestamp), "ppfd_per_klux": s.ppfd_per_klux,
        }));
    }
    let status: Option<(String, String, i64)> = sqlx::query_as(
        "SELECT status, verification_json, checked_at FROM grow_light_status WHERE equipment_id=?",
    )
    .bind(&lamp.equipment_id)
    .fetch_optional(db.pool())
    .await
    .map_err(|_| storage_error())?;
    let desired = lamps::desired(db, lamp, now).await.map_err(fail)?;
    let (reported, channel_mode) = match (&lamp.node_id, &lamp.actuator_id) {
        (Some(node), Some(actuator)) => {
            let r = lamps::readings(db, node, None, actuator, "light_output", now - DAY)
                .await
                .map_err(fail)?
                .last()
                .copied();
            let c = lighting::channel(db, node, actuator).await.map_err(fail)?;
            (r, c.map(|c| c.mode.as_str()))
        }
        _ => (None, None),
    };
    let midnight = {
        let o = i64::from(lamp.utc_offset_minutes) * 60_000;
        (now + o).div_euclid(DAY) * DAY - o
    };
    let today = match (&lamp.node_id, &lamp.actuator_id) {
        (Some(node), Some(actuator)) => {
            let changes = lamps::changes(db, node, actuator, midnight)
                .await
                .map_err(fail)?;
            light::daily(
                &light::intervals(&changes, now),
                midnight,
                now,
                lamp.utc_offset_minutes,
                lamp.nominal_w().unwrap_or(0.0),
            )
            .first()
            .copied()
        }
        _ => None,
    };
    let eco = if lamp.strategy == "adaptive_eco" {
        let e = lamps::adaptive_level(db, lamp, now).await.map_err(fail)?;
        Some(json!({
            "decision": e.decision, "level": e.level, "dli_so_far": e.dli_so_far,
            "dli_is_estimate": e.dli_is_estimate, "natural_ppfd": e.natural_ppfd,
            "target_dli": e.target_dli, "warning": e.warning,
        }))
    } else {
        None
    };
    // A battery Node sleeps and turns its lights off; lights need it awake.
    let sleeps = match &lamp.node_id {
        Some(node) => {
            sqlx::query_scalar::<_, Option<String>>("SELECT status_json FROM nodes WHERE node_id=?")
                .bind(node)
                .fetch_optional(db.pool())
                .await
                .ok()
                .flatten()
                .flatten()
                .and_then(|t| serde_json::from_str::<Value>(&t).ok())
                .is_some_and(|s| {
                    s["data"]["power"]["mode"] == "battery" || s["power"]["mode"] == "battery"
                })
        }
        None => false,
    };
    Ok(json!({
        "equipment_id": lamp.equipment_id,
        "name": lamp.name,
        "specs": lamp.specs,
        "nominal_w": lamp.nominal_w(),
        "dimmable": lamp.dimmable(),
        "plant_ids": lamp.plant_ids,
        "integration": lamp.integration,
        "lamp_type": lamp.lamp_type,
        "control_methods": lamp.control_methods,
        "supply_equipment_id": lamp.supply_equipment_id,
        "controller_equipment_id": lamp.controller_equipment_id,
        "node_id": lamp.node_id,
        "actuator_id": lamp.actuator_id,
        "strategy": lamp.strategy,
        "channel_mode": channel_mode,
        "schedule": lamp.schedule.map(|(on, off, level)| json!({"on": hhmm(on), "off": hhmm(off), "output_percent": level})),
        "day_start": hhmm(lamp.day_start_minute),
        "utc_offset_minutes": lamp.utc_offset_minutes,
        "limits": {
            "max_on_minutes": lamp.max_on_minutes, "max_day_minutes": lamp.max_day_minutes,
            "min_dark_minutes": lamp.min_dark_minutes, "min_switch_seconds": lamp.min_switch_seconds,
        },
        "hysteresis_percent": lamp.hysteresis_percent,
        "adaptive_confirmed_at": lamp.adaptive_confirmed_at.map(timestamp),
        "sensors": sensor_views,
        "desired_output_percent": desired.map(|d| d.0),
        "desired_since": desired.and_then(|d| d.1).map(timestamp),
        "reported_output_percent": reported.map(|r| r.value),
        "reported_at": reported.map(|r| timestamp(r.at_ms)),
        "verification": status.as_ref().map(|(s, v, at)| json!({
            "status": s, "detail": serde_json::from_str::<Value>(v).unwrap_or_default(), "checked_at": timestamp(*at),
        })),
        "today": today.map(|d| json!({
            "on_hours": d.on_ms as f64 / 3.6e6, "switches_on": d.switches_on, "estimated_wh": d.estimated_wh,
        })),
        "eco": eco,
        "node_sleeps": sleeps,
    }))
}

#[derive(Deserialize)]
pub struct ListQuery {
    plant_id: Option<String>,
    node_id: Option<String>,
}

/// `GET /grow-lights`.
pub async fn list(State(state): State<ApiState>, Query(q): Query<ListQuery>) -> Response {
    let ids: Vec<String> = match sqlx::query_scalar(
        "SELECT e.equipment_id FROM equipment e LEFT JOIN grow_lights g ON g.equipment_id=e.equipment_id
         WHERE e.category='grow_light'
           AND (?1 IS NULL OR e.node_id=?1 OR g.node_id=?1
                OR EXISTS(SELECT 1 FROM grow_light_sensors s WHERE s.equipment_id=e.equipment_id AND s.node_id=?1))
           AND (?2 IS NULL OR EXISTS(SELECT 1 FROM equipment_plants p WHERE p.equipment_id=e.equipment_id AND p.plant_id=?2))
         ORDER BY e.name",
    )
    .bind(&q.node_id)
    .bind(&q.plant_id)
    .fetch_all(state.db.pool())
    .await
    {
        Ok(ids) => ids,
        Err(_) => return storage_error(),
    };
    let now = state.clock.now().timestamp_millis();
    let mut out = Vec::new();
    for id in ids {
        match lamp_or_unset(&state, &id).await {
            Ok(Some(lamp)) => match view(&state, &lamp, now).await {
                Ok(v) => out.push(v),
                Err(r) => return r,
            },
            Ok(None) => {}
            Err(r) => return r,
        }
    }
    Json(json!({"grow_lights": out, "tariff": tariff(&state).await.map(|(p, c)| json!({"price_per_kwh": p, "currency": c}))}))
        .into_response()
}

/// `GET /grow-lights/{id}`.
pub async fn get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    match lamp_or_unset(&state, &id).await {
        Ok(Some(lamp)) => match view(&state, &lamp, now).await {
            Ok(v) => Json(v).into_response(),
            Err(r) => r,
        },
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "grow_light_not_found",
            "no grow light with this id",
        ),
        Err(r) => r,
    }
}

#[derive(Deserialize)]
pub struct ScheduleBody {
    on: String,
    off: String,
    #[serde(default = "full")]
    output_percent: u8,
}

const fn full() -> u8 {
    100
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    max_on_minutes: Option<i64>,
    max_day_minutes: Option<i64>,
    min_dark_minutes: Option<i64>,
    min_switch_seconds: Option<i64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SensorBody {
    node_id: String,
    sensor_id: String,
    point: String,
    kind: String,
    #[serde(default)]
    ppfd_per_klux: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupBody {
    integration: String,
    #[serde(default)]
    lamp_type: Option<String>,
    #[serde(default)]
    control_methods: Vec<String>,
    #[serde(default)]
    supply_equipment_id: Option<String>,
    #[serde(default)]
    controller_equipment_id: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    actuator_id: Option<String>,
    strategy: String,
    #[serde(default)]
    schedule: Option<ScheduleBody>,
    #[serde(default)]
    day_start: Option<String>,
    #[serde(default)]
    utc_offset_minutes: i16,
    #[serde(default)]
    limits: Limits,
    #[serde(default)]
    hysteresis_percent: Option<i64>,
    /// The owner's yes to Adaptive Eco. Without it the strategy is refused.
    #[serde(default)]
    confirm_adaptive: bool,
    #[serde(default)]
    sensors: Vec<SensorBody>,
}

async fn other_lamp_part(
    state: &ApiState,
    id: Option<&str>,
    lamp: &str,
) -> Result<Option<String>, Response> {
    let Some(id) = id.filter(|i| !i.is_empty()) else {
        return Ok(None);
    };
    if id == lamp {
        return Err(invalid("a lamp is not its own supply or controller"));
    }
    match equipment(state, id).await {
        Ok(Some(_)) => Ok(Some(id.to_owned())),
        Ok(None) => Err(invalid("unknown supply or controller")),
        Err(_) => Err(storage_error()),
    }
}

/// `PUT /grow-lights/{id}`.
pub async fn put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<SetupBody>,
) -> Response {
    let now = state.clock.now();
    let now_ms = now.timestamp_millis();
    let (name, specs) = match equipment(&state, &id).await {
        Ok(Some((name, category, specs))) if category == "grow_light" => (name, specs),
        Ok(Some(_)) => return invalid("the piece of hardware is not a grow light"),
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "grow_light_not_found",
                "no grow light with this id",
            );
        }
        Err(_) => return storage_error(),
    };
    if !INTEGRATIONS.contains(&body.integration.as_str()) {
        return invalid("integration is manual, monitored or controlled");
    }
    if !STRATEGIES.contains(&body.strategy.as_str()) {
        return invalid("strategy is manual, scheduled, adaptive_eco or monitoring_only");
    }
    if body
        .lamp_type
        .as_deref()
        .is_some_and(|t| !LAMP_TYPES.contains(&t))
    {
        return invalid("unknown lamp type");
    }
    let mut methods = body.control_methods.clone();
    methods.sort();
    methods.dedup();
    if methods.iter().any(|m| !METHODS.contains(&m.as_str())) || methods.len() > METHODS.len() {
        return invalid("unknown control method");
    }
    let supply = match other_lamp_part(&state, body.supply_equipment_id.as_deref(), &id).await {
        Ok(s) => s,
        Err(r) => return r,
    };
    let controller =
        match other_lamp_part(&state, body.controller_equipment_id.as_deref(), &id).await {
            Ok(s) => s,
            Err(r) => return r,
        };
    let channel = match (
        body.node_id.as_deref().filter(|n| !n.is_empty()),
        body.actuator_id.as_deref().filter(|a| !a.is_empty()),
    ) {
        (Some(n), Some(a)) => Some((n.to_owned(), a.to_owned())),
        (None, None) => None,
        _ => return invalid("a channel needs both node_id and actuator_id"),
    };
    let controlled = body.integration == "controlled";
    if controlled {
        let Some((node, actuator)) = &channel else {
            return invalid("a controlled lamp needs the Node channel that switches it");
        };
        let declared: Option<String> = match sqlx::query_scalar(
            "SELECT capability_id FROM node_capabilities WHERE node_id=? AND capability_id=? AND class='actuator' AND kinds_json LIKE '%\"grow_light\"%'",
        )
        .bind(node)
        .bind(actuator)
        .fetch_optional(state.db.pool())
        .await
        {
            Ok(d) => d,
            Err(_) => return storage_error(),
        };
        if declared.is_none() {
            return invalid("the Node declares no grow light with this id");
        }
        if let Err(refusal) = super::hardware::require_command(&state.db, node, "light").await {
            return *refusal;
        }
        if !methods
            .iter()
            .any(|m| m == "on_off" || m == "pwm_dimming" || m == "analog_dimming")
        {
            methods.push("on_off".into());
        }
    } else if body.strategy == "adaptive_eco" {
        return invalid("Adaptive Eco needs a controlled lamp");
    }
    let schedule = match &body.schedule {
        None => None,
        Some(s) => {
            let (Some(on), Some(off)) = (parse_hhmm(&s.on), parse_hhmm(&s.off)) else {
                return invalid("schedule times must be HH:MM");
            };
            if !(1..=100).contains(&s.output_percent) {
                return invalid("schedule output_percent must be 1-100");
            }
            let dims = specs["dimmable"].as_bool() == Some(true)
                && methods
                    .iter()
                    .any(|m| m == "pwm_dimming" || m == "analog_dimming");
            if s.output_percent < 100 && !dims {
                return invalid("this lamp is not set up for dimming: use 100 %");
            }
            Some((on, off, s.output_percent))
        }
    };
    if body.strategy == "scheduled" && schedule.is_none() {
        return invalid("a scheduled lamp needs a schedule");
    }
    let day_start = match body.day_start.as_deref() {
        None => 360,
        Some(t) => match parse_hhmm(t) {
            Some(m) => m,
            None => return invalid("day_start must be HH:MM"),
        },
    };
    if !(-720..=840).contains(&body.utc_offset_minutes) {
        return invalid("utc_offset_minutes must be -720..=840");
    }
    let l = &body.limits;
    let in_day = |v: Option<i64>, lo: i64| v.is_none_or(|v| (lo..=1440).contains(&v));
    if !in_day(l.max_on_minutes, 1)
        || !in_day(l.max_day_minutes, 1)
        || !in_day(l.min_dark_minutes, 0)
    {
        return invalid("limits are minutes within one day");
    }
    let min_switch = l.min_switch_seconds.unwrap_or(900);
    if !(60..=86_400).contains(&min_switch) {
        return invalid("min_switch_seconds must be 60-86400");
    }
    let hysteresis = body.hysteresis_percent.unwrap_or(20);
    if !(0..=100).contains(&hysteresis) {
        return invalid("hysteresis_percent must be 0-100");
    }
    if body.sensors.len() > 8 {
        return invalid("at most 8 sensors");
    }
    for s in &body.sensors {
        if !["ppfd", "illuminance", "load_power"].contains(&s.kind.as_str()) {
            return invalid("a sensor kind is ppfd, illuminance or load_power");
        }
        if s.ppfd_per_klux
            .is_some_and(|f| !(f.is_finite() && f > 0.0 && f < 1000.0))
        {
            return invalid("ppfd_per_klux must be a positive factor");
        }
        if s.ppfd_per_klux.is_some() && s.kind != "illuminance" {
            return invalid("ppfd_per_klux is for a lux sensor");
        }
        let known: Option<i64> = match sqlx::query_scalar("SELECT 1 FROM nodes WHERE node_id=?")
            .bind(&s.node_id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(k) => k,
            Err(_) => return storage_error(),
        };
        if known.is_none() {
            return invalid("a sensor's Node is unknown");
        }
    }
    let previous = lamps::load(&state.db, &id).await.ok().flatten();
    let mut confirmed = previous.as_ref().and_then(|p| p.adaptive_confirmed_at);
    if body.strategy == "adaptive_eco" {
        if !body.confirm_adaptive && confirmed.is_none() {
            return error(
                StatusCode::CONFLICT,
                "adaptive_needs_confirmation",
                "Adaptive Eco switches the lamp by itself; confirm it with confirm_adaptive",
            );
        }
        let plants: Vec<String> =
            match sqlx::query_scalar("SELECT plant_id FROM equipment_plants WHERE equipment_id=?")
                .bind(&id)
                .fetch_all(state.db.pool())
                .await
            {
                Ok(p) => p,
                Err(_) => return storage_error(),
            };
        match lamps::confirmed_targets(&state.db, &plants).await {
            Ok(Some(t)) if t.target_dli().is_some() => {}
            Ok(_) => {
                return error(
                    StatusCode::CONFLICT,
                    "adaptive_needs_targets",
                    "Adaptive Eco needs a plant of this lamp with confirmed light targets that include a DLI",
                );
            }
            Err(_) => return storage_error(),
        }
        if !body
            .sensors
            .iter()
            .any(|s| s.kind == "ppfd" || (s.kind == "illuminance" && s.ppfd_per_klux.is_some()))
        {
            return error(
                StatusCode::CONFLICT,
                "adaptive_needs_sensor",
                "Adaptive Eco needs a PAR sensor, or a lux sensor with a PPFD factor",
            );
        }
        if body.confirm_adaptive {
            confirmed = Some(now_ms);
        }
    } else {
        // Leaving the mode withdraws the yes; it is asked again next time.
        confirmed = None;
    }
    let mut tx = match state.db.pool().begin_write().await {
        Ok(tx) => tx,
        Err(_) => return storage_error(),
    };
    let stored = sqlx::query(
        "INSERT INTO grow_lights(equipment_id,integration,lamp_type,control_methods_json,supply_equipment_id,controller_equipment_id,node_id,actuator_id,strategy,schedule_on_minute,schedule_off_minute,schedule_output,day_start_minute,utc_offset_minutes,max_on_minutes,max_day_minutes,min_dark_minutes,min_switch_seconds,hysteresis_percent,adaptive_confirmed_at,updated_at)
         VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)
         ON CONFLICT(equipment_id) DO UPDATE SET integration=excluded.integration,lamp_type=excluded.lamp_type,control_methods_json=excluded.control_methods_json,supply_equipment_id=excluded.supply_equipment_id,controller_equipment_id=excluded.controller_equipment_id,node_id=excluded.node_id,actuator_id=excluded.actuator_id,strategy=excluded.strategy,schedule_on_minute=excluded.schedule_on_minute,schedule_off_minute=excluded.schedule_off_minute,schedule_output=excluded.schedule_output,day_start_minute=excluded.day_start_minute,utc_offset_minutes=excluded.utc_offset_minutes,max_on_minutes=excluded.max_on_minutes,max_day_minutes=excluded.max_day_minutes,min_dark_minutes=excluded.min_dark_minutes,min_switch_seconds=excluded.min_switch_seconds,hysteresis_percent=excluded.hysteresis_percent,adaptive_confirmed_at=excluded.adaptive_confirmed_at,updated_at=excluded.updated_at",
    )
    .bind(&id)
    .bind(&body.integration)
    .bind(&body.lamp_type)
    .bind(json!(methods).to_string())
    .bind(&supply)
    .bind(&controller)
    .bind(channel.as_ref().map(|c| &c.0))
    .bind(channel.as_ref().map(|c| &c.1))
    .bind(&body.strategy)
    .bind(schedule.map(|s| i64::from(s.0)))
    .bind(schedule.map(|s| i64::from(s.1)))
    .bind(schedule.map_or(100, |s| i64::from(s.2)))
    .bind(i64::from(day_start))
    .bind(i64::from(body.utc_offset_minutes))
    .bind(l.max_on_minutes)
    .bind(l.max_day_minutes)
    .bind(l.min_dark_minutes)
    .bind(min_switch)
    .bind(hysteresis)
    .bind(confirmed)
    .bind(now_ms)
    .execute(&mut *tx)
    .await;
    if let Err(e) = stored {
        return if e.to_string().contains("UNIQUE") {
            error(
                StatusCode::CONFLICT,
                "channel_in_use",
                "another lamp already uses this channel",
            )
        } else {
            storage_error()
        };
    }
    // Keep calibrations of sensors that stay linked.
    let keep: Vec<_> = body
        .sensors
        .iter()
        .map(|s| {
            (
                s.node_id.clone(),
                s.sensor_id.clone(),
                s.point.clone(),
                s.kind.clone(),
            )
        })
        .collect();
    // Read in this transaction: a failed read is an error, never an empty
    // list whose rewrite would drop the stored calibrations.
    let Ok(old) = lamps::sensors_on(&mut tx, &id).await else {
        return storage_error();
    };
    if sqlx::query("DELETE FROM grow_light_sensors WHERE equipment_id=?")
        .bind(&id)
        .execute(&mut *tx)
        .await
        .is_err()
    {
        return storage_error();
    }
    for s in &body.sensors {
        let was = old.iter().find(|o| {
            keep.contains(&(
                o.node_id.clone(),
                o.sensor_id.clone(),
                o.point.clone(),
                o.kind.clone(),
            )) && o.node_id == s.node_id
                && o.sensor_id == s.sensor_id
                && o.point == s.point
                && o.kind == s.kind
        });
        if sqlx::query("INSERT OR REPLACE INTO grow_light_sensors(equipment_id,node_id,sensor_id,point,kind,off_reading,on_reading,on_delta,calibrated_at,ppfd_per_klux) VALUES(?,?,?,?,?,?,?,?,?,?)")
            .bind(&id)
            .bind(&s.node_id)
            .bind(&s.sensor_id)
            .bind(&s.point)
            .bind(&s.kind)
            .bind(was.and_then(|w| w.off_reading))
            .bind(was.and_then(|w| w.on_reading))
            .bind(was.and_then(|w| w.on_delta))
            .bind(was.and_then(|w| w.calibrated_at))
            .bind(s.ppfd_per_klux)
            .execute(&mut *tx)
            .await
            .is_err()
        {
            return storage_error();
        }
    }
    // The lamp belongs to the Node that switches it, or whose sensors watch
    // it, so the Node's diagram shows it. A Node the owner chose stays.
    let home = channel
        .as_ref()
        .map(|c| c.0.clone())
        .or_else(|| body.sensors.first().map(|s| s.node_id.clone()));
    if let Some(home) = home
        && sqlx::query("UPDATE equipment SET node_id=? WHERE equipment_id=? AND node_id IS NULL")
            .bind(&home)
            .bind(&id)
            .execute(&mut *tx)
            .await
            .is_err()
    {
        return storage_error();
    }
    if tx.commit().await.is_err() {
        return storage_error();
    }
    // A channel no longer used by this lamp goes off.
    if let Some(p) = &previous
        && let (Some(node), Some(actuator)) = (&p.node_id, &p.actuator_id)
        && channel.as_ref() != Some(&(node.clone(), actuator.clone()))
        && let Ok(Some(mut c)) = lighting::channel(&state.db, node, actuator).await
    {
        c.mode = Mode::Off;
        let _ = lighting::save(&state.db, &c, now_ms).await;
        let _ = lighting::apply(&state.commander, &c, now).await;
    }
    let mut sent = None;
    if controlled && let Some((node, actuator)) = &channel {
        let mut c = match lighting::channel(&state.db, node, actuator).await {
            Ok(c) => c.unwrap_or(lighting::Channel {
                node_id: node.clone(),
                actuator_id: actuator.clone(),
                mode: Mode::Off,
                manual_output: 0,
                manual_until: None,
                schedule: None,
                last_sent_output: None,
                last_sent_at: None,
            }),
            Err(_) => return storage_error(),
        };
        if let Some((on, off, level)) = schedule {
            c.schedule = Some(Schedule {
                on_minute: on,
                off_minute: off,
                output_percent: level,
                utc_offset_minutes: body.utc_offset_minutes,
            });
        }
        c.mode = match body.strategy.as_str() {
            "scheduled" => Mode::Schedule,
            "adaptive_eco" => Mode::Adaptive,
            "monitoring_only" => Mode::Off,
            // Manual keeps what the owner last switched on the Node page.
            _ => c.mode,
        };
        if lighting::save(&state.db, &c, now_ms).await.is_err() {
            return storage_error();
        }
        sent = Some(match lighting::apply(&state.commander, &c, now).await {
            Ok(_) => true,
            Err(crate::error::HubError::Mqtt(_)) => false,
            Err(_) => return storage_error(),
        });
    }
    let _ = name;
    let lamp = match lamps::load(&state.db, &id).await {
        Ok(Some(l)) => l,
        _ => return storage_error(),
    };
    match view(&state, &lamp, now_ms).await {
        Ok(mut v) => {
            v["sent"] = json!(sent);
            Json(v).into_response()
        }
        Err(r) => r,
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CalibrationBody {
    step: String,
}

/// `POST /grow-lights/{id}/calibration`.
///
/// Each step takes the median of the last five minutes of every linked light
/// sensor. "off" first, with the lamp dark; then "on", with it at full output.
/// Daylight should be steady: do both within a few minutes, or at night.
pub async fn calibrate(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<CalibrationBody>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    if body.step != "off" && body.step != "on" {
        return invalid("step is off or on");
    }
    let linked = match lamps::sensors(&state.db, &id).await {
        Ok(l) => l,
        Err(_) => return storage_error(),
    };
    let light: Vec<_> = linked.iter().filter(|s| s.kind != "load_power").collect();
    if light.is_empty() {
        return invalid("link a light sensor first");
    }
    let mut out = Vec::new();
    for s in light {
        let readings = match lamps::readings(
            &state.db,
            &s.node_id,
            Some(&s.sensor_id),
            &s.point,
            &s.kind,
            now - 5 * 60_000,
        )
        .await
        {
            Ok(r) => r,
            Err(_) => return storage_error(),
        };
        let mut values: Vec<f64> = readings.iter().map(|r| r.value).collect();
        values.sort_by(f64::total_cmp);
        let Some(median) = values.get(values.len() / 2).copied() else {
            return invalid("a linked sensor has no reading in the last five minutes");
        };
        let (off, on) = if body.step == "off" {
            (Some(median), None)
        } else {
            (s.off_reading, Some(median))
        };
        let delta = match (off, on) {
            (Some(off), Some(on)) => light::calibrated_delta(off, on),
            _ => None,
        };
        let done = if body.step == "off" {
            sqlx::query("UPDATE grow_light_sensors SET off_reading=?, on_reading=NULL WHERE equipment_id=? AND node_id=? AND sensor_id=? AND point=? AND kind=?")
                .bind(median)
        } else {
            sqlx::query("UPDATE grow_light_sensors SET on_reading=?, on_delta=coalesce(?, on_delta), calibrated_at=CASE WHEN ? IS NULL THEN calibrated_at ELSE ? END WHERE equipment_id=? AND node_id=? AND sensor_id=? AND point=? AND kind=?")
                .bind(median)
                .bind(delta)
                .bind(delta)
                .bind(now)
        }
        .bind(&id)
        .bind(&s.node_id)
        .bind(&s.sensor_id)
        .bind(&s.point)
        .bind(&s.kind)
        .execute(state.db.pool())
        .await;
        if done.is_err() {
            return storage_error();
        }
        out.push(json!({
            "sensor_id": s.sensor_id, "point": s.point, "kind": s.kind, "reading": median,
            "off_reading": off, "on_delta": delta,
            "accepted": body.step == "off" || delta.is_some(),
        }));
    }
    Json(json!({"step": body.step, "sensors": out})).into_response()
}

#[derive(Deserialize)]
pub struct StatsQuery {
    #[serde(default)]
    period: Option<String>,
}

/// `GET /grow-lights/{id}/stats`.
pub async fn stats(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<StatsQuery>,
) -> Response {
    let days = match q.period.as_deref().unwrap_or("week") {
        "day" => 1,
        "week" => 7,
        "month" => 30,
        "year" => 365,
        _ => return invalid("period is day, week, month or year"),
    };
    let lamp = match lamp_or_unset(&state, &id).await {
        Ok(Some(l)) => l,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "grow_light_not_found",
                "no grow light with this id",
            );
        }
        Err(r) => return r,
    };
    let now = state.clock.now().timestamp_millis();
    let offset = i64::from(lamp.utc_offset_minutes) * 60_000;
    let today = (now + offset).div_euclid(DAY) * DAY - offset;
    let from = today - (days - 1) * DAY;
    let nominal = lamp.nominal_w();
    let fail = |_| storage_error();
    let (on, changes) = match (&lamp.node_id, &lamp.actuator_id) {
        (Some(node), Some(actuator)) => {
            let changes = match lamps::changes(&state.db, node, actuator, from).await {
                Ok(c) => c,
                Err(e) => return fail(e),
            };
            (light::intervals(&changes, now), changes)
        }
        _ => (Vec::new(), Vec::new()),
    };
    let per_day = light::daily(
        &on,
        from,
        now,
        lamp.utc_offset_minutes,
        nominal.unwrap_or(0.0),
    );
    let linked = match lamps::sensors(&state.db, &id).await {
        Ok(l) => l,
        Err(e) => return fail(e),
    };
    let max_gap = 30 * 60_000;
    // Measured energy from a linked power monitor, per day.
    let mut measured: Vec<Option<f64>> = vec![None; per_day.len()];
    if let Some(p) = linked.iter().find(|s| s.kind == "load_power") {
        let r = match lamps::readings(
            &state.db,
            &p.node_id,
            Some(&p.sensor_id),
            &p.point,
            "load_power",
            from,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
        for (i, d) in per_day.iter().enumerate() {
            let pts: Vec<(i64, f64)> = r
                .iter()
                .filter(|x| x.at_ms >= d.day_start_ms && x.at_ms < d.day_start_ms + DAY)
                .map(|x| (x.at_ms, x.value))
                .collect();
            if pts.len() >= 2 {
                measured[i] =
                    Some(rhizo_domain::environment::energy_wh(&pts, max_gap).value_seconds);
            }
        }
    }
    // Light received, from a PAR sensor only: lux is not PPFD.
    let par = linked.iter().find(|s| s.kind == "ppfd");
    let mut dli: Vec<Option<f64>> = vec![None; per_day.len()];
    let mut covered: Vec<f64> = vec![0.0; per_day.len()];
    if let Some(p) = par {
        let r = match lamps::readings(
            &state.db,
            &p.node_id,
            Some(&p.sensor_id),
            &p.point,
            "ppfd",
            from,
        )
        .await
        {
            Ok(r) => r,
            Err(e) => return fail(e),
        };
        for (i, d) in per_day.iter().enumerate() {
            let pts: Vec<(i64, f64)> = r
                .iter()
                .filter(|x| x.at_ms >= d.day_start_ms && x.at_ms < d.day_start_ms + DAY)
                .map(|x| (x.at_ms, x.value))
                .collect();
            if pts.len() >= 2 {
                let integral = rhizo_domain::environment::dli_mol_m2(&pts, max_gap);
                dli[i] = Some(integral.value_seconds);
                covered[i] = integral.covered_ms as f64 / 3.6e6;
            }
        }
    }
    let price = tariff(&state).await;
    let reference = lamp.schedule.map(|s| light::window_ms(s.0, s.1));
    let days_json: Vec<Value> = per_day
        .iter()
        .enumerate()
        .map(|(i, d)| {
            // The lamp's own share of the light, where its contribution is
            // calibrated with this PAR sensor: contribution × level × time.
            let artificial = par.and_then(|p| p.on_delta).map(|delta| {
                on.iter()
                    .map(|iv| {
                        let a = iv.start_ms.max(d.day_start_ms);
                        let b = iv.end_ms.min(d.day_start_ms + DAY).min(now);
                        (b - a).max(0) as f64 / 1000.0 * delta * f64::from(iv.level) / 100.0 / 1e6
                    })
                    .sum::<f64>()
            });
            let natural = match (dli[i], artificial) {
                (Some(total), Some(a)) if covered[i] >= 20.0 => Some((total - a).max(0.0)),
                _ => None,
            };
            let energy = measured[i].unwrap_or(d.estimated_wh);
            json!({
                "date": timestamp(d.day_start_ms),
                "on_hours": d.on_ms as f64 / 3.6e6,
                "longest_on_hours": d.longest_on_ms as f64 / 3.6e6,
                "dark_hours": d.dark_ms as f64 / 3.6e6,
                "switches_on": d.switches_on,
                "estimated_wh": nominal.map(|_| d.estimated_wh),
                "measured_wh": measured[i],
                "cost": price.as_ref().map(|(p, _)| energy / 1000.0 * p),
                "dli_measured": dli[i],
                "dli_covered_hours": covered[i],
                "dli_artificial": artificial,
                "dli_natural": natural,
                "fixed_schedule_wh": reference.zip(nominal).map(|(ms, w)| ms as f64 / 3.6e6 * w),
            })
        })
        .collect();
    let sum = |key: &str| -> Option<f64> {
        let v: Vec<f64> = days_json.iter().filter_map(|d| d[key].as_f64()).collect();
        (!v.is_empty()).then(|| v.iter().sum())
    };
    let estimated = sum("estimated_wh");
    let measured_total = sum("measured_wh");
    let fixed = sum("fixed_schedule_wh");
    let used = measured_total.or(estimated);
    let dli_mean = {
        let v: Vec<f64> = dli.iter().flatten().copied().collect();
        (!v.is_empty()).then(|| v.iter().sum::<f64>() / v.len() as f64)
    };
    let switches: Vec<Value> = changes
        .iter()
        .filter(|c| c.0 > from)
        .map(|c| json!({"at": timestamp(c.0), "level": c.1}))
        .collect();
    let events: Vec<Value> = match &lamp.node_id {
        Some(node) => sqlx::query(
            "SELECT kind,severity,detail_json,occurred_at FROM node_events WHERE node_id=? AND occurred_at>=?
             AND kind IN ('light_not_confirmed','light_verified','light_limit')
             AND json_extract(detail_json,'$.equipment_id')=? ORDER BY occurred_at DESC LIMIT 200",
        )
        .bind(node)
        .bind(from)
        .bind(&id)
        .fetch_all(state.db.pool())
        .await
        .unwrap_or_default()
        .iter()
        .map(|r| {
            json!({
                "kind": r.get::<String, _>("kind"), "severity": r.get::<String, _>("severity"),
                "at": timestamp(r.get("occurred_at")),
                "detail": r.get::<Option<String>, _>("detail_json").and_then(|t| serde_json::from_str::<Value>(&t).ok()),
            })
        })
        .collect(),
        None => Vec::new(),
    };
    Json(json!({
        "equipment_id": id, "period": q.period.as_deref().unwrap_or("week"),
        "from": timestamp(from), "to": timestamp(now),
        "nominal_w": nominal,
        "days": days_json,
        "totals": {
            "on_hours": per_day.iter().map(|d| d.on_ms).sum::<i64>() as f64 / 3.6e6,
            "estimated_wh": estimated, "measured_wh": measured_total,
            "cost": price.as_ref().zip(used).map(|((p, _), wh)| wh / 1000.0 * p),
            "currency": price.as_ref().map(|(_, c)| c.clone()),
            "fixed_schedule_wh": fixed,
            "saved_wh": fixed.zip(used).map(|(f, u)| f - u),
            "dli_measured_mean": dli_mean,
        },
        "switches": switches,
        "events": events,
        "notes": {
            "estimated": "nominal power times level times on-time",
            "measured": "integral of the linked power monitor",
            "dli": "PAR sensor only; lux is never converted to PPFD",
            "natural": "measured minus the lamp's calibrated share, where at least 20 h of the day are covered",
            "savings": "against the lamp's own fixed schedule, where one is set",
        },
    }))
    .into_response()
}

// ------------------------------------------------------- plant targets

/// The catalog entry of a plant: the one applied, else the one whose
/// scientific name is the plant's species. Only shown; nothing is applied.
async fn suggestion(state: &ApiState, plant: &str) -> Option<light::Suggestion> {
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT applied_preset_id, species FROM plants WHERE plant_id=?")
            .bind(plant)
            .fetch_optional(state.db.pool())
            .await
            .ok()
            .flatten();
    let (preset, species) = row?;
    let catalogue = rhizo_domain::preset::catalogue::catalogue();
    let p = catalogue
        .presets
        .iter()
        .find(|p| Some(&p.preset_id) == preset.as_ref())
        .or_else(|| {
            let s = species?.trim().to_lowercase();
            catalogue
                .presets
                .iter()
                .find(|p| p.scientific_name.to_lowercase() == s)
        })?;
    light::suggest(p, &catalogue.light_scales)
}

/// `GET /plants/{id}/lighting`.
pub async fn plant_get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let known: Option<i64> =
        match sqlx::query_scalar("SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(k) => k,
            Err(_) => return storage_error(),
        };
    if known.is_none() {
        return error(StatusCode::NOT_FOUND, "plant_not_found", "unknown plant");
    }
    let stored: Option<(String, String, String, Option<i64>)> = match sqlx::query_as(
        "SELECT targets_json, confidence, sources_json, confirmed_at FROM plant_lighting WHERE plant_id=?",
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await
    {
        Ok(s) => s,
        Err(_) => return storage_error(),
    };
    let suggested = suggestion(&state, &id).await;
    Json(json!({
        "plant_id": id,
        "stored": stored.as_ref().map(|(t, c, s, at)| json!({
            "targets": serde_json::from_str::<Value>(t).unwrap_or_default(), "confidence": c,
            "sources": serde_json::from_str::<Value>(s).unwrap_or_default(),
            "confirmed_at": at.map(timestamp),
        })),
        "suggested": suggested,
        "notes": "DLI bands come only from a source's chart; Purdue's are for greenhouse production. PPFD comes from a source's own light scale. Nothing is converted from foot-candles.",
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantLightingBody {
    targets: LightingTargets,
    /// Whether these are the catalog's figures unchanged.
    #[serde(default)]
    from_catalog: bool,
    /// The owner's confirmation; only confirmed targets drive Adaptive Eco.
    #[serde(default)]
    confirm: bool,
}

/// `PUT /plants/{id}/lighting`.
pub async fn plant_put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<PlantLightingBody>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let known: Option<i64> =
        match sqlx::query_scalar("SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(k) => k,
            Err(_) => return storage_error(),
        };
    if known.is_none() {
        return error(StatusCode::NOT_FOUND, "plant_not_found", "unknown plant");
    }
    if let Err(message) = body.targets.validate() {
        return error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_targets", message);
    }
    let suggested = suggestion(&state, &id).await;
    let (confidence, sources) = match &suggested {
        Some(s) if body.from_catalog && s.targets == body.targets => {
            (s.confidence, json!(s.sources))
        }
        Some(_) if body.from_catalog => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_targets",
                "these are not the catalog's figures; send them without from_catalog",
            );
        }
        _ => (Confidence::Owner, json!([])),
    };
    let confidence = serde_json::to_value(confidence)
        .ok()
        .and_then(|v| v.as_str().map(str::to_owned))
        .unwrap_or_else(|| "owner".into());
    let done = sqlx::query(
        "INSERT INTO plant_lighting(plant_id,targets_json,confidence,sources_json,confirmed_at,updated_at) VALUES(?,?,?,?,?,?)
         ON CONFLICT(plant_id) DO UPDATE SET targets_json=excluded.targets_json,confidence=excluded.confidence,sources_json=excluded.sources_json,confirmed_at=excluded.confirmed_at,updated_at=excluded.updated_at",
    )
    .bind(&id)
    .bind(json!(body.targets).to_string())
    .bind(&confidence)
    .bind(sources.to_string())
    .bind(body.confirm.then_some(now))
    .bind(now)
    .execute(state.db.pool())
    .await;
    if done.is_err() {
        return storage_error();
    }
    plant_get(State(state), Path(id)).await
}

// --------------------------------------------------------------- tariff

/// `GET /energy/tariff`.
pub async fn tariff_get(State(state): State<ApiState>) -> Response {
    Json(json!({"tariff": tariff(&state).await.map(|(p, c)| json!({"price_per_kwh": p, "currency": c}))})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TariffBody {
    price_per_kwh: f64,
    currency: String,
}

/// `PUT /energy/tariff`.
pub async fn tariff_put(State(state): State<ApiState>, Json(body): Json<TariffBody>) -> Response {
    if !(body.price_per_kwh.is_finite() && (0.0..=100.0).contains(&body.price_per_kwh)) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_tariff",
            "price_per_kwh must be 0-100",
        );
    }
    let currency = body.currency.trim().to_uppercase();
    if currency.is_empty()
        || currency.len() > 8
        || !currency.chars().all(|c| c.is_ascii_alphabetic())
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_tariff",
            "currency is a code such as EUR",
        );
    }
    let now = state.clock.now().timestamp_millis();
    if sqlx::query("INSERT INTO energy_tariff(singleton,price_per_kwh,currency,updated_at) VALUES(1,?,?,?) ON CONFLICT(singleton) DO UPDATE SET price_per_kwh=excluded.price_per_kwh,currency=excluded.currency,updated_at=excluded.updated_at")
        .bind(body.price_per_kwh)
        .bind(&currency)
        .bind(now)
        .execute(state.db.pool())
        .await
        .is_err()
    {
        return storage_error();
    }
    tariff_get(State(state)).await
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::{TestApi, base};
    use serde_json::{Value, json};

    async fn node_with_light(api: &TestApi) {
        let mut status: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        status["data"]["capabilities"]["actuators"] = json!([
            {"actuator_id": "pump-0", "kind": "irrigation_pump", "present": true, "healthy": true},
            {"actuator_id": "light-1", "kind": "grow_light", "present": true, "healthy": true}
        ]);
        let status =
            rhizo_mqtt_contract::Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
                status.to_string().as_bytes(),
            )
            .unwrap();
        rhizo_storage::repo::ingest::persist_status(&api.db, &status, base().timestamp_millis())
            .await
            .unwrap();
    }

    async fn reading(api: &TestApi, at: i64, point: &str, kind: &str, value: f64) {
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01',?,?,?,?,'x','ok',?,?,'live')")
            .bind(if kind == "ppfd" { "par-10" } else { "out-light-1" })
            .bind(point)
            .bind(kind)
            .bind(value)
            .bind(at)
            .bind(uuid::Uuid::new_v4().to_string())
            .execute(api.db.pool())
            .await
            .unwrap();
    }

    /// PPFD every minute over the last `minutes`, ending now.
    async fn ppfd(api: &TestApi, minutes: i64, value: f64) {
        let now = api.clock.now().timestamp_millis();
        for m in (0..minutes).rev() {
            reading(api, now - m * 60_000, "canopy", "ppfd", value).await;
        }
    }

    fn lights(api: &TestApi) -> Vec<u64> {
        api.transport
            .commands()
            .into_iter()
            .filter(|m| m.topic.ends_with("/commands/light"))
            .map(|m| {
                serde_json::from_slice::<Value>(&m.payload).unwrap()["data"]["output_percent"]
                    .as_u64()
                    .unwrap()
            })
            .collect()
    }

    async fn lamp(api: &TestApi) -> String {
        node_with_light(api).await;
        api.plant("p1").await;
        let (code, piece) = api
            .json(
                "POST",
                "/api/v1/equipment",
                json!({"name": "COP20FS left", "category": "grow_light", "manufacturer": "Secret Jardin",
                       "model": "COP20FS", "specs": {"power_w": 18.7, "dimmable": false, "spectrum": "full spectrum"},
                       "plant_ids": ["p1"]}),
            )
            .await;
        assert_eq!(code, 201, "{piece}");
        piece["equipment_id"].as_str().unwrap().to_owned()
    }

    fn setup(strategy: &str, confirm: bool) -> Value {
        json!({"integration": "controlled", "lamp_type": "led_bar", "control_methods": ["on_off"],
               "node_id": "node-01", "actuator_id": "light-1", "strategy": strategy,
               "confirm_adaptive": confirm, "day_start": "06:00",
               "sensors": [{"node_id": "node-01", "sensor_id": "par-10", "point": "canopy", "kind": "ppfd"}]})
    }

    async fn pass(api: &TestApi) {
        crate::lighting::pass(&api.commander, api.clock.now()).await;
    }

    /// `minutes` of a running Hub: a PPFD reading (if given) and a pass each
    /// minute, so leases are renewed as the 15 s pass does.
    async fn tick(api: &TestApi, minutes: i64, value: Option<f64>) {
        for _ in 0..minutes {
            api.clock.advance(chrono::Duration::minutes(1));
            if let Some(v) = value {
                reading(api, api.clock.now().timestamp_millis(), "canopy", "ppfd", v).await;
            }
            pass(api).await;
        }
    }

    #[tokio::test]
    async fn adaptive_eco_needs_consent_and_targets_then_follows_daylight_with_hysteresis() {
        let api = TestApi::start().await;
        let id = lamp(&api).await;
        let url = format!("/api/v1/grow-lights/{id}");
        let (code, body) = api.json("PUT", &url, setup("adaptive_eco", false)).await;
        assert_eq!(
            (code.as_u16(), body["error"]["code"].as_str()),
            (409, Some("adaptive_needs_confirmation")),
            "{body}"
        );
        let (code, body) = api.json("PUT", &url, setup("adaptive_eco", true)).await;
        assert_eq!(
            body["error"]["code"], "adaptive_needs_targets",
            "{code} {body}"
        );
        let targets = json!({"dli_min": 8.0, "ppfd_min": 100.0, "photoperiod_max_h": 16.0, "min_dark_h": 8.0});
        let (code, body) = api
            .json(
                "PUT",
                "/api/v1/plants/p1/lighting",
                json!({"targets": targets, "confirm": true}),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(body["stored"]["confidence"], "owner");
        assert!(
            lights(&api).is_empty(),
            "nothing was switched before the owner's yes"
        );

        // No readings yet: the bounded fallback (06:00-18:00) lights it at noon.
        let (code, body) = api.json("PUT", &url, setup("adaptive_eco", true)).await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(
            body["eco"]["decision"]["reason"], "fallback_schedule",
            "{body}"
        );
        assert_eq!(lights(&api), [100]);

        // Calibrate: dark 150, lit 390, so the lamp adds 240.
        ppfd(&api, 5, 150.0).await;
        let (code, body) = api
            .json(
                "POST",
                &format!("{url}/calibration"),
                json!({"step": "off"}),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        sqlx::query("DELETE FROM measurements")
            .execute(api.db.pool())
            .await
            .unwrap();
        tick(&api, 5, Some(390.0)).await;
        let (_, body) = api
            .json("POST", &format!("{url}/calibration"), json!({"step": "on"}))
            .await;
        assert_eq!(body["sensors"][0]["on_delta"], 240.0, "{body}");
        tick(&api, 8, Some(390.0)).await;
        assert_eq!(
            lights(&api).last(),
            Some(&100),
            "150 of daylight is not enough"
        );

        // The sun brings 400 under the lamp: off.
        tick(&api, 2, Some(640.0)).await;
        assert_eq!(lights(&api).last(), Some(&0), "{:?}", lights(&api));
        let (_, body) = api.get(&url).await;
        assert_eq!(
            body["eco"]["decision"]["reason"], "natural_light_enough",
            "{body}"
        );
        // A cloud a few minutes later does not switch it straight back on.
        tick(&api, 3, Some(60.0)).await;
        assert_eq!(lights(&api).last(), Some(&0));
        let (_, body) = api.get(&url).await;
        assert_eq!(
            body["eco"]["decision"]["reason"], "holding_switch_interval",
            "{body}"
        );

        // The run is a band on the light charts.
        let (_, timeline) = api.get("/api/v1/nodes/node-01/timeline?minutes=120").await;
        let run = timeline["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["type"] == "light_run")
            .cloned()
            .unwrap_or_else(|| panic!("{timeline}"));
        assert!(
            run["end"].is_string()
                && run["quantities"]
                    .as_array()
                    .unwrap()
                    .contains(&json!("ppfd")),
            "{run}"
        );
        let (code, stats) = api.get(&format!("{url}/stats?period=day")).await;
        assert_eq!(code, 200, "{stats}");
        let on = stats["days"][0]["on_hours"].as_f64().unwrap();
        assert!(on > 0.2 && on < 0.4, "{stats}");
        assert!((stats["totals"]["estimated_wh"].as_f64().unwrap() - on * 18.7).abs() < 1e-6);
        assert!(stats["days"][0]["dli_measured"].as_f64().unwrap() > 0.0);
        assert!(
            api.transport
                .commands()
                .iter()
                .all(|m| !m.topic.ends_with("/commands/water"))
        );
    }

    #[tokio::test]
    async fn hub_limits_turn_a_lamp_off_and_a_missing_light_warns_without_blaming_one_part() {
        let api = TestApi::start().await;
        let id = lamp(&api).await;
        let url = format!("/api/v1/grow-lights/{id}");
        let mut body = setup("manual", false);
        body["limits"] = json!({"max_on_minutes": 30});
        let (code, b) = api.json("PUT", &url, body).await;
        assert_eq!(code, 200, "{b}");
        sqlx::query("UPDATE grow_light_sensors SET on_delta=240")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (code, _) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/lights/light-1",
                json!({"mode": "manual", "output_percent": 100}),
            )
            .await;
        assert_eq!(code, 200);
        assert_eq!(lights(&api), [100]);

        // The Node says it drives the lamp, but the PAR sensor sees nothing.
        tick(&api, 10, None).await;
        let now = api.clock.now().timestamp_millis();
        for m in 0..10 {
            reading(&api, now - m * 60_000, "light-1", "light_output", 100.0).await;
        }
        ppfd(&api, 10, 12.0).await;
        crate::grow_lights::verify_pass(&api.db, now).await;
        let (_, view) = api.get(&url).await;
        assert_eq!(view["verification"]["status"], "not_confirmed", "{view}");
        let causes = view["verification"]["detail"]["causes"].as_array().unwrap();
        assert!(causes.len() >= 4, "no single part is blamed: {causes:?}");
        let warned: i64 =
            sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='light_not_confirmed'")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
        assert_eq!(warned, 1);
        crate::grow_lights::verify_pass(&api.db, now + 60_000).await;
        let again: i64 =
            sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='light_not_confirmed'")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
        assert_eq!(again, 1, "one warning, not one a minute");

        // 30 minutes on: the Hub limit turns it off even in manual mode.
        tick(&api, 21, None).await;
        assert_eq!(lights(&api).last(), Some(&0), "{:?}", lights(&api));
        let limited: i64 =
            sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='light_limit'")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
        assert_eq!(limited, 1);
        tick(&api, 2, None).await;
        assert_eq!(
            lights(&api).last(),
            Some(&0),
            "it stays off: {:?}",
            lights(&api)
        );
        let (_, view) = api.get(&url).await;
        assert_eq!(view["channel_mode"], "off");
    }

    /// The task itself, not only one pass: its first check must not overflow.
    #[tokio::test]
    async fn the_light_task_runs_its_passes_and_stops_cleanly() {
        let api = TestApi::start().await;
        lamp(&api).await;
        let (stop, stopped) = tokio::sync::watch::channel(false);
        let clock: std::sync::Arc<dyn rhizo_domain::Clock> = api.clock.clone();
        let task = tokio::spawn(crate::lighting::run(
            api.commander.clone(),
            clock,
            std::time::Duration::from_millis(5),
            stopped,
        ));
        tokio::time::sleep(std::time::Duration::from_millis(40)).await;
        stop.send(true).unwrap();
        assert_eq!(task.await.unwrap(), Ok(()));
    }

    #[tokio::test]
    async fn setups_are_checked_and_the_catalog_suggests_targets_with_sources() {
        let api = TestApi::start().await;
        let id = lamp(&api).await;
        let url = format!("/api/v1/grow-lights/{id}");
        for (patch, why) in [
            (json!({"actuator_id": "pump-0"}), "a pump is not a light"),
            (
                json!({"strategy": "scheduled", "schedule": {"on": "06:00", "off": "22:00", "output_percent": 50}}),
                "not dimmable",
            ),
            (
                json!({"integration": "monitored", "strategy": "adaptive_eco"}),
                "adaptive needs control",
            ),
            (
                json!({"sensors": [{"node_id": "node-01", "sensor_id": "x", "point": "p", "kind": "soil_moisture"}]}),
                "kind",
            ),
        ] {
            let mut body = setup("manual", false);
            for (k, v) in patch.as_object().unwrap() {
                body[k] = v.clone();
            }
            let (code, b) = api.json("PUT", &url, body).await;
            assert!(code.is_client_error(), "{why}: {b}");
        }
        // A lamp a person switches still has a page, without control.
        let (code, b) = api
            .json(
                "PUT",
                &url,
                json!({"integration": "manual", "strategy": "manual"}),
            )
            .await;
        assert_eq!(code, 200, "{b}");
        let (_, list) = api.get("/api/v1/grow-lights?plant_id=p1").await;
        assert_eq!(list["grow_lights"][0]["integration"], "manual");
        assert!(api.transport.commands().is_empty());

        // A tomato from the catalog gets Purdue's greenhouse band, with its source.
        let catalogue = rhizo_domain::preset::catalogue::catalogue();
        assert!(
            catalogue
                .presets
                .iter()
                .any(|p| p.preset_id == "solanum-lycopersicum")
        );
        sqlx::query(
            "UPDATE plants SET applied_preset_id='solanum-lycopersicum' WHERE plant_id='p1'",
        )
        .execute(api.db.pool())
        .await
        .unwrap();
        let (_, body) = api.get("/api/v1/plants/p1/lighting").await;
        assert_eq!(body["suggested"]["targets"]["dli_min"], 14.0, "{body}");
        assert!(
            body["stored"].is_null(),
            "nothing is stored until the owner saves"
        );
        let targets = body["suggested"]["targets"].clone();
        let (_, saved) = api
            .json(
                "PUT",
                "/api/v1/plants/p1/lighting",
                json!({"targets": targets, "from_catalog": true}),
            )
            .await;
        assert_eq!(saved["stored"]["confidence"], "source");
        assert!(saved["stored"]["confirmed_at"].is_null());
        let (code, _) = api
            .json(
                "PUT",
                "/api/v1/energy/tariff",
                json!({"price_per_kwh": 0.32, "currency": "eur"}),
            )
            .await;
        assert_eq!(code, 200);
        let (_, t) = api.get("/api/v1/energy/tariff").await;
        assert_eq!(t["tariff"]["currency"], "EUR");
    }
}
