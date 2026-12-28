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

/// What a configuration version is (`node_config_versions.kind`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// A partial change composed from the stored intent, pump disabled.
    Change,
    /// A person's complete configuration (`PUT /nodes/{id}/config`).
    Full,
    /// The minimal pump-off message of [`stop_pump`].
    Stop,
}

impl Kind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Full => "full",
            Self::Stop => "stop",
        }
    }
}

/// What a committed version does to the stored intent later changes start
/// from.
#[derive(Clone, Copy, Debug)]
pub enum Intent<'a> {
    /// Kept as it is: a stop is no new intent.
    Keep,
    /// Replaced by this configuration.
    Set(&'a NodeConfig),
    /// Replaced, and the pending hardware change withdrawn: versions that
    /// carried it and the Node has not applied become `superseded` (a
    /// discarded plan).
    Withdraw(&'a NodeConfig, Option<PlanDiscard<'a>>),
}

/// A discarded hardware plan, written in the transaction that withdraws its
/// change (fourth review P1): the plan wanted becomes `desired_json`, only
/// over the revision the request read, and the sent version, payload, block,
/// time and problem of the withdrawn plan are cleared.
#[derive(Clone, Copy, Debug)]
pub struct PlanDiscard<'a> {
    /// The plan revision the discard read.
    pub revision: i64,
    /// The plan wanted after the discard (what the Node reports).
    pub desired_json: &'a str,
}

/// Writes a discard into the plan and its history inside `tx`.
async fn write_discard(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    node_id: &str,
    discard: PlanDiscard<'_>,
    version: Option<i64>,
    at: i64,
) -> Result<(), HubError> {
    let done = sqlx::query("UPDATE node_component_plans SET revision=revision+1,desired_json=?,desired_at=?,sent_version=NULL,sent_json=NULL,sent_block_json=NULL,sent_at=NULL,problem=NULL WHERE node_id=? AND revision=?")
        .bind(discard.desired_json)
        .bind(at)
        .bind(node_id)
        .bind(discard.revision)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    if done.rows_affected() != 1 {
        return Err(HubError::Conflict(format!(
            "the plan of `{node_id}` changed meanwhile"
        )));
    }
    sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,'discarded',?,?,?,NULL)")
        .bind(node_id)
        .bind(at)
        .bind(discard.revision + 1)
        .bind(version)
        .bind(discard.desired_json)
        .execute(&mut **tx)
        .await
        .map_err(db_error)?;
    Ok(())
}

/// The hardware plan a configuration carries, recorded with its version in
/// the same transaction (MOD-11): `revision` must still be the plan's.
pub struct PlanSent<'a> {
    /// The plan revision the block was built from.
    pub revision: i64,
    /// What the Node can confirm of the plan, as `sent_json`.
    pub sent_json: &'a str,
    /// The Hub-side in-service changes of the same plan, written in the same
    /// transaction (fourth review P1): either the hardware change and these
    /// marks are both stored, or neither, whatever the broker does after.
    pub service: &'a [ServiceMark],
}

/// One Hub-side in-service change of a plan: a sensor taken out of service
/// or put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceMark {
    /// The Component.
    pub component_id: String,
    /// In service after the change.
    pub in_service: bool,
}

/// Writes in-service marks on `conn` (a transaction's connection).
///
/// # Errors
/// Storage failures.
pub async fn write_service(
    conn: &mut sqlx::SqliteConnection,
    node_id: &str,
    marks: &[ServiceMark],
    at: i64,
) -> Result<(), sqlx::Error> {
    for mark in marks {
        if mark.in_service {
            sqlx::query("DELETE FROM component_service WHERE node_id=? AND component_id=?")
                .bind(node_id)
                .bind(&mark.component_id)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("INSERT OR IGNORE INTO component_service(node_id,component_id,since,source) VALUES(?,?,?,'plan')")
                .bind(node_id)
                .bind(&mark.component_id)
                .bind(at)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

fn db_error(e: sqlx::Error) -> HubError {
    HubError::Storage(rhizo_storage::StorageError::Database(e.to_string()))
}

/// The retained `node.config` message of one configuration.
fn envelope(
    node_id: &str,
    config: &NodeConfig,
) -> Result<(rhizo_mqtt_contract::NodeId, String), HubError> {
    let node = rhizo_mqtt_contract::NodeId::parse(node_id)
        .map_err(|_| HubError::Decode(format!("`{node_id}` is not a valid Node id")))?;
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
    Ok((node, payload))
}

/// Puts one message on the broker, retained. `retain = true`, here and for
/// policy, and nowhere else: a retained command would be redelivered on every
/// reconnect for ever (ADR-002).
async fn put(
    commander: &Commander,
    node: rhizo_mqtt_contract::NodeId,
    payload: String,
) -> Result<(), HubError> {
    // Bounded (review P1): a client queue that stays full while the broker is
    // away must not hold the Node's configuration lock, and a stop behind it,
    // for ever. What does not get in stays `pending` for the next connection.
    match tokio::time::timeout(
        PUBLISH_TIMEOUT,
        commander
            .transport()
            .publish(Topic::Config(node).as_string(), payload.into_bytes(), true),
    )
    .await
    {
        Ok(done) => done.map_err(|e| HubError::Mqtt(e.to_string())),
        Err(_) => Err(HubError::Mqtt("the MQTT client queue stayed full".into())),
    }
}

/// How long a configuration may wait for room in the MQTT client queue.
const PUBLISH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5);

/// Commits a configuration version, then publishes it (MOD-11).
///
/// One transaction records the version with its exact payload (`pending`),
/// the desired version and interval, the intent later changes start from
/// (`None` keeps the stored one: a stop is no new intent), the version that
/// introduced the peripherals block, and a hardware plan's sent revision
/// (refused as [`HubError::Conflict`] when the plan changed meanwhile). Only
/// then is it published; a version on the wire is always one in the database
/// and never names another payload.
///
/// A publish that fails leaves the version `pending`: it goes out when the
/// broker is back ([`restore_retained`]) unless a newer version replaces it.
/// The exception is a configuration that enables the pump, which a person
/// sent now and which is taken back rather than delivered later.
///
/// # Errors
/// The broker or storage failure, a pump not released, or a plan conflict.
pub async fn commit(
    commander: &Commander,
    node_id: &str,
    config: &NodeConfig,
    kind: Kind,
    intent: Intent<'_>,
    plan: Option<PlanSent<'_>>,
    now: DateTime<Utc>,
) -> Result<(), HubError> {
    use sqlx::Row as _;
    let withdraw = matches!(intent, Intent::Withdraw(..));
    let discard = match intent {
        Intent::Withdraw(_, d) => d,
        _ => None,
    };
    let intent = match intent {
        Intent::Keep => None,
        Intent::Set(c) | Intent::Withdraw(c, _) => Some(c),
    };
    if config.pump.enabled && !commander.pump_released(node_id) {
        return Err(HubError::PumpNotReleased(node_id.to_owned()));
    }
    let (node, payload) = envelope(node_id, config)?;
    let at = now.timestamp_millis();
    let version = i64::from(config.config_version);
    let pool = commander.db().pool();
    let mut tx = pool.begin().await.map_err(db_error)?;
    let before = sqlx::query(
        "SELECT desired_config_version,telemetry_interval_seconds,desired_config_json,peripherals_sent_version FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_one(&mut *tx)
    .await
    .map_err(db_error)?;
    let before_json: Option<String> = before.get("desired_config_json");
    let before_sent: Option<i64> = before.get("peripherals_sent_version");
    // The version that introduced the peripherals block: a repetition of the
    // same block keeps the version it came with, so it is retired once the
    // Node applied a version that carried it.
    let previous = before_json
        .as_deref()
        .and_then(|j| serde_json::from_str::<NodeConfig>(j).ok())
        .and_then(|c| c.peripherals);
    let sent = match config.peripherals {
        _ if withdraw => None,
        Some(p) if before_sent.is_some() && previous == Some(p) => before_sent,
        Some(_) => Some(version),
        None => before_sent,
    };
    if withdraw {
        // Every version that carried the withdrawn change and the Node has
        // not applied is never published again.
        sqlx::query("UPDATE node_config_versions SET state='superseded' WHERE node_id=? AND peripherals=1 AND state IN ('pending','enqueued','rejected') AND version>coalesce((SELECT peripherals_confirmed_version FROM nodes WHERE node_id=?),0)")
            .bind(node_id)
            .bind(node_id)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
    }
    let intent_json = intent
        .map(serde_json::to_string)
        .transpose()
        .map_err(|e| HubError::Decode(e.to_string()))?;
    let data = serde_json::to_string(config).map_err(|e| HubError::Decode(e.to_string()))?;
    sqlx::query(
        "UPDATE nodes SET desired_config_version=?,telemetry_interval_seconds=?,desired_config_json=COALESCE(?,desired_config_json),peripherals_sent_version=? WHERE node_id=?",
    )
    .bind(version)
    .bind(i64::from(config.telemetry_interval_seconds))
    .bind(&intent_json)
    .bind(sent)
    .bind(node_id)
    .execute(&mut *tx)
    .await
    .map_err(db_error)?;
    // The first retry comes one delay after the commit, not at the next pass.
    sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,plan_revision,created_at,next_attempt_at) VALUES(?,?,?,?,?,'pending',?,?,?+?)")
        .bind(node_id)
        .bind(version)
        .bind(&data)
        .bind(i64::from(config.peripherals.is_some()))
        .bind(kind.as_str())
        .bind(plan.as_ref().map(|p| p.revision))
        .bind(at)
        .bind(at)
        .bind(super::lifecycle::retry_delay(0))
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    // The last 50 versions of each Node are kept, and always the versions an
    // unresolved plan or the confirmation still refers to: evidence is never
    // pruned while something depends on it.
    sqlx::query("DELETE FROM node_config_versions WHERE node_id=?1 AND version<=?2
                 AND version NOT IN (SELECT sent_version FROM node_component_plans WHERE node_id=?1 AND sent_version IS NOT NULL)
                 AND version IS NOT (SELECT peripherals_confirmed_version FROM nodes WHERE node_id=?1)
                 AND version IS NOT (SELECT applied_config_version FROM nodes WHERE node_id=?1)")
        .bind(node_id)
        .bind(version - 50)
        .execute(&mut *tx)
        .await
        .map_err(db_error)?;
    if let Some(plan) = &plan {
        // The block the plan expects to see applied is kept with the plan.
        let block = config
            .peripherals
            .map(|p| serde_json::to_string(&p))
            .transpose()
            .map_err(|e| HubError::Decode(e.to_string()))?;
        let done = sqlx::query("UPDATE node_component_plans SET sent_version=?,sent_json=?,sent_at=?,problem=NULL,sent_block_json=? WHERE node_id=? AND revision=?")
            .bind(version)
            .bind(plan.sent_json)
            .bind(at)
            .bind(block)
            .bind(node_id)
            .bind(plan.revision)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        if done.rows_affected() != 1 {
            return Err(HubError::Conflict(format!(
                "the plan of `{node_id}` changed meanwhile"
            )));
        }
        sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,'sent',?,?,?,NULL)")
            .bind(node_id)
            .bind(at)
            .bind(plan.revision)
            .bind(version)
            .bind(plan.sent_json)
            .execute(&mut *tx)
            .await
            .map_err(db_error)?;
        write_service(&mut tx, node_id, plan.service, at)
            .await
            .map_err(db_error)?;
    }
    if let Some(discard) = discard {
        write_discard(&mut tx, node_id, discard, Some(version), at).await?;
    }
    tx.commit().await.map_err(db_error)?;

    if let Err(e) = put(commander, node, payload).await {
        if config.pump.enabled {
            // Taken back: a pump permission is never delivered later.
            let mut tx = pool.begin().await.map_err(db_error)?;
            sqlx::query("DELETE FROM node_config_versions WHERE node_id=? AND version=?")
                .bind(node_id)
                .bind(version)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            sqlx::query("UPDATE nodes SET desired_config_version=?,telemetry_interval_seconds=?,desired_config_json=?,peripherals_sent_version=? WHERE node_id=? AND desired_config_version=?")
                .bind(before.get::<i64, _>("desired_config_version"))
                .bind(before.get::<i64, _>("telemetry_interval_seconds"))
                .bind(&before_json)
                .bind(before_sent)
                .bind(node_id)
                .bind(version)
                .execute(&mut *tx)
                .await
                .map_err(db_error)?;
            tx.commit().await.map_err(db_error)?;
        } else {
            tracing::warn!(node_id = %node_id, config_version = version, "configuration kept pending until the broker is back");
        }
        return Err(e);
    }
    mark_enqueued(commander, node_id, version).await;
    tracing::info!(
        node_id = %node_id,
        config_version = config.config_version,
        kind = kind.as_str(),
        retained = true,
        "published Node configuration"
    );
    Ok(())
}

/// Records that the MQTT client queue took a version. That is all
/// `publish().await` says: no broker acknowledgement is tracked, so the
/// Node's own report of the version it applied is the only confirmation.
/// Best effort: a version left `pending` is only published once more, word
/// for word. A version the Node refused meanwhile stays `rejected`.
async fn mark_enqueued(commander: &Commander, node_id: &str, version: i64) {
    let marked = sqlx::query(
        "UPDATE node_config_versions SET state='enqueued' WHERE node_id=? AND version=? AND state='pending'",
    )
    .bind(node_id)
    .bind(version)
    .execute(commander.db().pool())
    .await;
    if let Err(e) = marked {
        tracing::warn!(node_id = %node_id, error = %e, "configuration version not marked published");
    }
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
/// The message is minimal (MOD-11): the pump disabled, **no peripherals
/// block** (a hardware change is refused while a dose is open, and would take
/// the stop with it) and **no power block** (a Node never refuses "pump off and
/// stay awake", even when its settings budget is used up). The rest comes
/// from the stored intent, which the stop does not replace: a battery mode or a
/// pending hardware change goes out again with the next change. Until then a
/// battery Node stays awake.
///
/// # Errors
/// If the Node is unknown to storage or the broker refuses the message; a
/// stop the broker refused stays pending and goes out when it is back.
pub async fn stop_pump(
    commander: &Commander,
    node_id: &str,
    now: DateTime<Utc>,
) -> Result<u32, HubError> {
    let _held = commander.stop_lock(node_id).await;
    let version = next_version(commander.db(), node_id).await?;
    let row = stored(commander.db(), node_id).await?;
    let config = stop_config(&row, version);
    commit(
        commander,
        node_id,
        &config,
        Kind::Stop,
        Intent::Keep,
        None,
        now,
    )
    .await?;
    Ok(version)
}

/// The stop message of [`stop_pump`] at `version`.
fn stop_config(row: &sqlx::sqlite::SqliteRow, version: u32) -> NodeConfig {
    NodeConfig {
        power: None,
        peripherals: None,
        ..base_config(row, version)
    }
}

/// A partial change built on the stored intent, **with the pump disabled**,
/// validated by the contract and committed under the Node's configuration
/// lock: the one path of every partial setter (MOD-11). `Ok(Err(..))` is a
/// change the contract refuses; nothing is then published or reserved.
async fn partial(
    commander: &Commander,
    node_id: &str,
    now: DateTime<Utc>,
    plan: Option<PlanSent<'_>>,
    change: impl FnOnce(NodeConfig) -> NodeConfig,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    let _held = commander.config_lock(node_id).await;
    let version = next_version(commander.db(), node_id).await?;
    let row = stored(commander.db(), node_id).await?;
    let mut config = change(base_config(&row, version));
    // A block the Node cannot take now (it no longer lists the feature) is
    // not sent; it stays the plan's to resolve.
    config.peripherals = config.peripherals.and_then(|p| fit(p, &features(&row)));
    // A change may set anything but the version and the pump.
    debug_assert!(config.config_version == version && !config.pump.enabled);
    if let Err(e) = config.validate() {
        return Ok(Err(ConfigRejection::Contract(e)));
    }
    commit(
        commander,
        node_id,
        &config,
        Kind::Change,
        Intent::Set(&config),
        plan,
        now,
    )
    .await?;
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
    partial(commander, node_id, now, None, |base| NodeConfig {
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
    partial(commander, node_id, now, None, |base| NodeConfig {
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
    partial(commander, node_id, now, None, |base| NodeConfig {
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
    plan: Option<PlanSent<'_>>,
    now: DateTime<Utc>,
) -> Result<Result<u32, ConfigRejection>, HubError> {
    // A block the Node has not applied yet is merged in, not replaced: a Node
    // that slept through both gets what it would hold after both (MOD-11).
    partial(commander, node_id, now, plan, |base| NodeConfig {
        peripherals: Some(
            base.peripherals
                .map_or(peripherals, |pending| pending.merged(peripherals)),
        ),
        ..base
    })
    .await
}

/// The row [`pump_off_config`] and [`base_config`] read: the reported state,
/// the stored intent, the peripherals block's versions, the Node's listed
/// features and the version it last refused, with whether that version
/// carried a peripherals block.
async fn stored(db: &HubDb, node_id: &str) -> Result<sqlx::sqlite::SqliteRow, HubError> {
    sqlx::query(
        "SELECT n.telemetry_interval_seconds,n.power_mode,n.wake_interval_seconds,n.desired_config_json,n.peripherals_sent_version,n.peripherals_confirmed_version,n.applied_config_version,
                json_extract(n.status_json,'$.commands') AS commands,
                (SELECT max(v.version) FROM node_config_versions v WHERE v.node_id=n.node_id AND v.peripherals=1 AND v.state='rejected' AND v.rejection NOT IN ('watering','too_often')) AS refused_block_version
         FROM nodes n WHERE n.node_id=?",
    )
    .bind(node_id)
    .fetch_one(db.pool())
    .await
    .map_err(db_error)
}

/// The configuration features the Node lists in its last status.
fn features(row: &sqlx::sqlite::SqliteRow) -> Vec<String> {
    use sqlx::Row as _;
    row.get::<Option<String>, _>("commands")
        .and_then(|c| serde_json::from_str(&c).ok())
        .unwrap_or_default()
}

/// A peripherals block as far as a Node with these features can take it, as
/// the plan composes it (`api::components::configuration`): nothing without
/// `config.peripherals`, the monitoring fields only without
/// `config.hardware`, no fuel gauge without `config.gauge`.
fn fit(block: PeripheralConfig, features: &[String]) -> Option<PeripheralConfig> {
    use rhizo_mqtt_contract::payload::{GAUGE_FEATURE, HARDWARE_FEATURE, PERIPHERALS_FEATURE};
    let lists = |f: &str| features.iter().any(|x| x == f);
    if !lists(PERIPHERALS_FEATURE) {
        return None;
    }
    if !lists(HARDWARE_FEATURE) {
        return Some(PeripheralConfig {
            sht45: block.sht45,
            veml7700: block.veml7700,
            par: block.par,
            oled: block.oled,
            ..PeripheralConfig::default()
        });
    }
    Some(PeripheralConfig {
        battery_gauge: block.battery_gauge.filter(|_| lists(GAUGE_FEATURE)),
        ..block
    })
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

/// The stored peripherals block if it has still to reach the Node (MOD-11):
/// introduced after the newest version the Node applied with a block, and not
/// refused for good. The refusal is the one kept on the version
/// (`node_config_versions.state = 'rejected'`), so a later status that no
/// longer names it (a stop applied since) does not bring the block back. A
/// refusal for now (`watering`, `too_often`) is not for good: the block goes
/// again with the next change.
fn pending_block(row: &sqlx::sqlite::SqliteRow, intent: &NodeConfig) -> Option<PeripheralConfig> {
    use sqlx::Row as _;
    let sent = row.get::<Option<i64>, _>("peripherals_sent_version")?;
    let confirmed = row
        .get::<Option<i64>, _>("peripherals_confirmed_version")
        .unwrap_or(0);
    let refused = row
        .get::<Option<i64>, _>("refused_block_version")
        .is_some_and(|v| v >= sent);
    (sent > confirmed && !refused)
        .then_some(intent.peripherals)
        .flatten()
}

/// Discards a hardware plan (fourth review P1) as one operation under the
/// Node's configuration lock and in one transaction: the plan wanted becomes
/// `discard.desired_json` only over the revision the request read (a plan
/// saved or sent meanwhile makes this a conflict, so an older discard never
/// withdraws a newer plan), the withdrawn plan's sent metadata is cleared,
/// and, when a hardware change has not reached the Node, a new version
/// without it replaces the retained message and every version that carried
/// it is marked `superseded`. A Node that already took the change from the
/// broker keeps it; the plan then shows what the Node reports.
///
/// # Errors
/// [`HubError::Conflict`] when the plan changed meanwhile; storage failures.
/// A broker refusal leaves the withdrawing version `pending` for the retry
/// and the next connection.
pub async fn discard_plan(
    commander: &Commander,
    node_id: &str,
    discard: PlanDiscard<'_>,
    now: DateTime<Utc>,
) -> Result<Option<u32>, HubError> {
    use sqlx::Row as _;
    let _held = commander.config_lock(node_id).await;
    let row = stored(commander.db(), node_id).await?;
    let pending = row
        .get::<Option<i64>, _>("peripherals_sent_version")
        .is_some_and(|sent| {
            sent > row
                .get::<Option<i64>, _>("peripherals_confirmed_version")
                .unwrap_or(0)
        });
    if !pending {
        let mut tx = commander.db().pool().begin().await.map_err(db_error)?;
        write_discard(&mut tx, node_id, discard, None, now.timestamp_millis()).await?;
        tx.commit().await.map_err(db_error)?;
        return Ok(None);
    }
    let version = next_version(commander.db(), node_id).await?;
    let config = NodeConfig {
        peripherals: None,
        ..base_config(&row, version)
    };
    match commit(
        commander,
        node_id,
        &config,
        Kind::Change,
        Intent::Withdraw(&config, Some(discard)),
        None,
        now,
    )
    .await
    {
        Ok(()) | Err(HubError::Mqtt(_)) => Ok(Some(version)),
        Err(e) => Err(e),
    }
}

/// What a partial change starts from (MOD-11): the stored intent at
/// `version`, **with the pump disabled**, carrying the peripherals block only
/// while it has still to reach the Node ([`pending_block`]). Without a stored
/// intent (a Node configured before it was kept), what [`pump_off_config`]
/// reconstructs from the reported row.
fn base_config(row: &sqlx::sqlite::SqliteRow, version: u32) -> NodeConfig {
    use sqlx::Row as _;
    let fallback = pump_off_config(row, version);
    let Some(intent) = row
        .get::<Option<String>, _>("desired_config_json")
        .and_then(|j| serde_json::from_str::<NodeConfig>(&j).ok())
    else {
        return fallback;
    };
    NodeConfig {
        config_version: version,
        pump: fallback.pump,
        peripherals: pending_block(row, &intent),
        ..intent
    }
}

/// The peripherals block a complete configuration of this Node must carry:
/// the pending one, as far as the Node can take it. `None` when nothing is
/// pending.
///
/// # Errors
/// If the Node is unknown to storage.
pub async fn pending_peripherals(
    db: &HubDb,
    node_id: &str,
) -> Result<Option<PeripheralConfig>, HubError> {
    use sqlx::Row as _;
    let row = stored(db, node_id).await?;
    let Some(intent) = row
        .get::<Option<String>, _>("desired_config_json")
        .and_then(|j| serde_json::from_str::<NodeConfig>(&j).ok())
    else {
        return Ok(None);
    };
    Ok(pending_block(&row, &intent).and_then(|p| fit(p, &features(&row))))
}

/// Why [`resend_newest`] sends a Node's newest version again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Resend {
    /// A connection to the broker: [`lifecycle::restorable`].
    Restore,
    /// The bounded retry: [`lifecycle::retryable`], counted.
    Retry,
}

/// Sends a Node's newest version again, word for word under its own version,
/// if the lifecycle allows it now. `Ok(true)` when it went into the client
/// queue. Under the Node's lock, so a change being committed is not overtaken
/// by its predecessor.
async fn resend_newest(
    commander: &Commander,
    node_id: &str,
    why: Resend,
    now: i64,
) -> Result<bool, HubError> {
    use super::lifecycle::{self, Newest, State};
    use sqlx::Row as _;
    let _held = commander.config_lock(node_id).await;
    let Some(row) = sqlx::query("SELECT v.version,v.payload_json,v.state,v.rejection,v.attempts,v.next_attempt_at,n.applied_config_version,json_extract(n.status_json,'$.commands') AS commands FROM node_config_versions v JOIN nodes n USING(node_id) WHERE v.node_id=? ORDER BY v.version DESC LIMIT 1")
        .bind(node_id)
        .fetch_optional(commander.db().pool())
        .await
        .map_err(db_error)?
    else {
        return Ok(false);
    };
    let version: i64 = row.get("version");
    let Ok(config) = serde_json::from_str::<NodeConfig>(row.get::<&str, _>("payload_json")) else {
        tracing::error!(node_id = %node_id, version, "stored configuration unreadable; not sent again");
        return Ok(false);
    };
    let newest = Newest {
        version,
        state: State::parse(row.get::<&str, _>("state")),
        rejection: row.get::<Option<&str>, _>("rejection"),
        pump_enabled: config.pump.enabled,
        block_fits: config
            .peripherals
            .is_none_or(|b| fit(b, &features(&row)) == Some(b)),
    };
    let applied = row
        .get::<Option<i64>, _>("applied_config_version")
        .unwrap_or(0);
    let attempts: i64 = row.get("attempts");
    match why {
        Resend::Restore => {
            if let Err(reason) =
                lifecycle::restorable(newest, applied, commander.pump_released(node_id), attempts)
            {
                tracing::warn!(node_id = %node_id, version, reason, "configuration not restored");
                return Ok(false);
            }
        }
        Resend::Retry => {
            if !lifecycle::retryable(newest, attempts, row.get("next_attempt_at"), now)
                || applied >= version
            {
                return Ok(false);
            }
        }
    }
    // A try of an unconfirmed version claims it first (review P1): from the
    // state and count read here to `pending`, counted before the try (a
    // crash during it is a try too), so a refusal that arrives meanwhile is
    // not overwritten: `mark_enqueued` moves only `pending`. A connection is
    // a try as well, so reconnecting does not get around the budget. Putting
    // back a version the Node applied is no try and changes nothing.
    if lifecycle::is_attempt(newest, applied) {
        let claimed = sqlx::query("UPDATE node_config_versions SET state='pending',attempts=attempts+1,next_attempt_at=? WHERE node_id=? AND version=? AND state=? AND attempts=?")
            .bind(now + lifecycle::retry_delay(attempts + 1))
            .bind(node_id)
            .bind(version)
            .bind(newest.state.as_str())
            .bind(attempts)
            .execute(commander.db().pool())
            .await
            .map_err(db_error)?;
        if claimed.rows_affected() != 1 {
            // Changed since it was read (the Node reported, another try):
            // the next pass decides on what is there then.
            return Ok(false);
        }
    }
    let (node, payload) = envelope(node_id, &config)?;
    match put(commander, node, payload).await {
        Ok(()) => {
            mark_enqueued(commander, node_id, version).await;
            Ok(true)
        }
        Err(e) => {
            tracing::warn!(node_id = %node_id, version, error = %e, "configuration not sent again; it stays for the next try");
            Ok(false)
        }
    }
}

/// Puts every Node's newest configuration back on the broker, word for word
/// under its own version (MOD-11), as far as [`super::lifecycle::restorable`]
/// allows: after a broker restart that lost retained state, and for a version
/// the Hub committed but could not hand to the client (a crash between the
/// two, or a broker that was away). Called at every connection to the broker.
/// A Node that already applied the version ignores it; nothing is composed or
/// changed here.
///
/// # Errors
/// Storage failures; a failed publish is logged and left for the next
/// connection or the retry.
pub async fn restore_retained(commander: &Commander) -> Result<usize, HubError> {
    each_node(
        commander,
        Resend::Restore,
        commander.now().timestamp_millis(),
    )
    .await
}

/// One pass of the bounded retry (MOD-11): a newest version that could not
/// be handed to the client, or that the Node refused for now (`watering`,
/// `too_often`), is sent again after [`super::lifecycle::retry_delay`], at
/// most [`super::lifecycle::MAX_ATTEMPTS`] times; never a pump permission.
/// The tries stay visible on the version.
///
/// # Errors
/// Storage failures.
pub async fn retry_pending(commander: &Commander, now: DateTime<Utc>) -> Result<usize, HubError> {
    each_node(commander, Resend::Retry, now.timestamp_millis()).await
}

async fn each_node(commander: &Commander, why: Resend, now: i64) -> Result<usize, HubError> {
    use sqlx::Row as _;
    let rows = sqlx::query("SELECT DISTINCT node_id FROM node_config_versions")
        .fetch_all(commander.db().pool())
        .await
        .map_err(db_error)?;
    let mut sent = 0;
    for listed in rows {
        let node_id: String = listed.get("node_id");
        if resend_newest(commander, &node_id, why, now).await? {
            sent += 1;
        }
    }
    if sent > 0 {
        tracing::info!(sent, ?why, "Node configuration sent again");
    }
    Ok(sent)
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

        // Version 8 enables the pump and the Node has not applied it: a
        // permission that may never have reached the broker is not delivered
        // by a reconnection (review P1).
        assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
        assert!(api.transport.published().is_empty());
        // Once the Node reports it applied version 8, it is put back word for
        // word: the same version, the same payload.
        sqlx::query("UPDATE nodes SET applied_config_version=8 WHERE node_id='node-01'")
            .execute(api.db.pool())
            .await
            .unwrap();
        assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
        let messages = api.transport.published();
        assert_eq!(messages.len(), 1);
        assert!(messages[0].retain);
        let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeConfig> =
            rhizo_mqtt_contract::Envelope::from_json(&messages[0].payload).unwrap();
        assert_eq!(envelope.data.config_version, 8);
        let stored: String = sqlx::query_scalar(
            "SELECT payload_json FROM node_config_versions WHERE node_id='node-01' AND version=8",
        )
        .fetch_one(api.db.pool())
        .await
        .unwrap();
        assert_eq!(
            envelope.data,
            serde_json::from_str::<NodeConfig>(&stored).unwrap()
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
        assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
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
