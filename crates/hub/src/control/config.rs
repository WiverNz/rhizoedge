//! Node configuration publication (M6-013), and the `hub.time` a wake needs.
//!
//! ADR-011 layer L3: the Hub owns Node configuration and publishes it
//! **retained**, so a Node booting days later receives the current desired
//! state with no liveness tracking anywhere.
//!
//! # This is the one place `retain = true` appears for a Node topic
//!
//! Configuration and policy are retained; commands never are. If a second
//! `retain = true` call site appears in this crate for a command topic, that is
//! the ADR-002 mistake and [`tests::only_configuration_is_retained`] fails.
//!
//! # Config carries no safety limit
//!
//! `FIRMWARE_MAX_ML_PER_RUN`, `FIRMWARE_MAX_DAILY_ML`, and
//! `FIRMWARE_MAX_RUN_SECONDS` are compile-time firmware constants. They are not
//! in this payload, and a configuration that violates one is **rejected with
//! 422** rather than published and clamped - the operator learns the real limit
//! while they are still editing (M1-007, ADR-011).

use chrono::{DateTime, Utc};
use rhizo_mqtt_contract::payload::{
    ConfigError, HubTime, NodeConfig, PeripheralConfig, PowerConfig, PowerMode, PumpConfig,
    SensorConfig, TankConfig,
};
use rhizo_mqtt_contract::safety::{FIRMWARE_MAX_DAILY_ML, FIRMWARE_MAX_ML_PER_RUN};
use rhizo_mqtt_contract::{Envelope, MessageId, MessageKind, Topic, UtcMillis};
use rhizo_storage::HubDb;

use crate::error::HubError;

use super::command::Commander;

/// Why a configuration was refused.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ConfigRejection {
    /// A contract-level range rule.
    Contract(ConfigError),
    /// The payload named a safety limit. Config may not carry one at all.
    CarriesSafetyLimit,
    /// A value that is legal on the wire but exceeds a firmware hard limit.
    AboveFirmwareLimit {
        /// The field the operator wrote.
        field: &'static str,
        /// The constant it exceeded.
        limit: f32,
    },
}

impl ConfigRejection {
    /// The stable API error code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Contract(ConfigError::TelemetryInterval) => "telemetry_interval",
            Self::Contract(ConfigError::PumpRate) => "pump_rate",
            Self::Contract(ConfigError::PumpLimits) => "pump_limits",
            Self::Contract(ConfigError::TankMinimum) => "tank_minimum",
            Self::Contract(ConfigError::WakeInterval) => "wake_interval",
            Self::Contract(ConfigError::SensorWarmup) => "sensor_warmup",
            Self::Contract(ConfigError::AwakeBudget) => "awake_budget",
            Self::Contract(ConfigError::Peripherals) => "peripherals",
            Self::CarriesSafetyLimit => "config_carries_safety_limit",
            Self::AboveFirmwareLimit { .. } => "above_firmware_limit",
        }
    }

    /// The sentence an operator reads.
    #[must_use]
    pub fn message(self) -> String {
        match self {
            Self::Contract(_) => {
                format!(
                    "{} is outside the range this protocol version accepts",
                    self.code()
                )
            }
            Self::CarriesSafetyLimit => {
                "Node configuration may not contain a safety limit; the firmware maxima are \
                 compile-time constants and no message can change them"
                    .to_owned()
            }
            Self::AboveFirmwareLimit { field, limit } => {
                format!("{field} exceeds the Node hard limit ({limit})")
            }
        }
    }
}

/// The field names a configuration payload may never contain.
///
/// A Node ignores what it does not recognise, so smuggling one has no effect
/// \- but refusing it at the boundary is what tells the operator the limit is not
/// theirs to set.
pub const FORBIDDEN_CONFIG_FIELDS: [&str; 5] = [
    "max_ml_per_run",
    "max_daily_ml",
    "max_run_seconds",
    "firmware_max_ml_per_run",
    "firmware_max_daily_ml",
];

/// A configuration as the API accepts it, before a version is assigned.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DesiredConfig {
    /// Sampling cadence.
    pub telemetry_interval_seconds: u32,
    /// Pump tuning.
    pub pump: PumpConfig,
    /// Tank threshold.
    pub tank: TankConfig,
    /// Sensor switches.
    pub sensors: SensorConfig,
    /// Power behaviour. Absent means always-on.
    pub power: Option<PowerConfig>,
    /// Monitoring-only peripherals. Absent changes nothing on the Node.
    pub peripherals: Option<PeripheralConfig>,
}

/// Validates a desired configuration against the contract and the hard limits.
///
/// # Errors
///
/// The first violated rule.
pub fn validate(desired: &DesiredConfig, version: u32) -> Result<NodeConfig, ConfigRejection> {
    let config = NodeConfig {
        config_version: version,
        telemetry_interval_seconds: desired.telemetry_interval_seconds,
        pump: desired.pump,
        tank: desired.tank,
        sensors: desired.sensors,
        power: desired.power,
        peripherals: desired.peripherals,
    };
    config.validate().map_err(ConfigRejection::Contract)?;
    // A pump calibration is not a safety limit, but a *rate* that would make one
    // second of running exceed the per-run maximum is a configuration nobody can
    // use safely: every dose would clamp. Rejecting it teaches the limit.
    if desired.pump.ml_per_second > FIRMWARE_MAX_ML_PER_RUN {
        return Err(ConfigRejection::AboveFirmwareLimit {
            field: "pump.ml_per_second",
            limit: FIRMWARE_MAX_ML_PER_RUN,
        });
    }
    Ok(config)
}

/// Rejects a request body that names a safety limit.
///
/// # Errors
///
/// [`ConfigRejection::CarriesSafetyLimit`] naming nothing further: the operator
/// needs to know the field does not belong here, not which spelling they used.
pub fn reject_safety_limits(body: &serde_json::Value) -> Result<(), ConfigRejection> {
    fn walk(value: &serde_json::Value) -> bool {
        match value {
            serde_json::Value::Object(map) => map
                .iter()
                .any(|(key, v)| FORBIDDEN_CONFIG_FIELDS.contains(&key.as_str()) || walk(v)),
            serde_json::Value::Array(items) => items.iter().any(walk),
            _ => false,
        }
    }
    if walk(body) {
        return Err(ConfigRejection::CarriesSafetyLimit);
    }
    Ok(())
}

/// Publishes a Node configuration, retained, and records the desired version.
pub async fn publish(
    commander: &Commander,
    node_id: &str,
    config: &NodeConfig,
    now: DateTime<Utc>,
) -> Result<(), HubError> {
    let node = rhizo_mqtt_contract::NodeId::parse(node_id)
        .map_err(|_| HubError::Decode(format!("`{node_id}` is not a valid Node id")))?;
    if config.pump.enabled && !commander.pump_released(node_id) {
        return Err(HubError::PumpNotReleased(node_id.to_owned()));
    }
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::NodeConfig,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: *config,
    }
    .to_json()
    .map_err(|e| HubError::Decode(e.to_string()))?;

    let db_error =
        |e: sqlx::Error| HubError::Storage(rhizo_storage::StorageError::Database(e.to_string()));
    let pool = commander.db().pool();
    // Stored before it is published (MOD-11): a version on the wire is always
    // a version in the database, so a later change never reuses it. The
    // interval is recorded too: staleness and a later republish read it, and a
    // Node reporting every 10 s must not be judged as if it were 300.
    let before: (i64, i64, Option<String>, Option<i64>) = sqlx::query_as(
        "SELECT desired_config_version,telemetry_interval_seconds,desired_config_json,peripherals_sent_version FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_one(pool)
    .await
    .map_err(db_error)?;
    let json = serde_json::to_string(config).map_err(|e| HubError::Decode(e.to_string()))?;
    // The version that introduced the peripherals block: a repetition of the
    // same block keeps the version it came with, so the block is retired once
    // the Node applied that one.
    let previous = before
        .2
        .as_deref()
        .and_then(|j| serde_json::from_str::<NodeConfig>(j).ok())
        .and_then(|c| c.peripherals);
    let carried = match config.peripherals {
        Some(p) if before.3.is_some() && previous == Some(p) => before.3,
        Some(_) => Some(i64::from(config.config_version)),
        None => before.3,
    };
    sqlx::query(
        "UPDATE nodes SET desired_config_version=?,telemetry_interval_seconds=?,desired_config_json=?,peripherals_sent_version=? WHERE node_id=?",
    )
    .bind(i64::from(config.config_version))
    .bind(i64::from(config.telemetry_interval_seconds))
    .bind(&json)
    .bind(carried)
    .bind(node_id)
    .execute(pool)
    .await
    .map_err(db_error)?;

    // `retain = true`, here and for policy, and nowhere else. A retained command
    // would be redelivered on every reconnect for ever (ADR-002).
    if let Err(e) = commander
        .transport()
        .publish(Topic::Config(node).as_string(), payload.into_bytes(), true)
        .await
    {
        // Nothing went out: put the previous state back, so the next change
        // reuses this version and the Node sees no gap. If that fails too,
        // the version stays reserved, which only skips a number.
        let restored = sqlx::query(
            "UPDATE nodes SET desired_config_version=?,telemetry_interval_seconds=?,desired_config_json=?,peripherals_sent_version=? WHERE node_id=? AND desired_config_version=?",
        )
        .bind(before.0)
        .bind(before.1)
        .bind(before.2)
        .bind(before.3)
        .bind(node_id)
        .bind(i64::from(config.config_version))
        .execute(pool)
        .await;
        if let Err(r) = restored {
            tracing::warn!(node_id = %node_id, error = %r, "configuration version stays reserved");
        }
        return Err(HubError::Mqtt(e.to_string()));
    }
    tracing::info!(
        node_id = %node_id,
        config_version = config.config_version,
        retained = true,
        "published Node configuration"
    );
    let _ = now;
    Ok(())
}

/// The version a `PUT` should assign: one past whatever the Node has.
///
/// That includes a version the Node applied under an earlier Hub database:
/// counting from this database alone would offer it an older number, which the
/// Node must ignore.
pub async fn next_version(db: &HubDb, node_id: &str) -> Result<u32, HubError> {
    let current: Option<i64> =
        sqlx::query_scalar("SELECT MAX(desired_config_version,COALESCE(applied_config_version,0)) FROM nodes WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(db.pool())
            .await
            .map_err(|e| {
                HubError::Storage(rhizo_storage::StorageError::Database(e.to_string()))
            })?;
    Ok(u32::try_from(current.unwrap_or(0).saturating_add(1)).unwrap_or(u32::MAX))
}

/// Stops a Node's pump and leaves it disabled, with no operator input needed.
///
/// The Node acts on `enabled = false` as it arrives, so this ends a dose in
/// progress. It is retained, so a Node that was away is also disabled.
///
/// # Errors
/// If the Node is unknown to storage or the broker refuses the message.
pub async fn stop_pump(
    commander: &Commander,
    node_id: &str,
    now: DateTime<Utc>,
) -> Result<u32, HubError> {
    let _held = commander.config_lock(node_id).await;
    let version = next_version(commander.db(), node_id).await?;
    let row = stored(commander.db(), node_id).await?;
    publish(commander, node_id, &base_config(&row, version), now).await?;
    Ok(version)
}

/// A partial change built on what storage knows, **with the pump disabled**,
/// validated by the contract and published under the Node's configuration
/// lock: the one path of every partial setter (MOD-11). `Ok(Err(..))` is a
/// change the contract refuses; nothing is then published or reserved.
async fn partial(
    commander: &Commander,
    node_id: &str,
    now: DateTime<Utc>,
    change: impl FnOnce(NodeConfig) -> NodeConfig,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    let _held = commander.config_lock(node_id).await;
    let version = next_version(commander.db(), node_id).await?;
    let row = stored(commander.db(), node_id).await?;
    let config = change(base_config(&row, version));
    // A change may set anything but the version and the pump.
    debug_assert!(config.config_version == version && !config.pump.enabled);
    if let Err(e) = config.validate() {
        return Ok(Err(ConfigRejection::Contract(e)));
    }
    publish(commander, node_id, &config, now).await?;
    Ok(Ok(version))
}

/// Changes a Node's power mode while it runs, and leaves its pump disabled.
///
/// The Node applies it as it arrives, or at its next wake. Everything else
/// comes from storage, which has no pump calibration, so the pump goes off as it
/// does in [`stop_pump`].
///
/// # Errors
/// If the Node is unknown to storage or the broker refuses the message.
/// The inner result is the refusal of a wake interval out of range.
pub async fn set_power(
    commander: &Commander,
    node_id: &str,
    power: PowerConfig,
    now: DateTime<Utc>,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    partial(commander, node_id, now, |base| NodeConfig {
        power: Some(power),
        ..base
    })
    .await
}

/// Applies a power profile (PRD 210): the telemetry interval and the power
/// block in one retained configuration, with the pump disabled for the reason
/// given at [`set_power`]. A sleeping Node takes it at its next wake.
///
/// # Errors
/// As [`set_power`].
pub async fn set_profile(
    commander: &Commander,
    node_id: &str,
    telemetry_interval_seconds: u32,
    power: Option<PowerConfig>,
    now: DateTime<Utc>,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    partial(commander, node_id, now, |base| NodeConfig {
        telemetry_interval_seconds,
        // Always-on is the absence of a battery block, as a person's PUT gives it.
        power: Some(power.unwrap_or(PowerConfig {
            mode: PowerMode::AlwaysOn,
            wake_interval_seconds: None,
            sensor_warmup_ms: None,
            awake_budget_seconds: None,
        })),
        ..base
    })
    .await
}

/// Changes how often a Node reports, and leaves its pump disabled, for the
/// reason given at [`set_power`].
///
/// # Errors
/// As [`set_power`].
pub async fn set_interval(
    commander: &Commander,
    node_id: &str,
    seconds: u32,
    now: DateTime<Utc>,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    partial(commander, node_id, now, |base| NodeConfig {
        telemetry_interval_seconds: seconds,
        ..base
    })
    .await
}

/// Switches monitoring-only peripherals (PRD 132), and leaves the pump
/// disabled for the reason given at [`set_power`].
///
/// # Errors
/// As [`set_power`].
pub async fn set_peripherals(
    commander: &Commander,
    node_id: &str,
    peripherals: PeripheralConfig,
    now: DateTime<Utc>,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    // A block the Node has not applied yet is merged in, not replaced: a Node
    // that slept through both gets what it would hold after both (MOD-11).
    partial(commander, node_id, now, |base| NodeConfig {
        peripherals: Some(
            base.peripherals
                .map_or(peripherals, |pending| pending.merged(peripherals)),
        ),
        ..base
    })
    .await
}

/// The row [`pump_off_config`] reads.
async fn stored(db: &HubDb, node_id: &str) -> Result<sqlx::sqlite::SqliteRow, HubError> {
    sqlx::query(
        "SELECT telemetry_interval_seconds,power_mode,wake_interval_seconds,desired_config_json,peripherals_sent_version,applied_config_version FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_one(db.pool())
    .await
    .map_err(|e| HubError::Storage(rhizo_storage::StorageError::Database(e.to_string())))
}

/// What storage knows of a Node's configuration, **with the pump disabled**.
///
/// The pump's calibration is not stored here, so this can never be a basis for
/// enabling it: that takes a complete `PUT` from a person.
fn pump_off_config(row: &sqlx::sqlite::SqliteRow, version: u32) -> NodeConfig {
    use sqlx::Row as _;
    let power_mode: String = row.get("power_mode");
    NodeConfig {
        config_version: version,
        telemetry_interval_seconds: u32::try_from(row.get::<i64, _>("telemetry_interval_seconds"))
            .unwrap_or(300),
        pump: PumpConfig {
            ml_per_second: 1.0,
            enabled: false,
            run_limit_seconds: None,
            cooldown_seconds: None,
        },
        tank: TankConfig { min_percent: 15.0 },
        sensors: SensorConfig::default(),
        power: (power_mode == "battery").then(|| PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: row
                .get::<Option<i64>, _>("wake_interval_seconds")
                .and_then(|v| u32::try_from(v).ok()),
            sensor_warmup_ms: None,
            awake_budget_seconds: None,
        }),
        peripherals: None,
    }
}

/// What a partial change and a republication start from (MOD-11): the
/// configuration the Hub last committed, **with the pump disabled**, at
/// `version`. Its peripherals block is repeated only while the Node has not
/// applied the version that carried it, so a Node that slept through it still
/// gets it and one that applied it keeps any later USB provisioning. Without a
/// stored configuration (a Node configured before the column existed), what
/// [`pump_off_config`] reconstructs from the reported row.
fn base_config(row: &sqlx::sqlite::SqliteRow, version: u32) -> NodeConfig {
    use sqlx::Row as _;
    let fallback = pump_off_config(row, version);
    let Some(stored) = row
        .get::<Option<String>, _>("desired_config_json")
        .and_then(|j| serde_json::from_str::<NodeConfig>(&j).ok())
    else {
        return fallback;
    };
    let applied = row
        .get::<Option<i64>, _>("applied_config_version")
        .unwrap_or(0);
    let pending = row
        .get::<Option<i64>, _>("peripherals_sent_version")
        .is_some_and(|sent| sent > applied);
    NodeConfig {
        config_version: version,
        pump: fallback.pump,
        peripherals: stored.peripherals.filter(|_| pending),
        ..stored
    }
}

/// Republishes every Node's configuration, with the pump disabled.
///
/// Called when the broker appears to have lost its retained state - an absent
/// retained status on resubscribe (protocol §8). Without this, a broker that
/// lost its persistence leaves every Node on stale configuration for ever,
/// and nothing in the system would say so.
pub async fn republish_all(commander: &Commander, now: DateTime<Utc>) -> Result<usize, HubError> {
    use sqlx::Row as _;
    let rows = sqlx::query("SELECT node_id FROM nodes")
        .fetch_all(commander.db().pool())
        .await
        .map_err(|e| HubError::Storage(rhizo_storage::StorageError::Database(e.to_string())))?;
    let mut published = 0;
    for listed in rows {
        let node_id: String = listed.get("node_id");
        // Read again under the Node's lock, so a change published meanwhile is
        // not overwritten by its older version (MOD-11).
        let _held = commander.config_lock(&node_id).await;
        let row = sqlx::query(
            "SELECT node_id,desired_config_version,telemetry_interval_seconds,power_mode,wake_interval_seconds,desired_config_json,peripherals_sent_version,applied_config_version FROM nodes WHERE node_id=?",
        )
        .bind(&node_id)
        .fetch_one(commander.db().pool())
        .await
        .map_err(|e| HubError::Storage(rhizo_storage::StorageError::Database(e.to_string())))?;
        let version: i64 = row.get("desired_config_version");
        if version <= 0 {
            // Never configured, so there is nothing to restore. Publishing a
            // fabricated version 1 would tell the Node the Hub had an opinion
            // it does not have.
            continue;
        }
        let config = base_config(&row, u32::try_from(version).unwrap_or(u32::MAX));
        publish(commander, &node_id, &config, now).await?;
        published += 1;
    }
    tracing::warn!(published, "republished retained Node configuration");
    Ok(published)
}

/// Publishes `hub.time` to one Node, never retained.
///
/// A Node takes its wall clock from the Hub over the connection it already
/// has (§5.12, ADR-013). This is republished before every held-dose delivery so
/// the command that follows can be dated (F-040-17).
pub async fn publish_hub_time(
    commander: &Commander,
    node_id: &str,
    now: DateTime<Utc>,
) -> Result<(), HubError> {
    let node = rhizo_mqtt_contract::NodeId::parse(node_id)
        .map_err(|_| HubError::Decode(format!("`{node_id}` is not a valid Node id")))?;
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::HubTime,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: HubTime {
            hub_time_ms: UtcMillis(now.timestamp_millis()),
        },
    }
    .to_json()
    .map_err(|e| HubError::Decode(e.to_string()))?;
    commander
        .transport()
        .publish(Topic::Time(node).as_string(), payload.into_bytes(), false)
        .await
        .map_err(|e| HubError::Mqtt(e.to_string()))
}

/// Whether the firmware maxima are absent from a serialised configuration.
///
/// Used by the test below and by the API, so the claim "config carries no safety
/// limit" is checked against the bytes rather than against the type.
#[must_use]
pub fn carries_no_safety_limit(payload: &[u8]) -> bool {
    let text = String::from_utf8_lossy(payload);
    !FORBIDDEN_CONFIG_FIELDS
        .iter()
        .any(|field| text.contains(field))
        && !text.contains(&FIRMWARE_MAX_DAILY_ML.to_string())
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn desired() -> DesiredConfig {
        DesiredConfig {
            peripherals: None,
            telemetry_interval_seconds: 300,
            pump: PumpConfig {
                ml_per_second: 8.2,
                enabled: true,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: TankConfig { min_percent: 15.0 },
            sensors: SensorConfig {
                soil: true,
                weight: false,
                tank: true,
                leak: true,
            },
            power: None,
        }
    }

    #[test]
    fn a_valid_configuration_is_accepted_and_versioned() {
        let config = validate(&desired(), 7).unwrap();
        assert_eq!(config.config_version, 7);
        assert_eq!(config.telemetry_interval_seconds, 300);
    }

    #[test]
    fn each_range_rule_is_rejected_rather_than_clamped() {
        let mut bad = desired();
        bad.telemetry_interval_seconds = 5;
        assert_eq!(
            validate(&bad, 1),
            Err(ConfigRejection::Contract(ConfigError::TelemetryInterval))
        );
        let mut bad = desired();
        bad.pump.ml_per_second = 0.01;
        assert_eq!(
            validate(&bad, 1),
            Err(ConfigRejection::Contract(ConfigError::PumpRate))
        );
        let mut bad = desired();
        bad.tank.min_percent = 120.0;
        assert_eq!(
            validate(&bad, 1),
            Err(ConfigRejection::Contract(ConfigError::TankMinimum))
        );
        let mut bad = desired();
        bad.power = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(10),
            sensor_warmup_ms: None,
            awake_budget_seconds: None,
        });
        assert_eq!(
            validate(&bad, 1),
            Err(ConfigRejection::Contract(ConfigError::WakeInterval))
        );
    }

    #[test]
    fn a_rate_above_the_firmware_per_run_limit_is_refused() {
        let mut bad = desired();
        bad.pump.ml_per_second = FIRMWARE_MAX_ML_PER_RUN + 1.0;
        assert_eq!(
            validate(&bad, 1),
            Err(ConfigRejection::AboveFirmwareLimit {
                field: "pump.ml_per_second",
                limit: FIRMWARE_MAX_ML_PER_RUN,
            })
        );
    }

    #[test]
    fn a_body_naming_a_safety_limit_is_refused() {
        for body in [
            serde_json::json!({ "max_ml_per_run": 500 }),
            serde_json::json!({ "pump": { "max_run_seconds": 60 } }),
            serde_json::json!({ "nested": [{ "max_daily_ml": 9_000 }] }),
        ] {
            assert_eq!(
                reject_safety_limits(&body),
                Err(ConfigRejection::CarriesSafetyLimit),
                "{body}"
            );
        }
        assert_eq!(
            reject_safety_limits(&serde_json::json!({ "pump": { "ml_per_second": 8.0 } })),
            Ok(())
        );
    }

    #[test]
    fn the_published_payload_contains_no_safety_limit() {
        let config = validate(&desired(), 3).unwrap();
        let payload = serde_json::to_vec(&config).unwrap();
        assert!(carries_no_safety_limit(&payload));
    }

    /// ADR-002's rule, checked against this file rather than remembered.
    #[test]
    fn only_configuration_is_retained() {
        let command_source = include_str!("command.rs");
        assert!(
            !command_source.contains("payload.clone(), true"),
            "a command must never be published retained"
        );
        assert!(
            include_str!("config.rs").contains("payload.into_bytes(), true)"),
            "configuration is the retained one"
        );
    }
}

/// Publication's own tests, named so `cargo test -p rhizo-hub
/// config::publish` selects them.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(
    clippy::module_inception,
    reason = "the module name is the verification filter the issue quotes literally"
)]
mod publish {
    use super::*;
    use crate::api::testsupport::TestApi;
    use axum::http::StatusCode;

    fn body(interval: u32) -> serde_json::Value {
        serde_json::json!({
            "telemetry_interval_seconds": interval,
            "pump": { "ml_per_second": 8.2, "enabled": true },
            "tank": { "min_percent": 15.0 },
            "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
        })
    }

    /// A `PUT` validates, bumps the version, and publishes **retained**.
    #[tokio::test]
    async fn a_put_validates_bumps_the_version_and_publishes_retained() {
        let api = TestApi::start().await;
        api.with_node().await;

        let (status, response) = api
            .json("PUT", "/api/v1/nodes/node-01/config", body(300))
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{response}");
        // The fixture Node has already applied version 7.
        assert_eq!(response["config_version"], 8);
        assert_eq!(response["retained"], true);

        let published = api.transport.published();
        assert_eq!(published.len(), 1);
        assert_eq!(published[0].topic, "rhizo/v1/nodes/node-01/config");
        assert!(
            published[0].retain,
            "configuration is the one thing published retained, so a Node \
             booting days later receives current desired state"
        );
        let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeConfig> =
            rhizo_mqtt_contract::Envelope::from_json(&published[0].payload).unwrap();
        assert_eq!(envelope.data.config_version, 8);
        assert_eq!(envelope.data.telemetry_interval_seconds, 300);
    }

    /// `config_version` increases monotonically, and the desired version is
    /// persisted so a drift check has something to compare against.
    #[tokio::test]
    async fn the_version_increases_monotonically() {
        let api = TestApi::start().await;
        api.with_node().await;
        for expected in 8..=10u32 {
            let (_, response) = api
                .json("PUT", "/api/v1/nodes/node-01/config", body(300 + expected))
                .await;
            assert_eq!(response["config_version"], expected);
        }
        let desired: i64 =
            sqlx::query_scalar("SELECT desired_config_version FROM nodes WHERE node_id='node-01'")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
        assert_eq!(desired, 10);
    }

    /// A configuration that violates a range or a firmware limit is **rejected
    /// with 422**, never clamped and published.
    #[tokio::test]
    async fn an_invalid_configuration_is_rejected_with_422_and_publishes_nothing() {
        let api = TestApi::start().await;
        api.with_node().await;
        for (label, request) in [
            ("interval", body(5)),
            (
                "pump rate",
                serde_json::json!({
                    "telemetry_interval_seconds": 300,
                    "pump": { "ml_per_second": 1_000.0, "enabled": true },
                    "tank": { "min_percent": 15.0 },
                }),
            ),
            (
                "tank",
                serde_json::json!({
                    "telemetry_interval_seconds": 300,
                    "pump": { "ml_per_second": 8.0, "enabled": true },
                    "tank": { "min_percent": 140.0 },
                }),
            ),
        ] {
            let (status, response) = api
                .json("PUT", "/api/v1/nodes/node-01/config", request)
                .await;
            assert_eq!(
                status,
                StatusCode::UNPROCESSABLE_ENTITY,
                "{label}: {response}"
            );
            assert!(response["error"]["details"]["rule"].is_string());
        }
        assert!(api.transport.published().is_empty());
    }

    /// **The config payload contains no safety limit**, and a body that names
    /// one is refused rather than ignored (M1-007).
    #[tokio::test]
    async fn a_body_naming_a_safety_limit_is_refused() {
        let api = TestApi::start().await;
        api.with_node().await;
        let (status, response) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/config",
                serde_json::json!({
                    "telemetry_interval_seconds": 300,
                    "pump": { "ml_per_second": 8.0, "enabled": true },
                    "tank": { "min_percent": 15.0 },
                    "max_ml_per_run": 500.0,
                }),
            )
            .await;
        assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{response}");
        assert_eq!(response["error"]["code"], "config_carries_safety_limit");
        assert!(api.transport.published().is_empty());
    }

    /// A late-connecting Node receives the current configuration because the
    /// broker retained it - which is what makes republication after a *lost*
    /// retained state the only recovery needed.
    #[tokio::test]
    async fn lost_retained_state_triggers_republication() {
        let api = TestApi::start().await;
        api.with_node().await;
        api.json("PUT", "/api/v1/nodes/node-01/config", body(300))
            .await;
        api.transport.clear();

        let published = republish_all(&api.commander, api.clock.now())
            .await
            .unwrap();
        assert_eq!(published, 1);
        let messages = api.transport.published();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].retain);
        let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeConfig> =
            rhizo_mqtt_contract::Envelope::from_json(&messages[0].payload).unwrap();
        assert_eq!(
            envelope.data.config_version, 8,
            "the version is restored, not invented"
        );
        assert!(
            !envelope.data.pump.enabled,
            "a restored configuration has no calibration, so it cannot enable the pump"
        );
    }

    /// A stop needs no body, disables the pump, and outranks the version the
    /// Node applied under an earlier database: a lower one would be ignored.
    #[tokio::test]
    async fn a_stop_disables_the_pump_above_the_applied_version() {
        let api = TestApi::start().await;
        api.with_node().await;
        sqlx::query("UPDATE nodes SET applied_config_version=18,telemetry_interval_seconds=10")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (status, response) = api
            .json(
                "POST",
                "/api/v1/nodes/node-01/pump/stop",
                serde_json::json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{response}");
        let published = api.transport.published();
        assert!(published[0].retain);
        let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeConfig> =
            rhizo_mqtt_contract::Envelope::from_json(&published[0].payload).unwrap();
        assert_eq!(envelope.data.config_version, 19);
        assert!(!envelope.data.pump.enabled);
        assert_eq!(envelope.data.telemetry_interval_seconds, 10);
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/nodes/absent-node/pump/stop",
                serde_json::json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// The mode changes in one request, the measuring interval stays, and a
    /// Node with a pump is never left armed by it.
    #[tokio::test]
    async fn power_mode_changes_alone_and_disables_the_pump() {
        let api = TestApi::start().await;
        api.with_node().await;
        // A Node that bounds its own sleep, or the Hub would refuse (M14-016).
        sqlx::query("UPDATE nodes SET applied_config_version=24,telemetry_interval_seconds=10,status_json=?")
            .bind(r#"{"boot_generation":1,"status":"online","hardware":{"manifest_version":1,"board":"devkitm1","chip":"esp32c3","power_modes":["always_on","battery"],"sleep_limits":{"max_sleep_seconds":3600,"min_awake_seconds_per_day":600,"awake_seconds_after_reset":600}}}"#)
            .execute(api.db.pool())
            .await
            .unwrap();
        let path = "/api/v1/nodes/node-01/power";
        for bad in [
            serde_json::json!({"mode":"battery","wake_interval_seconds":1}),
            serde_json::json!({"mode":"nap"}),
            serde_json::json!({"mode":"always_on","pump":true}),
        ] {
            let (status, _) = api.json("PUT", path, bad.clone()).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY, "{bad}");
        }
        assert!(api.transport.published().is_empty());
        for (n, body, expected) in [
            (
                0,
                serde_json::json!({"mode":"battery","wake_interval_seconds":120}),
                (PowerMode::Battery, Some(120)),
            ),
            (
                1,
                serde_json::json!({"mode":"always_on"}),
                (PowerMode::AlwaysOn, None),
            ),
        ] {
            let (status, response) = api.json("PUT", path, body).await;
            assert_eq!(status, StatusCode::ACCEPTED, "{response}");
            let published = api.transport.published();
            let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeConfig> =
                rhizo_mqtt_contract::Envelope::from_json(&published[n].payload).unwrap();
            let power = envelope.data.power.unwrap();
            assert!(published[n].retain && !envelope.data.pump.enabled);
            assert_eq!(envelope.data.config_version, 25 + n as u32);
            assert_eq!(envelope.data.telemetry_interval_seconds, 10);
            assert_eq!((power.mode, power.wake_interval_seconds), expected);
        }
        let absent = "/api/v1/nodes/absent-node/power";
        let (status, _) = api
            .json("PUT", absent, serde_json::json!({"mode":"always_on"}))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
    }

    /// A Node the Hub has never configured is not handed a fabricated
    /// version: publishing one would tell it the Hub had an opinion it has not
    /// formed.
    #[tokio::test]
    async fn a_never_configured_node_is_not_republished() {
        let api = TestApi::start().await;
        api.with_node().await;
        assert_eq!(
            republish_all(&api.commander, api.clock.now())
                .await
                .unwrap(),
            0
        );
        assert!(api.transport.published().is_empty());
    }

    /// An unknown Node is a 404, not a publish to a topic nobody is listening
    /// on.
    #[tokio::test]
    async fn an_unknown_node_is_not_configured() {
        let api = TestApi::start().await;
        let (status, _) = api
            .json("PUT", "/api/v1/nodes/absent-node/config", body(300))
            .await;
        assert_eq!(status, StatusCode::NOT_FOUND);
        assert!(api.transport.published().is_empty());
    }

    /// `hub.time` is published unretained: a retained time would be applied by
    /// a Node long after it stopped being true.
    #[tokio::test]
    async fn hub_time_is_never_retained() {
        let api = TestApi::start().await;
        api.with_node().await;
        publish_hub_time(&api.commander, "node-01", api.clock.now())
            .await
            .unwrap();
        let published = api.transport.published();
        assert_eq!(published.len(), 1);
        assert!(published[0].topic.ends_with("/time"));
        assert!(!published[0].retain);
    }
}

/// MOD-04: the configuration test matrix. Each test records today's
/// behaviour, so MOD-11 can tell a fixed defect from a changed safe result.
#[cfg(test)]
#[path = "config_matrix_tests.rs"]
mod matrix;
