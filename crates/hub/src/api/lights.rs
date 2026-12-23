//! Grow lights and the derived environment of a Node.
//!
//! `GET /nodes/{id}/lights` lists every declared `grow_light` with its
//! settings and last command. `PUT /nodes/{id}/lights/{actuator_id}` sets
//! off, a manual level or a daily schedule and applies it at once.
//! `GET /nodes/{id}/environment` derives VPD, DLI and energy from stored
//! readings ([`rhizo_domain::environment`]).
//!
//! Only declared grow lights can be addressed. A pump or any other actuator is
//! refused, so this API is never a path to irrigation.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::Row as _;

use super::ApiState;
use super::support::{error, storage_error};
use crate::lighting::{self, Channel, Mode, Schedule};

/// Declared grow lights of a Node, or `None` for an unknown Node.
async fn declared(state: &ApiState, id: &str) -> Result<Option<Vec<String>>, sqlx::Error> {
    let known: Option<String> = sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
        .bind(id)
        .fetch_optional(state.db.pool())
        .await?;
    if known.is_none() {
        return Ok(None);
    }
    let lights: Vec<String> = sqlx::query_scalar(
        "SELECT capability_id FROM node_capabilities WHERE node_id=? AND class='actuator' AND kinds_json LIKE '%\"grow_light\"%' ORDER BY capability_id",
    )
    .bind(id)
    .fetch_all(state.db.pool())
    .await?;
    Ok(Some(lights))
}

fn hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

fn parse_hhmm(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60 && m.to_string().len() <= 2).then_some(h * 60 + m)
}

fn view(c: &Channel, now_ms: i64, measured: Option<f64>) -> serde_json::Value {
    serde_json::json!({
        "actuator_id": c.actuator_id,
        "mode": c.mode,
        "manual_output_percent": c.manual_output,
        "manual_until": c.manual_until.map(crate::api::support::timestamp),
        "schedule": c.schedule.map(|s| serde_json::json!({
            "on": hhmm(s.on_minute), "off": hhmm(s.off_minute),
            "output_percent": s.output_percent, "utc_offset_minutes": s.utc_offset_minutes,
        })),
        "desired_output_percent": lighting::desired(c, now_ms),
        "last_sent_output_percent": c.last_sent_output,
        "last_sent_at": c.last_sent_at.map(crate::api::support::timestamp),
        "measured_output_percent": measured,
        "lease_seconds": lighting::LEASE_SECONDS,
    })
}

async fn measured_output(state: &ApiState, id: &str, light: &str) -> Option<f64> {
    sqlx::query_scalar(
        "SELECT value_num FROM measurements WHERE node_id=? AND point=? AND kind='light_output' AND value_num IS NOT NULL ORDER BY received_at DESC LIMIT 1",
    )
    .bind(id)
    .bind(light)
    .fetch_optional(state.db.pool())
    .await
    .ok()
    .flatten()
}

fn unconfigured(node_id: &str, actuator_id: &str) -> Channel {
    Channel {
        node_id: node_id.into(),
        actuator_id: actuator_id.into(),
        mode: Mode::Off,
        manual_output: 0,
        manual_until: None,
        schedule: None,
        last_sent_output: None,
        last_sent_at: None,
    }
}

/// `GET /nodes/{id}/lights`.
pub async fn list(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let lights = match declared(&state, &id).await {
        Ok(Some(lights)) => lights,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let now = state.clock.now().timestamp_millis();
    let mut out = Vec::new();
    for light in lights {
        let channel = match lighting::channel(&state.db, &id, &light).await {
            Ok(c) => c.unwrap_or_else(|| unconfigured(&id, &light)),
            Err(_) => return storage_error(),
        };
        let measured = measured_output(&state, &id, &light).await;
        out.push(view(&channel, now, measured));
    }
    Json(serde_json::json!({"node_id": id, "lights": out})).into_response()
}

/// Body of `PUT /nodes/{id}/lights/{actuator_id}`.
#[derive(Deserialize)]
pub struct LightRequest {
    mode: Mode,
    /// Manual level, 0-100.
    #[serde(default)]
    output_percent: Option<u8>,
    /// Manual level duration; absent holds until changed.
    #[serde(default)]
    minutes: Option<u32>,
    #[serde(default)]
    schedule: Option<ScheduleRequest>,
}

/// A schedule as `HH:MM` times.
#[derive(Deserialize)]
pub struct ScheduleRequest {
    on: String,
    off: String,
    output_percent: u8,
    #[serde(default)]
    utc_offset_minutes: i16,
}

/// `PUT /nodes/{id}/lights/{actuator_id}`.
pub async fn set(
    State(state): State<ApiState>,
    Path((id, light)): Path<(String, String)>,
    Json(body): Json<LightRequest>,
) -> Response {
    match declared(&state, &id).await {
        Ok(Some(lights)) if lights.contains(&light) => {}
        Ok(Some(_)) => {
            return error(
                StatusCode::NOT_FOUND,
                "light_not_declared",
                "the Node declares no grow light with this id",
            );
        }
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    if let Err(refusal) = super::hardware::require_command(&state.db, &id, "light").await {
        return *refusal;
    }
    let now = state.clock.now();
    let now_ms = now.timestamp_millis();
    let mut channel = match lighting::channel(&state.db, &id, &light).await {
        Ok(c) => c.unwrap_or_else(|| unconfigured(&id, &light)),
        Err(_) => return storage_error(),
    };
    let invalid = |message: &str| error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_light", message);
    if let Some(s) = body.schedule {
        let (Some(on), Some(off)) = (parse_hhmm(&s.on), parse_hhmm(&s.off)) else {
            return invalid("schedule times must be HH:MM");
        };
        let schedule = Schedule {
            on_minute: on,
            off_minute: off,
            output_percent: s.output_percent,
            utc_offset_minutes: s.utc_offset_minutes,
        };
        if let Err(message) = schedule.validate() {
            return invalid(message);
        }
        channel.schedule = Some(schedule);
    }
    match body.mode {
        Mode::Off => {}
        Mode::Manual => {
            let Some(level) = body.output_percent.filter(|l| *l <= 100) else {
                return invalid("manual mode needs output_percent 0-100");
            };
            channel.manual_output = level;
            channel.manual_until = match body.minutes {
                Some(0) | None => None,
                Some(m) if m <= 7 * 1440 => Some(now_ms + i64::from(m) * 60_000),
                Some(_) => return invalid("minutes must be at most 7 days"),
            };
        }
        // Adaptive Eco needs a lamp with confirmed plant targets and the
        // owner's yes: it is set on the grow light, not here.
        Mode::Adaptive => {
            return invalid("Adaptive Eco is set on the grow light (PUT /grow-lights/{id})");
        }
        Mode::Schedule if channel.schedule.is_none() => {
            return invalid("schedule mode needs a schedule");
        }
        Mode::Schedule => {}
    }
    channel.mode = body.mode;
    if lighting::save(&state.db, &channel, now_ms).await.is_err() {
        return storage_error();
    }
    let applied = match lighting::apply(&state.commander, &channel, now).await {
        Ok(_) => true,
        Err(crate::error::HubError::Mqtt(_)) => false,
        Err(_) => return storage_error(),
    };
    let stored = match lighting::channel(&state.db, &id, &light).await {
        Ok(Some(c)) => c,
        _ => return storage_error(),
    };
    let mut out = view(&stored, now_ms, measured_output(&state, &id, &light).await);
    out["sent"] = serde_json::json!(applied);
    let status = if applied {
        StatusCode::OK
    } else {
        StatusCode::ACCEPTED
    };
    (status, Json(out)).into_response()
}

/// Query of `GET /nodes/{id}/environment`.
#[derive(Deserialize)]
pub struct EnvironmentQuery {
    /// Offset of the local day used for "today", minutes from UTC.
    #[serde(default)]
    utc_offset_minutes: i16,
}

/// `GET /nodes/{id}/environment`.
///
/// Latest air temperature and humidity with VPD, PPFD with DLI for the last
/// 24 h and for the local day so far, and per-point power with energy over the
/// last 24 h. Only `ok` and `uncalibrated` readings with a value count. Gaps
/// longer than three telemetry intervals (at least 15 min) are not bridged, and
/// `covered_hours` says how much time the integral really spans.
pub async fn environment(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<EnvironmentQuery>,
) -> Response {
    let interval: Option<i64> =
        match sqlx::query_scalar("SELECT telemetry_interval_seconds FROM nodes WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(Some(i)) => Some(i),
            Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
            Err(_) => return storage_error(),
        };
    let max_gap_ms = (interval.unwrap_or(300) * 3 * 1000).max(15 * 60_000);
    let now = state.clock.now().timestamp_millis();
    let day_ms = 86_400_000;
    let offset_ms = i64::from(q.utc_offset_minutes.clamp(-720, 840)) * 60_000;
    let midnight = (now + offset_ms).div_euclid(day_ms) * day_ms - offset_ms;
    let rows = match sqlx::query(
        "SELECT sensor_id,point,kind,value_num,received_at FROM measurements
         WHERE node_id=? AND received_at>=? AND value_num IS NOT NULL AND quality IN ('ok','uncalibrated')
         AND kind IN ('ambient_temperature','ambient_humidity','ppfd','illuminance','load_voltage','load_current','load_power')
         ORDER BY received_at",
    )
    .bind(&id)
    .bind(now - day_ms)
    .fetch_all(state.db.pool())
    .await
    {
        Ok(rows) => rows,
        Err(_) => return storage_error(),
    };
    type Key = (Option<String>, String, String);
    let mut series: std::collections::BTreeMap<Key, Vec<(i64, f64)>> = Default::default();
    for r in &rows {
        let key = (r.get("sensor_id"), r.get("point"), r.get("kind"));
        series
            .entry(key)
            .or_default()
            .push((r.get("received_at"), r.get("value_num")));
    }
    let latest = |kind: &str| {
        series
            .iter()
            .filter(|((_, _, k), _)| k == kind)
            .filter_map(|((s, p, _), v)| v.last().map(|(t, x)| (s.clone(), p.clone(), *t, *x)))
            .collect::<Vec<_>>()
    };
    let hours = |ms: i64| ms as f64 / 3_600_000.0;
    let air: Vec<_> = latest("ambient_temperature")
        .into_iter()
        .map(|(sensor, point, t, temp)| {
            let rh = latest("ambient_humidity")
                .into_iter()
                .find(|(s, p, _, _)| *s == sensor && *p == point);
            serde_json::json!({
                "sensor_id": sensor, "point": point,
                "temperature_c": temp, "relative_humidity": rh.as_ref().map(|r| r.3),
                "vpd_kpa": rh.and_then(|r| rhizo_domain::environment::vpd_kpa(temp, r.3)),
                "at": crate::api::support::timestamp(t),
            })
        })
        .collect();
    let light: Vec<_> = series
        .iter()
        .filter(|((_, _, k), _)| k == "ppfd")
        .map(|((sensor, point, _), points)| {
            let today: Vec<_> = points.iter().copied().filter(|(t, _)| *t >= midnight).collect();
            let rolling = rhizo_domain::environment::dli_mol_m2(points, max_gap_ms);
            let day = rhizo_domain::environment::dli_mol_m2(&today, max_gap_ms);
            serde_json::json!({
                "sensor_id": sensor, "point": point,
                "ppfd_umol_m2_s": points.last().map(|p| p.1),
                "dli_24h_mol_m2": rolling.value_seconds, "covered_hours_24h": hours(rolling.covered_ms),
                "dli_today_mol_m2": day.value_seconds, "covered_hours_today": hours(day.covered_ms),
            })
        })
        .collect();
    let lux: Vec<_> = latest("illuminance")
        .into_iter()
        .map(|(s, p, t, v)| serde_json::json!({"sensor_id": s, "point": p, "lux": v, "at": crate::api::support::timestamp(t)}))
        .collect();
    let power: Vec<_> = series
        .iter()
        .filter(|((_, _, k), _)| k == "load_power")
        .map(|((sensor, point, _), points)| {
            let energy = rhizo_domain::environment::energy_wh(points, max_gap_ms);
            let value = |kind: &str| {
                series
                    .get(&(sensor.clone(), point.clone(), kind.to_owned()))
                    .and_then(|v| v.last().map(|p| p.1))
            };
            serde_json::json!({
                "sensor_id": sensor, "point": point,
                "voltage_v": value("load_voltage"), "current_a": value("load_current"),
                "power_w": points.last().map(|p| p.1),
                "energy_24h_wh": energy.value_seconds, "covered_hours_24h": hours(energy.covered_ms),
            })
        })
        .collect();
    Json(serde_json::json!({
        "node_id": id,
        "air": air, "light": light, "illuminance": lux, "power": power,
        "assumptions": {
            "vpd": "air VPD, FAO-56 saturation pressure, leaf temperature assumed equal to air temperature",
            "dli": "trapezoidal integral of PPFD; lux is never converted to PPFD",
            "max_gap_minutes": max_gap_ms / 60_000,
        },
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    async fn node_with_lights(api: &crate::api::testsupport::TestApi) {
        let mut status: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        status["data"]["capabilities"]["actuators"] = json!([
            {"actuator_id": "pump-0", "kind": "irrigation_pump", "present": true, "healthy": true},
            {"actuator_id": "light-1", "kind": "grow_light", "present": true, "healthy": true},
            {"actuator_id": "light-2", "kind": "grow_light", "present": true, "healthy": true}
        ]);
        let status =
            rhizo_mqtt_contract::Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
                status.to_string().as_bytes(),
            )
            .unwrap();
        let at = crate::api::testsupport::base().timestamp_millis();
        rhizo_storage::repo::ingest::persist_status(&api.db, &status, at)
            .await
            .unwrap();
    }

    fn light_commands(api: &crate::api::testsupport::TestApi) -> Vec<serde_json::Value> {
        api.transport
            .commands()
            .into_iter()
            .filter(|m| m.topic.ends_with("/commands/light"))
            .map(|m| {
                serde_json::from_slice::<serde_json::Value>(&m.payload).unwrap()["data"].clone()
            })
            .collect()
    }

    #[tokio::test]
    async fn manual_and_scheduled_lights_send_leased_commands_and_never_reach_the_pump() {
        let api = crate::api::testsupport::TestApi::start().await;
        node_with_lights(&api).await;
        let (code, body) = api.get("/api/v1/nodes/node-01/lights").await;
        assert_eq!(code, 200, "{body}");
        let ids: Vec<_> = body["lights"]
            .as_array()
            .unwrap()
            .iter()
            .map(|l| l["actuator_id"].clone())
            .collect();
        assert_eq!(ids, [json!("light-1"), json!("light-2")]);
        assert_eq!(body["lights"][0]["mode"], "off");

        let (code, body) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/lights/light-1",
                json!({"mode": "manual", "output_percent": 60}),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        let sent = light_commands(&api);
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0]["actuator_id"], "light-1");
        assert_eq!(sent[0]["output_percent"], 60);
        assert_eq!(sent[0]["lease_seconds"], crate::lighting::LEASE_SECONDS);

        // An always-on schedule window for light-2, independent of light-1.
        let (code, body) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/lights/light-2",
                json!({"mode": "schedule", "schedule": {"on": "00:00", "off": "23:59", "output_percent": 100}}),
            )
            .await;
        assert_eq!(code, 200, "{body}");
        assert_eq!(
            light_commands(&api).last().unwrap()["actuator_id"],
            "light-2"
        );

        // The pump and unknown ids are not lights.
        for target in ["pump-0", "light-9"] {
            let (code, _) = api
                .json(
                    "PUT",
                    &format!("/api/v1/nodes/node-01/lights/{target}"),
                    json!({"mode": "manual", "output_percent": 100}),
                )
                .await;
            assert_eq!(code, 404, "{target}");
        }
        let (code, _) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/lights/light-1",
                json!({"mode": "manual", "output_percent": 101}),
            )
            .await;
        assert_eq!(code, 422);
        assert!(
            api.transport
                .commands()
                .iter()
                .all(|m| !m.topic.ends_with("/commands/water"))
        );

        // Off is sent once, then nothing more.
        api.transport.clear();
        api.json(
            "PUT",
            "/api/v1/nodes/node-01/lights/light-1",
            json!({"mode": "off"}),
        )
        .await;
        assert_eq!(light_commands(&api)[0]["output_percent"], 0);
        api.clock.advance(chrono::Duration::seconds(61));
        crate::lighting::pass(&api.commander, api.clock.now()).await;
        let renewed = light_commands(&api);
        assert_eq!(
            renewed.len(),
            2,
            "light-2 renews, light-1 stays off: {renewed:?}"
        );
        assert_eq!(renewed[1]["actuator_id"], "light-2");
    }

    #[tokio::test]
    async fn environment_derives_vpd_dli_and_energy() {
        let api = crate::api::testsupport::TestApi::start().await;
        node_with_lights(&api).await;
        let base = crate::api::testsupport::base().timestamp_millis();
        for (minute, ppfd, power) in [(0, 200.0, 18.0), (5, 200.0, 18.0), (10, 200.0, 18.0)] {
            let at = base + minute * 60_000;
            for (point, kind, unit, value) in [
                ("canopy", "ppfd", "umol_m2_s", ppfd),
                ("air", "ambient_temperature", "celsius", 25.0),
                ("air", "ambient_humidity", "percent_rh", 60.0),
                ("light-1", "load_power", "watt", power),
            ] {
                sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) VALUES('node-01','s',?,?,?,?,'ok',?,?)")
                    .bind(point).bind(kind).bind(value).bind(unit).bind(at).bind(format!("b{minute}"))
                    .execute(api.db.pool()).await.unwrap();
            }
        }
        api.clock.advance(chrono::Duration::minutes(10));
        let (code, body) = api.get("/api/v1/nodes/node-01/environment").await;
        assert_eq!(code, 200, "{body}");
        let vpd = body["air"][0]["vpd_kpa"].as_f64().unwrap();
        assert!((vpd - 1.267).abs() < 0.001, "{vpd}");
        let dli = body["light"][0]["dli_24h_mol_m2"].as_f64().unwrap();
        assert!((dli - 0.12).abs() < 1e-9, "10 min at 200 µmol/m²/s: {dli}");
        let wh = body["power"][0]["energy_24h_wh"].as_f64().unwrap();
        assert!((wh - 3.0).abs() < 1e-9, "10 min at 18 W: {wh}");
        let (code, _) = api.get("/api/v1/nodes/unknown-node/environment").await;
        assert_eq!(code, 404);
    }
}
