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

/// Runs for at most `ms`, returning the time the pump was actually driven.
///
/// `permitted` is checked before starting and on every poll, so a stop, a leak
/// or an empty tank ends the dose early. The output is stopped on every path.
pub fn drive(
    output: &mut impl PumpOutput,
    ms: u32,
    mut now_ms: impl FnMut() -> u64,
    mut sleep_ms: impl FnMut(u32),
    mut permitted: impl FnMut() -> bool,
) -> Result<u32, PumpError> {
    let ms = ms.min(FIRMWARE_MAX_RUN_SECONDS * 1000);
    if !permitted() {
        output.stop()?;
        return Ok(0);
    }
    let started = now_ms();
    if let Err(error) = output.forward() {
        let _ = output.stop();
        return Err(error);
    }
    let mut elapsed = 0;
    while elapsed < ms && permitted() {
        sleep_ms(POLL_MS.min(ms - elapsed));
        elapsed = u32::try_from(now_ms().saturating_sub(started)).unwrap_or(u32::MAX);
    }
    output.stop()?;
    Ok(elapsed)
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
