//! Assembling [`IrrigationInputs`] from storage.
//!
//! The adapter between "what SQLite holds" and "what the pure gate reads". Every
//! age below is measured against the **Hub** `received_at` and never against a
//! Node timestamp: a Node with a backwards clock must not be able to make
//! stale data look fresh (SAFETY-005).
//!
//! # Bindings own the whole identity
//!
//! Every read names the complete `(node_id, sensor_id, point, kind)` a binding
//! declares. A second, unbound probe on the same Node reporting the same kind
//! at the same point is not evidence about this plant, and the M5 review found
//! exactly that hole in the recommendation path. It is not reopened here.
//!
//! # What is absent stays absent
//!
//! Nothing here substitutes a default for a missing reading. A silent leak
//! sensor produces [`LeakState::Unknown`], a silent tank produces
//! [`TankState::Unknown`], and both refuse (SAFETY-012). The one place a
//! fallback appears is the freshness *threshold*, which falls back to the
//! stricter of the plant's policy and the Node cadence - never to a longer
//! window.

use chrono::{DateTime, Duration, Utc};
use rhizo_domain::irrigation::types::{
    EvaluationMode, Hold, IrrigationInputs, LeakState, RequiredInput, RequiredInputState,
    TankState, WeightSample, state_from_str,
};
use rhizo_domain::plant::{ActuatorBinding, AutomationPolicy, BindingRole, SensorBinding};
use rhizo_domain::profile::SoilSample;
use rhizo_domain::state::IrrigationState;
use rhizo_mqtt_contract::payload::MeasurementKind;
use rhizo_storage::HubDb;
use rhizo_storage::repo::{command as command_repo, lockout as lockout_repo, query};

use crate::node::connectivity;
use crate::plant::{self, Loaded, control_freshness_ms};

/// Everything the gate reads, owned so the borrowed view can be built from it.
///
/// `IrrigationInputs` is a borrow of this. Keeping the two apart means the gate
/// stays a pure function over data, and the database work happens exactly once
/// per tick rather than once per check.
#[derive(Clone, Debug)]
pub struct Gathered {
    /// The persisted irrigation state, or the starting one for a new plant.
    pub state: IrrigationState,
    /// The plant's automation configuration.
    pub automation: AutomationPolicy,
    /// The latest control reading.
    pub soil: Option<SoilSample>,
    /// The reading taken before the current cycle's first dose.
    pub pre_dose_soil: Option<SoilSample>,
    /// The latest pot-scale reading.
    pub weight: Option<WeightSample>,
    /// The pot-scale reading taken before the current cycle's first dose.
    pub pre_dose_weight: Option<WeightSample>,
    /// The reservoir.
    pub tank: Option<TankState>,
    /// The leak signal.
    pub leak: LeakState,
    /// The plant's sensor bindings.
    pub bindings: Vec<SensorBinding>,
    /// The optional actuation route.
    pub actuator: Option<ActuatorBinding>,
    /// The resolved control-freshness limit, already narrowed by the cadence
    /// bound. See [`resolved_freshness`].
    pub control_max_age: Duration,
    /// The resolved reservoir-freshness limit, narrowed the same way.
    pub tank_max_age: Duration,
    /// Required measurements other than leak and tank.
    pub required: Vec<RequiredInput>,
    /// The rolling 24-hour total, derived from rows.
    pub delivered_last_24h_ml: f32,
    /// Doses delivered in the current cycle.
    pub doses_this_cycle: u8,
    /// When the running cycle's first dose was issued, kept across passes so
    /// the cooldown can leave that cycle's own doses out (M11-018).
    pub cycle_started_at: Option<i64>,
    /// When the last cycle completed.
    pub last_cycle_completed_at: Option<DateTime<Utc>>,
    /// The last watering outside the running automatic cycle, from rows
    /// (M11-018). See [`command_repo::last_watering_outside_cycle`].
    pub last_watering_at: Option<DateTime<Utc>>,
    /// The absorption deadline in force.
    pub wait_until: Option<DateTime<Utc>>,
    /// The operator's opt-in.
    pub auto_watering_enabled: bool,
    /// Whether the actuator's Node is reachable.
    pub node_online: bool,
    /// Whether the actuator's Node is asleep inside its own wake window.
    pub node_sleeping: bool,
    /// Continuous observed dryness.
    pub dry_duration: Duration,
    /// Whether any bound Node is still replaying buffered history.
    pub reconciling: bool,
    /// The display summary (`plants.lockout_reason`) as stored, so a pass
    /// rewrites it only when it changed. **Never a watering input.**
    pub summary: Option<String>,
    /// Every latch recorded against this plant, from `plant_lockouts`.
    pub latched: Vec<rhizo_domain::state::LockoutReason>,
    /// Every hold recorded against this plant that is still active.
    pub holds: Vec<Hold>,
    /// The command currently in flight, if any.
    pub active_command_id: Option<String>,
    /// The Node the actuator lives on, for convenience.
    pub actuator_node: Option<String>,
    /// Rain postpones the next automatic dose until this time (PRD 190).
    pub rain_defer_until: Option<DateTime<Utc>>,
}

impl Gathered {
    /// The borrowed view the pure functions take.
    #[must_use]
    pub fn inputs(&self, now: DateTime<Utc>, mode: EvaluationMode) -> IrrigationInputs<'_> {
        IrrigationInputs {
            now,
            state: &self.state,
            mode,
            latest_soil: self.soil.as_ref(),
            pre_dose_soil: self.pre_dose_soil.as_ref(),
            latest_weight: self.weight.as_ref(),
            pre_dose_weight: self.pre_dose_weight.as_ref(),
            tank: self.tank,
            leak: self.leak,
            sensor_bindings: &self.bindings,
            actuator_binding: self.actuator.as_ref(),
            control_max_age: self.control_max_age,
            tank_max_age: self.tank_max_age,
            automation: &self.automation,
            delivered_last_24h_ml: self.delivered_last_24h_ml,
            doses_this_cycle: self.doses_this_cycle,
            last_cycle_completed_at: self.last_cycle_completed_at,
            last_watering_at: self.last_watering_at,
            wait_until: self.wait_until,
            auto_watering_enabled: self.auto_watering_enabled,
            node_online: self.node_online,
            dry_duration: self.dry_duration,
            reconciling: self.reconciling,
            required_inputs: &self.required,
            latched: &self.latched,
            holds: &self.holds,
            rain_defer_until: self.rain_defer_until,
        }
    }

    /// The stored irrigation state as a row, ready to be transitioned.
    #[must_use]
    pub fn state_row(&self, now_ms: i64) -> command_repo::IrrigationStateRow {
        command_repo::IrrigationStateRow {
            state: rhizo_domain::irrigation::types::state_name(self.state).to_owned(),
            state_since: now_ms,
            doses_this_cycle: i64::from(self.doses_this_cycle),
            cycle_started_at: self.cycle_started_at,
            last_cycle_completed_at: self.last_cycle_completed_at.map(|v| v.timestamp_millis()),
            wait_until: self.wait_until.map(|v| v.timestamp_millis()),
            active_command_id: self.active_command_id.clone(),
            pre_dose_vwc: self.pre_dose_soil.and_then(|s| s.moisture_vwc),
            pre_dose_grams: self.pre_dose_weight.and_then(|s| s.grams),
        }
    }
}

/// The recorded lockouts of a live plant, as the gate's inputs.
///
/// The **only** source of the gate's latched and held inputs. A stored name
/// nobody recognises is `Unknown`, which is a latch (SAFETY-012); so is any
/// row the table calls a latch, whatever its name says. A deadline too large to
/// represent is treated as never ending rather than as already over.
pub async fn records(
    db: &HubDb,
    plant_id: &str,
    now_ms: i64,
) -> Result<(Vec<rhizo_domain::state::LockoutReason>, Vec<Hold>), rhizo_storage::StorageError> {
    let mut latched = Vec::new();
    let mut holds = Vec::new();
    for record in lockout_repo::active(db, plant_id, now_ms).await? {
        let reason = plant::lockout_from_str(&record.reason)
            .unwrap_or(rhizo_domain::state::LockoutReason::Unknown);
        match (record.kind, record.hold_until) {
            (lockout_repo::LockoutKind::Hold, Some(until)) => holds.push(Hold {
                reason,
                until: DateTime::from_timestamp_millis(until).unwrap_or(DateTime::<Utc>::MAX_UTC),
            }),
            (lockout_repo::LockoutKind::Latch, _) | (lockout_repo::LockoutKind::Hold, None) => {
                latched.push(reason);
            }
        }
    }
    Ok((latched, holds))
}

/// The stream and freshness boundary a `leak` latch may be cleared against:
/// the bound leak sensor, and the same freshness limit the gate applies to it.
/// `None` for a plant with no leak binding, which therefore cannot demonstrate
/// a dry tray (SAFETY-012). Owned, so the caller can borrow it as
/// `rhizo_storage::repo::lockout::LeakEvidence`.
pub async fn leak_evidence(
    db: &HubDb,
    loaded: &Loaded,
    now_ms: i64,
) -> Result<Option<(String, String, String, i64)>, rhizo_storage::StorageError> {
    let Some(bound) = loaded.binding_for(&MeasurementKind::LeakState) else {
        return Ok(None);
    };
    let binding = &bound.binding;
    let max_age = freshness_ms(db, loaded, binding).await?;
    Ok(Some((
        binding.node_id.to_string(),
        binding.sensor_id.as_str().to_owned(),
        binding.point.as_str().to_owned(),
        // `read_leak` calls a reading stale at `age >= max_age`, so a fresh one
        // was received strictly after this instant.
        now_ms.saturating_sub(max_age),
    )))
}

/// The bound Components of a plant that are out of service, as (Node, id).
async fn out_of_service(
    db: &HubDb,
    loaded: &Loaded,
) -> Result<Vec<(String, String)>, rhizo_storage::StorageError> {
    let rows: Vec<(String, String)> = sqlx::query_as(
        "SELECT s.node_id, s.component_id FROM component_service s
         JOIN sensor_bindings b ON b.node_id=s.node_id AND b.sensor_id=s.component_id
         WHERE b.plant_id=?",
    )
    .bind(loaded.plant.plant_id.as_str())
    .fetch_all(db.pool())
    .await
    .map_err(|e| rhizo_storage::StorageError::Database(e.to_string()))?;
    Ok(rows)
}

/// Reads everything one plant's watering decision may consider.
pub async fn gather(
    db: &HubDb,
    loaded: &Loaded,
    dry_duration: Duration,
    now: DateTime<Utc>,
) -> Result<Gathered, rhizo_storage::StorageError> {
    let now_ms = now.timestamp_millis();
    let plant_id = loaded.plant.plant_id.as_str();

    let stored = command_repo::irrigation_state(db, plant_id).await?;
    let state = stored
        .as_ref()
        .map_or(IrrigationState::Normal, |row| state_from_str(&row.state));

    // A Component the owner took out of service reads as missing (M13-032):
    // the decision fails closed exactly as for an unplugged probe.
    let out = out_of_service(db, loaded).await?;
    let usable = |b: &SensorBinding| {
        !out.contains(&(b.node_id.to_string(), b.sensor_id.as_str().to_owned()))
    };

    // The control reading, from the exact bound stream.
    let mut soil = None;
    if let Some(bound) = loaded.control().filter(|b| usable(&b.binding)) {
        soil = query::latest_measurement(
            db,
            bound.binding.node_id.as_ref(),
            bound.binding.sensor_id.as_str(),
            bound.binding.point.as_str(),
            bound.binding.kind.as_str(),
        )
        .await?
        .map(|row| SoilSample {
            moisture_vwc: loaded.control_value(&row),
            received_at: DateTime::from_timestamp_millis(row.received_at).unwrap_or(now),
        });
    }

    // The pot scale, where one is bound.
    let mut weight = None;
    if let Some(bound) = loaded.binding_for(&MeasurementKind::PotWeight) {
        weight = read_scalar(db, &bound.binding, now_ms)
            .await?
            .map(|(value, received_at)| WeightSample {
                grams: value,
                received_at,
            });
    }

    // Leak and tank, the two hard vetoes, each with its own tri-state.
    let leak = match loaded.binding_for(&MeasurementKind::LeakState) {
        None => LeakState::Unknown,
        Some(bound) if !usable(&bound.binding) => LeakState::Unknown,
        Some(bound) => read_leak(db, loaded, &bound.binding, now_ms).await?,
    };
    let tank = match loaded.binding_for(&MeasurementKind::TankLevel) {
        None => None,
        Some(bound) if !usable(&bound.binding) => Some(TankState::Unknown),
        Some(bound) => Some(read_tank(db, &bound.binding, now_ms).await?),
    };

    // Every other `required` binding, so a plant that declared one is not
    // watered while it is silent (SAFETY-017).
    let mut required = Vec::new();
    for bound in loaded
        .sensors
        .iter()
        .filter(|b| b.binding.role == BindingRole::Required)
        .filter(|b| {
            !matches!(
                b.binding.kind,
                MeasurementKind::LeakState | MeasurementKind::TankLevel
            )
        })
    {
        let state = if usable(&bound.binding) {
            read_required(db, loaded, &bound.binding, now_ms).await?
        } else {
            RequiredInputState::Missing
        };
        required.push(RequiredInput {
            kind: bound.binding.kind.clone(),
            state,
        });
    }

    let actuator_node = loaded.actuator.as_ref().map(|a| a.node_id.to_string());
    let (node_online, node_sleeping, reconciling) = match actuator_node.as_deref() {
        None => (false, false, false),
        Some(node) => node_reachability(db, node, now_ms).await?,
    };

    // Through `window_start`, not recomputed here. It is the one place the
    // window's *shape* is stated - rolling, never a calendar day (SAFETY-006) -
    // and a second expression saying the same thing is a second thing to change.
    let delivered = command_repo::delivered_in_window(
        db,
        plant_id,
        rhizo_domain::irrigation::budget::window_start(now).timestamp_millis(),
    )
    .await?;

    // Every watering restarts the pause, whoever did it (M11-018).
    let cycle_started_at = stored.as_ref().and_then(|row| row.cycle_started_at);
    let last_watering_at =
        command_repo::last_watering_outside_cycle(db, plant_id, cycle_started_at)
            .await?
            .and_then(DateTime::from_timestamp_millis);

    let summary = command_repo::lockout(db, plant_id)
        .await?
        .map(|(reason, ..)| reason);
    let (latched, holds) = records(db, plant_id, now_ms).await?;
    let mut automation =
        AutomationPolicy::from_profile(&loaded.profile, loaded.plant.auto_watering_enabled, None);
    if let Some(target) = loaded.moisture_target() {
        automation.target_min_vwc = target;
    }

    Ok(Gathered {
        state,
        automation,
        soil,
        pre_dose_soil: stored.as_ref().and_then(|row| {
            row.pre_dose_vwc.map(|vwc| SoilSample {
                moisture_vwc: Some(vwc),
                // The baseline's own age never gates anything; the gate reads
                // the *latest* sample's freshness. Dating it at the cycle start
                // keeps the type honest without inventing a receipt time.
                received_at: DateTime::from_timestamp_millis(row.state_since).unwrap_or(now),
            })
        }),
        weight,
        pre_dose_weight: stored.as_ref().and_then(|row| {
            row.pre_dose_grams.map(|grams| WeightSample {
                grams: Some(grams),
                received_at: DateTime::from_timestamp_millis(row.state_since).unwrap_or(now),
            })
        }),
        tank,
        leak,
        bindings: loaded.bindings(),
        actuator: loaded.actuator.clone(),
        control_max_age: resolved_freshness(db, loaded, loaded.control().map(|b| &b.binding))
            .await?,
        tank_max_age: resolved_freshness(
            db,
            loaded,
            loaded
                .binding_for(&MeasurementKind::TankLevel)
                .map(|b| &b.binding),
        )
        .await?,
        required,
        delivered_last_24h_ml: delivered as f32,
        doses_this_cycle: stored.as_ref().map_or(0, |row| {
            u8::try_from(row.doses_this_cycle).unwrap_or(u8::MAX)
        }),
        last_cycle_completed_at: stored
            .as_ref()
            .and_then(|row| row.last_cycle_completed_at)
            .and_then(DateTime::from_timestamp_millis),
        cycle_started_at,
        last_watering_at,
        wait_until: stored
            .as_ref()
            .and_then(|row| row.wait_until)
            .and_then(DateTime::from_timestamp_millis),
        auto_watering_enabled: loaded.plant.auto_watering_enabled,
        node_online,
        node_sleeping,
        dry_duration,
        reconciling,
        summary,
        latched,
        holds,
        active_command_id: stored.and_then(|row| row.active_command_id),
        actuator_node,
        // Fails open: an unreadable or untrusted gauge postpones nothing.
        rain_defer_until: crate::rain::defer_until(db, plant_id, now_ms).await,
    })
}

/// The freshness limit the gate judges one bound stream against.
///
/// **The cadence bound is applied here, and this is the only place it can be.**
/// The domain cannot apply it - `max(15 min, 3 x telemetry interval)` needs the
/// Node's configured cadence, which is a row this adapter reads and the gate
/// never sees. Passing the raw `MeasurementPolicy.stale_after_ms` through
/// instead is what let an operator-set limit of a day authorise automatic
/// watering on day-old soil data: `stale_after_ms` is validated only as
/// positive, so it admits values up to about forty-nine days, and the cadence
/// bound is the only thing that has ever capped it (SAFETY-005, PRD 040
/// F-040-26).
///
/// An unbound kind answers the 15-minute floor rather than "no limit". There is
/// nothing to read, so the gate refuses on absence long before a freshness
/// limit matters - but the number it is handed must still be the conservative
/// one, because absence is not permission (SAFETY-012).
async fn resolved_freshness(
    db: &HubDb,
    loaded: &Loaded,
    binding: Option<&SensorBinding>,
) -> Result<Duration, rhizo_storage::StorageError> {
    let Some(binding) = binding else {
        return Ok(Duration::seconds(crate::node::health::STALE_FLOOR_SECONDS));
    };
    Ok(Duration::milliseconds(
        freshness_ms(db, loaded, binding).await?,
    ))
}

/// The plant's control-freshness threshold for one kind, in milliseconds.
async fn freshness_ms(
    db: &HubDb,
    loaded: &Loaded,
    binding: &SensorBinding,
) -> Result<i64, rhizo_storage::StorageError> {
    let node = binding.node_id.to_string();
    let cadence = query::telemetry_interval_seconds(db, &node)
        .await?
        .unwrap_or(300);
    let stale_after = loaded
        .policy(&binding.kind)
        .map_or(u32::MAX, |p| p.stale_after_ms);
    Ok(control_freshness_ms(stale_after, cadence))
}

/// The latest scalar reading of a bound stream, or `None` when there is none.
///
/// The inner `Option<f64>` is `None` for a reading that exists but is not usable
/// \- the distinction the gate turns into `SensorFault` rather than "no sample".
async fn read_scalar(
    db: &HubDb,
    binding: &SensorBinding,
    now_ms: i64,
) -> Result<Option<(Option<f64>, DateTime<Utc>)>, rhizo_storage::StorageError> {
    let Some(row) = query::latest_measurement(
        db,
        binding.node_id.as_ref(),
        binding.sensor_id.as_str(),
        binding.point.as_str(),
        binding.kind.as_str(),
    )
    .await?
    else {
        return Ok(None);
    };
    let received_at = DateTime::from_timestamp_millis(row.received_at)
        .unwrap_or_else(|| DateTime::from_timestamp_millis(now_ms).unwrap_or_default());
    let value = row
        .value_num
        .filter(|v| v.is_finite())
        .filter(|_| row.quality == "ok");
    Ok(Some((value, received_at)))
}

/// The leak tri-state. Absent, unreadable, non-`ok`, or stale all read
/// `Unknown` - and `Unknown` refuses.
async fn read_leak(
    db: &HubDb,
    loaded: &Loaded,
    binding: &SensorBinding,
    now_ms: i64,
) -> Result<LeakState, rhizo_storage::StorageError> {
    let max_age = freshness_ms(db, loaded, binding).await?;
    let Some(row) = query::latest_measurement(
        db,
        binding.node_id.as_ref(),
        binding.sensor_id.as_str(),
        binding.point.as_str(),
        binding.kind.as_str(),
    )
    .await?
    else {
        return Ok(LeakState::Unknown);
    };
    if row.quality != "ok" || now_ms.saturating_sub(row.received_at).max(0) >= max_age {
        return Ok(LeakState::Unknown);
    }
    // `leak_state` is a boolean kind, so a numeric-only row is a wrongly typed
    // reading rather than a leak reading (ADR-017).
    Ok(match row.value_bool {
        Some(0) => LeakState::Clear,
        Some(1) => LeakState::Detected,
        Some(_) | None => LeakState::Unknown,
    })
}

/// The reservoir tri-state, carrying its age so the gate can order low before
/// stale.
async fn read_tank(
    db: &HubDb,
    binding: &SensorBinding,
    now_ms: i64,
) -> Result<TankState, rhizo_storage::StorageError> {
    let Some(row) = query::latest_measurement(
        db,
        binding.node_id.as_ref(),
        binding.sensor_id.as_str(),
        binding.point.as_str(),
        binding.kind.as_str(),
    )
    .await?
    else {
        return Ok(TankState::Unknown);
    };
    if row.quality != "ok" {
        return Ok(TankState::Invalid);
    }
    match row.value_num.filter(|v| v.is_finite()) {
        None => Ok(TankState::Invalid),
        Some(percent) => Ok(TankState::Level {
            percent,
            age: Duration::milliseconds(now_ms.saturating_sub(row.received_at).max(0)),
        }),
    }
}

/// The condition of one required measurement.
async fn read_required(
    db: &HubDb,
    loaded: &Loaded,
    binding: &SensorBinding,
    now_ms: i64,
) -> Result<RequiredInputState, rhizo_storage::StorageError> {
    // A required binding with no policy has no freshness limit to be judged
    // against, which is uncertainty rather than health (SAFETY-012).
    if loaded.policy(&binding.kind).is_none() {
        return Ok(RequiredInputState::Missing);
    }
    let max_age = freshness_ms(db, loaded, binding).await?;
    let Some(row) = query::latest_measurement(
        db,
        binding.node_id.as_ref(),
        binding.sensor_id.as_str(),
        binding.point.as_str(),
        binding.kind.as_str(),
    )
    .await?
    else {
        return Ok(RequiredInputState::Missing);
    };
    let typed = row.value_num.is_some_and(f64::is_finite)
        || row.value_bool.is_some_and(|v| matches!(v, 0 | 1));
    if row.quality != "ok" || !typed {
        return Ok(RequiredInputState::Invalid);
    }
    if now_ms.saturating_sub(row.received_at).max(0) >= max_age {
        return Ok(RequiredInputState::Stale);
    }
    // The M4 registry's own health declaration still counts: a probe the Node
    // says is faulty is not made healthy by one recent number.
    if query::sensor_healthy(db, binding.node_id.as_ref(), binding.sensor_id.as_str()).await?
        == Some(false)
    {
        return Ok(RequiredInputState::Invalid);
    }
    Ok(RequiredInputState::Usable)
}

/// `(online, sleeping, reconciling)` for one Node, from the **derived**
/// connectivity rather than the stored column.
///
/// `connectivity::from_projection` re-checks `overdue_at` against the Hub clock
/// on every read, so an overdue sleeper is `isolated` even if the liveness timer
/// is stopped or wedged (SAFETY-021). Reading the raw column here would make the
/// invariant depend on a writer.
pub async fn node_reachability(
    db: &HubDb,
    node_id: &str,
    now_ms: i64,
) -> Result<(bool, bool, bool), rhizo_storage::StorageError> {
    use sqlx::Row as _;
    let Some(row) = sqlx::query(
        "SELECT connectivity_mode,expected_wake_at,overdue_at FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_optional(db.pool())
    .await
    .map_err(|e| rhizo_storage::StorageError::Database(e.to_string()))?
    else {
        return Ok((false, false, false));
    };
    // Reconciliation outranks everything else. A Node replaying its buffer is
    // *reachable* and still must not be issued a dose, because the budget does
    // not yet include what it did while it was alone (SAFETY-016). It is derived
    // from `replay_progress` rather than read from the column, which
    // `node.status` overwrites on every heartbeat.
    if crate::control::reconcile::is_reconciling(db, node_id)
        .await
        .map_err(|_| {
            rhizo_storage::StorageError::Database(
                "could not determine reconciliation state".to_owned(),
            )
        })?
    {
        return Ok((false, false, true));
    }
    let state = connectivity::from_projection(
        &row.get::<String, _>("connectivity_mode"),
        row.get("expected_wake_at"),
        row.get("overdue_at"),
        now_ms,
    );
    Ok(match state {
        connectivity::State::Online => (true, false, false),
        connectivity::State::SleepingExpected { .. } => (false, true, false),
        connectivity::State::OfflineUnexpectedly => (false, false, false),
        connectivity::State::Reconciling => (false, false, true),
    })
}
