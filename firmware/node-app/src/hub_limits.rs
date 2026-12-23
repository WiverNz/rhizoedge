//! What the Node grants its Hub, and what it keeps for itself (M14-016).
//!
//! A Hub that is faulty or taken over must not be able to keep a Node
//! switched off, to wear out its flash, or to lock out later settings. Three
//! limits, and no message can change any of them:
//!
//! * **Sleep.** The Hub can set at most [`MAX_HUB_SLEEP_SECONDS`]. The Node is
//!   awake for [`MIN_AWAKE_MS`] in every 24 observed hours, where ordinary wakes
//!   count, and for as long after a power-on or a reset.
//! * **Settings.** A burst of [`SETTINGS_BURST`], then one every
//!   [`SETTING_EVERY_MS`]. A stop and the change to continuous operation are
//!   always applied, but past the limit they are not written to flash.
//! * **Versions.** A jump of more than [`MAX_VERSION_JUMP`] is refused.
//!
//! Time is counted as for the daily water limit: only what the Node observed
//! itself. Nothing here reads a wall clock, because the Hub sets that.
#[allow(unused_imports)]
use crate::prelude::*;

use rhizo_mqtt_contract::payload::{PowerMode, SleepLimits, WakeReason};

use crate::persist::PersistedState;

pub use rhizo_mqtt_contract::hub_limits::*;

/// How much longer this wake must last whatever the Hub says. 0 for a Node whose
/// battery is low, or whose owner switched the window off over the cable.
#[must_use]
pub fn awake_owed_ms(
    state: &PersistedState,
    reason: WakeReason,
    uptime_ms: u64,
    battery_mv: Option<u32>,
) -> u64 {
    if state.provisioning.no_service_window || battery_mv.is_some_and(|mv| mv < LOW_BATTERY_MV) {
        return 0;
    }
    state
        .hub_limits
        .awake_owed_ms(reason == WakeReason::Timer, uptime_ms)
}

/// The sleep interval in force: the Hub's is bounded, one set over the cable is
/// the owner's own choice.
#[must_use]
pub fn bounded_sleep_seconds(state: &PersistedState, asked: u32) -> u32 {
    let by_cable = state
        .provisioning
        .power
        .is_some_and(|p| p.effective_mode() == PowerMode::Battery);
    if by_cable {
        asked
    } else {
        asked.min(MAX_HUB_SLEEP_SECONDS)
    }
}

/// What the manifest says about these limits. Absent when the owner switched the
/// window off, so the Hub does not offer to put such a Node to sleep.
#[must_use]
pub fn reported(state: &PersistedState) -> Option<SleepLimits> {
    (!state.provisioning.no_service_window).then(sleep_limits)
}

#[cfg(test)]
mod tests {
    use super::*;
    const DAY_MS: u64 = 86_400_000;
    use crate::config::{self, ConfigOutcome};
    use rhizo_mqtt_contract::payload::{
        NodeConfig, PowerConfig, PumpConfig, SensorConfig, TankConfig,
    };

    fn asks(version: u32, mode: PowerMode, seconds: u32, pump: bool) -> NodeConfig {
        NodeConfig {
            config_version: version,
            telemetry_interval_seconds: 60,
            pump: PumpConfig {
                ml_per_second: 1.0,
                enabled: pump,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: TankConfig { min_percent: 15.0 },
            sensors: SensorConfig {
                soil: true,
                weight: false,
                tank: false,
                leak: false,
            },
            power: Some(PowerConfig {
                mode,
                wake_interval_seconds: (mode == PowerMode::Battery).then_some(seconds),
                sensor_warmup_ms: None,
                awake_budget_seconds: None,
            }),
            peripherals: None,
        }
    }

    /// Runs wakes of `awake_ms` for five days and returns the smallest awake time
    /// of any 25 hours, and how much the guarantee added. The state goes through storage each time.
    fn awake_per_day(asked: u32, awake_ms: u64, battery_mv: Option<u32>) -> (u64, u64) {
        let mut state = PersistedState::default();
        config::apply(&mut state, &asks(1, PowerMode::Battery, asked, false));
        let mut version = 1;
        let (mut now, mut added) = (0_u64, 0_u64);
        let mut awake_spans = Vec::new();
        while now < 5 * DAY_MS {
            // A hostile Hub asks for the same long sleep at every wake.
            version += 1;
            config::apply(&mut state, &asks(version, PowerMode::Battery, asked, false));
            let mut up = 0;
            loop {
                let step = 1_000;
                up += step;
                state.hub_limits.observe(step, true);
                let owed = awake_owed_ms(&state, WakeReason::Timer, up, battery_mv);
                if up >= awake_ms && owed == 0 {
                    break;
                }
            }
            added += up - awake_ms;
            awake_spans.push((now, now + up));
            now += up;
            let bytes = serde_json::to_vec(&state).unwrap();
            state = serde_json::from_slice(&bytes).unwrap();
            let sleep = u64::from(config::wake_interval_seconds(&state)) * 1_000;
            state.hub_limits.observe(sleep, false);
            now += sleep;
        }
        let window = 25 * 3_600_000;
        let least = (0..4 * 24)
            .map(|hour| {
                let (from, to) = (hour * 3_600_000, hour * 3_600_000 + window);
                awake_spans
                    .iter()
                    .map(|(a, b)| (*b).min(to).saturating_sub((*a).max(from)))
                    .sum()
            })
            .min()
            .unwrap();
        (least, added)
    }

    #[test]
    fn the_longest_sleep_asked_again_and_again_leaves_ten_minutes_a_day() {
        let (awake, added) = awake_per_day(86_400, 2_000, None);
        assert!(awake >= MIN_AWAKE_MS, "{awake} ms in 25 hours");
        assert!(added > 0);
    }

    #[test]
    fn the_default_battery_interval_costs_nothing_extra() {
        let (_, added) = awake_per_day(900, 7_000, None);
        assert_eq!(added, 0);
    }

    #[test]
    fn a_low_battery_is_not_emptied_by_a_protection() {
        assert_eq!(awake_per_day(86_400, 2_000, Some(3_300)).1, 0);
        assert!(awake_per_day(86_400, 2_000, Some(3_900)).1 > 0);
    }

    #[test]
    fn a_reset_opens_the_window_and_a_timer_wake_does_not() {
        let mut state = PersistedState::default();
        for reason in [
            WakeReason::ColdBoot,
            WakeReason::External,
            WakeReason::Watchdog,
            WakeReason::Unknown,
        ] {
            assert_eq!(awake_owed_ms(&state, reason, 0, None), MIN_AWAKE_MS);
            assert_eq!(awake_owed_ms(&state, reason, MIN_AWAKE_MS, None), 0);
        }
        assert_eq!(awake_owed_ms(&state, WakeReason::Timer, 0, None), 0);
        // The owner can switch it off, over the cable only.
        state.provisioning.no_service_window = true;
        assert_eq!(awake_owed_ms(&state, WakeReason::ColdBoot, 0, None), 0);
        assert_eq!(reported(&state), None);
    }

    /// Time that was not observed counts for nothing, in either direction: the
    /// debt of a day stays until it is paid.
    #[test]
    fn a_restart_does_not_shorten_the_window() {
        let mut state = PersistedState::default();
        state.hub_limits.observe(DAY_MS, false);
        state.hub_limits.observe(60_000, true);
        let left = awake_owed_ms(&state, WakeReason::Timer, 0, None);
        assert_eq!(left, MIN_AWAKE_MS - 60_000);
        let bytes = serde_json::to_vec(&state).unwrap();
        let state: PersistedState = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(awake_owed_ms(&state, WakeReason::Timer, 0, None), left);
    }

    #[test]
    fn a_long_sleep_needs_the_cable() {
        let mut state = PersistedState::default();
        config::apply(&mut state, &asks(1, PowerMode::Battery, 86_400, false));
        assert_eq!(config::wake_interval_seconds(&state), MAX_HUB_SLEEP_SECONDS);
        state.provisioning.power = asks(1, PowerMode::Battery, 86_400, false).power;
        assert_eq!(config::wake_interval_seconds(&state), 86_400);
    }

    #[test]
    fn the_highest_version_is_refused() {
        let mut state = PersistedState::default();
        let continuous = |v| asks(v, PowerMode::AlwaysOn, 0, false);
        for version in [u32::MAX, 5_000_000] {
            assert_eq!(
                config::apply(&mut state, &continuous(version)),
                ConfigOutcome::VersionJump { offered: version }
            );
        }
        config::apply(&mut state, &continuous(7));
        assert_eq!(
            config::apply(&mut state, &continuous(u32::MAX)),
            ConfigOutcome::VersionJump { offered: u32::MAX }
        );
        assert_eq!(
            config::apply(&mut state, &continuous(7 + MAX_VERSION_JUMP)),
            ConfigOutcome::Applied {
                config_version: 7 + MAX_VERSION_JUMP
            }
        );
    }

    #[test]
    fn settings_are_limited_but_stop_and_staying_awake_are_not() {
        let mut state = PersistedState::default();
        for version in 1..=10 {
            let outcome = config::apply(&mut state, &asks(version, PowerMode::Battery, 60, true));
            assert_eq!(
                outcome,
                ConfigOutcome::Applied {
                    config_version: version
                }
            );
            assert!(state.hub_limits.may_store());
        }
        let refused = config::apply(&mut state, &asks(11, PowerMode::Battery, 60, true));
        assert_eq!(refused, ConfigOutcome::TooOften { offered: 11 });
        assert_eq!(state.config_version, Some(10), "the previous one stays");
        // Stop and stay awake: applied, without wearing the flash.
        let safe = config::apply(&mut state, &asks(12, PowerMode::AlwaysOn, 0, false));
        assert_eq!(safe, ConfigOutcome::Applied { config_version: 12 });
        assert!(!state.hub_limits.may_store());
        assert_eq!(config::power_mode(&state), PowerMode::AlwaysOn);
        // Stop alone keeps the mode it finds.
        config::apply(&mut state, &asks(13, PowerMode::Battery, 60, true));
        assert_eq!(state.config_version, Some(12));
        // A quarter of an hour later one more is accepted.
        state.hub_limits.observe(SETTING_EVERY_MS, true);
        let outcome = config::apply(&mut state, &asks(14, PowerMode::Battery, 60, true));
        assert_eq!(outcome, ConfigOutcome::Applied { config_version: 14 });
        assert!(state.hub_limits.may_store());
    }

    #[test]
    fn a_state_from_before_the_limits_starts_with_a_full_allowance() {
        let mut json = serde_json::to_value(PersistedState::default()).unwrap();
        json.as_object_mut().unwrap().remove("hub_limits");
        let state: PersistedState = serde_json::from_value(json).unwrap();
        assert_eq!(state.hub_limits, HubLimits::default());
    }
}
