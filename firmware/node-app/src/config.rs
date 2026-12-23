//! Node configuration handling (M9-012, protocol §5.7).
//!
//! Three rules, each of which is invisible when it is missing:
//!
//! * **`config_version <= applied` is ignored.** Its absence only shows up
//!   after a rollback republishes an old retained config, which is exactly when
//!   nobody is looking for it.
//! * **Invalid configuration is rejected and the previous retained**, never
//!   partially applied.
//! * **Unrecognised fields are ignored**, which is what makes adding a config
//!   field non-breaking across mixed firmware versions - and also means an
//!   attempt to smuggle a safety limit through the config topic has no effect.
//!   The hard limits are compile-time constants in the shared contract crate
//!   and no message can reach them (ADR-011, SAFETY-007).
#[allow(unused_imports)]
use crate::prelude::*;

use rhizo_mqtt_contract::payload::{ConfigError, NodeConfig, PowerConfig, PowerMode};

use crate::hub_limits;
use crate::persist::PersistedState;

/// What an inbound configuration did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigOutcome {
    /// Applied and persisted; status should echo the new version.
    Applied {
        /// The version now in force.
        config_version: u32,
    },
    /// Its version is not newer than the applied one.
    IgnoredNotNewer {
        /// The version offered.
        offered: u32,
    },
    /// Its version is too far ahead. Accepting it could lock out every later one.
    VersionJump {
        /// The version offered.
        offered: u32,
    },
    /// Too many settings in a short time; the previous configuration stays.
    TooOften {
        /// The version offered.
        offered: u32,
    },
    /// It failed validation; the previous configuration is retained.
    Rejected(ConfigError),
}

/// Defaults used only for values a configuration has never supplied.
///
/// These are *tuning* defaults, never safety limits: none of them can permit a
/// dose, and every one of them is overridden by the first valid configuration.
pub mod defaults {
    /// Sampling cadence when no configuration has arrived.
    pub const TELEMETRY_INTERVAL_SECONDS: u32 = 300;
    /// Wake cadence for a battery Node with no interval configured.
    pub const WAKE_INTERVAL_SECONDS: u32 = 900;
    /// Idle awake budget when none is configured.
    pub const AWAKE_BUDGET_SECONDS: u32 = 60;
    /// Peripheral warm-up when none is configured.
    ///
    /// **Not a value for any particular sensor part.** M10-011 measures the
    /// real figure for the probe that is actually fitted; until then a
    /// configuration carries a conservative value marked as unmeasured, and
    /// this is only the fallback for a Node that has never been configured at
    /// all (M9-020 non-goals, F-090-56).
    pub const SENSOR_WARMUP_MS: u32 = 1_000;
}

impl ConfigOutcome {
    /// Whether the caller should write the state. A repeated or refused message
    /// must not cost a flash write, and neither must a stop past the limit.
    #[must_use]
    pub const fn must_store(&self, state: &PersistedState) -> bool {
        matches!(self, Self::Applied { .. }) && state.hub_limits.may_store()
    }
}

/// Applies a retained `node.config`.
///
/// The caller stores the state if [`ConfigOutcome::must_store`] says so.
pub fn apply(state: &mut PersistedState, config: &NodeConfig) -> ConfigOutcome {
    if let Some(applied) = state.config_version
        && config.config_version <= applied
    {
        return ConfigOutcome::IgnoredNotNewer {
            offered: config.config_version,
        };
    }
    if let Err(error) = config.validate() {
        return ConfigOutcome::Rejected(error);
    }
    if !hub_limits::version_step_ok(state.config_version, config.config_version) {
        return ConfigOutcome::VersionJump {
            offered: config.config_version,
        };
    }
    // Stopping the pump and staying awake are never refused.
    let safe_side = !config.pump.enabled
        && config
            .power
            .is_none_or(|power| power.effective_mode() == PowerMode::AlwaysOn);
    if !state.hub_limits.admit(safe_side) {
        return ConfigOutcome::TooOften {
            offered: config.config_version,
        };
    }
    state.config = Some(*config);
    state.config_version = Some(config.config_version);
    state.provisioning.power = None;
    ConfigOutcome::Applied {
        config_version: config.config_version,
    }
}

/// The effective sampling cadence.
#[must_use]
pub fn telemetry_interval_seconds(state: &PersistedState) -> u32 {
    state
        .config
        .map_or(defaults::TELEMETRY_INTERVAL_SECONDS, |config| {
            config.telemetry_interval_seconds
        })
}

/// What is left of the pause since the last pump run: the longer of the compiled
/// one and the Hub's.
#[must_use]
pub fn pause_remaining_ms(state: &PersistedState) -> u64 {
    let asked = state
        .config
        .and_then(|config| config.pump.cooldown_seconds)
        .unwrap_or(0);
    let pause = asked.max(rhizo_mqtt_contract::safety::FIRMWARE_MIN_PAUSE_SECONDS);
    state
        .daily_usage
        .pause_remaining_ms(u64::from(pause) * 1000)
}

/// The pump rate the Hub configured, if it lies in the range set over serial for
/// the pump that is really fitted. Otherwise 0, which the gate refuses as an
/// unavailable pump.
///
/// There is no flow sensor: millilitres are run time multiplied by this number, and
/// the Hub sets it. Without a range nobody has said which pump is fitted.
#[must_use]
pub fn pump_ml_per_second(state: &PersistedState) -> f32 {
    let (Some(config), Some(range)) = (state.config, state.provisioning.pump_rate) else {
        return 0.0;
    };
    if range.contains(config.pump.ml_per_second) {
        config.pump.ml_per_second
    } else {
        0.0
    }
}

/// The power settings in force: those set over serial since the last applied
/// configuration, else the configuration's.
fn power(state: &PersistedState) -> Option<PowerConfig> {
    state
        .provisioning
        .power
        .or_else(|| state.config.and_then(|config| config.power))
}

/// The effective power mode, resolved conservatively.
///
/// An absent `power` block and an unrecognised mode both yield
/// [`PowerMode::AlwaysOn`] (F-090-50). The resolution itself lives in the
/// shared contract's `PowerMode::effective`, so there is one copy of
/// "uncertainty must not choose the branch that makes a Node unreachable".
#[must_use]
pub fn power_mode(state: &PersistedState) -> PowerMode {
    power(state).map_or(PowerMode::AlwaysOn, |power| power.effective_mode())
}

/// The effective wake interval for a battery Node.
#[must_use]
pub fn wake_interval_seconds(state: &PersistedState) -> u32 {
    let asked = power(state)
        .and_then(|power| power.wake_interval_seconds)
        .unwrap_or(defaults::WAKE_INTERVAL_SECONDS);
    hub_limits::bounded_sleep_seconds(state, asked)
}

/// The configured peripheral warm-up.
#[must_use]
pub fn sensor_warmup_ms(state: &PersistedState) -> u32 {
    power(state)
        .and_then(|power| power.sensor_warmup_ms)
        .unwrap_or(defaults::SENSOR_WARMUP_MS)
}

/// The configured idle awake budget.
#[must_use]
pub fn awake_budget_seconds(state: &PersistedState) -> u32 {
    power(state)
        .and_then(|power| power.awake_budget_seconds)
        .unwrap_or(defaults::AWAKE_BUDGET_SECONDS)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_mqtt_contract::payload::{PumpConfig, SensorConfig, TankConfig};

    fn config(version: u32) -> NodeConfig {
        NodeConfig {
            config_version: version,
            telemetry_interval_seconds: 300,
            pump: PumpConfig {
                ml_per_second: 8.0,
                enabled: true,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: TankConfig { min_percent: 15.0 },
            sensors: SensorConfig {
                soil: true,
                weight: true,
                tank: true,
                leak: true,
            },
            power: None,
            peripherals: None,
        }
    }

    #[test]
    fn a_valid_config_is_applied_and_persisted() {
        let mut state = PersistedState::default();
        assert_eq!(
            apply(&mut state, &config(4)),
            ConfigOutcome::Applied { config_version: 4 }
        );
        assert_eq!(state.config_version, Some(4));
        let encoded = serde_json::to_vec(&state).expect("encodes");
        let restored: PersistedState = serde_json::from_slice(&encoded).expect("decodes");
        assert_eq!(restored.config_version, Some(4));
    }

    #[test]
    fn a_lower_or_equal_version_is_ignored() {
        let mut state = PersistedState::default();
        apply(&mut state, &config(4));
        assert_eq!(
            apply(&mut state, &config(3)),
            ConfigOutcome::IgnoredNotNewer { offered: 3 }
        );
        assert_eq!(
            apply(&mut state, &config(4)),
            ConfigOutcome::IgnoredNotNewer { offered: 4 }
        );
        assert_eq!(state.config_version, Some(4));
    }

    #[test]
    fn an_invalid_config_is_rejected_and_the_previous_retained() {
        let mut state = PersistedState::default();
        apply(&mut state, &config(1));
        let mut bad = config(2);
        bad.pump.ml_per_second = 0.0;
        assert_eq!(
            apply(&mut state, &bad),
            ConfigOutcome::Rejected(ConfigError::PumpRate)
        );
        assert_eq!(state.config_version, Some(1));
        assert_eq!(
            state.config.map(|c| c.pump.ml_per_second),
            Some(8.0),
            "the previous pump calibration survives"
        );
    }

    /// SAFETY-007: a configuration cannot reach the hard limits, because the
    /// hard limits are not in the configuration type at all. This test exists
    /// so that a future field named `max_ml_per_run` would have to break it.
    #[test]
    fn safety_007_no_configuration_field_can_change_a_reported_limit() {
        let mut state = PersistedState::default();
        let raw = serde_json::json!({
            "config_version": 9,
            "telemetry_interval_seconds": 300,
            "pump": { "ml_per_second": 8.0, "enabled": true },
            "tank": { "min_percent": 15.0 },
            "max_ml_per_run": 5000.0,
            "firmware_max_daily_ml": 99999.0
        });
        let decoded: NodeConfig = serde_json::from_value(raw).expect("unknown fields ignored");
        assert_eq!(
            apply(&mut state, &decoded),
            ConfigOutcome::Applied { config_version: 9 }
        );
        assert_eq!(
            rhizo_mqtt_contract::safety::FIRMWARE_MAX_ML_PER_RUN,
            80.0,
            "the limit is a compile-time constant and no message reaches it"
        );
        assert_eq!(rhizo_mqtt_contract::safety::FIRMWARE_MAX_DAILY_ML, 500.0);
    }

    #[test]
    fn a_serial_power_mode_wins_until_the_hub_sends_a_newer_config() {
        let mut state = PersistedState::default();
        apply(&mut state, &config(4));
        state.provisioning.power = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(30),
            ..PowerConfig::default()
        });
        assert_eq!(power_mode(&state), PowerMode::Battery);
        assert_eq!(wake_interval_seconds(&state), 30);
        // The retained config every wake receives again changes nothing.
        apply(&mut state, &config(4));
        assert_eq!(power_mode(&state), PowerMode::Battery);
        apply(&mut state, &config(5));
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);
    }

    #[test]
    fn an_absent_or_unrecognised_power_mode_yields_always_on() {
        let mut state = PersistedState::default();
        apply(&mut state, &config(1));
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);

        let mut with_unknown = config(2);
        with_unknown.power = Some(PowerConfig {
            mode: PowerMode::Unknown,
            ..PowerConfig::default()
        });
        apply(&mut state, &with_unknown);
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);

        let mut battery = config(3);
        battery.power = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(900),
            sensor_warmup_ms: Some(2_500),
            awake_budget_seconds: Some(45),
        });
        apply(&mut state, &battery);
        assert_eq!(power_mode(&state), PowerMode::Battery);
        assert_eq!(wake_interval_seconds(&state), 900);
        assert_eq!(sensor_warmup_ms(&state), 2_500);
        assert_eq!(awake_budget_seconds(&state), 45);
    }
}
