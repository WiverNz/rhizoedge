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
    /// Its hardware cannot be applied now (M13-057): `resources`, `watering`
    /// or `pump_limit`. Nothing of it is applied.
    Refused {
        /// The version offered.
        offered: u32,
        /// The status code.
        reason: &'static str,
    },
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
    /// The refusal the next status reports (mqtt-v1 §5.7), if this was one.
    /// An ignored old version is no refusal: it is a retained replay.
    #[must_use]
    pub fn rejection(&self, offered: u32) -> Option<rhizo_mqtt_contract::payload::ConfigRejection> {
        let reason = match self {
            Self::Applied { .. } | Self::IgnoredNotNewer { .. } => return None,
            Self::VersionJump { .. } => "version_jump",
            Self::TooOften { .. } => "too_often",
            Self::Rejected(ConfigError::Peripherals) => "peripherals",
            Self::Rejected(_) => "invalid",
            Self::Refused { reason, .. } => reason,
        };
        Some(rhizo_mqtt_contract::payload::ConfigRejection {
            config_version: offered,
            reason: reason.into(),
        })
    }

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

/// [`apply`] for a Node that lists `config.peripherals` and
/// `config.hardware` (PRD 132, M13-057).
///
/// The `peripherals` block is checked as USB provisioning checks it, against
/// the board's resource table when one is given, before anything changes
/// ([`crate::remote::next`]). A conflict, an open dose (`dose_open`) or a
/// wider pump range rejects the whole configuration and the previous one
/// stays. The second value is whether the hardware changed: the image must
/// then persist the state and restart, because its buses, sensors and outputs
/// are built once at boot. Contact inversion is not in the block, and a pump
/// range can only shrink.
pub fn apply_with_peripherals(
    state: &mut PersistedState,
    config: &NodeConfig,
    board: Option<&'static crate::resources::BoardResources>,
    dose_open: bool,
) -> (ConfigOutcome, bool) {
    let next = match config.peripherals {
        None => None,
        Some(remote) => {
            if state
                .config_version
                .is_some_and(|applied| config.config_version <= applied)
            {
                return (
                    ConfigOutcome::IgnoredNotNewer {
                        offered: config.config_version,
                    },
                    false,
                );
            }
            if !remote.is_valid() {
                return (ConfigOutcome::Rejected(ConfigError::Peripherals), false);
            }
            match crate::remote::next(&state.provisioning, &remote, board, dose_open) {
                Ok(next) => Some(next),
                Err(crate::remote::Refusal::Invalid(_)) => {
                    return (ConfigOutcome::Rejected(ConfigError::Peripherals), false);
                }
                Err(refusal) => {
                    return (
                        ConfigOutcome::Refused {
                            offered: config.config_version,
                            reason: refusal.reason(),
                        },
                        false,
                    );
                }
            }
        }
    };
    let now = crate::remote::Hardware::of(&state.provisioning);
    let changes = next.as_ref().is_some_and(|n| *n != now);
    // A change restarts the Node: it is paid from the settings budget even with
    // the pump off, so a faulty Hub cannot restart it in a loop.
    if changes && !state.hub_limits.can_pay() {
        return (
            ConfigOutcome::TooOften {
                offered: config.config_version,
            },
            false,
        );
    }
    let outcome = apply(state, config);
    let mut changed = false;
    if let (ConfigOutcome::Applied { .. }, Some(next)) = (outcome, next)
        && changes
    {
        next.store(&mut state.provisioning);
        changed = true;
    }
    (outcome, changed)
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

    /// MOD-04, the Node side: a sleeping Node that wakes to the final retained
    /// message only applies that one. Its absent `peripherals` leaves the
    /// remote setup as it was; its absent `power` means always-on, and an
    /// absent warmup or budget means the defaults, whatever came before.
    #[test]
    fn only_the_final_retained_message_counts_for_a_sleeping_node() {
        let mut state = PersistedState::default();
        let mut battery = config(4);
        battery.pump.enabled = false;
        battery.power = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(600),
            sensor_warmup_ms: Some(1_500),
            awake_budget_seconds: Some(45),
        });
        assert!(matches!(
            apply(&mut state, &battery),
            ConfigOutcome::Applied { .. }
        ));
        assert_eq!(power_mode(&state), PowerMode::Battery);
        assert_eq!(sensor_warmup_ms(&state), 1_500);
        // Versions 5 and 6 were superseded while it slept; 7 has no power block.
        let mut fin = config(7);
        fin.pump.enabled = false;
        assert!(matches!(
            apply(&mut state, &fin),
            ConfigOutcome::Applied { config_version: 7 }
        ));
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);
        assert_eq!(sensor_warmup_ms(&state), defaults::SENSOR_WARMUP_MS);
        assert_eq!(awake_budget_seconds(&state), defaults::AWAKE_BUDGET_SECONDS);
        // An older message delivered late is not newer and changes nothing.
        assert!(matches!(
            apply(&mut state, &battery),
            ConfigOutcome::IgnoredNotNewer { .. }
        ));
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);
    }

    /// Review P0, the Node's side: with a dose open and the settings budget
    /// used up, the stop the Hub sent before (a pending hardware block and a
    /// battery power block with the pump off) is refused and leaves the pump
    /// as it was; the minimal stop the Hub sends now (pump off, neither block)
    /// is applied.
    #[test]
    fn a_minimal_stop_is_applied_during_a_dose_with_no_budget_left() {
        let mut state = PersistedState::default();
        let battery = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(600),
            sensor_warmup_ms: None,
            awake_budget_seconds: None,
        });
        let mut version = 1;
        while !matches!(
            apply(
                &mut state,
                &NodeConfig {
                    power: battery,
                    ..config(version)
                }
            ),
            ConfigOutcome::TooOften { .. }
        ) {
            version += 1;
            assert!(version < 100, "the budget never ran out");
        }
        assert!(state.config.is_some_and(|c| c.pump.enabled));
        let mut old_stop = config(version + 1);
        old_stop.pump.enabled = false;
        old_stop.power = battery;
        old_stop.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            sht45: Some(true),
            ..rhizo_mqtt_contract::payload::PeripheralConfig::default()
        });
        let (outcome, _) = apply_with_peripherals(&mut state, &old_stop, None, true);
        assert!(
            !matches!(outcome, ConfigOutcome::Applied { .. }),
            "{outcome:?}"
        );
        assert!(
            state.config.is_some_and(|c| c.pump.enabled),
            "the pump stays enabled"
        );
        let mut stop = config(version + 2);
        stop.pump.enabled = false;
        let (outcome, rebuild) = apply_with_peripherals(&mut state, &stop, None, true);
        assert_eq!(
            outcome,
            ConfigOutcome::Applied {
                config_version: version + 2
            }
        );
        assert!(!rebuild);
        assert!(state.config.is_some_and(|c| !c.pump.enabled));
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
    fn peripherals_change_only_with_a_newer_valid_configuration() {
        let mut state = PersistedState::default();
        state.provisioning.soil.kind = "sen0601".into();
        state.provisioning.soil.addresses = vec![1];
        let mut config = rhizo_mqtt_contract::payload::NodeConfig {
            config_version: 3,
            telemetry_interval_seconds: 300,
            pump: rhizo_mqtt_contract::payload::PumpConfig {
                ml_per_second: 1.0,
                enabled: false,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: rhizo_mqtt_contract::payload::TankConfig { min_percent: 15.0 },
            sensors: rhizo_mqtt_contract::payload::SensorConfig::default(),
            power: None,
            peripherals: Some(rhizo_mqtt_contract::payload::PeripheralConfig {
                sht45: Some(true),
                ..Default::default()
            }),
        };
        // A PAR address of the soil probe: nothing changes, not even the version.
        config.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            par: Some(1),
            ..Default::default()
        });
        let (outcome, rebuild) = apply_with_peripherals(&mut state, &config, None, false);
        assert_eq!(
            (outcome, rebuild),
            (ConfigOutcome::Rejected(ConfigError::Peripherals), false)
        );
        let refused = outcome.rejection(config.config_version).unwrap();
        assert_eq!(refused.reason, "peripherals");
        assert_eq!(state.config_version, None);
        config.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            sht45: Some(true),
            ..Default::default()
        });
        assert_eq!(
            apply_with_peripherals(&mut state, &config, None, false),
            (ConfigOutcome::Applied { config_version: 3 }, true)
        );
        assert!(state.provisioning.peripherals.sht45);
        // The same again is not newer, and the same values need no restart.
        assert!(!apply_with_peripherals(&mut state, &config, None, false).1);
        config.config_version = 4;
        assert_eq!(
            apply_with_peripherals(&mut state, &config, None, false),
            (ConfigOutcome::Applied { config_version: 4 }, false)
        );
        // Plain `apply`, as an image without the feature uses it, ignores the block.
        config.config_version = 5;
        config.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            sht45: Some(false),
            ..Default::default()
        });
        apply(&mut state, &config);
        assert!(state.provisioning.peripherals.sht45);
    }

    /// Scales set from the Hub are checked against the board, persisted and
    /// declared again after a restart, as every M13-057 peripheral is.
    #[test]
    fn scales_set_remotely_survive_a_restart() {
        let board = Some(&crate::resources::boards::devkitm1::RESOURCES);
        let mut state = PersistedState::default();
        let mut config = rhizo_mqtt_contract::payload::NodeConfig {
            config_version: 3,
            telemetry_interval_seconds: 300,
            pump: rhizo_mqtt_contract::payload::PumpConfig {
                ml_per_second: 1.0,
                enabled: false,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: rhizo_mqtt_contract::payload::TankConfig { min_percent: 15.0 },
            sensors: rhizo_mqtt_contract::payload::SensorConfig::default(),
            power: None,
            peripherals: Some(rhizo_mqtt_contract::payload::PeripheralConfig {
                scale: Some(true),
                scale_channel_b: Some(true),
                scale_low_power: Some(true),
                scale_rate: Some(20),
                kit0176: Some([0x64, 0x67, 0, 0]),
                ..Default::default()
            }),
        };
        assert_eq!(
            apply_with_peripherals(&mut state, &config, board, false),
            (ConfigOutcome::Applied { config_version: 3 }, true)
        );
        // The image persists and restarts: what comes back is what was set.
        let stored: PersistedState =
            serde_json::from_slice(&serde_json::to_vec(&state).unwrap()).unwrap();
        let p = &stored.provisioning.peripherals;
        let sc = p.scale.clone().unwrap();
        assert_eq!(
            (sc.low_power, sc.channel_b.is_some(), sc.settings().rate),
            (true, true, 20)
        );
        assert_eq!(
            p.kit0176.iter().map(|k| k.address).collect::<Vec<_>>(),
            [0x64, 0x67]
        );
        let ids: Vec<String> = crate::env::EnvSensors::new(p.clone())
            .capabilities()
            .iter()
            .map(|c| c.sensor_id.as_str().to_owned())
            .collect();
        assert_eq!(ids, ["scale-0", "scale-1", "scale-64", "scale-67"]);
        // A kit at a taken address is refused and changes nothing.
        let mut state = stored;
        config.config_version = 4;
        config.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            kit0176: Some([0x64, 0x64, 0, 0]),
            ..Default::default()
        });
        let (outcome, rebuild) = apply_with_peripherals(&mut state, &config, board, false);
        assert!(
            matches!(outcome, ConfigOutcome::Rejected(_)) && !rebuild,
            "{outcome:?}"
        );
        assert_eq!(state.provisioning.peripherals.kit0176.len(), 2);
        // Switching the scale off removes channel B with it; kits stay.
        config.config_version = 5;
        config.peripherals = Some(rhizo_mqtt_contract::payload::PeripheralConfig {
            scale: Some(false),
            ..Default::default()
        });
        assert!(apply_with_peripherals(&mut state, &config, board, false).1);
        assert!(state.provisioning.peripherals.scale.is_none());
        assert_eq!(state.provisioning.peripherals.kit0176.len(), 2);
    }

    #[test]
    fn peripheral_changes_cannot_restart_a_node_in_a_loop() {
        let mut state = PersistedState::default();
        let config = |version: u32, on: bool| rhizo_mqtt_contract::payload::NodeConfig {
            config_version: version,
            telemetry_interval_seconds: 300,
            pump: rhizo_mqtt_contract::payload::PumpConfig {
                ml_per_second: 1.0,
                enabled: false,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: rhizo_mqtt_contract::payload::TankConfig { min_percent: 15.0 },
            sensors: rhizo_mqtt_contract::payload::SensorConfig::default(),
            power: None,
            peripherals: Some(rhizo_mqtt_contract::payload::PeripheralConfig {
                sht45: Some(on),
                ..Default::default()
            }),
        };
        let restarts = (1..=20)
            .filter(|v| apply_with_peripherals(&mut state, &config(*v, v % 2 == 1), None, false).1)
            .count();
        assert_eq!(
            restarts as u64,
            rhizo_mqtt_contract::hub_limits::SETTINGS_BURST,
            "the burst, then nothing until time has passed"
        );
        // Configurations that change no peripheral still apply; the refused
        // ones left the SHT45 as the tenth change set it.
        assert_eq!(state.config_version, Some(20));
        assert!(!state.provisioning.peripherals.sht45);
    }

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
