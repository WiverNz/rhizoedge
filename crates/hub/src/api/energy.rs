//! Energy and autonomy (PRD 210).
//!
//! - `GET /energy`: every Node, its availability, profile, source, power and
//!   estimate.
//! - `GET /energy/profiles`: the presets, suggested intervals and the board
//!   capability matrix.
//! - `POST /energy/estimate`: the calculator, on the same model as the Nodes.
//! - `GET /nodes/{id}/energy`: one Node, with findings for every profile,
//!   history and wake statistics.
//! - `PUT /nodes/{id}/energy/profile`, `PUT /nodes/{id}/energy/source`.
//! - `POST|DELETE /nodes/{id}/maintenance`.
//!
//! Nothing here is a command. A profile is a retained configuration that a
//! sleeping Node takes at its next wake; the response says so.
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_domain::energy::{self as e, Profile, Settings, Source};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ApiState;
use super::support::{error, error_with, storage_error, timestamp};
use crate::energy::{self as hub, NodeView, Stored};

fn findings_json(f: &[e::Finding]) -> Value {
    json!(f)
}

/// The findings of every profile for a Node, with the presets' settings.
fn profile_table(
    view: &NodeView,
    source: Option<&Source>,
    custom: Option<&Settings>,
) -> Vec<Value> {
    e::PROFILES
        .iter()
        .filter_map(|p| {
            let s = p.preset().or_else(|| custom.copied())?;
            let found = e::check(&s, &view.facts, source);
            let est = e::estimate(&hub::model(view, &s), source, None);
            Some(json!({
                "profile": p, "settings": s, "findings": findings_json(&found),
                "allowed": e::allowed(&found, false), "allowed_with_warnings": e::allowed(&found, true),
                "daily_wh": est.daily_wh, "runtime_hours": est.runtime_hours, "confidence": est.confidence,
            }))
        })
        .collect()
}

async fn latest_power(state: &ApiState, view: &NodeView, source: Option<&Source>) -> Value {
    let Some(monitor) = source.and_then(|s| s.monitor.as_deref()) else {
        return Value::Null;
    };
    let rows: Vec<(String, f64, i64)> = sqlx::query_as(
        "SELECT kind,value_num,received_at FROM measurements WHERE id IN (SELECT max(id) FROM measurements
         WHERE node_id=? AND sensor_id=? AND kind IN ('load_voltage','load_current','load_power') AND quality='ok'
         AND value_num IS NOT NULL GROUP BY kind)",
    )
    .bind(&view.node_id)
    .bind(monitor)
    .fetch_all(state.db.pool())
    .await
    .unwrap_or_default();
    let get = |k: &str| rows.iter().find(|r| r.0 == k);
    json!({
        "monitor": monitor,
        "voltage_v": get("load_voltage").map(|r| r.1),
        "current_a": get("load_current").map(|r| r.1),
        "power_w": get("load_power").map(|r| r.1),
        "at": get("load_power").map(|r| timestamp(r.2)),
    })
}

async fn summary(
    state: &ApiState,
    view: &NodeView,
    stored: Option<&Stored>,
    now: i64,
) -> Result<Value, sqlx::Error> {
    let source = stored.and_then(|s| s.source.as_ref());
    let settings = stored.map_or_else(|| view.current_settings(), hub::in_force);
    let (est, percent) = hub::node_estimate(state.db.pool(), view, &settings, source, now).await?;
    let today = hub::day_energy(state.db.pool(), view, source, now).await?;
    let cycle =
        view.status.as_ref().and_then(|s| s.power.as_deref()).map(
            |p| json!({"wake_reason": p.wake_reason, "awake_ms": p.awake_ms, "cycle": p.cycle}),
        );
    let expected = match view.connectivity {
        crate::node::connectivity::State::SleepingExpected { expected_until } => {
            Some(expected_until)
        }
        _ => None,
    };
    Ok(json!({
        "node_id": view.node_id, "name": view.name, "simulated": view.simulated,
        "board": view.board, "chip": view.chip,
        "availability": view.availability(now),
        "connectivity": view.connectivity.api_name(),
        "last_seen": view.last_seen_at.map(timestamp),
        "expected_wake_at": expected.map(timestamp),
        "overdue_at": expected.and(view.overdue_at).map(timestamp),
        "power_mode": view.power_mode,
        "profile": stored.map(|s| s.profile),
        "settings": settings,
        "pending": view.pending(),
        "desired_config_version": view.desired_config_version,
        "applied_config_version": view.applied_config_version,
        "source": source,
        "energy_state": stored.map_or(e::EnergyState::Unknown, |s| s.energy_state),
        "power": latest_power(state, view, source).await,
        "gauge": hub::gauge::view(state.db.pool(), view, source, est.usable_wh.map(|r| r.typical), now).await?,
        "remaining_basis": if est.assumptions.contains(&hub::GAUGE_SHARE) { "gauge" } else if percent.is_some() { "accounting" } else { "none" },
        "today": today,
        "estimate": est,
        "remaining_percent": percent,
        "maintenance": stored.and_then(|s| s.maintenance).map(|m| json!({
            "requested_at": timestamp(m.requested_at), "minutes": m.minutes,
            "started_at": m.started_at.map(timestamp), "ends_at": m.ends_at().map(timestamp),
            "expires_at": timestamp(m.expires_at),
        })),
        "wake": cycle,
    }))
}

/// `GET /energy`.
pub async fn overview(State(state): State<ApiState>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let Ok(views) = hub::nodes(state.db.pool(), None, now).await else {
        return storage_error();
    };
    let mut out = Vec::new();
    for v in &views {
        let Ok(stored) = hub::stored(state.db.pool(), &v.node_id).await else {
            return storage_error();
        };
        match summary(&state, v, stored.as_ref(), now).await {
            Ok(s) => out.push(s),
            Err(_) => return storage_error(),
        }
    }
    let problems: Vec<Value> = match sqlx::query_as::<_, (String, String, Option<String>, i64)>(
        "SELECT kind,severity,node_id,first_at FROM alert_episodes WHERE resolved IS NULL
         AND (kind LIKE 'power.%' OR kind IN ('node.offline','node.wake_failures'))",
    )
    .fetch_all(state.db.pool())
    .await
    {
        Ok(rows) => rows
            .into_iter()
            .map(|(kind, severity, node, at)| json!({"kind": kind, "severity": severity, "node_id": node, "since": timestamp(at)}))
            .collect(),
        Err(_) => return storage_error(),
    };
    Json(json!({"nodes": out, "problems": problems})).into_response()
}

/// `GET /energy/batteries`: the battery profiles of the catalog, the gauge
/// modules and the findings of each pairing (ADR-036).
pub async fn batteries() -> Response {
    Json(hub::gauge::batteries()).into_response()
}

/// The profile list as `/energy/profiles` serves it, from any preset table
/// (MOD-06: a new row is all a new preset needs; `extension_tests` adds one).
pub(crate) fn presets_json(table: &[e::Preset]) -> Vec<Value> {
    table
        .iter()
        .map(|p| json!({"profile": p.id, "settings": p.settings}))
        .collect()
}

/// `GET /energy/profiles`.
pub async fn profiles() -> Response {
    Json(json!({
        "profiles": presets_json(e::PRESETS),
        "suggested_intervals": e::SUGGESTED_INTERVALS,
        "boards": e::BOARDS,
        "limits": {"min_interval_seconds": e::MIN_INTERVAL_SECONDS, "max_interval_seconds": e::MAX_INTERVAL_SECONDS},
    }))
    .into_response()
}

/// Body of `POST /energy/estimate`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EstimateBody {
    board: String,
    profile: Profile,
    #[serde(default)]
    settings: Option<Settings>,
    #[serde(default)]
    source: Option<Source>,
    /// Measured or own figures, mA at the supply, replacing the board model.
    #[serde(default)]
    awake_ma: Option<f64>,
    #[serde(default)]
    asleep_ma: Option<f64>,
    #[serde(default)]
    awake_seconds_per_wake: Option<f64>,
    #[serde(default)]
    peripherals: Vec<PeripheralBody>,
    #[serde(default)]
    used_wh: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
/// One peripheral of the calculator.
pub struct PeripheralBody {
    name: String,
    ma: f64,
    #[serde(default)]
    measured: bool,
}

fn sane(v: Option<f64>, max: f64) -> bool {
    v.is_none_or(|v| v.is_finite() && (0.0..=max).contains(&v))
}

/// `POST /energy/estimate`: the calculator.
pub async fn estimate(Json(body): Json<Value>) -> Response {
    let body: EstimateBody = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_estimate",
                &e.to_string(),
            );
        }
    };
    if let Some(src) = &body.source
        && let Err(field) = src.validate()
    {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_source",
            field,
            json!({"field": field}),
        );
    }
    if !sane(body.awake_ma, 5_000.0)
        || !sane(body.asleep_ma, 5_000.0)
        || !sane(body.awake_seconds_per_wake, 300.0)
        || !sane(body.used_wh, 100_000.0)
        || body.peripherals.len() > 16
        || body
            .peripherals
            .iter()
            .any(|p| !sane(Some(p.ma), 5_000.0) || p.name.chars().count() > 40)
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_estimate",
            "a figure is out of range",
        );
    }
    let run = |profile: Profile, settings: Settings| {
        let mut model = e::board_model(&body.board, &settings, Some(600));
        let own = |ma: f64| e::Draw {
            ma: e::Range::exact(ma),
            quality: e::Quality::Estimated,
        };
        if let Some(ma) = body.awake_ma {
            model.awake = own(ma);
        }
        if let Some(ma) = body.asleep_ma {
            model.asleep = own(ma);
        }
        if let Some(s) = body.awake_seconds_per_wake {
            model.awake_seconds_per_wake = e::Range::exact(s);
        }
        model.peripherals = body
            .peripherals
            .iter()
            .map(|p| {
                (
                    p.name.clone(),
                    e::Draw {
                        ma: e::Range::exact(p.ma),
                        quality: if p.measured {
                            e::Quality::Measured
                        } else {
                            e::Quality::Estimated
                        },
                    },
                )
            })
            .collect();
        let est = e::estimate(&model, body.source.as_ref(), body.used_wh);
        let contributions = json!({
            "awake_mah_per_day": model.awake.ma.typical * est.awake_share.typical * 24.0,
            "asleep_mah_per_day": if model.wake_interval_seconds.is_some() { model.asleep.ma.typical * (1.0 - est.awake_share.typical) * 24.0 } else { 0.0 },
            "peripherals": model.peripherals.iter().map(|(n, d)| json!({"name": n, "mah_per_day": d.ma.typical * 24.0})).collect::<Vec<_>>(),
            "supply_voltage": model.supply_voltage,
        });
        json!({"profile": profile, "settings": settings, "estimate": est, "contributions": contributions})
    };
    let chosen = match body.profile.preset().or(body.settings) {
        Some(s) => s,
        None => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "settings_required",
                "a custom profile needs settings",
            );
        }
    };
    let comparison: Vec<Value> = e::PROFILES
        .iter()
        .filter_map(|p| p.preset().map(|s| run(*p, s)))
        .collect();
    Json(json!({"result": run(body.profile, chosen), "comparison": comparison})).into_response()
}

async fn view_or_404(state: &ApiState, id: &str, now: i64) -> Result<NodeView, Response> {
    match hub::nodes(state.db.pool(), Some(id), now).await {
        Ok(mut v) => v
            .pop()
            .ok_or_else(|| error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node")),
        Err(_) => Err(storage_error()),
    }
}

/// `GET /nodes/{id}/energy`.
pub async fn node(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let view = match view_or_404(&state, &id, now).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(stored) = hub::stored(state.db.pool(), &id).await else {
        return storage_error();
    };
    let Ok(mut out) = summary(&state, &view, stored.as_ref(), now).await else {
        return storage_error();
    };
    let source = stored.as_ref().and_then(|s| s.source.as_ref());
    let custom = stored
        .as_ref()
        .filter(|s| s.profile == Profile::Custom)
        .map(|s| &s.settings);
    out["facts"] = json!(view.facts);
    out["profiles"] = json!(profile_table(&view, source, custom));
    let Ok(days) = hub::daily_energy(state.db.pool(), &view, source, now, 14).await else {
        return storage_error();
    };
    out["history"] = json!({"days": days});
    let events: Vec<(String, String, i64, String)> = sqlx::query_as(
        "SELECT kind,severity,occurred_at,data FROM observer_events WHERE node_id=? AND (kind LIKE 'power.%' OR kind LIKE 'node.%')
         ORDER BY occurred_at DESC LIMIT 30",
    )
    .bind(&id)
    .fetch_all(state.db.pool())
    .await
    .unwrap_or_default();
    out["events"] = json!(events.into_iter().map(|(k, s, t, d)| json!({
        "kind": k, "severity": s, "at": timestamp(t), "data": serde_json::from_str::<Value>(&d).unwrap_or(Value::Null),
    })).collect::<Vec<_>>());
    Json(out).into_response()
}

/// Body of `PUT /nodes/{id}/energy/profile`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProfileBody {
    profile: Profile,
    #[serde(default)]
    settings: Option<Settings>,
    #[serde(default)]
    accept_warnings: bool,
}

async fn save(
    state: &ApiState,
    id: &str,
    profile: Profile,
    settings: &Settings,
    source: Option<&Source>,
    now: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO node_power(node_id,profile,settings,source,updated_at) VALUES(?,?,?,?,?)
         ON CONFLICT(node_id) DO UPDATE SET profile=excluded.profile,settings=excluded.settings,
         source=coalesce(excluded.source,node_power.source),adaptive_changed_at=NULL,updated_at=excluded.updated_at",
    )
    .bind(id)
    .bind(profile.id())
    .bind(serde_json::to_string(settings).unwrap_or_default())
    .bind(source.map(|s| serde_json::to_string(s).unwrap_or_default()))
    .bind(now)
    .execute(state.db.pool())
    .await
    .map(|_| ())
}

/// `PUT /nodes/{id}/energy/profile`: checks the profile against the Node, its
/// actuators and its source, then publishes it as a retained configuration.
pub async fn put_profile(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let body: ProfileBody = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_profile",
                &e.to_string(),
            );
        }
    };
    let now_dt = state.clock.now();
    let now = now_dt.timestamp_millis();
    let view = match view_or_404(&state, &id, now).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(stored) = hub::stored(state.db.pool(), &id).await else {
        return storage_error();
    };
    let settings = match body.profile.preset().or(body.settings) {
        Some(s) => s,
        None => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "settings_required",
                "a custom profile needs settings",
            );
        }
    };
    let source = stored.as_ref().and_then(|s| s.source.as_ref());
    let found = e::check(&settings, &view.facts, source);
    if !e::allowed(&found, body.accept_warnings) {
        let refused = found.iter().any(|f| f.severity == e::Severity::Refuse);
        return error_with(
            StatusCode::CONFLICT,
            if refused {
                "profile_refused"
            } else {
                "profile_needs_confirmation"
            },
            "the profile does not fit this Node or its power source",
            json!({"findings": findings_json(&found)}),
        );
    }
    if stored.as_ref().is_some_and(|s| s.maintenance.is_some()) {
        return error(
            StatusCode::CONFLICT,
            "maintenance_active",
            "end maintenance first",
        );
    }
    if save(&state, &id, body.profile, &settings, None, now)
        .await
        .is_err()
    {
        return storage_error();
    }
    // Adaptive starts from its base interval and the state it has.
    let in_force = match hub::stored(state.db.pool(), &id).await {
        Ok(Some(s)) => hub::in_force(&s),
        _ => return storage_error(),
    };
    match hub::publish(&state.commander, &id, &in_force, now_dt).await {
        Ok(Ok(version)) => {
            hub::record_profile(state.db.pool(), &id, body.profile, now).await;
            let asleep = matches!(
                view.connectivity,
                crate::node::connectivity::State::SleepingExpected { .. }
            );
            (
                StatusCode::ACCEPTED,
                Json(json!({
                    "node_id": id, "profile": body.profile, "config_version": version,
                    "pump_enabled": false, "applies": if asleep { "at_next_wake" } else { "now" },
                    "findings": findings_json(&found),
                })),
            )
                .into_response()
        }
        Ok(Err(rejection)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            rejection.code(),
            &rejection.message(),
        ),
        Err(crate::error::HubError::Mqtt(_)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the profile could not be published to the broker",
        ),
        Err(_) => storage_error(),
    }
}

/// `PUT /nodes/{id}/energy/source`: describes the power source. Publishes
/// nothing; it changes estimates, warnings and the energy state only.
pub async fn put_source(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut source: Source = match serde_json::from_value(body) {
        Ok(s) => s,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_source",
                &e.to_string(),
            );
        }
    };
    // A battery profile fills what the owner left empty: capacity, cell
    // voltage, energy and the protection's cut-off as the lowest voltage.
    if let Some(id) = source.battery.clone() {
        let Some(b) = super::components::battery_profile(&id) else {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "unknown_battery",
                "no such battery profile in the catalog",
            );
        };
        if source.capacity_mah.is_none() {
            source.capacity_mah = b.capacity_mah;
        }
        if source.cell_voltage.is_none() {
            source.cell_voltage = Some(b.nominal_v);
        }
        // The rated energy belongs to the rated capacity only.
        if source.energy_wh.is_none() && source.capacity_mah == b.capacity_mah {
            source.energy_wh = b.energy_wh;
        }
        if source.min_voltage.is_none() {
            source.min_voltage = b.protection_cutoff_v.map(|v| v + 0.2);
        }
        if source.max_voltage.is_none() {
            source.max_voltage = Some(b.max_charge_v + 0.05);
        }
    }
    if let Err(field) = source.validate() {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_source",
            field,
            json!({"field": field}),
        );
    }
    let now = state.clock.now().timestamp_millis();
    let view = match view_or_404(&state, &id, now).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(stored) = hub::stored(state.db.pool(), &id).await else {
        return storage_error();
    };
    // A source on a Node without a profile records the profile as what it
    // runs now, as custom, and publishes nothing: the Node does not change.
    let (profile, settings) = stored
        .as_ref()
        .map_or((Profile::Custom, view.current_settings()), |s| {
            (s.profile, s.settings)
        });
    let text = serde_json::to_string(&source).unwrap_or_default();
    let done = if stored.is_some() {
        sqlx::query("UPDATE node_power SET source=?,updated_at=? WHERE node_id=?")
            .bind(text)
            .bind(now)
            .bind(&id)
            .execute(state.db.pool())
            .await
            .map(|_| ())
    } else {
        save(&state, &id, profile, &settings, Some(&source), now).await
    };
    if done.is_err() {
        return storage_error();
    }
    let findings = e::check(&settings, &view.facts, Some(&source));
    Json(json!({"node_id": id, "source": source, "findings": findings_json(&findings)}))
        .into_response()
}

/// Body of `POST /nodes/{id}/maintenance`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MaintenanceBody {
    minutes: u32,
}

/// `POST /nodes/{id}/maintenance`: keeps the Node awake and connected for a
/// bounded time from its next contact. It changes no safety setting and
/// does not enable a pump.
pub async fn start_maintenance(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let body: MaintenanceBody = match serde_json::from_value(body) {
        Ok(b) => b,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_maintenance",
                &e.to_string(),
            );
        }
    };
    if !(5..=240).contains(&body.minutes) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_maintenance",
            "between 5 and 240 minutes",
        );
    }
    let now_dt = state.clock.now();
    let now = now_dt.timestamp_millis();
    let view = match view_or_404(&state, &id, now).await {
        Ok(v) => v,
        Err(r) => return r,
    };
    let Ok(stored) = hub::stored(state.db.pool(), &id).await else {
        return storage_error();
    };
    let Some(stored) = stored else {
        return error(StatusCode::CONFLICT, "no_profile", "choose a profile first");
    };
    if stored.maintenance.is_some() {
        return error(
            StatusCode::CONFLICT,
            "maintenance_active",
            "maintenance is already requested",
        );
    }
    let wake = i64::from(view.wake_interval_seconds.unwrap_or(0)) * 1000;
    let expires = now + 2 * wake + hub::MAINTENANCE_WAIT_MS;
    match hub::publish(
        &state.commander,
        &id,
        &hub::maintenance_settings(&stored.settings),
        now_dt,
    )
    .await
    {
        Ok(Ok(version)) => {
            let ok = sqlx::query("UPDATE node_power SET maintenance_requested_at=?,maintenance_minutes=?,maintenance_started_at=NULL,maintenance_expires_at=?,updated_at=? WHERE node_id=?")
                .bind(now).bind(i64::from(body.minutes)).bind(expires).bind(now).bind(&id)
                .execute(state.db.pool()).await;
            if ok.is_err() {
                return storage_error();
            }
            hub::record_maintenance(
                state.db.pool(),
                &id,
                "requested",
                json!({"minutes": body.minutes}),
                now,
            )
            .await;
            let asleep = matches!(
                view.connectivity,
                crate::node::connectivity::State::SleepingExpected { .. }
            );
            (
                StatusCode::ACCEPTED,
                Json(json!({
                    "node_id": id, "config_version": version, "minutes": body.minutes,
                    "applies": if asleep { "at_next_wake" } else { "now" },
                    "expires_at": timestamp(expires), "pump_enabled": false,
                })),
            )
                .into_response()
        }
        Ok(Err(rejection)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            rejection.code(),
            &rejection.message(),
        ),
        Err(crate::error::HubError::Mqtt(_)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "not published",
        ),
        Err(_) => storage_error(),
    }
}

/// `DELETE /nodes/{id}/maintenance`: ends it now and restores the profile.
pub async fn end_maintenance(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now();
    let Ok(stored) = hub::stored(state.db.pool(), &id).await else {
        return storage_error();
    };
    let Some(stored) = stored.filter(|s| s.maintenance.is_some()) else {
        return error(
            StatusCode::NOT_FOUND,
            "no_maintenance",
            "no maintenance is requested",
        );
    };
    if hub::end_maintenance(&state.commander, &id, &stored, "cancelled", now)
        .await
        .is_err()
    {
        return storage_error();
    }
    match hub::stored(state.db.pool(), &id).await {
        Ok(Some(s)) if s.maintenance.is_none() => StatusCode::NO_CONTENT.into_response(),
        Ok(_) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the profile could not be published",
        ),
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use crate::api::testsupport::TestApi;
    use axum::http::StatusCode;
    use rhizo_mqtt_contract::payload::{NodeConfig, PowerMode};
    use serde_json::json;

    const BATTERY: &str = r#"{"boot_generation":1,"status":"online","hardware":{"manifest_version":1,"board":"devkitm1","chip":"esp32c3","power_modes":["always_on","battery"],"sleep_limits":{"max_sleep_seconds":3600,"min_awake_seconds_per_day":600,"awake_seconds_after_reset":600}}}"#;

    /// A monitoring Node: battery mode and sleep limits declared, no pump.
    async fn monitoring(api: &TestApi) {
        api.with_node().await;
        sqlx::query("UPDATE nodes SET applied_config_version=3,desired_config_version=3,telemetry_interval_seconds=60,status_json=?")
            .bind(BATTERY)
            .execute(api.db.pool())
            .await
            .unwrap();
        sqlx::query("DELETE FROM node_capabilities WHERE class='actuator'")
            .execute(api.db.pool())
            .await
            .unwrap();
        api.node_connected().await;
    }

    fn last_config(api: &TestApi) -> NodeConfig {
        let published = api.transport.published();
        let last = published.last().unwrap();
        assert!(last.retain, "a configuration is retained, never a command");
        rhizo_mqtt_contract::Envelope::<NodeConfig>::from_json(&last.payload)
            .unwrap()
            .data
    }

    #[tokio::test]
    async fn a_node_without_a_profile_is_left_alone() {
        let api = TestApi::start().await;
        monitoring(&api).await;
        let (status, v) = api.get("/api/v1/energy").await;
        assert_eq!(status, StatusCode::OK);
        let node = &v["nodes"][0];
        assert_eq!(node["profile"], serde_json::Value::Null);
        assert_eq!(node["availability"], "online");
        assert_eq!(
            node["power"],
            serde_json::Value::Null,
            "no monitor is no reading, not zero"
        );
        crate::energy::pass(&api.commander, api.clock.now())
            .await
            .unwrap();
        assert!(api.transport.published().is_empty());
    }

    #[tokio::test]
    async fn eco_needs_an_accepted_warning_for_an_unverified_power_bank() {
        let api = TestApi::start().await;
        monitoring(&api).await;
        let (status, _) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/energy/source",
                json!({"kind":"usb_power_bank","capacity_mah":10000.0}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            api.transport.published().is_empty(),
            "a source publishes nothing"
        );
        let path = "/api/v1/nodes/node-01/energy/profile";
        let (status, v) = api.json("PUT", path, json!({"profile":"eco"})).await;
        assert_eq!(status, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["error"]["code"], "profile_needs_confirmation", "{v}");
        assert!(api.transport.published().is_empty());
        let (status, v) = api
            .json("PUT", path, json!({"profile":"eco","accept_warnings":true}))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{v}");
        let config = last_config(&api);
        let power = config.power.unwrap();
        assert_eq!(power.mode, PowerMode::Battery);
        assert_eq!(power.wake_interval_seconds, Some(900));
        assert!(!config.pump.enabled);
        let (_, node) = api.get("/api/v1/nodes/node-01/energy").await;
        assert_eq!(node["profile"], "eco");
        assert_eq!(node["pending"], true, "the Node has not applied it yet");
        assert!(
            node["estimate"]["runtime_hours"]["typical"]
                .as_f64()
                .unwrap()
                > 24.0
        );
        assert_eq!(node["estimate"]["auto_off_risk"], true);
    }

    #[tokio::test]
    async fn a_pump_refuses_sleeping_profiles_and_a_power_bank_that_switches_off_refuses_eco() {
        let api = TestApi::start().await;
        api.with_node().await;
        sqlx::query("UPDATE nodes SET status_json=?")
            .bind(BATTERY)
            .execute(api.db.pool())
            .await
            .unwrap();
        let path = "/api/v1/nodes/node-01/energy/profile";
        let (status, v) = api
            .json(
                "PUT",
                path,
                json!({"profile":"ultra_low_power","accept_warnings":true}),
            )
            .await;
        assert_eq!(status, StatusCode::CONFLICT, "{v}");
        assert_eq!(v["error"]["code"], "profile_refused");
        assert!(api.transport.published().is_empty());
        let (status, _) = api.json("PUT", path, json!({"profile":"balanced"})).await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let config = last_config(&api);
        assert_eq!(config.power.unwrap().mode, PowerMode::AlwaysOn);
        assert_eq!(config.telemetry_interval_seconds, 60);

        let api = TestApi::start().await;
        monitoring(&api).await;
        api.json(
            "PUT",
            "/api/v1/nodes/node-01/energy/source",
            json!({"kind":"usb_power_bank","low_load":"auto_off","low_load_verified":true}),
        )
        .await;
        let (status, v) = api
            .json("PUT", path, json!({"profile":"eco","accept_warnings":true}))
            .await;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            v["error"]["details"]["findings"][0]["suggest"], "balanced",
            "{v}"
        );
    }

    #[tokio::test]
    async fn maintenance_starts_at_the_next_contact_and_restores_the_profile() {
        let api = TestApi::start().await;
        monitoring(&api).await;
        api.json(
            "PUT",
            "/api/v1/nodes/node-01/energy/source",
            json!({"kind":"usb_power_bank","low_load":"always_on","low_load_verified":true}),
        )
        .await;
        let (status, _) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/energy/profile",
                json!({"profile":"eco"}),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED);
        let eco_version = last_config(&api).config_version;
        sqlx::query("UPDATE nodes SET applied_config_version=?")
            .bind(i64::from(eco_version))
            .execute(api.db.pool())
            .await
            .unwrap();
        api.node_sleeping(900_000).await;
        let (status, v) = api
            .json(
                "POST",
                "/api/v1/nodes/node-01/maintenance",
                json!({"minutes":10}),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{v}");
        assert_eq!(v["applies"], "at_next_wake");
        let config = last_config(&api);
        assert_eq!(config.power.unwrap().mode, PowerMode::AlwaysOn);
        // Asleep: not started.
        crate::energy::pass(&api.commander, api.clock.now())
            .await
            .unwrap();
        let s = crate::energy::stored(api.db.pool(), "node-01")
            .await
            .unwrap()
            .unwrap();
        assert!(s.maintenance.unwrap().started_at.is_none());
        // The Node wakes and applies the always-on configuration.
        api.clock.advance(chrono::Duration::minutes(15));
        sqlx::query("UPDATE nodes SET connectivity_mode='connected',status='online',power_mode='always_on',last_seen_at=?,applied_config_version=?")
            .bind(api.clock.now().timestamp_millis())
            .bind(i64::from(config.config_version))
            .execute(api.db.pool())
            .await
            .unwrap();
        crate::energy::pass(&api.commander, api.clock.now())
            .await
            .unwrap();
        let s = crate::energy::stored(api.db.pool(), "node-01")
            .await
            .unwrap()
            .unwrap();
        assert!(s.maintenance.unwrap().started_at.is_some());
        let before = api.transport.published().len();
        api.clock.advance(chrono::Duration::minutes(11));
        crate::energy::pass(&api.commander, api.clock.now())
            .await
            .unwrap();
        assert_eq!(api.transport.published().len(), before + 1);
        let restored = last_config(&api);
        assert_eq!(restored.power.unwrap().mode, PowerMode::Battery);
        assert!(!restored.pump.enabled);
        let s = crate::energy::stored(api.db.pool(), "node-01")
            .await
            .unwrap()
            .unwrap();
        assert!(s.maintenance.is_none());
        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM observer_events WHERE kind LIKE 'power.%' ORDER BY occurred_at,rowid",
        )
        .fetch_all(api.db.pool())
        .await
        .unwrap();
        assert_eq!(
            kinds,
            [
                "power.profile_changed",
                "power.maintenance_requested",
                "power.maintenance_started",
                "power.maintenance_ended"
            ]
        );
    }

    #[tokio::test]
    async fn the_calculator_compares_profiles_in_wh() {
        let api = TestApi::start().await;
        let (status, v) = api
            .json(
                "POST",
                "/api/v1/energy/estimate",
                json!({"board":"devkitm1","profile":"eco","source":{"kind":"usb_power_bank","capacity_mah":10000.0}}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        assert_eq!(v["comparison"].as_array().unwrap().len(), 5);
        let usable = v["result"]["estimate"]["usable_wh"]["typical"]
            .as_f64()
            .unwrap();
        assert!((usable - 37.0 * 0.75).abs() < 1e-9, "Eco is a small load");
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/energy/estimate",
                json!({"board":"devkitm1","profile":"custom"}),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    }
    #[tokio::test]
    async fn wake_failures_and_low_energy_open_alerts_and_sleep_alone_does_not() {
        let api = TestApi::start().await;
        monitoring(&api).await;
        api.json(
            "PUT",
            "/api/v1/nodes/node-01/energy/source",
            json!({"kind":"usb_power_bank"}),
        )
        .await;
        let pool = api.db.pool();
        let now = api.clock.now().timestamp_millis();
        api.node_sleeping(900_000).await;
        crate::notify::pass(pool, now, true).await.unwrap();
        let open = |kind: &'static str| async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE kind=? AND resolved IS NULL)",
            )
            .bind(kind)
            .fetch_one(pool)
            .await
            .unwrap()
        };
        assert!(
            !open("node.offline").await,
            "an announced sleep is not an absence"
        );
        assert!(
            !open("power.energy_low").await,
            "unknown energy is not low energy"
        );
        let failing = BATTERY.replace(
            r#""status":"online","#,
            r#""status":"online","power":{"mode":"battery","cycle":{"wake_count":9,"failed_wakes":4,"failed_streak":4}},"#,
        );
        sqlx::query("UPDATE nodes SET status_json=?")
            .bind(failing)
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("UPDATE node_power SET energy_state='critical'")
            .execute(pool)
            .await
            .unwrap();
        crate::notify::pass(pool, now + 1, true).await.unwrap();
        assert!(open("node.wake_failures").await);
        assert!(open("power.energy_low").await);
        let severity: String =
            sqlx::query_scalar("SELECT severity FROM alert_episodes WHERE kind='power.energy_low'")
                .fetch_one(pool)
                .await
                .unwrap();
        assert_eq!(severity, "critical");
    }
}

#[cfg(test)]
#[path = "energy_gauge_tests.rs"]
mod gauge_tests;

#[cfg(test)]
mod profile_parity {
    /// MOD-06: the schema keeps no list of profiles (a new preset is one
    /// domain row); the API is what admits only the domain's.
    #[tokio::test]
    async fn the_schema_stores_any_profile_and_the_api_only_known_ones() {
        let api = crate::api::testsupport::TestApi::start().await;
        let insert = |id: &str| {
            sqlx::query(
                "INSERT INTO node_power(node_id,profile,settings,updated_at) VALUES(?,?,'{}',1)",
            )
            .bind(format!("n-{id}"))
            .bind(id.to_owned())
        };
        for p in rhizo_domain::energy::PROFILES {
            assert!(
                insert(p.id()).execute(api.db.pool()).await.is_ok(),
                "{}",
                p.id()
            );
        }
        assert!(insert("turbo").execute(api.db.pool()).await.is_ok());
        assert!(rhizo_domain::energy::Profile::parse("turbo").is_none());
    }
}
