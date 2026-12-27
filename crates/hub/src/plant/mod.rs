//! Plant configuration, analysis, and the inputs the recommendation engine
//! consumes (M5-006 … M5-015).
//!
//! Everything here reads storage and calls `rhizo-domain`. The decisions live in
//! the domain; this module is the adapter that assembles their inputs and
//! persists their conclusions.
//!
//! # This module still publishes nothing
//!
//! Nothing here or in its children holds a transport. M6 gave the *control loop*
//! a pump, but the loading, analysis, and input assembly stayed on this side of
//! the line: `control::irrigation` reads what this module produces and decides
//! through `rhizo_domain`, and `control::command` is the only path to the wire.
//! `no_commands_in_m5` still passes, because a plant with automation off still
//! produces advice and no command.
pub mod detect;
pub mod preset;
pub mod state;

use chrono::{DateTime, Duration, Utc};
use rhizo_domain::binding::{
    DeclaredActuator, DeclaredCapabilities, DeclaredSensor, required_kinds,
};
use rhizo_domain::dry_duration::{DryConfig, DryDuration};
use rhizo_domain::moisture_index::MoistureReference;
use rhizo_domain::plant::{ActuatorBinding, BindingRole, MeasurementPolicy, SensorBinding};
use rhizo_domain::profile::PlantProfile;
use rhizo_domain::recommend::RecommendationInputs;
use rhizo_domain::trend::{self, TrendSample, TrendVwcPerHour};
use rhizo_mqtt_contract::NodeId;
use rhizo_mqtt_contract::payload::{MeasurementKind, MeasurementPoint, SensorId};
use rhizo_storage::HubDb;
use rhizo_storage::repo::{binding as binding_repo, plant as plant_repo, query};

/// Decodes a stored kind name. An unrecognised name is preserved, never dropped
/// and never guessed at ([ADR-017](../../../../docs/adr/017-extensible-measurement-model.md)).
#[must_use]
pub fn kind_from_str(name: &str) -> MeasurementKind {
    serde_json::from_value(serde_json::Value::String(name.to_owned()))
        .unwrap_or_else(|_| MeasurementKind::Unknown(name.to_owned()))
}

/// Decodes a stored role. An unrecognised role is `advisory`, which is the role
/// that gates nothing (SAFETY-012).
#[must_use]
pub fn role_from_str(name: &str) -> BindingRole {
    match name {
        "control" => BindingRole::Control,
        "required" => BindingRole::Required,
        _ => BindingRole::Advisory,
    }
}

/// The wire name of a role.
#[must_use]
pub const fn role_name(role: BindingRole) -> &'static str {
    match role {
        BindingRole::Control => "control",
        BindingRole::Required => "required",
        BindingRole::Advisory => "advisory",
    }
}

/// A stored binding, decoded into its domain form alongside its row identity.
#[derive(Clone, Debug)]
pub struct BoundSensor {
    /// Row identity, so an edit or a delete can name it.
    pub binding_id: String,
    /// The domain binding.
    pub binding: SensorBinding,
}

/// Everything one plant is configured with.
#[derive(Clone, Debug)]
pub struct Loaded {
    /// The plant row.
    pub plant: plant_repo::PlantRow,
    /// The profile template, or the built-in default when the plant names none.
    pub profile: PlantProfile,
    /// Sensor bindings, decoded.
    pub sensors: Vec<BoundSensor>,
    /// The optional actuator binding. `None` is a normal monitoring plant.
    pub actuator: Option<ActuatorBinding>,
    /// Per-measurement policies, decoded.
    pub policies: Vec<MeasurementPolicy>,
    /// Both references for the bound probe, when they are recorded and usable.
    /// Present, the plant is judged on the relative index instead of VWC.
    pub moisture: Option<MoistureReference>,
}

impl Loaded {
    /// The `control`-role binding, if the plant has one whose kind may control.
    ///
    /// A stored control binding of a kind that is not control-eligible (one
    /// admitted before the contract classified it, such as `scale_raw`) reads
    /// as no control binding: the plant has no control reading and every
    /// decision fails closed, while the binding stays visible for the owner to
    /// remove (MOD-01).
    #[must_use]
    pub fn control(&self) -> Option<&BoundSensor> {
        self.sensors
            .iter()
            .find(|b| b.binding.role == BindingRole::Control && b.binding.kind.control_eligible())
    }
    /// The domain bindings, for the rules that take a slice.
    #[must_use]
    pub fn bindings(&self) -> Vec<SensorBinding> {
        self.sensors.iter().map(|b| b.binding.clone()).collect()
    }
    /// The policy for one kind, if configured.
    #[must_use]
    pub fn policy(&self, kind: &MeasurementKind) -> Option<&MeasurementPolicy> {
        self.policies.iter().find(|p| &p.kind == kind)
    }
    /// What a control reading means for a decision, or `None` when it may not be
    /// used. The only place a raw moisture reading becomes usable.
    ///
    /// With references, the index of a raw reading. A reading the Node itself
    /// calibrated is on another scale and is refused rather than mixed in.
    /// Without them, only a reading of `ok` quality counts, as before.
    #[must_use]
    pub fn control_value(&self, row: &query::MeasurementRow) -> Option<f64> {
        let value = row.value_num.filter(|v| v.is_finite())?;
        match self.moisture {
            Some(reference) if row.quality == "uncalibrated" => reference.index(value),
            Some(_) => None,
            None => (row.quality == "ok").then_some(value),
        }
    }
    /// The moisture threshold the references replace.
    #[must_use]
    pub fn moisture_target(&self) -> Option<f64> {
        self.moisture
            .map(|_| rhizo_domain::moisture_index::WATER_BELOW)
    }
    /// A binding for one kind, whatever its role.
    #[must_use]
    pub fn binding_for(&self, kind: &MeasurementKind) -> Option<&BoundSensor> {
        self.sensors.iter().find(|b| &b.binding.kind == kind)
    }
}

/// Reads a stored policy row into its domain form.
#[must_use]
pub fn policy_from_row(row: &binding_repo::MeasurementPolicyRow) -> MeasurementPolicy {
    MeasurementPolicy {
        kind: kind_from_str(&row.kind),
        target_min: row.target_min,
        target_max: row.target_max,
        warning_low: row.warning_low,
        warning_high: row.warning_high,
        critical_low: row.critical_low,
        critical_high: row.critical_high,
        stale_after_ms: u32::try_from(row.stale_after_ms).unwrap_or(u32::MAX),
        hysteresis: row.hysteresis,
        confirm_duration_ms: row
            .confirm_duration_ms
            .map(|v| u32::try_from(v).unwrap_or(u32::MAX)),
    }
}

/// Writes a domain policy back into its stored form.
#[must_use]
pub fn policy_to_row(
    plant_id: &str,
    policy: &MeasurementPolicy,
) -> binding_repo::MeasurementPolicyRow {
    binding_repo::MeasurementPolicyRow {
        plant_id: plant_id.to_owned(),
        kind: policy.kind.as_str().to_owned(),
        target_min: policy.target_min,
        target_max: policy.target_max,
        warning_low: policy.warning_low,
        warning_high: policy.warning_high,
        critical_low: policy.critical_low,
        critical_high: policy.critical_high,
        stale_after_ms: i64::from(policy.stale_after_ms),
        hysteresis: policy.hysteresis,
        confirm_duration_ms: policy.confirm_duration_ms.map(i64::from),
    }
}

/// Loads a plant and everything configured on it.
///
/// A plant that names no profile gets the built-in default template. A profile
/// is a *starting point*, and a plant without one is configured entirely by its
/// own `MeasurementPolicy` rows - which is the ADR-016 model working as
/// intended, not a degraded state.
pub async fn load(
    db: &HubDb,
    plant_id: &str,
) -> Result<Option<Loaded>, rhizo_storage::StorageError> {
    let Some(plant) = plant_repo::get(db, plant_id).await? else {
        return Ok(None);
    };
    let profile = match plant.profile_id.as_deref() {
        Some(id) => rhizo_storage::repo::profile::get(db, id)
            .await?
            .and_then(|row| serde_json::from_str::<PlantProfile>(&row.profile_json).ok())
            .unwrap_or_else(default_profile),
        None => default_profile(),
    };
    let sensors = binding_repo::sensor_bindings(db, plant_id)
        .await?
        .into_iter()
        .filter_map(|row| {
            Some(BoundSensor {
                binding_id: row.binding_id.clone(),
                binding: SensorBinding {
                    node_id: NodeId::parse(&row.node_id).ok()?,
                    sensor_id: SensorId::parse(&row.sensor_id).ok()?,
                    point: MeasurementPoint::parse(&row.point).ok()?,
                    kind: kind_from_str(&row.kind),
                    role: role_from_str(&row.role),
                },
            })
        })
        .collect();
    let actuator = binding_repo::actuator_binding(db, plant_id)
        .await?
        .and_then(|row| {
            Some(ActuatorBinding {
                node_id: NodeId::parse(&row.node_id).ok()?,
                actuator_id: SensorId::parse(&row.actuator_id).ok()?,
                kind: serde_json::from_value(serde_json::Value::String(row.kind)).ok()?,
            })
        });
    let policies = binding_repo::measurement_policies(db, plant_id)
        .await?
        .iter()
        .map(policy_from_row)
        .collect();
    let mut loaded = Loaded {
        plant,
        profile,
        sensors,
        actuator,
        policies,
        moisture: None,
    };
    let stored = stored_reference(db, &loaded).await?;
    loaded.moisture =
        stored.and_then(|(row, _)| MoistureReference::new(row.dry_raw?, row.wet_raw?).ok());
    Ok(Some(loaded))
}

/// The stored references with the control binding they belong to, or `None` when
/// the plant has none for the probe it is bound to now.
pub async fn stored_reference(
    db: &HubDb,
    loaded: &Loaded,
) -> Result<Option<(plant_repo::MoistureReferenceRow, SensorBinding)>, rhizo_storage::StorageError>
{
    let Some(bound) = loaded
        .control()
        .map(|b| &b.binding)
        .filter(|b| b.kind == MeasurementKind::SoilMoisture)
    else {
        return Ok(None);
    };
    let row = plant_repo::moisture_reference(db, loaded.plant.plant_id.as_str()).await?;
    Ok(row
        .filter(|row| {
            row.node_id == bound.node_id.to_string()
                && row.sensor_id == bound.sensor_id.as_str()
                && row.point == bound.point.as_str()
        })
        .map(|row| (row, bound.clone())))
}

/// The template a plant falls back to when it names no profile.
#[must_use]
pub fn default_profile() -> PlantProfile {
    PlantProfile::default_seed(rhizo_domain::ProfileId::from_uuid(uuid::Uuid::nil()))
}

/// The declared capabilities a binding may name, read from the M4 registry.
pub async fn declared_capabilities(
    db: &HubDb,
) -> Result<DeclaredCapabilities, rhizo_storage::StorageError> {
    let rows = binding_repo::declared_capabilities(db).await?;
    let mut declared = DeclaredCapabilities::default();
    for row in rows {
        let kinds: Vec<MeasurementKind> = serde_json::from_str(&row.kinds_json).unwrap_or_default();
        if row.class == "sensor" {
            declared.sensors.push(DeclaredSensor {
                node_id: row.node_id,
                sensor_id: row.capability_id,
                point: row.point.unwrap_or_else(|| "default".to_owned()),
                kinds,
            });
        } else if row.class == "actuator" {
            let kind = kinds
                .first()
                .map(rhizo_mqtt_contract::payload::MeasurementKind::as_str)
                .and_then(|k| serde_json::from_value(serde_json::Value::String(k.to_owned())).ok())
                .unwrap_or(rhizo_mqtt_contract::payload::ActuatorKind::Unknown);
            declared.actuators.push(DeclaredActuator {
                node_id: row.node_id,
                actuator_id: row.capability_id,
                kind,
            });
        }
    }
    Ok(declared)
}

/// The trend window every fit in M5 uses.
#[must_use]
pub fn trend_window() -> Duration {
    trend::default_window()
}

/// The control-freshness threshold for this plant, in milliseconds.
///
/// **SAFETY-005.** Two numbers answer the same question and the stricter one
/// wins: the plant's own `stale_after_ms`, and the Node cadence bound
/// `max(15 min, 3 x telemetry interval)`. Note which function is called -
/// [`crate::node::health::max_sample_age_seconds`] takes a *telemetry* cadence
/// and nothing else. `liveness_interval_seconds` is the other formula, it is
/// widened by a battery Node's declared wake interval, and it answers a
/// different question. Feeding it in here would let a Node advertise itself a
/// three-day freshness window (PRD 040 F-040-26).
#[must_use]
pub fn control_freshness_ms(policy_stale_after_ms: u32, telemetry_interval_seconds: i64) -> i64 {
    let from_cadence =
        crate::node::health::max_sample_age_seconds(telemetry_interval_seconds) * 1_000;
    i64::from(policy_stale_after_ms).min(from_cadence).max(1)
}

/// A stored row read as a domain trend sample.
#[must_use]
pub fn to_trend_sample(row: &query::MeasurementRow) -> TrendSample {
    TrendSample {
        // A row with no numeric value is a failed or rejected read. It is
        // excluded from the fit rather than fitted as zero.
        value: row.value_num.unwrap_or(f64::NAN),
        at: chrono::DateTime::from_timestamp_millis(row.received_at).unwrap_or_default(),
        valid: row.value_num.is_some_and(f64::is_finite) && row.quality == "ok",
    }
}

/// Everything the tick needed to compute, kept together so the API can report
/// the same numbers the engine used.
#[derive(Clone, Debug)]
pub struct Analysis {
    /// The engine inputs.
    pub inputs: RecommendationInputs,
    /// The dry-duration accumulator after this evaluation.
    pub dry: DryDuration,
    /// The control kind's latest reading, for display.
    pub latest_moisture: Option<f64>,
    /// The EC trend, when one could be fitted.
    pub ec_trend: Option<rhizo_domain::ec::TrendUsCmPerHour>,
    /// The latest EC reading, for display and for the warning.
    pub latest_ec: Option<f64>,
}

/// Assembles the recommendation inputs for one plant.
///
/// Pure decisions stay in the domain; this function only reads. `now` is the
/// Hub clock, supplied by the caller - every age below is measured against
/// **Hub receipt time**, never a Node timestamp (SAFETY-005).
pub async fn analyse(
    db: &HubDb,
    loaded: &Loaded,
    now: DateTime<Utc>,
) -> Result<Analysis, rhizo_storage::StorageError> {
    let now_ms = now.timestamp_millis();
    let plant_id = loaded.plant.plant_id.as_str();
    let control = loaded.control();
    let (latched, holds) = crate::control::inputs::records(db, plant_id, now_ms).await?;
    let recorded_lockout = latched
        .into_iter()
        .chain(holds.into_iter().map(|hold| hold.reason))
        .min_by_key(|reason| rhizo_domain::irrigation::display_rank(*reason));

    let mut latest_moisture = None;
    let mut latest_invalid = false;
    let mut sample_age = None;
    let mut trend_value: Option<TrendVwcPerHour> = None;
    let mut samples_in_window = 0;
    let mut freshness_ms = i64::from(u32::MAX);
    let mut control_rows: Vec<query::MeasurementRow> = Vec::new();

    if let Some(bound) = control {
        let node = bound.binding.node_id.to_string();
        let sensor = bound.binding.sensor_id.as_str();
        let point = bound.binding.point.as_str();
        let kind = bound.binding.kind.as_str();
        let cadence = query::telemetry_interval_seconds(db, &node)
            .await?
            .unwrap_or(300);
        let stale_after = loaded
            .policy(&bound.binding.kind)
            .map_or(u32::MAX, |p| p.stale_after_ms);
        freshness_ms = control_freshness_ms(stale_after, cadence);
        if let Some(latest) = query::latest_measurement(db, &node, sensor, point, kind).await? {
            sample_age = Some(Duration::milliseconds(
                now_ms.saturating_sub(latest.received_at).max(0),
            ));
            match loaded.control_value(&latest) {
                Some(value) => latest_moisture = Some(value),
                None => latest_invalid = true,
            }
        }
        let window = trend_window();
        let rows = query::measurements_for(
            db,
            &node,
            sensor,
            point,
            kind,
            now_ms - window.num_milliseconds(),
            now_ms,
            5_000,
        )
        .await?;
        let samples: Vec<TrendSample> = rows
            .iter()
            .map(|row| {
                let value = loaded.control_value(row);
                TrendSample {
                    value: value.unwrap_or(f64::NAN),
                    valid: value.is_some(),
                    ..to_trend_sample(row)
                }
            })
            .collect();
        samples_in_window = samples.iter().filter(|s| s.valid).count();
        trend_value = trend::fit(&samples, window).map(|t| TrendVwcPerHour(t.per_hour));
        control_rows = rows;
    }

    // The dry-duration accumulator, advanced by the observed interval only.
    let stored = plant_repo::dry_state(db, plant_id).await?;
    let mut dry = DryDuration {
        dry_ms: stored.dry_ms,
        last_sample_at: stored
            .last_sample_at
            .and_then(DateTime::from_timestamp_millis),
    };
    // A target written for VWC says nothing about the relative index.
    let target_min = loaded.moisture_target().unwrap_or_else(|| {
        control
            .and_then(|b| loaded.policy(&b.binding.kind))
            .and_then(|p| p.target_min)
            .unwrap_or(loaded.profile.target_min_vwc)
    });
    // Every sample not yet folded in, oldest first. Advancing one reading per
    // *tick* would make the debounce a property of how often the loop runs
    // rather than of what the plant did: a 30-second tick and a 5-minute cadence
    // would over-count, and a slow tick would under-count. Folding the observed
    // series instead means the accumulator answers the same thing whatever the
    // loop's timing, and a restart replays cleanly from the last sample it saw.
    let config = DryConfig {
        target_min,
        stale_after: Duration::milliseconds(freshness_ms),
    };
    let already_seen = dry
        .last_sample_at
        .map_or(i64::MIN, |v| v.timestamp_millis());
    for row in control_rows
        .iter()
        .filter(|row| row.received_at > already_seen)
    {
        let value = loaded.control_value(row);
        let at = DateTime::from_timestamp_millis(row.received_at).unwrap_or(now);
        dry.observe(value, at, &config);
    }
    plant_repo::put_dry_state(
        db,
        plant_id,
        plant_repo::DryStateRow {
            dry_ms: dry.dry_ms,
            last_sample_at: dry.last_sample_at.map(|v| v.timestamp_millis()),
        },
        now_ms,
    )
    .await?;

    // Required-role bindings must be healthy and have a usable, fresh sample.
    // Node health alone is not measurement evidence: a healthy leak or tank
    // sensor with no current value is still uncertainty (SAFETY-012).
    let mut required_healthy = true;
    for bound in loaded
        .sensors
        .iter()
        .filter(|b| b.binding.role == BindingRole::Required)
    {
        let node = bound.binding.node_id.to_string();
        let healthy = query::sensor_healthy(db, &node, bound.binding.sensor_id.as_str()).await?;
        if healthy != Some(true) {
            required_healthy = false;
            continue;
        }
        let Some(policy) = loaded.policy(&bound.binding.kind) else {
            required_healthy = false;
            continue;
        };
        let cadence = query::telemetry_interval_seconds(db, &node)
            .await?
            .unwrap_or(300);
        let max_age = control_freshness_ms(policy.stale_after_ms, cadence);
        let latest = query::latest_measurement(
            db,
            &node,
            bound.binding.sensor_id.as_str(),
            bound.binding.point.as_str(),
            bound.binding.kind.as_str(),
        )
        .await?;
        let usable = latest.is_some_and(|row| {
            let has_typed_value = row.value_num.is_some_and(f64::is_finite)
                || row.value_bool.is_some_and(|value| matches!(value, 0 | 1));
            row.quality == "ok"
                && has_typed_value
                && now_ms.saturating_sub(row.received_at).max(0) < max_age
        });
        if !usable {
            required_healthy = false;
        }
    }

    let last_watering = plant_repo::last_watering_at(db, plant_id).await?;
    let time_since_last_watering =
        last_watering.map(|at| Duration::milliseconds(now_ms.saturating_sub(at).max(0)));

    // EC is recorded, trended, and warned about. It reaches no decision below.
    let mut latest_ec = None;
    let mut ec_trend = None;
    if let Some(bound) = loaded.binding_for(&MeasurementKind::SoilEc) {
        let node = bound.binding.node_id.to_string();
        let sensor = bound.binding.sensor_id.as_str();
        let point = bound.binding.point.as_str();
        latest_ec = query::latest_measurement(db, &node, sensor, point, "soil_ec")
            .await?
            .and_then(|r| r.value_num);
        let window = trend_window();
        let rows = query::measurements_for(
            db,
            &node,
            sensor,
            point,
            "soil_ec",
            now_ms - window.num_milliseconds(),
            now_ms,
            5_000,
        )
        .await?;
        let samples: Vec<TrendSample> = rows.iter().map(to_trend_sample).collect();
        ec_trend = rhizo_domain::ec::ec_trend(&samples, window);
    }

    let inputs = RecommendationInputs {
        moisture_vwc: latest_moisture,
        latest_sample_invalid: latest_invalid,
        sample_age,
        max_sample_age: Duration::milliseconds(freshness_ms),
        target_min,
        dry_duration: dry.duration(),
        dry_confirm: Duration::minutes(i64::from(loaded.profile.dry_confirm_minutes)),
        time_since_last_watering,
        cooldown: Duration::milliseconds(
            (loaded.profile.cooldown_hours * 3_600_000.0).max(0.0) as i64
        ),
        dose_ml: loaded.profile.dose_ml,
        has_actuator: loaded.actuator.is_some(),
        required_sensors_healthy: required_healthy,
        // The best-ranked recorded lockout, from the records - not from the
        // display summary, which only ever shows what a pass last decided.
        lockout: recorded_lockout,
        trend: trend_value,
        samples_in_window,
        has_weight_sensor: loaded.binding_for(&MeasurementKind::PotWeight).is_some(),
    };
    Ok(Analysis {
        inputs,
        dry,
        latest_moisture,
        ec_trend,
        latest_ec,
    })
}

/// Decodes a stored lockout name. An unrecognised lockout is `Unknown`, which
/// still blocks: an unreadable lockout is not an absent one (SAFETY-012).
#[must_use]
pub fn lockout_from_str(name: &str) -> Option<rhizo_domain::LockoutReason> {
    serde_json::from_value(serde_json::Value::String(name.to_owned())).ok()
}

/// The reason to show for several stored lockout names: the best-ranked, so
/// it never depends on their order. `Unknown` for an empty list, which no
/// caller should pass and which still refuses.
#[must_use]
pub fn best_lockout(names: &[String]) -> rhizo_domain::LockoutReason {
    names
        .iter()
        .map(|name| lockout_from_str(name).unwrap_or(rhizo_domain::LockoutReason::Unknown))
        .min_by_key(|reason| rhizo_domain::irrigation::display_rank(*reason))
        .unwrap_or(rhizo_domain::LockoutReason::Unknown)
}

/// The wire name of a lockout.
#[must_use]
pub fn lockout_name(reason: rhizo_domain::LockoutReason) -> String {
    serde_json::to_value(reason)
        .ok()
        .and_then(|v| v.as_str().map(ToOwned::to_owned))
        .unwrap_or_else(|| "unknown".to_owned())
}

/// Persists one irrigation-state transition as a plant event.
///
/// Every transition is recorded, and steady state is not. A low-frequency write
/// that makes "what did the system think, and when" reconstructable months later
/// \- the question actually asked when a plant dies (ADR-010, M6-014).
pub async fn record_irrigation_transition(
    db: &HubDb,
    plant_id: &str,
    from: rhizo_domain::state::IrrigationState,
    to: rhizo_domain::state::IrrigationState,
    at: i64,
) -> Result<(), rhizo_storage::StorageError> {
    use rhizo_domain::irrigation::types::state_name;
    plant_repo::record_plant_event(
        db,
        Some(plant_id),
        &format!("irrigation:{plant_id}:{at}:{}", state_name(to)),
        "irrigation_state_changed",
        "info",
        Some(&serde_json::json!({ "from": state_name(from), "to": state_name(to) })),
        at,
    )
    .await?;
    Ok(())
}

/// The kinds a plant's `required` bindings cover, for the offline policy.
#[must_use]
pub fn plant_required_kinds(loaded: &Loaded) -> Vec<MeasurementKind> {
    required_kinds(&loaded.bindings())
}

#[cfg(test)]
mod lockout_names {
    use rhizo_domain::LockoutReason;
    use rhizo_storage::repo::lockout::{DERIVED_REASONS, HOLD_REASONS, LATCH_REASONS};

    /// Every reason, by an exhaustive match: a new variant fails to compile
    /// here until someone decides which list it belongs to.
    fn all() -> [LockoutReason; 13] {
        let every = [
            LockoutReason::Leak,
            LockoutReason::TankLow,
            LockoutReason::StaleData,
            LockoutReason::SensorFault,
            LockoutReason::DailyLimit,
            LockoutReason::MaxDosesReached,
            LockoutReason::NoDeliveryDetected,
            LockoutReason::Uncertain,
            LockoutReason::ClockUnsynced,
            LockoutReason::PumpFault,
            LockoutReason::UnconfirmedDose,
            LockoutReason::NoActuator,
            LockoutReason::Unknown,
        ];
        for reason in every {
            match reason {
                LockoutReason::Leak
                | LockoutReason::TankLow
                | LockoutReason::StaleData
                | LockoutReason::SensorFault
                | LockoutReason::DailyLimit
                | LockoutReason::MaxDosesReached
                | LockoutReason::NoDeliveryDetected
                | LockoutReason::Uncertain
                | LockoutReason::ClockUnsynced
                | LockoutReason::PumpFault
                | LockoutReason::UnconfirmedDose
                | LockoutReason::NoActuator
                | LockoutReason::Unknown => {}
            }
        }
        every
    }

    /// The storage layer classifies lockouts by name, and can't see the enum.
    /// Each name is in exactly one list, the lists name nothing else, and the
    /// latches are exactly the reasons the gate refuses to auto-clear (F-060-41).
    #[test]
    fn the_storage_lists_partition_every_lockout_reason() {
        let mut listed: Vec<&str> = LATCH_REASONS
            .iter()
            .chain(HOLD_REASONS.iter())
            .chain(DERIVED_REASONS.iter())
            .copied()
            .collect();
        listed.sort_unstable();
        let mut names: Vec<String> = all().into_iter().map(super::lockout_name).collect();
        names.sort_unstable();
        assert_eq!(listed, names, "each reason in exactly one list");

        for reason in all() {
            let name = super::lockout_name(reason);
            assert_eq!(
                LATCH_REASONS.contains(&name.as_str()),
                !rhizo_domain::irrigation::is_auto_clearable(reason),
                "{name}"
            );
            // And each list is exactly the domain's class of that name.
            let class = rhizo_domain::irrigation::lockout_class(reason);
            let listed = if LATCH_REASONS.contains(&name.as_str()) {
                rhizo_domain::irrigation::LockoutClass::Latch
            } else if HOLD_REASONS.contains(&name.as_str()) {
                rhizo_domain::irrigation::LockoutClass::Hold
            } else {
                rhizo_domain::irrigation::LockoutClass::Derived
            };
            assert_eq!(listed, class, "{name}");
        }
    }
}

#[cfg(test)]
mod control_binding_tests {
    use crate::api::testsupport::{TestApi, base};
    use rhizo_storage::repo::binding::{SensorBindingRow, upsert_sensor_binding};

    async fn stored(api: &TestApi, kind: &str) {
        upsert_sensor_binding(
            &api.db,
            &SensorBindingRow {
                binding_id: format!("b-{kind}"),
                plant_id: "fern-01".into(),
                node_id: "node-01".into(),
                sensor_id: "scale-0".into(),
                point: "default".into(),
                kind: kind.into(),
                role: "control".into(),
                created_at: base().timestamp_millis(),
            },
        )
        .await
        .unwrap();
    }

    /// MOD-01: a control binding stored before scale diagnostics were
    /// classified is no control reading at all, so decisions fail closed.
    #[tokio::test]
    async fn a_stored_control_binding_on_a_diagnostic_kind_is_not_used() {
        let api = TestApi::start().await;
        api.plant("fern-01").await;
        stored(&api, "scale_raw").await;
        let loaded = super::load(&api.db, "fern-01").await.unwrap().unwrap();
        assert_eq!(loaded.sensors.len(), 1, "the binding stays visible");
        assert!(loaded.control().is_none());
    }

    #[tokio::test]
    async fn a_stored_pot_weight_control_binding_is_used() {
        let api = TestApi::start().await;
        api.plant("fern-01").await;
        stored(&api, "pot_weight").await;
        let loaded = super::load(&api.db, "fern-01").await.unwrap().unwrap();
        assert!(loaded.control().is_some());
    }
}
