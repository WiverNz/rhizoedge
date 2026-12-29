//! Bounded pump runs and the arming rule (M11-001, M11-002), hardware-free.
#[allow(unused_imports)]
use crate::prelude::*;

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use rhizo_mqtt_contract::payload::NodeConfig;
use rhizo_mqtt_contract::safety::FIRMWARE_MAX_RUN_SECONDS;

use crate::ports::PumpError;

/// How often a running pump re-checks its deadline and permission.
pub const POLL_MS: u32 = 10;

/// A driver that can be told to move water or to stop.
pub trait PumpOutput {
    /// Commands forward rotation.
    fn forward(&mut self) -> Result<(), PumpError>;
    /// Commands a stop. Must be safe to repeat.
    fn stop(&mut self) -> Result<(), PumpError>;
}

/// Time the driver gets on a freshly switched supply, hearing only stop
/// pulses, before the first forward pulse: 15 stop pulses at 50 Hz. DFRobot
/// publishes no start-up time for the DFR0523; this is a conservative guess to
/// be checked on the oscilloscope (M11-019), not a measured figure.
pub const SUPPLY_SETTLE_MS: u32 = 300;
/// Stop pulses the driver hears after a dose before its supply goes off, so
/// that the pulse stop and the supply cut are two separate stops. Only at the
/// planned end of a dose: a lost permission (emergency stop, interlock,
/// disarm) cuts the supply at once. Preliminary, like [`SUPPLY_SETTLE_MS`]:
/// to be confirmed on the real driver (M11-019).
pub const STOP_BEFORE_CUT_MS: u32 = 60;

/// The motor supply of a pump driver (M11-019).
///
/// Implemented for a supply switch such as the DFR0457 high-side MOSFET in the
/// driver's power line. It is driven by **the same MCU** as the pulses, so it
/// covers a reset, a crash into the bootloader, deep sleep and a lost signal,
/// but not firmware that hangs with the enable high: the run guard and the
/// watchdog limit that case in software. It is not an independent hardware
/// timer.
pub trait PumpSupply {
    /// Switches the driver supply on.
    fn on(&mut self) -> Result<(), PumpError>;
    /// Switches it off. Must be safe to repeat and to call before `on`.
    fn off(&mut self);
    /// Whether the enable is driven on, as far as the MCU knows.
    fn is_on(&self) -> bool;
    /// How long the driver waits on stop pulses after `on`.
    fn settle_ms(&self) -> u32 {
        SUPPLY_SETTLE_MS
    }
}

/// A driver whose supply is always on: the wiring of every Node without a
/// supply switch. Nothing to switch, nothing to wait for.
#[derive(Debug, Default)]
pub struct AlwaysPowered;

impl PumpSupply for AlwaysPowered {
    fn on(&mut self) -> Result<(), PumpError> {
        Ok(())
    }
    fn off(&mut self) {}
    fn is_on(&self) -> bool {
        true
    }
    fn settle_ms(&self) -> u32 {
        0
    }
}

/// Runs for at most `ms`, returning the time the pump was actually driven.
///
/// `permitted` is checked before starting and on every poll, so a stop, a leak
/// or an empty tank ends the dose early. The output is stopped on every path.
/// For a driver whose supply is always on; see [`drive_supplied`].
pub fn drive(
    output: &mut impl PumpOutput,
    ms: u32,
    now_ms: impl FnMut() -> u64,
    sleep_ms: impl FnMut(u32),
    permitted: impl FnMut() -> bool,
) -> Result<u32, PumpError> {
    drive_supplied(output, &mut AlwaysPowered, ms, now_ms, sleep_ms, permitted)
}

/// [`drive`] with a switched driver supply.
///
/// The order is: stop pulses, supply on, [`PumpSupply::settle_ms`] of stop
/// pulses, forward, stop, [`STOP_BEFORE_CUT_MS`] of stop pulses, supply off.
/// When permission is lost at any point the supply goes off first and at once,
/// with no hold, then the stop pulses follow.
/// The supply goes off on **every** path: a refusal, a lost permission during
/// settling or pumping, a failed forward, a failed stop (at once, without the
/// wait) and a failed switch-on. Only the forward time is returned.
pub fn drive_supplied(
    output: &mut impl PumpOutput,
    supply: &mut impl PumpSupply,
    ms: u32,
    mut now_ms: impl FnMut() -> u64,
    mut sleep_ms: impl FnMut(u32),
    mut permitted: impl FnMut() -> bool,
) -> Result<u32, PumpError> {
    let mut drive = Drive::new(ms, supply.settle_ms());
    loop {
        match drive.step(output, supply, now_ms(), &mut permitted) {
            Step::Wait(ms) => sleep_ms(ms),
            Step::Done(outcome) => return outcome,
        }
    }
}

/// Where a run stands, between two [`Drive::step`] calls.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Not started: the next step checks permission and starts the supply.
    Start,
    /// The supply is on, the driver hears stop pulses; since this time.
    Settling {
        /// When settling began (monotonic ms).
        since: u64,
    },
    /// Forward since this time.
    Running {
        /// When the forward command was given (monotonic ms).
        started: u64,
    },
    /// Stopped at the planned end; the supply goes off after the hold.
    Holding {
        /// When the planned stop was commanded.
        since: u64,
        /// The time the pump was driven forward.
        elapsed: u32,
    },
    /// Finished; any further step reports [`Step::Done`] with the outcome.
    Done,
}

/// What a [`Drive::step`] asks of its caller.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Step {
    /// Call [`Drive::step`] again after at most this many ms, with a fresh
    /// monotonic time. Never more than [`POLL_MS`] while the pump runs or
    /// settles, so a stop is seen within one poll.
    Wait(u32),
    /// The run is over: the time the pump was driven forward, or the fault.
    /// The output is stopped and the supply off on every path.
    Done(Result<u32, PumpError>),
}

/// A bounded pump run as a resumable state machine (allocation-free,
/// `no_std`): the same sequence as [`drive_supplied`], which is a loop over
/// it, so a caller that waits asynchronously between steps (RP2350, which
/// reads MQTT meanwhile) runs exactly what the synchronous one runs. Every
/// deadline is measured from absolute monotonic start times, so late or early
/// steps never lengthen the run: the run ends once `now - started >= ms`,
/// whatever happened between steps.
#[derive(Clone, Copy, Debug)]
pub struct Drive {
    ms: u32,
    settle: u32,
    phase: Phase,
    outcome: Option<Result<u32, PumpError>>,
}

impl Drive {
    /// A run of at most `ms` (and never above the firmware maximum), with
    /// `settle_ms` of stop pulses on a freshly switched supply (0 for a
    /// driver that is always powered).
    #[must_use]
    pub fn new(ms: u32, settle_ms: u32) -> Self {
        Self {
            ms: ms.min(FIRMWARE_MAX_RUN_SECONDS * 1000),
            settle: settle_ms,
            phase: Phase::Start,
            outcome: None,
        }
    }

    /// Where the run stands.
    #[must_use]
    pub const fn phase(&self) -> Phase {
        self.phase
    }

    /// Whether the run is over.
    #[must_use]
    pub const fn is_done(&self) -> bool {
        matches!(self.phase, Phase::Done)
    }

    fn finish(&mut self, outcome: Result<u32, PumpError>) -> Step {
        self.phase = Phase::Done;
        self.outcome = Some(outcome);
        Step::Done(outcome)
    }

    fn lost(
        &mut self,
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        elapsed: u32,
    ) -> Step {
        // Emergency stop, interlock or disarm: no hold before the cut.
        match cut(output, supply) {
            Ok(()) => self.finish(Ok(elapsed)),
            Err(e) => self.finish(Err(e)),
        }
    }

    /// Advances the run at monotonic time `now`. Check permission until the
    /// supply is cut, including the dose deadline and the stop pulse hold.
    pub fn step(
        &mut self,
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        now: u64,
        permitted: &mut impl FnMut() -> bool,
    ) -> Step {
        match self.phase {
            Phase::Done => Step::Done(self.outcome.unwrap_or(Ok(0))),
            Phase::Start => {
                if !permitted() {
                    return self.lost(output, supply, 0);
                }
                // Stop pulses are present before the driver gets power. An
                // always-powered driver hears them already.
                if self.settle > 0
                    && let Err(error) = output.stop()
                {
                    supply.off();
                    return self.finish(Err(error));
                }
                if let Err(error) = supply.on() {
                    supply.off();
                    let _ = output.stop();
                    return self.finish(Err(error));
                }
                if self.settle > 0 {
                    self.phase = Phase::Settling { since: now };
                    self.settling(output, supply, now, permitted)
                } else {
                    self.forward(output, supply, now, permitted)
                }
            }
            Phase::Settling { .. } => self.settling(output, supply, now, permitted),
            Phase::Running { started } => self.running(output, supply, now, started, permitted),
            Phase::Holding { since, elapsed } => {
                let held = now.saturating_sub(since);
                if held < u64::from(STOP_BEFORE_CUT_MS) && permitted() {
                    return Step::Wait(POLL_MS.min(STOP_BEFORE_CUT_MS - held as u32));
                }
                // Stop pulses are already present.
                supply.off();
                self.finish(Ok(elapsed))
            }
        }
    }

    fn settling(
        &mut self,
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        now: u64,
        permitted: &mut impl FnMut() -> bool,
    ) -> Step {
        let Phase::Settling { since } = self.phase else {
            return Step::Wait(0);
        };
        let waited = u32::try_from(now.saturating_sub(since)).unwrap_or(u32::MAX);
        if !permitted() {
            return self.lost(output, supply, 0);
        }
        if waited < self.settle {
            return Step::Wait(POLL_MS.min(self.settle - waited));
        }
        self.forward(output, supply, now, permitted)
    }

    fn forward(
        &mut self,
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        now: u64,
        permitted: &mut impl FnMut() -> bool,
    ) -> Step {
        if let Err(error) = output.forward() {
            let _ = cut(output, supply);
            return self.finish(Err(error));
        }
        self.phase = Phase::Running { started: now };
        // The first running poll in the same step: the permission is asked
        // again right after the forward command, before any wait, as the
        // loop always did (no zero wait that would yield to a scheduler).
        self.running(output, supply, now, now, permitted)
    }

    fn running(
        &mut self,
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        now: u64,
        started: u64,
        permitted: &mut impl FnMut() -> bool,
    ) -> Step {
        let elapsed = u32::try_from(now.saturating_sub(started)).unwrap_or(u32::MAX);
        if (elapsed < self.ms || self.settle > 0) && !permitted() {
            return self.lost(output, supply, elapsed);
        }
        if elapsed < self.ms {
            return Step::Wait(POLL_MS.min(self.ms - elapsed));
        }
        if let Err(error) = output.stop() {
            // The pulses would not stop: the supply is the only stop left.
            supply.off();
            return self.finish(Err(error));
        }
        if self.settle > 0 {
            self.phase = Phase::Holding {
                since: now,
                elapsed,
            };
            return Step::Wait(POLL_MS.min(STOP_BEFORE_CUT_MS));
        }
        supply.off();
        self.finish(Ok(elapsed))
    }
}

/// Supply off at once, then stop pulses; the stop's error is kept.
fn cut(output: &mut impl PumpOutput, supply: &mut impl PumpSupply) -> Result<(), PumpError> {
    supply.off();
    output.stop()
}

/// The longest a supplied run may take from its start: the dose, the settling
/// and the final stop pulses. The independent run guard is set from this.
#[must_use]
pub fn supplied_run_bound_ms(ms: u32, settle_ms: u32) -> u32 {
    let ms = ms.min(FIRMWARE_MAX_RUN_SECONDS * 1000);
    let tail = if settle_ms > 0 { STOP_BEFORE_CUT_MS } else { 0 };
    ms + settle_ms + tail
}

/// Whether the pump may run at all. **False after every boot.**
///
/// Only a *newly applied* configuration with `pump.enabled = true` arms it: the
/// retained copy a reconnect redelivers is not newer, so it cannot. A
/// configuration with `enabled = false` disarms at once from the MQTT task,
/// which is what stops a dose already running on the main task.
#[derive(Debug, Default)]
pub struct PumpArming {
    armed: AtomicBool,
    last_disable: AtomicU32,
}

impl PumpArming {
    /// Disarmed, as after any reset.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            armed: AtomicBool::new(false),
            last_disable: AtomicU32::new(0),
        }
    }

    /// Sees a configuration the moment it arrives. Can only disarm.
    pub fn received(&self, config: &NodeConfig) {
        if !config.pump.enabled {
            self.last_disable
                .fetch_max(config.config_version, Ordering::SeqCst);
            self.armed.store(false, Ordering::SeqCst);
        }
    }

    /// Sees a configuration that was accepted as newer. Can arm, unless a later
    /// stop has already arrived.
    pub fn applied(&self, config: &NodeConfig) {
        let arm = |disabled_at: u32| config.pump.enabled && config.config_version > disabled_at;
        self.armed.store(
            arm(self.last_disable.load(Ordering::SeqCst)),
            Ordering::SeqCst,
        );
        // A stop may have landed between the load and the store.
        if !arm(self.last_disable.load(Ordering::SeqCst)) {
            self.armed.store(false, Ordering::SeqCst);
        }
    }

    /// [`Self::applied`] for a configuration the Node applied with or
    /// without one stored before it. A Node with no stored configuration
    /// (new, or its stored state lost) cannot tell a fresh permission from an
    /// obsolete one the broker kept retained, so the first configuration it
    /// applies never arms: a newer one must (seventh review P1-04). A plain
    /// reboot keeps its stored version, so the retained copy is not newer
    /// and arms nothing either.
    pub fn applied_after(&self, config: &NodeConfig, had_config: bool) {
        if had_config {
            self.applied(config);
        } else {
            self.armed.store(false, Ordering::SeqCst);
        }
    }

    /// Whether a run may start or continue.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }
}

/// Longest an inbound acknowledgement may stay unsent while a pump runs
/// before the run stops. The client reads one packet at a time, so a stop
/// queued behind a stuck PUBACK (or its TCP flush) cannot be decoded; past
/// this the run ends as if disarmed. A Wi-Fi retransmission takes well under
/// it; a link that holds an acknowledgement this long cannot be trusted to
/// carry a stop either.
pub const ACK_STALL_MS: u32 = 500;

/// Whether a decoded inbound publication is still waiting for its
/// acknowledgement to leave (rust-mqtt sends the PUBACK, and flushes,
/// before it hands the publication over).
#[derive(Debug, Default)]
pub struct AckWatch {
    pending: AtomicBool,
    since: AtomicU32,
    /// An acknowledgement waited the limit, seen while waiting or only when
    /// it completed (seventh review P2-01): it stays so until [`Self::reset`],
    /// so a completion observed between two pump steps cannot hide it.
    tripped: AtomicBool,
}

impl AckWatch {
    /// Nothing waiting.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            pending: AtomicBool::new(false),
            since: AtomicU32::new(0),
            tripped: AtomicBool::new(false),
        }
    }

    /// A publication was decoded at `now_ms`; its acknowledgement goes next.
    pub fn decoded(&self, now_ms: u64) {
        // Wrapping millisecond count; compared with `wrapping_sub` only.
        #[allow(clippy::cast_possible_truncation)]
        self.since.store(now_ms as u32, Ordering::SeqCst);
        self.pending.store(true, Ordering::SeqCst);
    }

    /// The client handed the publication over (or gave up on it) at
    /// `now_ms`: nothing is waiting. One that took the limit or longer trips
    /// the watch.
    pub fn delivered(&self, now_ms: u64) {
        if self.waited_out(now_ms) {
            self.tripped.store(true, Ordering::SeqCst);
        }
        self.pending.store(false, Ordering::SeqCst);
    }

    /// Nothing waiting and nothing tripped: at the start of a run.
    pub fn reset(&self) {
        self.pending.store(false, Ordering::SeqCst);
        self.tripped.store(false, Ordering::SeqCst);
    }

    fn waited_out(&self, now_ms: u64) -> bool {
        #[allow(clippy::cast_possible_truncation)]
        let now = now_ms as u32;
        self.pending.load(Ordering::SeqCst)
            && now.wrapping_sub(self.since.load(Ordering::SeqCst)) >= ACK_STALL_MS
    }

    /// Whether an acknowledgement has waited [`ACK_STALL_MS`] or longer, now
    /// or since the last [`Self::reset`].
    #[must_use]
    pub fn stalled(&self, now_ms: u64) -> bool {
        self.tripped.load(Ordering::SeqCst) || self.waited_out(now_ms)
    }
}

/// Whether a run may go on at `now_ms`: armed, and no acknowledgement stuck
/// past [`ACK_STALL_MS`] (a stop could be waiting behind it).
#[must_use]
pub fn may_continue(arming: &PumpArming, watch: &AckWatch, now_ms: u64) -> bool {
    arming.is_armed() && !watch.stalled(now_ms)
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::{Cell, RefCell};
    use rhizo_mqtt_contract::payload::{PumpConfig, TankConfig};

    #[derive(Default)]
    struct Output {
        running: bool,
        starts: u32,
        stops: u32,
        stop_fails: bool,
    }
    impl PumpOutput for Output {
        fn forward(&mut self) -> Result<(), PumpError> {
            self.running = true;
            self.starts += 1;
            Ok(())
        }
        fn stop(&mut self) -> Result<(), PumpError> {
            self.stops += 1;
            if self.stop_fails {
                return Err(PumpError::DriveFailed);
            }
            self.running = false;
            Ok(())
        }
    }

    fn run(
        output: &mut Output,
        ms: u32,
        permitted: impl Fn(u64) -> bool,
    ) -> Result<u32, PumpError> {
        let clock = Cell::new(0u64);
        drive(
            output,
            ms,
            || clock.get(),
            |ms| clock.set(clock.get() + u64::from(ms)),
            || permitted(clock.get()),
        )
    }

    #[test]
    fn a_run_stops_itself_after_the_allowed_time() {
        let mut output = Output::default();
        assert_eq!(run(&mut output, 1_005, |_| true), Ok(1_005));
        assert!(!output.running);
        assert_eq!((output.starts, output.stops), (1, 1));
    }

    #[test]
    fn no_request_can_exceed_the_firmware_maximum() {
        let mut output = Output::default();
        assert_eq!(
            run(&mut output, u32::MAX, |_| true),
            Ok(FIRMWARE_MAX_RUN_SECONDS * 1000)
        );
        assert!(!output.running);
    }

    #[test]
    fn losing_permission_stops_a_running_dose_early() {
        let mut output = Output::default();
        assert_eq!(run(&mut output, 5_000, |now| now < 700), Ok(700));
        assert!(!output.running);
    }

    #[test]
    fn a_run_without_permission_never_starts() {
        let mut output = Output::default();
        assert_eq!(run(&mut output, 5_000, |_| false), Ok(0));
        assert_eq!(output.starts, 0);
    }

    #[test]
    fn a_failed_stop_is_an_error() {
        let mut output = Output {
            stop_fails: true,
            ..Output::default()
        };
        assert_eq!(run(&mut output, 100, |_| true), Err(PumpError::DriveFailed));
    }

    /// Records every supply edge next to the output's state at that moment.
    #[derive(Default)]
    struct Supply {
        on: bool,
        ons: u32,
        offs: u32,
        fails: bool,
    }
    impl PumpSupply for Supply {
        fn on(&mut self) -> Result<(), PumpError> {
            if self.fails {
                return Err(PumpError::DriveFailed);
            }
            self.on = true;
            self.ons += 1;
            Ok(())
        }
        fn off(&mut self) {
            self.on = false;
            self.offs += 1;
        }
        fn is_on(&self) -> bool {
            self.on
        }
    }

    /// A supplied run; `permitted` sees the clock. Returns the end time too.
    fn run_supplied(
        output: &mut Output,
        supply: &mut Supply,
        ms: u32,
        permitted: impl Fn(u64) -> bool,
    ) -> (Result<u32, PumpError>, u64) {
        let clock = Cell::new(0u64);
        let result = drive_supplied(
            output,
            supply,
            ms,
            || clock.get(),
            |ms| clock.set(clock.get() + u64::from(ms)),
            || permitted(clock.get()),
        );
        (result, clock.get())
    }

    #[test]
    fn a_supplied_run_settles_on_stop_pulses_and_cuts_the_supply_after() {
        let mut output = Output::default();
        let mut supply = Supply::default();
        let (result, total) = run_supplied(&mut output, &mut supply, 1_000, |_| true);
        // Only forward time counts as runtime.
        assert_eq!(result, Ok(1_000));
        assert_eq!(
            total,
            u64::from(SUPPLY_SETTLE_MS + 1_000 + STOP_BEFORE_CUT_MS)
        );
        assert!(!supply.on && !output.running);
        assert_eq!((supply.ons, output.starts), (1, 1));
        // A stop before power, a stop after the dose.
        assert!(output.stops >= 2);
        assert_eq!(
            supplied_run_bound_ms(1_000, SUPPLY_SETTLE_MS),
            SUPPLY_SETTLE_MS + 1_000 + STOP_BEFORE_CUT_MS
        );
    }

    #[test]
    fn no_permission_never_powers_the_driver() {
        let mut output = Output::default();
        let mut supply = Supply::default();
        let (result, _) = run_supplied(&mut output, &mut supply, 1_000, |_| false);
        assert_eq!(result, Ok(0));
        assert_eq!((supply.ons, output.starts), (0, 0));
        assert!(supply.offs >= 1, "a refusal still drives the supply off");
    }

    #[test]
    fn a_stop_while_settling_cuts_the_supply_before_any_forward_pulse() {
        let mut output = Output::default();
        let mut supply = Supply::default();
        let (result, _) = run_supplied(&mut output, &mut supply, 5_000, |now| now < 100);
        assert_eq!(result, Ok(0));
        assert_eq!(output.starts, 0);
        assert!(!supply.on);
    }

    #[test]
    fn an_interlock_during_the_dose_cuts_the_supply() {
        let mut output = Output::default();
        let mut supply = Supply::default();
        let stop_at = u64::from(SUPPLY_SETTLE_MS) + 700;
        let (result, end) = run_supplied(&mut output, &mut supply, 5_000, |now| now < stop_at);
        assert_eq!(result, Ok(700));
        assert!(!supply.on && !output.running);
        // No stop hold: the supply went off in the same poll.
        assert_eq!(end, stop_at);
    }

    #[test]
    fn a_lost_permission_cuts_the_supply_before_the_stop_pulses() {
        use std::{cell::RefCell, rc::Rc};
        let log = Rc::new(RefCell::new(Vec::new()));
        struct Out(Rc<RefCell<Vec<&'static str>>>);
        impl PumpOutput for Out {
            fn forward(&mut self) -> Result<(), PumpError> {
                self.0.borrow_mut().push("forward");
                Ok(())
            }
            fn stop(&mut self) -> Result<(), PumpError> {
                self.0.borrow_mut().push("stop");
                Ok(())
            }
        }
        struct Sup(Rc<RefCell<Vec<&'static str>>>);
        impl PumpSupply for Sup {
            fn on(&mut self) -> Result<(), PumpError> {
                self.0.borrow_mut().push("on");
                Ok(())
            }
            fn off(&mut self) {
                self.0.borrow_mut().push("off");
            }
            fn is_on(&self) -> bool {
                false
            }
        }
        let clock = Cell::new(0u64);
        let stop_at = u64::from(SUPPLY_SETTLE_MS) + 500;
        let result = drive_supplied(
            &mut Out(log.clone()),
            &mut Sup(log.clone()),
            5_000,
            || clock.get(),
            |ms| clock.set(clock.get() + u64::from(ms)),
            || clock.get() < stop_at,
        );
        assert_eq!(result, Ok(500));
        let log = log.borrow();
        let tail = &log[log.iter().rposition(|e| *e == "forward").unwrap()..];
        assert_eq!(tail, ["forward", "off", "stop"]);
    }

    #[test]
    fn the_firmware_maximum_holds_with_a_supply() {
        let mut output = Output::default();
        let mut supply = Supply::default();
        let (result, _) = run_supplied(&mut output, &mut supply, u32::MAX, |_| true);
        assert_eq!(result, Ok(FIRMWARE_MAX_RUN_SECONDS * 1000));
        assert!(!supply.on);
    }

    #[test]
    fn a_supply_that_will_not_switch_on_is_an_error_without_forward() {
        let mut output = Output::default();
        let mut supply = Supply {
            fails: true,
            ..Supply::default()
        };
        let (result, _) = run_supplied(&mut output, &mut supply, 1_000, |_| true);
        assert_eq!(result, Err(PumpError::DriveFailed));
        assert_eq!(output.starts, 0);
        assert!(!supply.on);
    }

    #[test]
    fn a_failed_stop_cuts_the_supply_at_once() {
        let mut output = Output {
            stop_fails: true,
            ..Output::default()
        };
        let mut supply = Supply::default();
        let (result, _) = run_supplied(&mut output, &mut supply, 1_000, |_| true);
        assert_eq!(result, Err(PumpError::DriveFailed));
        assert!(!supply.on);
        assert_eq!(output.starts, 0, "the first stop already failed");
    }

    #[test]
    fn the_always_powered_driver_keeps_the_old_timing() {
        let mut output = Output::default();
        let clock = Cell::new(0u64);
        let result = drive(
            &mut output,
            1_000,
            || clock.get(),
            |ms| clock.set(clock.get() + u64::from(ms)),
            || true,
        );
        assert_eq!(result, Ok(1_000));
        assert_eq!(clock.get(), 1_000, "no settling, no stop hold");
        assert_eq!(supplied_run_bound_ms(1_000, 0), 1_000);
    }

    fn config(version: u32, enabled: bool) -> NodeConfig {
        NodeConfig {
            config_version: version,
            telemetry_interval_seconds: 10,
            pump: PumpConfig {
                ml_per_second: 1.4,
                enabled,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: TankConfig { min_percent: 15.0 },
            sensors: Default::default(),
            power: None,
            peripherals: None,
        }
    }

    #[test]
    fn boot_is_disarmed_and_a_redelivered_config_does_not_arm() {
        let arming = PumpArming::new();
        assert!(!arming.is_armed());
        arming.received(&config(7, true));
        assert!(!arming.is_armed(), "receiving is not applying");
        arming.applied(&config(8, true));
        assert!(arming.is_armed());
    }

    #[test]
    fn a_stop_disarms_on_receipt_and_outlives_an_older_enable() {
        let arming = PumpArming::new();
        arming.applied(&config(8, true));
        arming.received(&config(10, false));
        assert!(!arming.is_armed());
        arming.applied(&config(9, true));
        assert!(!arming.is_armed(), "queued behind the stop");
        arming.applied(&config(10, false));
        assert!(!arming.is_armed());
        arming.applied(&config(11, true));
        assert!(arming.is_armed());
    }

    // ------------------------------------------------ the step-wise drive

    /// Steps a drive with a fake clock: each `Wait` advances the clock by the
    /// wait plus `late` ms (a caller that is late), until it is done.
    fn stepped(
        output: &mut Output,
        supply: &mut Supply,
        drive: &mut Drive,
        late: u64,
        mut permitted: impl FnMut(u64) -> bool,
    ) -> (Result<u32, PumpError>, u64, u32) {
        let mut now = 0u64;
        let mut longest = 0u32;
        loop {
            let at = now;
            match drive.step(output, supply, now, &mut || permitted(at)) {
                Step::Wait(ms) => {
                    if !matches!(drive.phase(), Phase::Holding { .. }) {
                        longest = longest.max(ms);
                    }
                    now += u64::from(ms) + late;
                }
                Step::Done(outcome) => return (outcome, now, longest),
            }
        }
    }

    #[test]
    fn the_drive_walks_settling_running_holding_and_done() {
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(1_000, SUPPLY_SETTLE_MS);
        assert_eq!(d.phase(), Phase::Start);
        assert_eq!(d.step(&mut o, &mut s, 0, &mut || true), Step::Wait(POLL_MS));
        assert_eq!(d.phase(), Phase::Settling { since: 0 });
        assert!(s.on && !o.running, "stop pulses on a powered driver");
        // Forward and the first running poll in one step: no zero wait.
        assert_eq!(
            d.step(&mut o, &mut s, 300, &mut || true),
            Step::Wait(POLL_MS)
        );
        assert_eq!(d.phase(), Phase::Running { started: 300 });
        assert!(o.running);
        assert_eq!(
            d.step(&mut o, &mut s, 1_300, &mut || true),
            Step::Wait(POLL_MS)
        );
        assert_eq!(
            d.phase(),
            Phase::Holding {
                since: 1_300,
                elapsed: 1_000
            }
        );
        assert!(!o.running && s.on, "pulses stopped first, then the supply");
        assert_eq!(
            d.step(&mut o, &mut s, 1_360, &mut || true),
            Step::Done(Ok(1_000))
        );
        assert!(!s.on && d.is_done());
        // Done stays done and moves nothing.
        assert_eq!(
            d.step(&mut o, &mut s, 9_999, &mut || true),
            Step::Done(Ok(1_000))
        );
        assert_eq!((o.starts, s.ons), (1, 1));
    }

    #[test]
    fn permission_loss_at_the_deadline_or_during_the_hold_cuts_on_the_next_poll() {
        for lost_at in [1_300, 1_301, 1_350] {
            let (mut output, mut supply) = (Output::default(), Supply::default());
            let (result, end) = run_supplied(&mut output, &mut supply, 1_000, |t| t < lost_at);
            assert_eq!(result, Ok(1_000));
            assert_eq!(
                end,
                lost_at.div_ceil(u64::from(POLL_MS)) * u64::from(POLL_MS)
            );
            assert!(!output.running && !supply.on);
        }
    }

    #[test]
    fn a_stop_while_running_cuts_at_once_without_the_hold() {
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(5_000, SUPPLY_SETTLE_MS);
        let (outcome, end, longest) = stepped(&mut o, &mut s, &mut d, 0, |now| now < 1_000);
        assert_eq!(outcome, Ok(1_000 - 300));
        assert_eq!(end, 1_000, "no hold after a lost permission");
        assert!(!o.running && !s.on);
        assert!(
            longest <= POLL_MS,
            "never waits more than one poll while it runs"
        );
    }

    #[test]
    fn a_stop_while_settling_never_drives_forward() {
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(5_000, SUPPLY_SETTLE_MS);
        let (outcome, _, _) = stepped(&mut o, &mut s, &mut d, 0, |now| now < 100);
        assert_eq!(outcome, Ok(0));
        assert_eq!(o.starts, 0);
        assert!(!s.on);
    }

    #[test]
    fn a_late_caller_never_lengthens_the_run() {
        // Steps arrive 500 ms late (a stalled loop): the run still ends as
        // soon as the absolute deadline has passed, reporting what ran.
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(1_000, 0);
        let (outcome, _, _) = stepped(&mut o, &mut s, &mut d, 500, |_| true);
        let ran = outcome.unwrap();
        assert!((1_000..1_000 + 500 + POLL_MS).contains(&ran), "{ran}");
        assert!(!o.running);
        // A caller that comes back only after the whole dose time stops it at
        // the first step it gets, and reports the true time driven. The drive
        // cannot cut a run it is not asked about: the independent run guard
        // does (RP2350: the watchdog, fed only by the run's steps, resets the
        // chip after `RUN_GUARD_TIMEOUT`; ESP32: the one-shot timer).
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(1_000, 0);
        assert_eq!(d.step(&mut o, &mut s, 0, &mut || true), Step::Wait(POLL_MS));
        assert_eq!(
            d.step(&mut o, &mut s, 60_000, &mut || true),
            Step::Done(Ok(60_000))
        );
        assert!(!o.running);
    }

    #[test]
    fn driver_faults_end_the_run_with_everything_off() {
        // Supply refuses: nothing driven, supply off.
        let (mut o, mut s) = (
            Output::default(),
            Supply {
                fails: true,
                ..Supply::default()
            },
        );
        let mut d = Drive::new(1_000, SUPPLY_SETTLE_MS);
        assert_eq!(
            d.step(&mut o, &mut s, 0, &mut || true),
            Step::Done(Err(PumpError::DriveFailed))
        );
        assert_eq!(o.starts, 0);
        assert!(!s.on);
        // Stop pulses refused at the end: the supply is the stop left.
        let (mut o, mut s) = (Output::default(), Supply::default());
        let mut d = Drive::new(100, SUPPLY_SETTLE_MS);
        let mut steps = 0;
        let outcome = loop {
            let now = steps * 50;
            if now >= 400 {
                o.stop_fails = true;
            }
            match d.step(&mut o, &mut s, now, &mut || true) {
                Step::Wait(_) => steps += 1,
                Step::Done(r) => break r,
            }
        };
        assert_eq!(outcome, Err(PumpError::DriveFailed));
        assert!(!s.on);
    }

    // ------------------------------------- against the loop it replaced

    /// What a run did, in order.
    #[derive(Clone, Debug, PartialEq, Eq)]
    enum Ev {
        Forward,
        Stop,
        On,
        Off,
        Asked(bool),
        Sleep(u32),
    }

    /// Records every call; fails where told.
    struct Rec<'a> {
        log: &'a RefCell<Vec<Ev>>,
        forward_fails: bool,
        stop_fails_after: Option<usize>,
    }
    impl PumpOutput for Rec<'_> {
        fn forward(&mut self) -> Result<(), PumpError> {
            self.log.borrow_mut().push(Ev::Forward);
            if self.forward_fails {
                return Err(PumpError::DriveFailed);
            }
            Ok(())
        }
        fn stop(&mut self) -> Result<(), PumpError> {
            let mut log = self.log.borrow_mut();
            log.push(Ev::Stop);
            let stops = log.iter().filter(|e| **e == Ev::Stop).count();
            if self.stop_fails_after.is_some_and(|n| stops > n) {
                return Err(PumpError::DriveFailed);
            }
            Ok(())
        }
    }
    struct RecSupply<'a> {
        log: &'a RefCell<Vec<Ev>>,
        settle: u32,
        on_fails: bool,
    }
    impl PumpSupply for RecSupply<'_> {
        fn on(&mut self) -> Result<(), PumpError> {
            self.log.borrow_mut().push(Ev::On);
            if self.on_fails {
                return Err(PumpError::DriveFailed);
            }
            Ok(())
        }
        fn off(&mut self) {
            self.log.borrow_mut().push(Ev::Off);
        }
        fn is_on(&self) -> bool {
            false
        }
        fn settle_ms(&self) -> u32 {
            self.settle
        }
    }

    /// `drive_supplied` as it was before the step-wise drive (8a90227),
    /// with the switched deadline and hold updated for permission polling.
    fn legacy_drive_supplied(
        output: &mut impl PumpOutput,
        supply: &mut impl PumpSupply,
        ms: u32,
        mut now_ms: impl FnMut() -> u64,
        mut sleep_ms: impl FnMut(u32),
        mut permitted: impl FnMut() -> bool,
    ) -> Result<u32, PumpError> {
        let ms = ms.min(FIRMWARE_MAX_RUN_SECONDS * 1000);
        if !permitted() {
            cut(output, supply)?;
            return Ok(0);
        }
        let settle = supply.settle_ms();
        if settle > 0
            && let Err(error) = output.stop()
        {
            supply.off();
            return Err(error);
        }
        if let Err(error) = supply.on() {
            supply.off();
            let _ = output.stop();
            return Err(error);
        }
        if settle > 0 {
            let since = now_ms();
            let mut waited = 0;
            while waited < settle {
                if !permitted() {
                    cut(output, supply)?;
                    return Ok(0);
                }
                sleep_ms(POLL_MS.min(settle - waited));
                waited = u32::try_from(now_ms().saturating_sub(since)).unwrap_or(u32::MAX);
            }
            if !permitted() {
                cut(output, supply)?;
                return Ok(0);
            }
        }
        let started = now_ms();
        if let Err(error) = output.forward() {
            let _ = cut(output, supply);
            return Err(error);
        }
        let mut elapsed = 0;
        while elapsed < ms {
            if !permitted() {
                cut(output, supply)?;
                return Ok(elapsed);
            }
            sleep_ms(POLL_MS.min(ms - elapsed));
            elapsed = u32::try_from(now_ms().saturating_sub(started)).unwrap_or(u32::MAX);
        }
        if settle > 0 && !permitted() {
            cut(output, supply)?;
            return Ok(elapsed);
        }
        if let Err(error) = output.stop() {
            supply.off();
            return Err(error);
        }
        if settle > 0 {
            let since = now_ms();
            let mut held = 0;
            while held < STOP_BEFORE_CUT_MS {
                sleep_ms(POLL_MS.min(STOP_BEFORE_CUT_MS - held));
                held = u32::try_from(now_ms().saturating_sub(since)).unwrap_or(u32::MAX);
                if held < STOP_BEFORE_CUT_MS && !permitted() {
                    break;
                }
            }
        }
        supply.off();
        Ok(elapsed)
    }

    #[derive(Clone, Copy, Debug)]
    struct Case {
        ms: u32,
        settle: u32,
        /// The permission is refused from this question on (0-based).
        refuse_from: usize,
        /// Every sleep overruns by this much (a late scheduler).
        late: u64,
        forward_fails: bool,
        stop_fails_after: Option<usize>,
        on_fails: bool,
    }

    /// One run of `case` through `run`, returning its outcome and its trace.
    fn trace(
        case: Case,
        run: impl FnOnce(
            &mut Rec<'_>,
            &mut RecSupply<'_>,
            &dyn Fn() -> u64,
            &dyn Fn(u32),
            &dyn Fn() -> bool,
        ) -> Result<u32, PumpError>,
    ) -> (Result<u32, PumpError>, Vec<Ev>) {
        let log = RefCell::new(Vec::new());
        let clock = Cell::new(0u64);
        let asked = Cell::new(0usize);
        let mut out = Rec {
            log: &log,
            forward_fails: case.forward_fails,
            stop_fails_after: case.stop_fails_after,
        };
        let mut supply = RecSupply {
            log: &log,
            settle: case.settle,
            on_fails: case.on_fails,
        };
        let now = || clock.get();
        let sleep = |ms: u32| {
            log.borrow_mut().push(Ev::Sleep(ms));
            clock.set(clock.get() + u64::from(ms) + case.late);
        };
        let permitted = || {
            let n = asked.get();
            asked.set(n + 1);
            let yes = n < case.refuse_from;
            log.borrow_mut().push(Ev::Asked(yes));
            yes
        };
        let outcome = run(&mut out, &mut supply, &now, &sleep, &permitted);
        (outcome, log.into_inner())
    }

    fn cases() -> Vec<Case> {
        let mut all = Vec::new();
        for ms in [0, 1, 10, 25, 1_000] {
            for settle in [0, SUPPLY_SETTLE_MS] {
                for refuse_from in [0, 1, 2, 3, 5, 20, 40, 200, usize::MAX] {
                    for late in [0, 3] {
                        all.push(Case {
                            ms,
                            settle,
                            refuse_from,
                            late,
                            forward_fails: false,
                            stop_fails_after: None,
                            on_fails: false,
                        });
                    }
                }
                let base = Case {
                    ms,
                    settle,
                    refuse_from: usize::MAX,
                    late: 0,
                    forward_fails: false,
                    stop_fails_after: None,
                    on_fails: false,
                };
                all.push(Case {
                    forward_fails: true,
                    ..base
                });
                all.push(Case {
                    on_fails: true,
                    ..base
                });
                for n in [0, 1, 2] {
                    all.push(Case {
                        stop_fails_after: Some(n),
                        ..base
                    });
                }
            }
        }
        all
    }

    #[test]
    fn the_new_drive_repeats_the_old_loop_call_for_call() {
        // Outcome and the full call trace (every output and supply call,
        // every permission question and every sleep, in order) against the
        // reference loop, for refusals at every
        // point, late sleeps, and each driver failure.
        for case in cases() {
            let old = trace(case, |o, s, now, sleep, ok| {
                legacy_drive_supplied(o, s, case.ms, now, sleep, ok)
            });
            let new = trace(case, |o, s, now, sleep, ok| {
                drive_supplied(o, s, case.ms, now, sleep, ok)
            });
            assert_eq!(old, new, "{case:?}");
            let stepped = trace(case, |o, s, now, sleep, ok| {
                let mut d = Drive::new(case.ms, s.settle_ms());
                loop {
                    match d.step(o, s, now(), &mut || ok()) {
                        Step::Wait(ms) => sleep(ms),
                        Step::Done(outcome) => return outcome,
                    }
                }
            });
            assert_eq!(old, stepped, "{case:?}");
            assert!(!old.1.contains(&Ev::Sleep(0)), "no zero wait: {case:?}");
        }
    }
    #[test]
    fn an_acknowledgement_counts_as_stuck_only_from_its_limit_on() {
        let watch = AckWatch::new();
        assert!(!watch.stalled(10_000), "nothing decoded yet");
        watch.decoded(10_000);
        assert!(!watch.stalled(10_000 + u64::from(ACK_STALL_MS) - 1));
        assert!(watch.stalled(10_000 + u64::from(ACK_STALL_MS)));
        watch.delivered(10_100);
        assert!(!watch.stalled(60_000), "handed over in time: nothing waits");
        // Across the 32-bit wrap of the millisecond count.
        let near = u64::from(u32::MAX) - 100;
        watch.decoded(near);
        assert!(!watch.stalled(near + 200));
        assert!(watch.stalled(near + u64::from(ACK_STALL_MS)));
    }

    #[test]
    fn a_stuck_acknowledgement_ends_an_armed_run() {
        let arming = PumpArming::new();
        let watch = AckWatch::new();
        assert!(!may_continue(&arming, &watch, 0), "disarmed after reset");
        arming.applied(&config(5, true));
        assert!(may_continue(&arming, &watch, 0));
        watch.decoded(1_000);
        assert!(may_continue(
            &arming,
            &watch,
            1_000 + u64::from(ACK_STALL_MS) - 1
        ));
        assert!(!may_continue(
            &arming,
            &watch,
            1_000 + u64::from(ACK_STALL_MS)
        ));
        watch.reset();
        assert!(
            may_continue(&arming, &watch, 9_000),
            "armed still: only the run ended"
        );
    }

    #[test]
    fn the_first_configuration_after_a_loss_never_arms() {
        let arming = PumpArming::new();
        // No stored configuration: a retained pump permission may be old.
        arming.applied_after(&config(12, true), false);
        assert!(!arming.is_armed());
        // The next, newer one arms as ever.
        arming.applied_after(&config(13, true), true);
        assert!(arming.is_armed());
        // And a first one never disarms less than a stop would.
        arming.applied_after(&config(14, false), false);
        assert!(!arming.is_armed());
    }

    #[test]
    fn a_late_completion_still_trips_the_watch_until_reset() {
        let limit = u64::from(ACK_STALL_MS);
        for (done_after, trips) in [(limit - 1, false), (limit, true), (limit + 10, true)] {
            let watch = AckWatch::new();
            watch.decoded(1_000);
            // No pump step looked while it waited; it completes now.
            watch.delivered(1_000 + done_after);
            assert_eq!(watch.stalled(1_000 + done_after + 1), trips, "{done_after}");
            assert_eq!(watch.stalled(90_000), trips, "latched: {done_after}");
            watch.reset();
            assert!(!watch.stalled(90_000));
        }
    }
}
