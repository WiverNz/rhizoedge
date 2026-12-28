//! Command handling: the Node's one and only actuation path (M9-011).
//!
//! # One gate
//!
//! [`rhizo_mqtt_contract::validate_water_command`] is called from exactly one
//! place in this crate, and that call is inside [`authorise`]. Every dose the
//! Node delivers - commanded or autonomous - passes through
//! [`execute_authorised`], which is the only function that touches the pump.
//! A second implementation of the rules would make every simulator-based safety
//! test worthless (ADR-008, SAFETY-007).
//!
//! # The ordering that makes an interruption detectable
//!
//! ```text
//! gate accepts -> ledger has room -> NVS records the dose -> pump runs
//! ```
//!
//! The NVS write is **before** actuation, and **if it fails the dose is
//! aborted** and reported `failed`. Stated plainly: if the Node cannot record
//! that it is about to pump, it must not pump. Otherwise an interrupted dose
//! becomes undetectable and SAFETY-011 has nothing to detect.
//!
//! # Step 13a
//!
//! The pending-result ledger check sits between the gate and the persist, as an
//! additional veto after an acceptance. It reads no gate step and satisfies
//! none; it can only ever stop a dose. See [`crate::ledger`] for the decision
//! and its reasoning.
#[allow(unused_imports)]
use crate::prelude::*;

use rhizo_mqtt_contract::{
    CommandId, UtcMillis,
    payload::{CommandOrigin, CommandResult, CommandStatus, RejectReason, WaterCommand},
    safety::{CommandVerdict, LeakState, NodeGuardState, PreviousCommand, validate_water_command},
};

use crate::dedup;
use crate::persist::{InFlightDose, PersistedState};
use crate::ports::{NvsStore, Pump};

/// The Node-side inputs the gate needs, gathered from sensors and config.
#[derive(Clone, Copy, Debug)]
pub struct GateInputs {
    /// Whether the wall clock is synchronised and not aged out.
    pub clock_synced: bool,
    /// Node wall time.
    pub now_ms: UtcMillis,
    /// Leak state; `Unknown` for an unreadable sensor and for no sensor at all.
    pub leak: LeakState,
    /// Reservoir level.
    pub tank_percent: Option<f32>,
    /// Configured reservoir minimum.
    pub tank_min_percent: f32,
    /// Operational pump enable from configuration.
    pub pump_enabled: bool,
    /// Whether the driver has latched a fault.
    pub pump_faulted: bool,
    /// Pump calibration.
    pub pump_ml_per_second: f32,
}

/// What the gate decided, plus the Node-local veto.
#[derive(Clone, Debug, PartialEq)]
pub enum Authorisation {
    /// A bounded dose the Node may deliver.
    Dose {
        /// Volume after clamping.
        effective_ml: f32,
        /// Bounded run duration.
        run_ms: u32,
        /// Whether a hard limit changed the request.
        clamped: bool,
    },
    /// A refusal, with the reason the Hub will see.
    Refused(RejectReason),
    /// This `command_id` has already been executed; republish the stored result.
    AlreadyExecuted(CommandResult),
}

/// Runs the shared gate and the Node-local ledger veto.
///
/// **The one call site of `validate_water_command` in this crate.**
#[must_use]
pub fn authorise(
    state: &PersistedState,
    command: &WaterCommand,
    inputs: &GateInputs,
) -> Authorisation {
    // Unacknowledged terminal results remain authoritative even after refusals
    // age their IDs out of the bounded history ring. Consult them first.
    let previous: Vec<PreviousCommand<'_>> = state
        .pending_results
        .entries()
        .iter()
        .map(|entry| PreviousCommand {
            command_id: entry.result.command_id,
            result: &entry.result,
        })
        .chain(state.dedup_ring.iter().map(|entry| PreviousCommand {
            command_id: entry.command_id,
            result: &entry.result,
        }))
        .collect();

    let guard = NodeGuardState {
        previous: &previous,
        clock_synced: inputs.clock_synced,
        now_ms: inputs.now_ms,
        leak: inputs.leak,
        tank_percent: inputs.tank_percent,
        tank_min_percent: inputs.tank_min_percent,
        pump_enabled: inputs.pump_enabled,
        pump_faulted: inputs.pump_faulted,
        pump_ml_per_second: inputs.pump_ml_per_second,
        daily: state.daily_usage,
    };

    match validate_water_command(command, &guard) {
        CommandVerdict::AlreadyExecuted { previous } => {
            Authorisation::AlreadyExecuted(previous.clone())
        }
        CommandVerdict::Reject(reason) => Authorisation::Refused(reason),
        CommandVerdict::Accept {
            effective_ml,
            run_ms,
            clamped,
        } => {
            // Step 13a. After the gate, never instead of it.
            if !state.pending_results.permits_actuation() {
                return Authorisation::Refused(RejectReason::ResultLedgerFull);
            }
            // Step 13b, likewise only a veto.
            if crate::config::pause_remaining_ms(state) > 0 {
                return Authorisation::Refused(RejectReason::CooldownActive);
            }
            // Step 13b, second half: an offline dose the Hub has not
            // acknowledged is not yet in its pause or its 24-hour total, so a
            // command decided without it waits (M11-018).
            if state.buffer.holds_unacknowledged_offline_dose() {
                return Authorisation::Refused(RejectReason::CooldownActive);
            }
            Authorisation::Dose {
                effective_ml,
                run_ms,
                clamped,
            }
        }
    }
}

/// Why a dose did not happen after it had been authorised.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ExecutionFault {
    /// The pre-actuation NVS write did not commit; nothing was pumped.
    NvsWriteFailed,
    /// The pump driver refused or failed.
    PumpFailed,
}

/// One dose the gate has already authorised.
///
/// A struct rather than eight positional parameters, because two of them are
/// volumes and two are booleans: `execute_authorised(.., 40.0, 38.0, .., true)`
/// is the shape of call that eventually gets its arguments swapped, and the
/// arguments here are how much water moves.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AuthorisedDose {
    /// The identity the dose is recorded under.
    pub command_id: CommandId,
    /// What was asked for.
    pub requested_ml: f32,
    /// What the hard limits allow.
    pub effective_ml: f32,
    /// The bounded run duration.
    pub run_ms: u32,
    /// Node wall time at start, where known.
    pub started_at_ms: Option<UtcMillis>,
    /// Whether the Node authorised it itself while isolated.
    pub autonomous: bool,
}

/// What an executed dose actually did.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Delivered {
    /// Calibrated volume for the time the pump really ran.
    pub ml: f32,
    /// How long it ran.
    pub duration_ms: u32,
    /// Whether the configured run limit shortened the dose.
    pub limited: bool,
}

/// A dose recorded and charged, not yet run: the only permission to drive
/// the pump for it. Only [`prepare_dose`] makes one and only [`conclude_dose`]
/// consumes it, so a dose runs at most once, always between its pre-actuation
/// record and its accounting, whether the run is synchronous
/// ([`execute_authorised`]) or stepped by an asynchronous caller (RP2350,
/// [`crate::pump_run::Drive`]).
#[derive(Debug)]
#[must_use = "a prepared dose is recorded in NVS: run it and conclude it"]
pub struct PreparedDose {
    dose: AuthorisedDose,
    allowed_ms: u32,
    before: rhizo_mqtt_contract::safety::DailyUsage,
}

impl PreparedDose {
    /// How long the pump may run for this dose.
    #[must_use]
    pub const fn allowed_ms(&self) -> u32 {
        self.allowed_ms
    }
}

/// Records and charges an authorised dose before anything moves.
///
/// The dose record is written to NVS before the pump is energised and cleared
/// only after the result is durably ledgered, so a reset at any point in
/// between leaves evidence for [`crate::recovery`] to find (and the dose is
/// never resumed: recovery reports it interrupted).
///
/// # Errors
/// [`ExecutionFault::NvsWriteFailed`] when the record did not commit; nothing
/// is charged and the pump must not run.
pub fn prepare_dose(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    dose: &AuthorisedDose,
) -> Result<PreparedDose, ExecutionFault> {
    // The operating limit can only shorten what the hard limits already allow.
    let allowed_ms = state
        .config
        .and_then(|config| config.pump.run_limit_seconds)
        .map_or(dose.run_ms, |seconds| {
            dose.run_ms.min(seconds.saturating_mul(1000))
        });

    // The whole dose is charged to the daily limit in the same write that
    // records it, before anything moves. A power cut during the dose therefore
    // costs allowance and never returns it.
    let before = state.daily_usage;
    state.daily_usage.charge(dose.effective_ml, allowed_ms);
    state.in_flight_dose = Some(InFlightDose {
        command_id: dose.command_id,
        started_at_ms: dose.started_at_ms,
        requested_ml: dose.requested_ml,
        autonomous: dose.autonomous,
    });
    if nvs.store(state).is_err() {
        // The record did not commit, so an interruption during this dose would
        // be invisible. Abort before anything moves.
        state.in_flight_dose = None;
        state.daily_usage = before;
        return Err(ExecutionFault::NvsWriteFailed);
    }
    Ok(PreparedDose {
        dose: *dose,
        allowed_ms,
        before,
    })
}

/// Accounts a prepared dose from how its run ended (the pump already off).
///
/// # Errors
/// [`ExecutionFault::PumpFailed`] when the driver failed: the charge made
/// before the run stays.
pub fn conclude_dose(
    state: &mut PersistedState,
    prepared: PreparedDose,
    outcome: Result<u32, crate::ports::PumpError>,
) -> Result<Delivered, ExecutionFault> {
    let PreparedDose {
        dose,
        allowed_ms,
        before,
    } = prepared;
    match outcome {
        Ok(duration_ms) => {
            // A run that ended early moved proportionally less water. Never more
            // than was authorised, whatever the driver's timer says.
            let ml = if duration_ms >= dose.run_ms {
                dose.effective_ml
            } else {
                dose.effective_ml * duration_ms as f32 / dose.run_ms as f32
            };
            // The real run replaces the charge made before it.
            state.daily_usage = before;
            state.daily_usage.charge(ml, duration_ms);
            state.in_flight_dose = None;
            Ok(Delivered {
                ml,
                duration_ms,
                limited: allowed_ms < dose.run_ms,
            })
        }
        Err(_) => {
            // The driver failed, so the Node cannot say how much water moved.
            // The Hub is told the dose failed, and the charge made before the
            // run stays: the daily limit assumes the worst.
            state.in_flight_dose = None;
            Err(ExecutionFault::PumpFailed)
        }
    }
}

/// Delivers an authorised dose synchronously: [`prepare_dose`], the pump's
/// bounded run, its stop, [`conclude_dose`].
pub fn execute_authorised(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    pump: &mut impl Pump,
    dose: &AuthorisedDose,
) -> Result<Delivered, ExecutionFault> {
    let prepared = prepare_dose(state, nvs, dose)?;
    let outcome = run_prepared(pump, &prepared);
    conclude_dose(state, prepared, outcome)
}

/// **The only place in this crate that runs the pump** (ADR-008,
/// `tests/single_actuation_path.rs`): a bounded run for a prepared dose, then
/// the stop. A stepped run (RP2350) needs a [`WaterDose`] too.
fn run_prepared(
    pump: &mut impl Pump,
    prepared: &PreparedDose,
) -> Result<u32, crate::ports::PumpError> {
    let outcome = pump.run_for(prepared.allowed_ms());
    pump.off();
    outcome
}

/// Builds the `command.result` for an outcome.
#[must_use]
pub fn result_for(
    command_id: CommandId,
    requested_ml: f32,
    delivered_today_ml: f32,
    origin: CommandOrigin,
    outcome: ResultOutcome,
) -> CommandResult {
    let (status, delivered_ml, duration_ms, clamped, reason) = match outcome {
        ResultOutcome::Completed {
            delivered_ml,
            duration_ms,
            clamped,
        } => (
            CommandStatus::Completed,
            Some(delivered_ml),
            Some(duration_ms),
            clamped,
            None,
        ),
        // `None`, not `Some(0.0)`. The reference simulator publishes null here
        // and protocol §5.10's table says a rejection credits no volume at all,
        // so the field has nothing to report rather than a measured zero. The
        // conformance test found this: an early draft published `Some(0.0)`,
        // which decodes and reads plausibly and would have made every rejection
        // differ from the simulator's in a way no type would have caught.
        ResultOutcome::Rejected(reason) => {
            (CommandStatus::Rejected, None, None, false, Some(reason))
        }
        // `delivered_ml: None` means genuinely unknown. Reporting 0.0 would let
        // the Hub grant the full budget again; reporting the requested volume
        // would be a guess. Null lets the Hub apply its own conservative
        // policy (M9-013, M6-010).
        ResultOutcome::Interrupted => (CommandStatus::Interrupted, None, None, false, None),
        ResultOutcome::Failed => (CommandStatus::Failed, None, None, false, None),
    };
    CommandResult {
        command_id,
        status,
        requested_ml,
        delivered_ml,
        duration_ms,
        clamped,
        reason,
        delivered_today_ml,
        origin,
        detail: None,
    }
}

/// The shape of a completed command.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum ResultOutcome {
    /// The dose ran.
    Completed {
        /// Volume delivered.
        delivered_ml: f32,
        /// Run duration.
        duration_ms: u32,
        /// Whether a hard limit changed the request.
        clamped: bool,
    },
    /// The gate or the ledger refused.
    Rejected(RejectReason),
    /// A reset happened while the dose was in flight.
    Interrupted,
    /// The Node could not carry out an authorised dose.
    Failed,
}

/// What handling a command produced.
#[derive(Clone, Debug, PartialEq)]
pub struct Handled {
    /// The result to publish.
    pub result: CommandResult,
    /// Whether the pump actually ran.
    pub actuated: bool,
    /// Whether the ledger refused the result a durable slot.
    ///
    /// True only for a rejection issued while the ledger is completely full. A
    /// rejection reports zero delivered water, so publishing it once
    /// un-ledgered cannot under-count anything; the saturation audit event is
    /// what carries the condition durably.
    pub unledgered: bool,
    /// Whether the ledger crossed into saturation and a fault should be emitted.
    pub saturation_raised: bool,
}

/// The dose a `command.calibrate` asks for: its fixed run time at the
/// configured pump rate, as a water command through the **same gate**
/// (M11-004). The reference simulator converts it the same way.
///
/// # Errors
/// `MalformedCommand` for an invalid duration or expiry, `PumpUnavailable`
/// when the configured rate cannot turn a time into a volume.
pub fn calibration_dose(
    command: &rhizo_mqtt_contract::payload::CalibrateCommand,
    ml_per_second: f32,
) -> Result<WaterCommand, RejectReason> {
    if command.validate().is_err() {
        return Err(RejectReason::MalformedCommand);
    }
    if !ml_per_second.is_finite() || ml_per_second <= 0.0 {
        return Err(RejectReason::PumpUnavailable);
    }
    Ok(WaterCommand {
        command_id: command.command_id,
        requested_ml: command.run_seconds * ml_per_second,
        issued_at_ms: command.issued_at_ms,
        expires_at_ms: command.expires_at_ms,
    })
}

/// The start of a `command.water` ([`start_water`]): finished already (a
/// duplicate, a refusal, a record that did not commit), or a dose to run.
#[derive(Debug)]
#[must_use = "a dose to run is recorded in NVS: run it and finish it"]
#[allow(
    clippy::large_enum_variant,
    reason = "lives for one dose on the stack; boxing would allocate on the safety path"
)]
pub enum WaterStart {
    /// Nothing to run; the result is settled.
    Finished(Handled),
    /// Run the pump for [`WaterDose::allowed_ms`], stop it, then
    /// [`finish_water`].
    Dose(WaterDose),
}

/// A `command.water` dose recorded and charged, waiting for its run.
#[derive(Debug)]
#[must_use = "a dose to run is recorded in NVS: run it and finish it"]
pub struct WaterDose {
    prepared: PreparedDose,
    command_id: CommandId,
    requested_ml: f32,
    clamped: bool,
}

impl WaterDose {
    /// How long the pump may run.
    #[must_use]
    pub const fn allowed_ms(&self) -> u32 {
        self.prepared.allowed_ms()
    }
}

/// Handles one inbound `command.water` end to end, synchronously:
/// [`start_water`], the pump's bounded run and stop, [`finish_water`].
pub fn handle_water(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    pump: &mut impl Pump,
    command: &WaterCommand,
    inputs: &GateInputs,
) -> Handled {
    match start_water(state, nvs, command, inputs) {
        WaterStart::Finished(handled) => handled,
        WaterStart::Dose(dose) => {
            let outcome = run_prepared(pump, &dose.prepared);
            finish_water(state, nvs, dose, outcome)
        }
    }
}

/// The gate and the pre-actuation record of a `command.water`. A duplicate
/// gets its stored result and does not actuate; a refusal is settled.
pub fn start_water(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    command: &WaterCommand,
    inputs: &GateInputs,
) -> WaterStart {
    // Never two doses at once: while a dose record is in flight (its run not
    // concluded), a new dose is refused before the gate, fail-closed. A
    // duplicate of a finished command still gets its stored result below.
    if state.in_flight_dose.is_some()
        && !matches!(
            authorise(state, command, inputs),
            Authorisation::AlreadyExecuted(_)
        )
    {
        let result = result_for(
            command.command_id,
            command.requested_ml,
            state.daily_usage.delivered_ml(),
            CommandOrigin::HubCommand,
            ResultOutcome::Rejected(RejectReason::PumpUnavailable),
        );
        return WaterStart::Finished(settle(state, nvs, result, false));
    }
    match authorise(state, command, inputs) {
        Authorisation::AlreadyExecuted(previous) => {
            // Re-publish the stored result and do **not** actuate. The stored
            // one, not a freshly computed one: the Hub asked what happened,
            // not what would happen now.
            WaterStart::Finished(Handled {
                result: previous,
                actuated: false,
                unledgered: false,
                saturation_raised: false,
            })
        }
        Authorisation::Refused(reason) => {
            let result = result_for(
                command.command_id,
                command.requested_ml,
                state.daily_usage.delivered_ml(),
                CommandOrigin::HubCommand,
                ResultOutcome::Rejected(reason),
            );
            WaterStart::Finished(settle(state, nvs, result, false))
        }
        Authorisation::Dose {
            effective_ml,
            run_ms,
            clamped,
        } => {
            let started_at_ms = inputs.clock_synced.then_some(inputs.now_ms);
            let dose = AuthorisedDose {
                command_id: command.command_id,
                requested_ml: command.requested_ml,
                effective_ml,
                run_ms,
                started_at_ms,
                autonomous: false,
            };
            match prepare_dose(state, nvs, &dose) {
                Ok(prepared) => WaterStart::Dose(WaterDose {
                    prepared,
                    command_id: command.command_id,
                    requested_ml: command.requested_ml,
                    clamped,
                }),
                Err(_) => {
                    let result = result_for(
                        command.command_id,
                        command.requested_ml,
                        state.daily_usage.delivered_ml(),
                        CommandOrigin::HubCommand,
                        ResultOutcome::Failed,
                    );
                    WaterStart::Finished(settle(state, nvs, result, false))
                }
            }
        }
    }
}

/// Accounts a `command.water` dose from how its run ended (the pump already
/// stopped) and settles its result exactly once.
pub fn finish_water(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    dose: WaterDose,
    outcome: Result<u32, crate::ports::PumpError>,
) -> Handled {
    let WaterDose {
        prepared,
        command_id,
        requested_ml,
        clamped,
    } = dose;
    let (result_outcome, actuated) = match conclude_dose(state, prepared, outcome) {
        Ok(delivered) => (
            ResultOutcome::Completed {
                delivered_ml: delivered.ml,
                duration_ms: delivered.duration_ms,
                clamped: clamped || delivered.limited,
            },
            true,
        ),
        Err(ExecutionFault::NvsWriteFailed) => (ResultOutcome::Failed, false),
        Err(ExecutionFault::PumpFailed) => (ResultOutcome::Failed, true),
    };
    let result = result_for(
        command_id,
        requested_ml,
        state.daily_usage.delivered_ml(),
        CommandOrigin::HubCommand,
        result_outcome,
    );
    settle(state, nvs, result, actuated)
}

/// Refuses a dose for a Node-local reason outside the shared gate, such as a
/// running firmware update (`updating`, ADR-026 §5). It can only refuse, and
/// is recorded like every refusal. A command already executed gets its stored
/// result again.
pub fn refuse_water(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    command: &WaterCommand,
    reason: RejectReason,
) -> Handled {
    if let Some(previous) = state
        .dedup_ring
        .iter()
        .find(|e| e.command_id == command.command_id)
        .map(|e| e.result.clone())
    {
        return Handled {
            result: previous,
            actuated: false,
            unledgered: false,
            saturation_raised: false,
        };
    }
    let result = result_for(
        command.command_id,
        command.requested_ml,
        state.daily_usage.delivered_ml(),
        CommandOrigin::HubCommand,
        ResultOutcome::Rejected(reason),
    );
    settle(state, nvs, result, false)
}

/// Records a result in the dedup ring and the ledger, and commits.
fn settle(
    state: &mut PersistedState,
    nvs: &mut impl NvsStore,
    result: CommandResult,
    actuated: bool,
) -> Handled {
    dedup::record(&mut state.dedup_ring, result.command_id, result.clone());
    let unledgered = state.pending_results.insert(result.clone()).is_err();
    let saturation_raised = state.pending_results.raise_fault_if_crossed();
    // A commit failure here does not undo the dose; it means the Node will
    // republish from an older ledger after a reset, which the Hub deduplicates
    // on `command_id`. Losing the write is the safe direction: the result is
    // sent again rather than forgotten.
    let _ = nvs.store(state);
    Handled {
        result,
        actuated,
        unledgered,
        saturation_raised,
    }
}

/// Applies a `command.result.ack` (protocol §5.14).
///
/// Returns whether the saturation fault cleared as a result. An acknowledgement
/// **must not** affect the dedup ring: an acknowledged result is still a
/// command the Node has executed, and forgetting that would let a repeat
/// actuate.
pub fn acknowledge_result(state: &mut PersistedState, command_id: CommandId) -> bool {
    let ring_before = state.dedup_ring.len();
    state.pending_results.acknowledge(command_id);
    let cleared = state.pending_results.clear_fault_if_crossed();
    debug_assert_eq!(ring_before, state.dedup_ring.len());
    cleared
}

/// How many call sites of the shared gate exist in this crate.
///
/// Asserted by `tests/single_actuation_path.rs` against the source text. One,
/// and it is in [`authorise`].
pub const EXPECTED_GATE_CALL_SITES: usize = 1;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn calibration_is_a_bounded_dose_through_the_same_gate() {
        use rhizo_mqtt_contract::payload::CalibrateCommand;
        let cal = CalibrateCommand {
            command_id: CommandId::from_uuid(uuid::Uuid::from_u128(7)),
            run_seconds: 10.0,
            issued_at_ms: UtcMillis(1_000),
            expires_at_ms: UtcMillis(61_000),
        };
        let dose = calibration_dose(&cal, 1.25).unwrap();
        assert_eq!((dose.command_id, dose.requested_ml), (cal.command_id, 12.5));
        assert_eq!(
            calibration_dose(&cal, 0.0),
            Err(RejectReason::PumpUnavailable)
        );
        assert_eq!(
            calibration_dose(&cal, f32::NAN),
            Err(RejectReason::PumpUnavailable)
        );
        let bad = CalibrateCommand {
            run_seconds: -1.0,
            ..cal
        };
        assert_eq!(
            calibration_dose(&bad, 1.25),
            Err(RejectReason::MalformedCommand)
        );
        // A calibration far beyond the hard limit is clamped by the gate, like
        // any dose; it is not a way around FIRMWARE_MAX_RUN_SECONDS.
        let long = CalibrateCommand {
            run_seconds: 10_000.0,
            ..cal
        };
        assert!(calibration_dose(&long, 1.25).unwrap().requested_ml > 0.0);
    }
    use crate::fakes::{FakeNvs, FakePump, call_log};
    use crate::ledger::ACTUATION_THRESHOLD;
    use uuid::Uuid;

    fn command(n: u128, requested_ml: f32) -> WaterCommand {
        WaterCommand {
            command_id: CommandId::from_uuid(Uuid::from_u128(n)),
            requested_ml,
            issued_at_ms: UtcMillis(1_000),
            expires_at_ms: UtcMillis(121_000),
        }
    }

    fn inputs() -> GateInputs {
        GateInputs {
            clock_synced: true,
            now_ms: UtcMillis(2_000),
            leak: LeakState::Clear,
            tank_percent: Some(60.0),
            tank_min_percent: 15.0,
            pump_enabled: true,
            pump_faulted: false,
            pump_ml_per_second: 8.0,
        }
    }

    #[test]
    fn the_operating_run_limit_shortens_a_dose_and_its_accounting() {
        let (mut state, mut nvs, mut pump) = rig();
        state.config = Some(rhizo_mqtt_contract::payload::NodeConfig {
            config_version: 1,
            telemetry_interval_seconds: 10,
            pump: rhizo_mqtt_contract::payload::PumpConfig {
                ml_per_second: 8.0,
                enabled: true,
                run_limit_seconds: Some(2),
                cooldown_seconds: None,
            },
            tank: rhizo_mqtt_contract::payload::TankConfig { min_percent: 15.0 },
            sensors: Default::default(),
            power: None,
            peripherals: None,
        });
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.duration_ms, Some(2_000));
        assert_eq!(handled.result.delivered_ml, Some(16.0));
        assert!(handled.result.clamped);
        assert_eq!(state.daily_usage.delivered_ml(), 16.0);
    }

    #[test]
    fn a_stopped_dose_reports_only_what_was_pumped() {
        let (mut state, mut nvs, mut pump) = rig();
        pump.stops_after_ms = Some(1_000);
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.duration_ms, Some(1_000));
        assert_eq!(handled.result.delivered_ml, Some(8.0));
        assert_eq!(state.daily_usage.delivered_ml(), 8.0);
    }

    #[test]
    fn the_cooldown_refuses_without_running_the_pump() {
        let (mut state, mut nvs, mut pump) = rig();
        state.daily_usage.charge(1.0, 1_000);
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.reason, Some(RejectReason::CooldownActive));
        assert!(!handled.actuated);
        assert_eq!(pump.total_run_ms, 0);
    }

    /// M11-018: an offline dose the Hub has not acknowledged keeps every Hub
    /// command waiting; once acknowledged, the next command runs.
    #[test]
    fn an_unacknowledged_offline_dose_refuses_hub_commands() {
        use rhizo_mqtt_contract::payload::{EventDetail, EventKind, EventTier};
        use rhizo_mqtt_contract::{BootId, EventId};
        let (mut state, mut nvs, mut pump) = rig();
        let boot = BootId::from_uuid(Uuid::from_u128(7));
        state.buffer.push(
            EventId::from_uuid(Uuid::from_u128(1)),
            EventTier::Audit,
            EventKind::WateringOfflineAutonomous,
            1_000,
            None,
            EventDetail::Watering {
                plant_id: None,
                policy_version: 1,
                delivered_ml: 30.0,
                trigger_value: 20.0,
                duration_ms: 3_000,
            },
        );
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.reason, Some(RejectReason::CooldownActive));
        assert!(!handled.actuated);
        assert_eq!(pump.total_run_ms, 0);

        let through = state.buffer.replay_events()[0].node_seq;
        state.buffer.acknowledge(boot, boot, through);
        assert!(!state.buffer.holds_unacknowledged_offline_dose());
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(2, 40.0),
            &inputs(),
        );
        assert!(handled.actuated, "{:?}", handled.result);
    }

    fn rig() -> (PersistedState, FakeNvs, FakePump) {
        let log = call_log();
        (
            PersistedState::default(),
            FakeNvs::new(),
            FakePump::new(log),
        )
    }

    #[test]
    fn a_valid_command_actuates_and_reports_completed() {
        let (mut state, mut nvs, mut pump) = rig();
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert!(handled.actuated);
        assert_eq!(handled.result.status, CommandStatus::Completed);
        assert_eq!(handled.result.delivered_ml, Some(40.0));
        assert_eq!(handled.result.duration_ms, Some(5_000));
        assert_eq!(state.daily_usage.delivered_ml(), 40.0);
        assert!(state.in_flight_dose.is_none());
        assert_eq!(state.pending_results.len(), 1);
    }

    /// SAFETY-001, and the half of it that needs NVS: the ring is reloaded from
    /// storage and the repeat is recognised across the power cycle.
    #[test]
    fn safety_001_a_duplicate_command_republishes_and_does_not_actuate() {
        let (mut state, mut nvs, mut pump) = rig();
        handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        let runs_before = pump.total_run_ms;

        let rebooted = nvs.power_cycle();
        let mut state = rebooted.load().expect("state survived the power cycle");
        let mut nvs = rebooted;

        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert!(!handled.actuated);
        assert_eq!(pump.total_run_ms, runs_before, "the pump did not run again");
        assert_eq!(handled.result.status, CommandStatus::Completed);
        assert_eq!(
            state.daily_usage.delivered_ml(),
            40.0,
            "the total did not double"
        );
    }

    /// If the Node cannot record that it is about to pump, it must not pump.
    #[test]
    fn safety_011_a_failed_nvs_write_aborts_the_dose() {
        let (mut state, mut nvs, mut pump) = rig();
        nvs.fail_writes(true);
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert!(!handled.actuated);
        assert_eq!(handled.result.status, CommandStatus::Failed);
        assert_eq!(handled.result.delivered_ml, None);
        assert_eq!(pump.total_run_ms, 0, "nothing was pumped");
        assert_eq!(state.daily_usage.delivered_ml(), 0.0);
        assert!(state.in_flight_dose.is_none());
    }

    #[test]
    fn safety_002_a_command_is_refused_while_the_clock_is_unsynced() {
        let (mut state, mut nvs, mut pump) = rig();
        let mut unsynced = inputs();
        unsynced.clock_synced = false;
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &unsynced,
        );
        assert_eq!(handled.result.reason, Some(RejectReason::ClockUnsynced));
        assert_eq!(pump.total_run_ms, 0);
    }

    #[test]
    fn safety_007_an_oversized_command_is_clamped_to_the_hard_limit() {
        let (mut state, mut nvs, mut pump) = rig();
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 5_000.0),
            &inputs(),
        );
        assert!(handled.result.clamped);
        assert_eq!(
            handled.result.delivered_ml,
            Some(rhizo_mqtt_contract::safety::FIRMWARE_MAX_ML_PER_RUN)
        );
    }

    #[test]
    fn safety_007_the_node_daily_cap_is_enforced_independently_of_the_hub() {
        let (mut state, mut nvs, mut pump) = rig();
        state.daily_usage.charge(480.0, 0);
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.reason, Some(RejectReason::OverDailyMax));
        assert_eq!(pump.total_run_ms, 0);
    }

    /// Step 13a: the ledger veto turns an acceptance into a refusal, and the
    /// reason names the real condition rather than blaming the pump.
    #[test]
    fn a_saturated_ledger_refuses_actuation_with_result_ledger_full() {
        let (mut state, mut nvs, mut pump) = rig();
        for n in 100..(100 + ACTUATION_THRESHOLD as u128) {
            let result = result_for(
                CommandId::from_uuid(Uuid::from_u128(n)),
                10.0,
                0.0,
                CommandOrigin::HubCommand,
                ResultOutcome::Completed {
                    delivered_ml: 10.0,
                    duration_ms: 1_000,
                    clamped: false,
                },
            );
            state
                .pending_results
                .insert(result)
                .expect("within capacity");
        }
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(handled.result.reason, Some(RejectReason::ResultLedgerFull));
        assert_eq!(handled.result.status, CommandStatus::Rejected);
        assert!(handled.saturation_raised, "the fault is emitted once");
        assert_eq!(pump.total_run_ms, 0);
        assert!(!handled.unledgered, "the reserved slot held the refusal");
    }

    #[test]
    fn acknowledgement_frees_the_ledger_without_touching_the_dedup_ring() {
        let (mut state, mut nvs, mut pump) = rig();
        handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert_eq!(state.pending_results.len(), 1);
        assert_eq!(state.dedup_ring.len(), 1);

        acknowledge_result(&mut state, CommandId::from_uuid(Uuid::from_u128(1)));
        assert_eq!(state.pending_results.len(), 0);
        assert_eq!(
            state.dedup_ring.len(),
            1,
            "an acknowledged result is still a command the Node executed"
        );

        // And the repeat still does not actuate.
        let handled = handle_water(
            &mut state,
            &mut nvs,
            &mut pump,
            &command(1, 40.0),
            &inputs(),
        );
        assert!(!handled.actuated);
    }

    #[test]
    fn a_result_is_published_for_every_command_including_refusals() {
        let (mut state, mut nvs, mut pump) = rig();
        let mut leaking = inputs();
        leaking.leak = LeakState::Detected;
        let handled = handle_water(&mut state, &mut nvs, &mut pump, &command(1, 40.0), &leaking);
        assert_eq!(handled.result.status, CommandStatus::Rejected);
        assert_eq!(state.pending_results.len(), 1, "refusals are ledgered too");
    }

    /// A power cycle exactly at the saturation boundary neither drops nor
    /// duplicates a result.
    #[test]
    fn the_ledger_state_at_saturation_survives_a_power_cycle_intact() {
        let (mut state, mut nvs, mut pump) = rig();
        let mut inputs = inputs();
        inputs.pump_ml_per_second = 8.0;
        for n in 1..=(ACTUATION_THRESHOLD as u128) {
            handle_water(&mut state, &mut nvs, &mut pump, &command(n, 10.0), &inputs);
        }
        assert!(!state.pending_results.permits_actuation());
        let unacknowledged = state.pending_results.unacknowledged_ml();

        let rebooted = nvs.power_cycle();
        let restored = rebooted.load().expect("state survived");
        assert_eq!(restored.pending_results.len(), ACTUATION_THRESHOLD);
        assert_eq!(restored.pending_results.unacknowledged_ml(), unacknowledged);
        assert!(!restored.pending_results.permits_actuation());
        assert!(
            restored.pending_results.fault_raised(),
            "the fault is not re-emitted after a reboot"
        );
    }

    // ------------------------------------- a dose started and finished apart

    /// The step-wise path (RP2350) gives what `handle_water` gives: the same
    /// record before the run, the same accounting after it.
    #[test]
    fn a_dose_run_apart_is_recorded_before_and_accounted_after() {
        let (mut state, mut nvs, _) = rig();
        let WaterStart::Dose(dose) =
            start_water(&mut state, &mut nvs, &command(1, 40.0), &inputs())
        else {
            panic!("authorised");
        };
        // Recorded and charged in NVS before anything moves.
        let stored = nvs.load().unwrap();
        assert!(stored.in_flight_dose.is_some());
        assert!(stored.daily_usage.delivered_ml() >= 40.0);
        let allowed = dose.allowed_ms();
        assert_eq!(allowed, 5_000);
        // A stop after 1 s of 5: a fifth of the water, completed.
        let handled = finish_water(&mut state, &mut nvs, dose, Ok(1_000));
        assert_eq!(handled.result.status, CommandStatus::Completed);
        assert_eq!(handled.result.delivered_ml, Some(8.0));
        assert!(handled.actuated);
        assert!(state.in_flight_dose.is_none());
        // The same command again: its stored result, no second dose.
        assert!(matches!(
            start_water(&mut state, &mut nvs, &command(1, 40.0), &inputs()),
            WaterStart::Finished(Handled {
                actuated: false,
                ..
            })
        ));
    }

    /// Never two doses at once: a second command while a dose is in flight is
    /// refused, fail-closed, and the dose in flight is untouched.
    #[test]
    fn no_second_dose_while_one_is_in_flight() {
        let (mut state, mut nvs, _) = rig();
        let WaterStart::Dose(first) =
            start_water(&mut state, &mut nvs, &command(1, 40.0), &inputs())
        else {
            panic!("authorised");
        };
        let WaterStart::Finished(second) =
            start_water(&mut state, &mut nvs, &command(2, 10.0), &inputs())
        else {
            panic!("a second dose must not start");
        };
        assert_eq!(second.result.status, CommandStatus::Rejected);
        assert_eq!(second.result.reason, Some(RejectReason::PumpUnavailable));
        assert!(!second.actuated);
        assert_eq!(
            state.in_flight_dose.map(|d| d.command_id),
            Some(CommandId::from_uuid(Uuid::from_u128(1)))
        );
        let done = finish_water(&mut state, &mut nvs, first, Ok(5_000));
        assert_eq!(done.result.status, CommandStatus::Completed);
    }

    /// A run that failed keeps the charge, reports failed, and clears the
    /// record; a record that could not be written never yields a dose.
    #[test]
    fn a_failed_run_or_record_is_settled_once() {
        let (mut state, mut nvs, _) = rig();
        let WaterStart::Dose(dose) =
            start_water(&mut state, &mut nvs, &command(1, 40.0), &inputs())
        else {
            panic!("authorised");
        };
        let charged = state.daily_usage.delivered_ml();
        let handled = finish_water(
            &mut state,
            &mut nvs,
            dose,
            Err(crate::ports::PumpError::Faulted),
        );
        assert_eq!(handled.result.status, CommandStatus::Failed);
        assert!(handled.actuated);
        assert_eq!(
            state.daily_usage.delivered_ml(),
            charged,
            "the charge stays"
        );
        assert!(state.in_flight_dose.is_none());
        let (mut state, nvs, _) = rig();
        let mut nvs = nvs;
        nvs.fail_writes(true);
        let start = start_water(&mut state, &mut nvs, &command(3, 40.0), &inputs());
        assert!(matches!(
            start,
            WaterStart::Finished(Handled {
                actuated: false,
                ..
            })
        ));
        assert!(state.in_flight_dose.is_none());
    }
}
