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
    let ms = ms.min(FIRMWARE_MAX_RUN_SECONDS * 1000);
    if !permitted() {
        cut(output, supply)?;
        return Ok(0);
    }
    let settle = supply.settle_ms();
    // Stop pulses are present before the driver gets power. An always-powered
    // driver hears them already, and keeps the old sequence.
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
            // Emergency stop, interlock or disarm: no hold before the cut.
            cut(output, supply)?;
            return Ok(elapsed);
        }
        sleep_ms(POLL_MS.min(ms - elapsed));
        elapsed = u32::try_from(now_ms().saturating_sub(started)).unwrap_or(u32::MAX);
    }
    if let Err(error) = output.stop() {
        // The pulses would not stop: the supply is the only stop left.
        supply.off();
        return Err(error);
    }
    if settle > 0 {
        sleep_ms(STOP_BEFORE_CUT_MS);
    }
    supply.off();
    Ok(elapsed)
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

    /// Whether a run may start or continue.
    #[must_use]
    pub fn is_armed(&self) -> bool {
        self.armed.load(Ordering::SeqCst)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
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
}
