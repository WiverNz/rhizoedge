//! `PUT /nodes/{id}/config` (M6-013), `http-api-boundaries.md` §2.3.
//!
//! Configuration is validated, versioned, and published **retained**, so a
//! Node that boots days later receives the current desired state with no
//! liveness tracking anywhere (ADR-011 layer L3).
//!
//! A configuration that violates a firmware hard limit is **rejected with 422**,
//! never clamped and published: an operator who is told "200 ml exceeds the
//! Node limit of 80 ml" learns the real limit while they are still paying
//! attention, and one whose value was silently reduced believes something false
//! about their system until an incident.

#![allow(missing_docs)]
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_mqtt_contract::payload::{PowerConfig, PowerMode, PumpConfig, SensorConfig, TankConfig};
use serde::Deserialize;

use super::ApiState;
use super::support::{error, error_with, storage_error};
use crate::control::config::{self, DesiredConfig};

/// The configuration body. `deny_unknown_fields` is doing real work here: a
/// smuggled `max_ml_per_run` is a 422 rather than a field the Node ignores.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConfigBody {
    pub telemetry_interval_seconds: u32,
    pub pump: PumpBody,
    pub tank: TankBody,
    #[serde(default)]
    pub sensors: SensorBody,
    #[serde(default)]
    pub power: Option<PowerBody>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PumpBody {
    pub ml_per_second: f64,
    pub enabled: bool,
    /// Can only shorten a run below the firmware maximum.
    #[serde(default)]
    pub run_limit_seconds: Option<u32>,
    #[serde(default)]
    pub cooldown_seconds: Option<u32>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TankBody {
    pub min_percent: f64,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct SensorBody {
    #[serde(default)]
    pub soil: bool,
    #[serde(default)]
    pub weight: bool,
    #[serde(default)]
    pub tank: bool,
    #[serde(default)]
    pub leak: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PowerBody {
    #[serde(default)]
    pub mode: Option<String>,
    #[serde(default)]
    pub wake_interval_seconds: Option<u32>,
    #[serde(default)]
    pub sensor_warmup_ms: Option<u32>,
    #[serde(default)]
    pub awake_budget_seconds: Option<u32>,
}

impl ConfigBody {
    fn desired(&self) -> DesiredConfig {
        DesiredConfig {
            telemetry_interval_seconds: self.telemetry_interval_seconds,
            pump: PumpConfig {
                ml_per_second: self.pump.ml_per_second as f32,
                enabled: self.pump.enabled,
                run_limit_seconds: self.pump.run_limit_seconds,
                cooldown_seconds: self.pump.cooldown_seconds,
            },
            tank: TankConfig {
                min_percent: self.tank.min_percent as f32,
            },
            sensors: SensorConfig {
                soil: self.sensors.soil,
                weight: self.sensors.weight,
                tank: self.sensors.tank,
                leak: self.sensors.leak,
            },
            power: self.power.as_ref().map(|power| PowerConfig {
                // An unrecognised mode resolves to always-on, never to battery:
                // sleeping is the branch that makes a Node unreachable, and
                // uncertainty must not take it (§5.7, SAFETY-012).
                mode: match power.mode.as_deref() {
                    Some("battery") => PowerMode::Battery,
                    Some("always_on") | None => PowerMode::AlwaysOn,
                    Some(_) => PowerMode::Unknown,
                },
                wake_interval_seconds: power.wake_interval_seconds,
                sensor_warmup_ms: power.sensor_warmup_ms,
                awake_budget_seconds: power.awake_budget_seconds,
            }),
            // A full configuration from a person leaves the peripherals alone.
            peripherals: None,
        }
    }
}

/// `POST /nodes/{id}/pump/stop`. Takes no body, so nothing can be wrong with it.
pub async fn stop_pump(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let known: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await;
    match known {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    match config::stop_pump(&state.commander, &id, state.clock.now()).await {
        Ok(version) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "node_id": id,
                "config_version": version,
                "pump_enabled": false,
            })),
        )
            .into_response(),
        Err(crate::error::HubError::Mqtt(_)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the stop could not be published to the broker",
        ),
        Err(_) => storage_error(),
    }
}

/// The whole body of `PUT /nodes/{id}/power`.
#[derive(Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum PowerChoice {
    AlwaysOn {},
    Battery { wake_interval_seconds: u32 },
}

/// `PUT /nodes/{id}/power`: switches periodic sleep on or off while the
/// Node runs. Unlike a full configuration it cannot enable a pump.
pub async fn put_power(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let (mode, wake_interval_seconds) = match serde_json::from_value(body) {
        Ok(PowerChoice::AlwaysOn {}) => (PowerMode::AlwaysOn, None),
        Ok(PowerChoice::Battery {
            wake_interval_seconds,
        }) => (PowerMode::Battery, Some(wake_interval_seconds)),
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_power",
                &e.to_string(),
            );
        }
    };
    let power = PowerConfig {
        mode,
        wake_interval_seconds,
        sensor_warmup_ms: None,
        awake_budget_seconds: None,
    };
    let known: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await;
    match known {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    if let Err(refusal) = super::hardware::require_sleep(&state.db, &id, Some(&power)).await {
        return *refusal;
    }
    changed(
        &id,
        config::set_power(&state.commander, &id, power, state.clock.now()).await,
    )
}

/// The answer to a change that leaves the pump disabled.
fn changed(
    id: &str,
    outcome: Result<Result<u32, config::ConfigRejection>, crate::error::HubError>,
) -> Response {
    match outcome {
        Ok(Ok(version)) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "node_id": id,
                "config_version": version,
                "pump_enabled": false,
            })),
        )
            .into_response(),
        Ok(Err(rejection)) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            rejection.code(),
            &rejection.message(),
        ),
        Err(crate::error::HubError::Mqtt(_)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the change could not be published to the broker",
        ),
        Err(_) => storage_error(),
    }
}

/// `PUT /nodes/{id}/telemetry-interval`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IntervalBody {
    seconds: u32,
}

/// Changes how often a Node reports. Like [`put_power`] it cannot enable a pump.
pub async fn put_interval(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<IntervalBody>,
) -> Response {
    let known: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await;
    match known {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    changed(
        &id,
        config::set_interval(&state.commander, &id, body.seconds, state.clock.now()).await,
    )
}

pub async fn put(
    State(state): State<ApiState>,
    arrived: Option<axum::Extension<crate::control::command::Arrival>>,
    Path(id): Path<String>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    // When the request reached the Hub, stamped by the outermost layer (the
    // router always adds it; without it, now).
    let arrival = arrived.map_or_else(|| state.commander.arrival(), |a| a.0);
    // The safety-limit check runs against the *raw* body, before typing, so a
    // field a future contract version might add cannot slip past by not being
    // in the struct.
    if let Err(rejection) = config::reject_safety_limits(&body) {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            rejection.code(),
            &rejection.message(),
            serde_json::json!({ "rule": rejection.code() }),
        );
    }
    let typed: ConfigBody = match serde_json::from_value(body) {
        Ok(value) => value,
        Err(e) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_config",
                &e.to_string(),
            );
        }
    };
    let known: Option<String> =
        match sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(value) => value,
            Err(_) => return storage_error(),
        };
    if known.is_none() {
        return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node");
    }

    if typed.pump.enabled && !state.commander.pump_released(&id) {
        return super::support::pump_not_released(&id);
    }

    // Reserved and published under the Node's configuration lock (MOD-11).
    let _held = state.commander.config_lock(&id).await;
    // A stop requested after this request arrived wins (review P0, P1): a
    // pump permission that waited, at the lock or anywhere before it, is not
    // sent after that stop.
    if typed.pump.enabled && state.commander.stopped_since(&id, arrival) {
        return error(
            StatusCode::CONFLICT,
            "stopped_meanwhile",
            "the pump was stopped while this configuration waited; send it again to enable the pump",
        );
    }
    let version = match config::next_version(&state.db, &id).await {
        Ok(version) => version,
        Err(_) => return storage_error(),
    };
    let mut config = match config::validate(&typed.desired(), version) {
        Ok(config) => config,
        Err(rejection) => {
            return error_with(
                StatusCode::UNPROCESSABLE_ENTITY,
                rejection.code(),
                &rejection.message(),
                serde_json::json!({ "rule": rejection.code() }),
            );
        }
    };
    if let Err(refusal) =
        super::hardware::require_sleep(&state.db, &id, config.power.as_ref()).await
    {
        return *refusal;
    }
    // A complete configuration replaces the intent but not a hardware change
    // still on its way (MOD-11): the pending block goes with it, so a Node
    // that wakes to this message only still gets it. Enabling the pump in
    // the same message as a hardware change is refused: the change first.
    let pending = match config::pending_peripherals(&state.db, &id).await {
        Ok(p) => p,
        Err(_) => return storage_error(),
    };
    if config.pump.enabled && pending.is_some() {
        return error(
            StatusCode::CONFLICT,
            "hardware_pending",
            "a hardware change has not reached the Node yet; enable the pump once it has",
        );
    }
    config.peripherals = pending;
    let now = state.clock.now();
    match config::commit(
        &state.commander,
        &id,
        &config,
        config::Kind::Full,
        config::Intent::Set(&config),
        None,
        now,
    )
    .await
    {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(serde_json::json!({
                "node_id": id,
                "config_version": config.config_version,
                "retained": true,
            })),
        )
            .into_response(),
        Err(crate::error::HubError::Mqtt(_)) if config.pump.enabled => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the configuration could not be published to the broker; nothing was kept",
        ),
        Err(crate::error::HubError::Mqtt(_)) => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "publish_failed",
            "the broker is unavailable; the configuration is kept and sent when it is back",
        ),
        Err(_) => storage_error(),
    }
}
