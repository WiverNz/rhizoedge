//! The single normative, pure, allocation-free water-command gate.
use serde::{Deserialize, Serialize};

use crate::{
    CommandId, UtcMillis,
    payload::{CommandResult, RejectReason, WaterCommand},
};
/// Compile-time maximum pump run.
pub const FIRMWARE_MAX_RUN_SECONDS: u32 = 20;
/// Compile-time maximum per dose.
pub const FIRMWARE_MAX_ML_PER_RUN: f32 = 80.0;
/// Compile-time rolling Node budget.
pub const FIRMWARE_MAX_DAILY_ML: f32 = 500.0;
/// Compile-time pump run time in the same 24 hours.
///
/// Millilitres are computed from `pump.ml_per_second`, and the Hub sets that
/// value. A wrong or hostile one would make the volume limit count far less water
/// than flows. Seconds need no calibration. 360 s is what the project's pump
/// needs for 500 ml at its maximum of 85 ml/min.
pub const FIRMWARE_MAX_DAILY_RUN_SECONDS: u32 = 360;
/// Compile-time pause between two pump runs of a Node. The Hub can only ask for a
/// longer one (`pump.cooldown_seconds`).
pub const FIRMWARE_MIN_PAUSE_SECONDS: u32 = 60;
/// The fastest pump this firmware may drive, in ml/min.
///
/// Without a flow sensor the volume is only run time multiplied by a rate, so the
/// run time limits hold back water only for a pump that is not faster than this:
/// 360 s at 90 ml/min are 540 ml. A faster pump needs shorter limits.
pub const FIRMWARE_MAX_PUMP_ML_PER_MIN: u16 = 90;
/// TTL skew allowance.
pub const MAX_CLOCK_SKEW_SECONDS: i64 = 5;
/// Fixed NVS command outcome ring size.
pub const COMMAND_DEDUP_RING: usize = 16;
/// Tri-state leak input; unknown never means clear.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LeakState {
    Clear,
    Detected,
    Unknown,
}
/// Previously executed command and stored result.
#[derive(Clone, Copy, Debug)]
pub struct PreviousCommand<'a> {
    /** Command id. */
    pub command_id: CommandId,
    /** Stored result. */
    pub result: &'a CommandResult,
}
/// Every Node-side input required by ordered validation.
#[derive(Clone, Copy, Debug)]
pub struct NodeGuardState<'a> {
    /** Stored dedup outcomes. */
    pub previous: &'a [PreviousCommand<'a>],
    /** Valid Hub synchronization. */
    pub clock_synced: bool,
    /** Current Node wall time. */
    pub now_ms: UtcMillis,
    /** Leak sensor. */
    pub leak: LeakState,
    /** Tank reading. */
    pub tank_percent: Option<f32>,
    /** Configured tank minimum. */
    pub tank_min_percent: f32,
    /** Pump operational enable. */
    pub pump_enabled: bool,
    /** Pump fault state. */
    pub pump_faulted: bool,
    /** Pump calibration. */
    pub pump_ml_per_second: f32,
    /** What the pump did in the last 24 observed hours. */
    pub daily: DailyUsage,
}
/// Ordered gate outcome.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CommandVerdict<'a> {
    /// Safe bounded dose.
    Accept {
        /// Effective volume.
        effective_ml: f32,
        /// Bounded duration.
        run_ms: u32,
        /// Hard limit changed request.
        clamped: bool,
    },
    /// Refusal.
    Reject(RejectReason),
    /// Deduplicated outcome to republish.
    AlreadyExecuted {
        /// Stored result.
        previous: &'a CommandResult,
    },
}
/// Executes protocol §5.8 checks 1-12 in exact order, without allocation or side effects.
pub fn validate_water_command<'a>(
    cmd: &WaterCommand,
    state: &NodeGuardState<'a>,
) -> CommandVerdict<'a> {
    if let Some(previous) = state
        .previous
        .iter()
        .find(|p| p.command_id == cmd.command_id)
    {
        return CommandVerdict::AlreadyExecuted {
            previous: previous.result,
        };
    }
    if !state.clock_synced {
        return CommandVerdict::Reject(RejectReason::ClockUnsynced);
    }
    if state.now_ms.0
        > cmd
            .expires_at_ms
            .0
            .saturating_add(MAX_CLOCK_SKEW_SECONDS * 1000)
    {
        return CommandVerdict::Reject(RejectReason::Expired);
    }
    if !cmd.requested_ml.is_finite() || cmd.requested_ml <= 0.0 {
        return CommandVerdict::Reject(RejectReason::MalformedCommand);
    }
    if state.leak == LeakState::Detected {
        return CommandVerdict::Reject(RejectReason::LeakDetected);
    }
    if state.leak == LeakState::Unknown {
        return CommandVerdict::Reject(RejectReason::LeakUnknown);
    }
    // §5.8 step 7: an absent, unreadable, or unusably configured tank is
    // `Unknown`, never `TankLow` - the latter is a *measured* condition.
    let Some(tank) = state.tank_percent.filter(|t| t.is_finite()) else {
        return CommandVerdict::Reject(RejectReason::TankUnknown);
    };
    if !state.tank_min_percent.is_finite() {
        return CommandVerdict::Reject(RejectReason::TankUnknown);
    }
    if tank <= state.tank_min_percent {
        return CommandVerdict::Reject(RejectReason::TankLow);
    }
    // §5.8 step 9: an unusable calibration is an unavailable pump, and step 12
    // divides by it.
    if state.pump_faulted
        || !state.pump_enabled
        || !state.pump_ml_per_second.is_finite()
        || state.pump_ml_per_second <= 0.0
    {
        return CommandVerdict::Reject(RejectReason::PumpUnavailable);
    }
    match bound_dose(cmd.requested_ml, state.pump_ml_per_second, &state.daily) {
        DoseBound::Accept {
            effective_ml,
            run_ms,
            clamped,
        } => CommandVerdict::Accept {
            effective_ml,
            run_ms,
            clamped,
        },
        DoseBound::Reject(reason) => CommandVerdict::Reject(reason),
    }
}

/// Hours kept in [`DailyUsage`]: 24 full ones and the current one.
const USAGE_HOURS: usize = 25;
const HOUR_MS: u64 = 3_600_000;

/// What the pump did in the last 24 hours that the Node observed itself.
///
/// **The one implementation of the Node's daily limit**, used by the firmware and
/// the simulator. It is a sliding window in steps of one hour. A charge is
/// released after at least 24 and at most 25 observed hours, so no 24 hours ever
/// hold more than the limit. A calendar day would allow two allowances around
/// midnight and needs a clock, and the Hub sets the clock.
///
/// Time enters only through [`observe`](Self::observe), as a duration from the
/// monotonic timer. There is no way to clear a charge: a restart, a power cut, a
/// lost connection or a new wall clock simply adds no time.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct DailyUsage {
    /// Volume per hour, the current hour first.
    ml: [f32; USAGE_HOURS],
    /// Pump run time per hour, the current hour first.
    run_ms: [u32; USAGE_HOURS],
    /// Observed time in the current hour.
    into_hour_ms: u32,
    /// Observed time since the last run ended. It starts negative, by the length
    /// of the run, because the clock tick after a run includes the run. A stored
    /// state without it counts as a run that has just ended.
    #[serde(default)]
    since_run_ms: i64,
}

impl DailyUsage {
    /// The limit is used up. For a Node that lost its records: it cannot prove
    /// that it did not water, so it waits a full window.
    #[must_use]
    pub fn spent() -> Self {
        let mut usage = Self::default();
        usage.charge(FIRMWARE_MAX_DAILY_ML, FIRMWARE_MAX_DAILY_RUN_SECONDS * 1000);
        usage
    }

    /// Volume in the window.
    #[must_use]
    pub fn delivered_ml(&self) -> f32 {
        self.ml.iter().sum()
    }

    /// Pump run time in the window.
    #[must_use]
    pub fn run_ms(&self) -> u32 {
        self.run_ms
            .iter()
            .fold(0, |sum, ms| sum.saturating_add(*ms))
    }

    /// Whether nothing is charged.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.run_ms() == 0 && self.ml.iter().all(|ml| *ml == 0.0)
    }

    /// Charges a run. A volume that is not a usable number counts as the limit.
    pub fn charge(&mut self, ml: f32, run_ms: u32) {
        self.ml[0] += if ml.is_finite() && ml >= 0.0 {
            ml
        } else {
            FIRMWARE_MAX_DAILY_ML
        };
        self.run_ms[0] = self.run_ms[0].saturating_add(run_ms);
        self.since_run_ms = -i64::from(run_ms);
    }

    /// What is left of a pause of `pause_ms` after the last run. Like the limit
    /// itself, it passes only with observed time, so a restart cannot shorten it.
    /// The longest pause a configuration may ask for is 24 hours, which is also
    /// the least time a charge stays.
    #[must_use]
    pub fn pause_remaining_ms(&self, pause_ms: u64) -> u64 {
        if self.is_empty() {
            return 0;
        }
        let pause = i64::try_from(pause_ms).unwrap_or(i64::MAX);
        u64::try_from(pause.saturating_sub(self.since_run_ms)).unwrap_or(0)
    }

    /// Adds time the Node observed. Returns whether an hour ended while
    /// something was charged, which is the moment worth saving: at most 25
    /// writes after the last run, and none for a Node that does not water.
    pub fn observe(&mut self, elapsed_ms: u64) -> bool {
        if self.is_empty() {
            self.into_hour_ms = 0;
            return false;
        }
        self.since_run_ms = self
            .since_run_ms
            .saturating_add(i64::try_from(elapsed_ms).unwrap_or(i64::MAX));
        let total = u64::from(self.into_hour_ms).saturating_add(elapsed_ms);
        // The remainder is below one hour, so it fits.
        self.into_hour_ms = (total % HOUR_MS) as u32;
        let hours = usize::try_from(total / HOUR_MS)
            .unwrap_or(USAGE_HOURS)
            .min(USAGE_HOURS);
        if hours == 0 {
            return false;
        }
        self.ml.copy_within(..USAGE_HOURS - hours, hours);
        self.ml[..hours].fill(0.0);
        self.run_ms.copy_within(..USAGE_HOURS - hours, hours);
        self.run_ms[..hours].fill(0);
        true
    }
}

/// The outcome of the hard-limit steps.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum DoseBound {
    /// A bounded dose the pump may deliver.
    Accept {
        /// Effective volume after clamping.
        effective_ml: f32,
        /// Bounded run duration.
        run_ms: u32,
        /// Whether a hard limit changed the request.
        clamped: bool,
    },
    /// A refusal. Only the two reasons steps 11 and 12 can produce.
    Reject(RejectReason),
}

/// Protocol §5.8 steps 10-12: the firmware hard limits, alone.
///
/// **The one implementation of the clamping rules**, extracted so the
/// *autonomous* actuation path can apply them without also applying the steps
/// that make no sense for it. An isolated Node has no synchronised wall clock
/// and no command TTL to evaluate - SAFETY-015 says so explicitly, and
/// SAFETY-002 governs only Hub commands - but the volume and duration ceilings
/// apply to every drop of water this Node moves, whoever decided to move it
/// (SAFETY-007, SAFETY-014).
///
/// A second copy of these three steps for the offline path is exactly the
/// divergence ADR-008 exists to prevent, which is why this function exists
/// rather than a duplicated block.
pub fn bound_dose(requested_ml: f32, pump_ml_per_second: f32, daily: &DailyUsage) -> DoseBound {
    if !requested_ml.is_finite() || requested_ml <= 0.0 {
        return DoseBound::Reject(RejectReason::MalformedCommand);
    }
    // Step 12 divides by the calibration, so an unusable one is an unavailable
    // pump and must be refused before the division is reached.
    if !pump_ml_per_second.is_finite() || pump_ml_per_second <= 0.0 {
        return DoseBound::Reject(RejectReason::PumpUnavailable);
    }
    let mut effective = requested_ml.min(FIRMWARE_MAX_ML_PER_RUN);
    let mut clamped = effective < requested_ml;
    // §5.8 step 11: a Node that cannot prove it is under budget assumes it is
    // not. `NaN + x > max` is false, so the guard must precede the comparison.
    let delivered_ml = daily.delivered_ml();
    if !delivered_ml.is_finite() || delivered_ml + effective > FIRMWARE_MAX_DAILY_ML {
        return DoseBound::Reject(RejectReason::OverDailyMax);
    }
    let max_run_ms = FIRMWARE_MAX_RUN_SECONDS * 1000;
    let calculated = effective / pump_ml_per_second * 1000.0;
    let run_ms = if calculated > max_run_ms as f32 {
        effective = pump_ml_per_second * FIRMWARE_MAX_RUN_SECONDS as f32;
        clamped = true;
        max_run_ms
    } else {
        let truncated = calculated as u32;
        truncated + u32::from((truncated as f32) < calculated)
    };
    // Step 12a: the same limit in pump time, which no calibration can change.
    if daily.run_ms().saturating_add(run_ms) > FIRMWARE_MAX_DAILY_RUN_SECONDS * 1000 {
        return DoseBound::Reject(RejectReason::OverDailyMax);
    }
    DoseBound::Accept {
        effective_ml: effective,
        run_ms,
        clamped,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::payload::{CommandOrigin, CommandStatus};
    use proptest::prelude::*;
    use uuid::Uuid;
    fn cmd() -> WaterCommand {
        WaterCommand {
            command_id: CommandId::from_uuid(Uuid::nil()),
            requested_ml: 40.,
            issued_at_ms: UtcMillis(0),
            expires_at_ms: UtcMillis(10000),
        }
    }
    fn state<'a>(p: &'a [PreviousCommand<'a>]) -> NodeGuardState<'a> {
        NodeGuardState {
            previous: p,
            clock_synced: true,
            now_ms: UtcMillis(0),
            leak: LeakState::Clear,
            tank_percent: Some(50.),
            tank_min_percent: 15.,
            pump_enabled: true,
            pump_faulted: false,
            pump_ml_per_second: 10.,
            daily: DailyUsage::default(),
        }
    }
    fn result() -> CommandResult {
        CommandResult {
            command_id: cmd().command_id,
            status: CommandStatus::Completed,
            requested_ml: 40.,
            delivered_ml: Some(40.),
            duration_ms: Some(4000),
            clamped: false,
            reason: None,
            delivered_today_ml: 40.,
            origin: CommandOrigin::HubCommand,
            detail: None,
        }
    }
    #[test]
    fn all_ordered_rejections() {
        let r = result();
        let previous = [PreviousCommand {
            command_id: cmd().command_id,
            result: &r,
        }];
        assert!(matches!(
            validate_water_command(&cmd(), &state(&previous)),
            CommandVerdict::AlreadyExecuted { .. }
        ));
        let mut s = state(&[]);
        s.clock_synced = false;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::ClockUnsynced)
        );
        let mut s = state(&[]);
        s.now_ms = UtcMillis(15001);
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::Expired)
        );
        let mut c = cmd();
        c.requested_ml = 0.;
        assert_eq!(
            validate_water_command(&c, &state(&[])),
            CommandVerdict::Reject(RejectReason::MalformedCommand)
        );
        let mut s = state(&[]);
        s.leak = LeakState::Detected;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::LeakDetected)
        );
        s.leak = LeakState::Unknown;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::LeakUnknown)
        );
        let mut s = state(&[]);
        s.tank_percent = None;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::TankUnknown)
        );
        s.tank_percent = Some(15.);
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::TankLow)
        );
        let mut s = state(&[]);
        s.pump_enabled = false;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::PumpUnavailable)
        );
        let mut s = state(&[]);
        s.daily.charge(490., 0);
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::OverDailyMax)
        );
    }
    /// §5.8 steps 7, 9 and 11: every non-finite guard input maps to the refusal
    /// its usable counterpart would produce, never to permission (SAFETY-012).
    #[test]
    fn safety_012_nonfinite_guard_inputs_are_unknown_not_permission() {
        for bad in [f32::NAN, f32::INFINITY, f32::NEG_INFINITY] {
            let mut s = state(&[]);
            s.tank_percent = Some(bad);
            assert_eq!(
                validate_water_command(&cmd(), &s),
                CommandVerdict::Reject(RejectReason::TankUnknown),
                "tank_percent {bad}"
            );
            let mut s = state(&[]);
            s.tank_min_percent = bad;
            assert_eq!(
                validate_water_command(&cmd(), &s),
                CommandVerdict::Reject(RejectReason::TankUnknown),
                "tank_min_percent {bad}"
            );
            let mut s = state(&[]);
            s.pump_ml_per_second = bad;
            assert_eq!(
                validate_water_command(&cmd(), &s),
                CommandVerdict::Reject(RejectReason::PumpUnavailable),
                "pump_ml_per_second {bad}"
            );
            let mut s = state(&[]);
            s.daily.charge(bad, 0);
            assert_eq!(
                validate_water_command(&cmd(), &s),
                CommandVerdict::Reject(RejectReason::OverDailyMax),
                "delivered_today_ml {bad}"
            );
        }
        let mut s = state(&[]);
        s.pump_ml_per_second = 0.;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Reject(RejectReason::PumpUnavailable)
        );
    }

    #[test]
    fn safety_002_expired_command_rejected_before_clamp() {
        let mut c = cmd();
        c.requested_ml = 10000.;
        let mut s = state(&[]);
        s.now_ms = UtcMillis(15001);
        assert_eq!(
            validate_water_command(&c, &s),
            CommandVerdict::Reject(RejectReason::Expired)
        );
    }
    proptest! {
    #[test]
    fn safety_007_clamp_never_exceeds_hard_max(requested in 0.0001f32..f32::MAX) {
            let mut c = cmd();
            c.requested_ml = requested;
            if let CommandVerdict::Accept { effective_ml, .. } =
                validate_water_command(&c, &state(&[]))
            {
                prop_assert!(effective_ml <= FIRMWARE_MAX_ML_PER_RUN);
            }
    }
    }
    #[test]
    fn duration_clamps_and_recomputes() {
        let mut s = state(&[]);
        s.pump_ml_per_second = 1.;
        assert_eq!(
            validate_water_command(&cmd(), &s),
            CommandVerdict::Accept {
                effective_ml: 20.,
                run_ms: 20000,
                clamped: true
            }
        );
    }

    const HOUR: u64 = HOUR_MS;

    #[test]
    fn a_charge_is_released_after_24_to_25_observed_hours() {
        let mut usage = DailyUsage::default();
        usage.charge(500.0, 60_000);
        assert!(!usage.observe(HOUR - 1));
        usage.observe(23 * HOUR + 1);
        assert_eq!(usage.delivered_ml(), 500.0, "24 hours are not enough");
        assert_eq!(usage.run_ms(), 60_000);
        assert!(usage.observe(HOUR));
        assert!(usage.is_empty());
    }

    #[test]
    fn one_long_step_equals_many_short_ones() {
        let (mut long, mut short) = (DailyUsage::default(), DailyUsage::default());
        for usage in [&mut long, &mut short] {
            usage.charge(80.0, 10_000);
            usage.observe(HOUR / 2);
            usage.charge(40.0, 5_000);
        }
        long.observe(5 * HOUR + 7);
        for _ in 0..5 {
            short.observe(HOUR);
        }
        short.observe(7);
        assert_eq!(long, short);
        long.observe(u64::MAX);
        assert!(long.is_empty());
    }

    #[test]
    fn a_spent_or_unusable_total_refuses_the_smallest_dose() {
        let mut broken = DailyUsage::default();
        broken.charge(f32::NAN, 0);
        for usage in [DailyUsage::spent(), broken] {
            assert_eq!(
                bound_dose(0.1, 10.0, &usage),
                DoseBound::Reject(RejectReason::OverDailyMax)
            );
        }
    }

    /// The Hub sets `ml_per_second`. A false low value makes the volume limit
    /// count too little, and the run time limit still holds.
    #[test]
    fn safety_007_a_false_calibration_cannot_pass_the_daily_run_time() {
        let mut usage = DailyUsage::default();
        let mut total_ms = 0;
        while let DoseBound::Accept {
            effective_ml,
            run_ms,
            ..
        } = bound_dose(80.0, 0.1, &usage)
        {
            usage.charge(effective_ml, run_ms);
            total_ms += run_ms;
        }
        assert_eq!(total_ms, FIRMWARE_MAX_DAILY_RUN_SECONDS * 1000);
        assert!(usage.delivered_ml() < 40.0, "the volume alone saw nothing");
    }

    proptest! {
        /// Whatever the requests and the pauses are, no 24 hours of observed time
        /// hold more than the limits.
        #[test]
        fn safety_007_no_24_hours_exceed_the_limits(
            rate in 0.1f32..100.0,
            script in proptest::collection::vec((0.1f32..200.0, 0u64..3 * HOUR_MS), 1..200),
        ) {
            let mut usage = DailyUsage::default();
            let mut now = 0u64;
            let mut runs: std::vec::Vec<(u64, f32, u32)> = std::vec::Vec::new();
            for (requested, pause) in script {
                if let DoseBound::Accept { effective_ml, run_ms, .. } =
                    bound_dose(requested, rate, &usage)
                {
                    usage.charge(effective_ml, run_ms);
                    runs.push((now, effective_ml, run_ms));
                }
                let recent = || runs.iter().filter(|(at, ..)| now - at < 24 * HOUR_MS);
                let ml: f32 = recent().map(|(_, ml, _)| ml).sum();
                let ms: u32 = recent().map(|(.., ms)| ms).sum();
                prop_assert!(ml <= FIRMWARE_MAX_DAILY_ML + 0.01);
                prop_assert!(ms <= FIRMWARE_MAX_DAILY_RUN_SECONDS * 1000);
                now += pause;
                usage.observe(pause);
            }
        }
    }
}
