//! What this Node can sense and actuate.
//!
//! [ADR-016](../../../../docs/adr/016-plant-binding-and-policy-model.md) forbids
//! the Hub from assuming what a Node can do: `node == pump controller` is
//! exactly the assumption that makes monitoring-only plants second-class, so
//! capabilities are **declared**, not inferred.
//!
//! # One source, two consumers
//!
//! The same table drives the declaration in `node.status` *and* the sampling
//! loop. A Node that declared `illuminance` and never sent it would be a bug
//! the conformance test should catch, and the cheapest way to make that
//! impossible is to have one definition rather than two that must agree.

use rhizo_mqtt_contract::payload::{
    ActuatorCapability, ActuatorKind, ComponentHardware, Evidence, MeasurementKind,
    MeasurementPoint, NodeCapabilities, SensorCapability, SensorId,
};

use crate::cli::{Cli, SensorGroup};

/// One simulated sensor.
#[derive(Clone, Debug, PartialEq)]
pub struct SensorSpec {
    /// Stable id, unchanged across reboots.
    pub sensor_id: SensorId,
    /// Default measurement point for its samples.
    pub point: MeasurementPoint,
    /// The hardware group that brings it into existence.
    pub group: SensorGroup,
    /// The kinds it produces, in publication order.
    pub kinds: Vec<MeasurementKind>,
    /// Calibration state. `None` means calibration does not apply.
    pub calibrated: Option<bool>,
}

impl SensorSpec {
    /// The part a real Node of this shape would have, and what it could know.
    fn hardware(&self, answers: bool) -> ComponentHardware {
        let answering = if answers {
            Evidence::Responding
        } else {
            Evidence::Configured
        };
        match self.group {
            SensorGroup::Soil | SensorGroup::Soil2 => {
                ComponentHardware::new("sen0601", "rs485_modbus", answering)
            }
            SensorGroup::Par => ComponentHardware::new("sen0641", "rs485_modbus", answering),
            SensorGroup::Air => ComponentHardware::new("sht45", "i2c", answering),
            SensorGroup::Lux => ComponentHardware::new("veml7700", "i2c", answering),
            SensorGroup::Rain => ComponentHardware::new(
                "sen0575",
                "i2c",
                if answers {
                    Evidence::Detected
                } else {
                    Evidence::Configured
                },
            ),
            SensorGroup::Power if self.kinds.contains(&MeasurementKind::LoadPower) => {
                ComponentHardware::new(
                    "ina260",
                    "i2c",
                    if answers {
                        Evidence::Detected
                    } else {
                        Evidence::Configured
                    },
                )
            }
            SensorGroup::Power => ComponentHardware::unverifiable("pwm"),
            SensorGroup::Tank | SensorGroup::Leak | SensorGroup::TankHigh => {
                ComponentHardware::unverifiable("contact")
            }
            SensorGroup::Future => ComponentHardware::new("scd41", "i2c", answering),
            SensorGroup::Scale | SensorGroup::ScaleB => ComponentHardware::new(
                "nau7802",
                "i2c",
                if answers {
                    Evidence::Detected
                } else {
                    Evidence::Configured
                },
            ),
            SensorGroup::Kit0176 => ComponentHardware::new("kit0176", "i2c", answering),
            // The model and its firmware come from `Capabilities::gauge`.
            SensorGroup::Gauge => ComponentHardware::new("max17043", "i2c", answering),
            SensorGroup::Weight | SensorGroup::Battery => ComponentHardware::unverifiable("analog"),
        }
    }
}

/// The sensor of a monitoring-only group that `node.config` may switch.
#[must_use]
pub fn monitoring_spec(group: SensorGroup) -> Option<SensorSpec> {
    let (id, at, kinds) = match group {
        SensorGroup::Air => (
            "air-0",
            "air",
            vec![
                MeasurementKind::AmbientTemperature,
                MeasurementKind::AmbientHumidity,
            ],
        ),
        SensorGroup::Lux => ("lux-0", "canopy", vec![MeasurementKind::Illuminance]),
        // As the firmware names it, `par-<Modbus address>`; 10 as in bring-up.
        SensorGroup::Par => ("par-10", "canopy", vec![MeasurementKind::Ppfd]),
        SensorGroup::Rain => (
            "rain-0",
            "rain",
            vec![
                MeasurementKind::RainfallTotal,
                MeasurementKind::RainTips,
                MeasurementKind::RainGaugeUptime,
            ],
        ),
        SensorGroup::Scale => (
            "scale-0",
            "scale",
            vec![MeasurementKind::ScaleRaw, MeasurementKind::ScaleSpread],
        ),
        SensorGroup::ScaleB => (
            "scale-1",
            "scale-b",
            vec![MeasurementKind::ScaleRaw, MeasurementKind::ScaleSpread],
        ),
        SensorGroup::Kit0176 => return Some(kit0176_spec(0x64)),
        _ => return None,
    };
    Some(SensorSpec {
        sensor_id: local_id(id),
        point: point(at),
        group,
        kinds,
        calibrated: None,
    })
}

/// One DFRobot KIT0176 at `address`, named as the firmware names it.
#[must_use]
pub fn kit0176_spec(address: u8) -> SensorSpec {
    SensorSpec {
        sensor_id: local_id(&format!("scale-{address:02x}")),
        point: point(&format!("scale-{address:02x}")),
        group: SensorGroup::Kit0176,
        kinds: vec![
            MeasurementKind::ScaleRaw,
            MeasurementKind::ScaleSpread,
            MeasurementKind::ScaleEvent,
        ],
        calibrated: None,
    }
}

/// The kinds a gauge family reports, as the firmware publishes them: absent
/// readings are not declared, and the event code always is.
#[must_use]
pub fn gauge_kinds(key: &str) -> Vec<MeasurementKind> {
    use rhizo_board_resources::gauges::Measures as M;
    let Some(f) = rhizo_board_resources::gauges::gauge(key) else {
        return Vec::new();
    };
    let mut kinds: Vec<MeasurementKind> = [
        (M::VOLTAGE, MeasurementKind::BatteryVoltage),
        (M::CHARGE, MeasurementKind::BatteryPercent),
        (M::CURRENT, MeasurementKind::BatteryCurrent),
        (M::POWER, MeasurementKind::BatteryPower),
        (M::REMAINING, MeasurementKind::BatteryRemainingCapacity),
        (M::FULL, MeasurementKind::BatteryFullCapacity),
        (M::TEMPERATURE, MeasurementKind::BatteryTemperature),
        (M::HEALTH, MeasurementKind::BatteryHealth),
    ]
    .into_iter()
    .filter(|(m, _)| f.measures.has(*m))
    .map(|(_, k)| k)
    .collect();
    kinds.push(MeasurementKind::BatteryGaugeEvent);
    kinds
}

/// The gauge sensor, named as the firmware names it.
#[must_use]
pub fn gauge_spec(key: &str) -> SensorSpec {
    SensorSpec {
        sensor_id: local_id("gauge-0"),
        point: point("battery"),
        group: SensorGroup::Gauge,
        kinds: gauge_kinds(key),
        calibrated: None,
    }
}

/// The Node's declared capabilities.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Capabilities {
    sensors: Vec<SensorSpec>,
    actuators: Vec<ActuatorCapability>,
    soil: SoilStyle,
    /// The SH1106 address, when one is fitted.
    display: Option<u8>,
    /// The gauge's driver-level model and the firmware it reports.
    gauge: Option<(String, Option<u8>)>,
}

/// How a SEN0601 is declared (M13-057).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SoilStyle {
    /// The simulator's names before 2026-12-26: `soil-0` with moisture and
    /// temperature and `ec-0` with conductivity, at point `default`. Only for
    /// data and bindings made with it.
    pub legacy: bool,
    /// No `soil-cal` provisioned: moisture is raw, as on a fresh Node.
    pub uncalibrated: bool,
}

/// The gauge a battery Node declares.
fn battery_sensor() -> SensorSpec {
    SensorSpec {
        sensor_id: local_id("battery-0"),
        point: point("default"),
        group: SensorGroup::Battery,
        kinds: vec![
            MeasurementKind::BatteryVoltage,
            MeasurementKind::BatteryPercent,
        ],
        // A divider on an ADC is not a calibrated instrument, and saying so
        // keeps the reading advisory at the Hub.
        calibrated: Some(false),
    }
}

/// The sensors one group declares, as `--sensors` and a configuration from
/// the Hub (M13-057) both make them. Power monitors follow the lights, and
/// the battery gauge the power mode, so they are built elsewhere.
#[must_use]
pub fn group_specs(group: SensorGroup, style: SoilStyle) -> Vec<SensorSpec> {
    let mut sensors = Vec::new();
    match group {
        // As the firmware declares it: one sensor `soil-<address>` at the
        // point of the same name with all three channels. `calibrated` is
        // whether a `soil-cal` is provisioned; temperature and EC stay raw.
        SensorGroup::Soil if !style.legacy => sensors.push(SensorSpec {
            sensor_id: local_id("soil-1"),
            point: point("soil-1"),
            group: SensorGroup::Soil,
            kinds: vec![
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
                MeasurementKind::SoilEc,
            ],
            calibrated: Some(!style.uncalibrated),
        }),
        SensorGroup::Soil => {
            sensors.push(SensorSpec {
                sensor_id: local_id("soil-0"),
                point: point("default"),
                group: SensorGroup::Soil,
                kinds: vec![
                    MeasurementKind::SoilMoisture,
                    MeasurementKind::SoilTemperature,
                ],
                calibrated: Some(true),
            });
            sensors.push(SensorSpec {
                sensor_id: local_id("ec-0"),
                point: point("default"),
                group: SensorGroup::Soil,
                kinds: vec![MeasurementKind::SoilEc],
                // A cheap conductivity probe is not calibrated, and
                // saying so makes its samples advisory at the Hub
                // rather than silently usable for control.
                calibrated: Some(false),
            });
        }
        SensorGroup::Weight => sensors.push(SensorSpec {
            sensor_id: local_id("weight-0"),
            point: point("default"),
            group: SensorGroup::Weight,
            kinds: vec![MeasurementKind::PotWeight],
            calibrated: Some(true),
        }),
        SensorGroup::Tank => sensors.push(SensorSpec {
            sensor_id: local_id("tank-0"),
            point: point("reservoir"),
            group: SensorGroup::Tank,
            kinds: vec![MeasurementKind::TankLevel],
            calibrated: None,
        }),
        SensorGroup::Air
        | SensorGroup::Lux
        | SensorGroup::Par
        | SensorGroup::Rain
        | SensorGroup::Scale
        | SensorGroup::ScaleB
        | SensorGroup::Kit0176 => {
            sensors.extend(monitoring_spec(group));
        }
        SensorGroup::TankHigh => sensors.push(SensorSpec {
            sensor_id: local_id("tank-high-0"),
            point: point("reservoir"),
            group: SensorGroup::TankHigh,
            kinds: vec![MeasurementKind::TankHigh],
            calibrated: None,
        }),
        SensorGroup::Future => sensors.push(SensorSpec {
            sensor_id: local_id("co2-0"),
            point: point("air"),
            group: SensorGroup::Future,
            kinds: vec![MeasurementKind::Unknown("co2".into())],
            calibrated: None,
        }),
        SensorGroup::Soil2 if !style.legacy => sensors.push(SensorSpec {
            sensor_id: local_id("soil-2"),
            point: point("soil-2"),
            group: SensorGroup::Soil2,
            kinds: vec![
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
                MeasurementKind::SoilEc,
            ],
            calibrated: Some(false),
        }),
        SensorGroup::Soil2 => sensors.push(SensorSpec {
            sensor_id: local_id("soil-1"),
            point: point("pot-2"),
            group: SensorGroup::Soil2,
            kinds: vec![
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
            ],
            calibrated: Some(false),
        }),
        // One monitor per light, added after the actuators are known; the
        // gauge follows `--battery-gauge` or the configuration.
        SensorGroup::Power | SensorGroup::Gauge => {}
        SensorGroup::Leak => sensors.push(SensorSpec {
            sensor_id: local_id("leak-0"),
            point: point("tray"),
            group: SensorGroup::Leak,
            kinds: vec![MeasurementKind::LeakState],
            calibrated: None,
        }),
        SensorGroup::Battery => sensors.push(battery_sensor()),
    }
    sensors
}

impl Capabilities {
    /// Fits or removes a monitoring-only sensor, as `node.config` asks
    /// (PRD 132). Any other group stays as the command line made it. Returns
    /// whether anything changed.
    pub fn set_monitoring(&mut self, group: SensorGroup, on: bool) -> bool {
        let Some(spec) = monitoring_spec(group) else {
            return false;
        };
        let has = self.sensors.iter().any(|s| s.group == group);
        match (has, on) {
            (false, true) => self.sensors.push(spec),
            (true, false) => self.sensors.retain(|s| s.group != group),
            _ => return false,
        }
        true
    }

    /// Fits exactly the KIT0176 kits of `addresses` (0: an unused place).
    pub fn set_kit0176(&mut self, addresses: [u8; 4]) -> bool {
        let wanted: Vec<SensorSpec> = addresses
            .iter()
            .filter(|a| **a != 0)
            .map(|a| kit0176_spec(*a))
            .collect();
        let now: Vec<SensorSpec> = self
            .sensors
            .iter()
            .filter(|s| s.group == SensorGroup::Kit0176)
            .cloned()
            .collect();
        if now == wanted {
            return false;
        }
        self.sensors.retain(|s| s.group != SensorGroup::Kit0176);
        self.sensors.extend(wanted);
        true
    }

    /// Fits or removes any sensor group a configuration can name (M13-057),
    /// built as `--sensors` builds it. Returns whether anything changed.
    pub fn set_group(&mut self, group: SensorGroup, on: bool) -> bool {
        let has = self.sensors.iter().any(|s| s.group == group);
        match (has, on) {
            (false, true) => self.sensors.extend(group_specs(group, self.soil)),
            (true, false) => self.sensors.retain(|s| s.group != group),
            _ => return false,
        }
        true
    }

    /// Fits exactly the light channels of `mask` (bit 0: `light-1`). A new
    /// channel is declared off; the lamp behind it is not verifiable.
    pub fn set_lights(&mut self, mask: u8) -> bool {
        let mut changed = false;
        for channel in 1..=4u8 {
            let id = format!("light-{channel}");
            let wanted = mask & (1 << (channel - 1)) != 0;
            let has = self.actuators.iter().any(|a| a.actuator_id.as_str() == id);
            if wanted && !has {
                self.actuators.push(ActuatorCapability {
                    actuator_id: local_id(&id),
                    kind: ActuatorKind::GrowLight,
                    present: true,
                    healthy: true,
                    hardware: ComponentHardware::unverifiable("pwm"),
                    supply_switch: None,
                });
                self.sensors.push(SensorSpec {
                    sensor_id: local_id(&format!("out-{id}")),
                    point: point(&id),
                    group: SensorGroup::Power,
                    kinds: vec![MeasurementKind::LightOutput],
                    calibrated: None,
                });
                changed = true;
            } else if !wanted && has {
                self.actuators.retain(|a| a.actuator_id.as_str() != id);
                self.sensors.retain(|s| s.point.as_str() != id);
                changed = true;
            }
        }
        changed
    }

    /// Fits or removes the SH1106 at `address` (0 for none).
    pub fn set_display(&mut self, address: u8) -> bool {
        let wanted = (address != 0).then_some(address);
        let changed = self.display != wanted;
        self.display = wanted;
        changed
    }

    /// Renames the SEN0641 to the address it is polled at, as the firmware.
    pub fn set_par_address(&mut self, address: u8) {
        if let Some(spec) = self
            .sensors
            .iter_mut()
            .find(|s| s.group == SensorGroup::Par)
        {
            spec.sensor_id = local_id(&format!("par-{address}"));
        }
    }

    /// Says whether a DFR0457 switches the pump's supply.
    pub fn set_pump_switch(&mut self, on: bool) -> bool {
        let wanted = on.then(|| "dfr0457".to_owned());
        let mut changed = false;
        for a in self
            .actuators
            .iter_mut()
            .filter(|a| a.kind == ActuatorKind::IrrigationPump)
        {
            changed |= a.supply_switch != wanted;
            a.supply_switch.clone_from(&wanted);
        }
        changed
    }

    /// Removes the pump: a Node without one is a monitoring Node.
    pub fn remove_pump(&mut self) -> bool {
        let before = self.actuators.len();
        self.actuators
            .retain(|a| a.kind != ActuatorKind::IrrigationPump);
        before != self.actuators.len()
    }

    /// Derives capabilities from `--sensors` and `--actuators`.
    ///
    /// The soil probe becomes **two** declared sensors. One assembly, but its
    /// moisture and temperature channels are factory-calibrated while its
    /// conductivity channel is not, and `calibrated` is per sensor. Declaring
    /// one sensor would force a single answer to a question with two: either
    /// the EC samples would claim a calibration they do not have, or the
    /// moisture samples would disclaim one they do.
    #[must_use]
    pub fn from_cli(cli: &Cli) -> Self {
        let soil = SoilStyle {
            legacy: cli.legacy_soil_ids,
            uncalibrated: cli.uncalibrated_soil,
        };
        let mut sensors = Vec::new();
        for group in cli.sensors.groups() {
            sensors.extend(group_specs(*group, soil));
        }
        // A battery Node measures its own supply whether or not anybody asked
        // for the group, because the reading is how an operator finds out the
        // pack is flat before the plant does. It is declared exactly once.
        if cli.power_mode.is_battery() && !sensors.iter().any(|s| s.group == SensorGroup::Battery) {
            sensors.push(battery_sensor());
        }
        let actuators: Vec<ActuatorCapability> = cli
            .actuators
            .specs()
            .iter()
            .map(|spec| ActuatorCapability {
                actuator_id: spec.actuator_id.clone(),
                kind: spec.kind,
                present: true,
                healthy: true,
                hardware: match spec.kind {
                    ActuatorKind::IrrigationPump => {
                        ComponentHardware::new("dfr0523", "servo_pwm", Evidence::NotVerifiable)
                    }
                    _ => ComponentHardware::unverifiable("pwm"),
                },
                supply_switch: (spec.kind == ActuatorKind::IrrigationPump
                    && cli.pump_supply_switch)
                    .then(|| "dfr0457".to_owned()),
            })
            .collect();
        // Every light reports the level it is driven at, and with `power` one
        // INA260-style monitor in its supply.
        let lights = actuators
            .iter()
            .filter(|a| a.kind == ActuatorKind::GrowLight)
            .enumerate();
        for (index, light) in lights {
            let at = point(light.actuator_id.as_str());
            sensors.push(SensorSpec {
                sensor_id: local_id(&format!("out-{}", light.actuator_id.as_str())),
                point: at.clone(),
                group: SensorGroup::Power,
                kinds: vec![MeasurementKind::LightOutput],
                calibrated: None,
            });
            if cli.sensors.contains(SensorGroup::Power) {
                sensors.push(SensorSpec {
                    // As the firmware: `power-<I2C address>`, from 0x40.
                    sensor_id: local_id(&format!("power-{:02x}", 0x40 + index)),
                    point: at,
                    group: SensorGroup::Power,
                    kinds: vec![
                        MeasurementKind::LoadVoltage,
                        MeasurementKind::LoadCurrent,
                        MeasurementKind::LoadPower,
                    ],
                    calibrated: None,
                });
            }
        }
        let gauge = cli.battery_gauge.clone().map(|key| {
            sensors.push(gauge_spec(&key));
            let version = (key == "dfr0528").then_some(cli.gauge_version);
            (key, version)
        });
        Self {
            sensors,
            actuators,
            soil,
            display: None,
            gauge,
        }
    }

    /// Fits, changes or removes the gauge (`None`), as `node.config` asks.
    /// Returns whether anything changed.
    pub fn set_gauge(&mut self, key: Option<&str>, version: Option<u8>) -> bool {
        let wanted = key.map(|k| (k.to_owned(), version));
        if self.gauge == wanted {
            return false;
        }
        self.sensors.retain(|s| s.group != SensorGroup::Gauge);
        if let Some(k) = key {
            self.sensors.push(gauge_spec(k));
        }
        self.gauge = wanted;
        true
    }

    /// The gauge's model, if one is fitted.
    #[must_use]
    pub fn gauge(&self) -> Option<&str> {
        self.gauge.as_ref().map(|g| g.0.as_str())
    }

    /// The declared sensors, in publication order.
    #[must_use]
    pub fn sensors(&self) -> &[SensorSpec] {
        &self.sensors
    }

    /// The declared actuators. An empty list is a normal monitoring Node.
    #[must_use]
    pub fn actuators(&self) -> &[ActuatorCapability] {
        &self.actuators
    }

    /// The first declared irrigation pump, which is the one a water command
    /// drives. A light declared first must never receive a dose.
    #[must_use]
    pub fn primary_actuator(&self) -> Option<&ActuatorCapability> {
        self.actuators
            .iter()
            .find(|a| a.kind == ActuatorKind::IrrigationPump)
    }

    /// Whether `actuator_id` is a declared grow light.
    #[must_use]
    pub fn declares_light(&self, actuator_id: &SensorId) -> bool {
        self.actuators.iter().any(|a| {
            a.kind == ActuatorKind::GrowLight && a.actuator_id.as_str() == actuator_id.as_str()
        })
    }

    /// Whether an actuator id was declared.
    ///
    /// A policy naming an undeclared actuator is rejected (SAFETY-018), and
    /// this is the check that rejects it.
    #[must_use]
    pub fn declares_actuator(&self, actuator_id: &SensorId) -> bool {
        self.actuators
            .iter()
            .any(|a| a.actuator_id.as_str() == actuator_id.as_str())
    }

    /// Whether a kind is produced at a point by some declared sensor.
    #[must_use]
    pub fn produces(&self, kind: &MeasurementKind, point: &MeasurementPoint) -> bool {
        self.sensors
            .iter()
            .any(|s| s.point.as_str() == point.as_str() && s.kinds.iter().any(|k| k == kind))
    }

    /// Every kind this Node samples, in publication order.
    #[must_use]
    pub fn sampled_kinds(&self) -> Vec<MeasurementKind> {
        self.sensors
            .iter()
            .flat_map(|s| s.kinds.iter().cloned())
            .collect()
    }

    /// Builds the wire declaration.
    ///
    /// `healthy` reports per-sensor health so an injected sensor fault is
    /// visible in status as well as in the sample's `quality`.
    pub fn declaration(
        &self,
        mut healthy: impl FnMut(&SensorSpec) -> (bool, u32),
    ) -> NodeCapabilities {
        NodeCapabilities {
            sensors: self
                .sensors
                .iter()
                .map(|spec| {
                    let (is_healthy, errors) = healthy(spec);
                    SensorCapability {
                        sensor_id: spec.sensor_id.clone(),
                        point: spec.point.clone(),
                        kinds: spec.kinds.clone(),
                        present: true,
                        healthy: is_healthy,
                        errors,
                        calibrated: spec.calibrated,
                        hardware: match (&self.gauge, spec.group) {
                            (Some((key, version)), SensorGroup::Gauge) => {
                                let mut h = ComponentHardware::new(
                                    key,
                                    "i2c",
                                    if is_healthy {
                                        Evidence::Detected
                                    } else {
                                        Evidence::Configured
                                    },
                                );
                                h.firmware = version.map(|v| format!("0x{v:02x}"));
                                h
                            }
                            _ => spec.hardware(is_healthy),
                        },
                    }
                })
                .collect(),
            actuators: self.actuators.clone(),
            // As the firmware declares a fitted SH1106; the picture itself is
            // not simulated, so it is never claimed to answer.
            displays: self
                .display
                .map(|_| rhizo_mqtt_contract::payload::DisplayCapability {
                    display_id: local_id("display-0"),
                    present: true,
                    healthy: true,
                    hardware: ComponentHardware::new("sh1106", "i2c", Evidence::Configured),
                })
                .into_iter()
                .collect(),
            cameras: Vec::new(),
        }
    }
}

/// Parses a compile-time-known local identifier.
///
/// `expect` is the documented exception to the workspace lint (root
/// `Cargo.toml`): the invariant genuinely cannot be violated, because every
/// caller passes a literal that is valid by inspection, and the message states
/// why. The alternative - dropping a sensor whose id failed to parse - would
/// silently produce a Node that declares less than it samples, which is the
/// one thing this module exists to prevent.
#[allow(clippy::expect_used)]
///
/// The literals here are all valid by inspection, so a failure would be a
/// programming error rather than a runtime condition - but the crate denies
/// `unwrap`, and falling back to a wrong id silently would be worse than the
/// panic. `expect` with a reason is the documented exception.
fn local_id(value: &str) -> SensorId {
    SensorId::parse(value).expect("built-in sensor ids are valid local identifiers")
}

#[allow(clippy::expect_used)]
fn point(value: &str) -> MeasurementPoint {
    MeasurementPoint::parse(value).expect("built-in points are valid local identifiers")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::cli;

    #[test]
    fn the_default_node_declares_every_group_it_samples() {
        let capabilities = Capabilities::from_cli(&cli(&[]));
        let ids: Vec<_> = capabilities
            .sensors()
            .iter()
            .map(|s| s.sensor_id.as_str())
            .collect();
        assert_eq!(ids, ["soil-1", "weight-0", "tank-0", "leak-0"]);
        assert_eq!(
            capabilities.sampled_kinds(),
            vec![
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
                MeasurementKind::SoilEc,
                MeasurementKind::PotWeight,
                MeasurementKind::TankLevel,
                MeasurementKind::LeakState,
            ]
        );
    }

    #[test]
    fn a_disabled_group_declares_nothing() {
        let capabilities = Capabilities::from_cli(&cli(&["--sensors", "soil"]));
        assert_eq!(
            capabilities.sampled_kinds(),
            vec![
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
                MeasurementKind::SoilEc,
            ]
        );
        assert!(!capabilities.produces(
            &MeasurementKind::TankLevel,
            &MeasurementPoint::parse("reservoir").unwrap()
        ));
    }

    #[test]
    fn a_node_with_no_sensors_at_all_is_representable() {
        let capabilities = Capabilities::from_cli(&cli(&["--sensors", ""]));
        assert!(capabilities.sensors().is_empty());
        assert!(capabilities.sampled_kinds().is_empty());
    }

    #[test]
    fn a_monitoring_only_node_declares_an_empty_actuator_list() {
        let capabilities = Capabilities::from_cli(&cli(&["--actuators", ""]));
        assert!(capabilities.actuators().is_empty());
        assert!(capabilities.primary_actuator().is_none());
        assert!(!capabilities.declares_actuator(&SensorId::parse("pump-0").unwrap()));
        // ...and it still senses everything.
        assert_eq!(capabilities.sensors().len(), 4);
    }

    #[test]
    fn an_undeclared_actuator_is_not_recognised() {
        let capabilities = Capabilities::from_cli(&cli(&["--actuators", "pump-0"]));
        assert!(capabilities.declares_actuator(&SensorId::parse("pump-0").unwrap()));
        assert!(!capabilities.declares_actuator(&SensorId::parse("pump-9").unwrap()));
    }

    #[test]
    fn sensor_ids_are_stable_across_construction() {
        let first = Capabilities::from_cli(&cli(&[]));
        let second = Capabilities::from_cli(&cli(&[]));
        assert_eq!(first, second, "ids must survive a restart unchanged");
    }

    #[test]
    fn a_sen0601_is_one_sensor_as_the_firmware_declares_it() {
        let capabilities = Capabilities::from_cli(&cli(&["--sensors", "soil"]));
        let soil = &capabilities.sensors()[0];
        assert_eq!(
            (soil.sensor_id.as_str(), soil.point.as_str()),
            ("soil-1", "soil-1")
        );
        assert_eq!(
            soil.kinds,
            [
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature,
                MeasurementKind::SoilEc
            ]
        );
        assert_eq!(
            soil.calibrated,
            Some(true),
            "as with a soil-cal provisioned"
        );
        assert_eq!(capabilities.sensors().len(), 1);
        let raw = Capabilities::from_cli(&cli(&["--sensors", "soil", "--uncalibrated-soil"]));
        assert_eq!(raw.sensors()[0].calibrated, Some(false));
        // Data made before 2026-12-26 keeps its names with the flag.
        let legacy = Capabilities::from_cli(&cli(&["--sensors", "soil", "--legacy-soil-ids"]));
        let ids: Vec<_> = legacy
            .sensors()
            .iter()
            .map(|s| s.sensor_id.as_str())
            .collect();
        assert_eq!(ids, ["soil-0", "ec-0"]);
    }

    #[test]
    fn the_declaration_carries_health_from_the_caller() {
        let capabilities = Capabilities::from_cli(&cli(&["--sensors", "tank"]));
        let declaration = capabilities.declaration(|_| (false, 3));
        assert_eq!(declaration.sensors.len(), 1);
        assert!(!declaration.sensors[0].healthy);
        assert_eq!(declaration.sensors[0].errors, 3);
        assert!(declaration.sensors[0].present);
    }

    #[test]
    fn the_declaration_matches_what_is_sampled_exactly() {
        for flags in [
            vec![],
            vec!["--sensors", "soil"],
            vec!["--sensors", "tank,leak"],
            vec!["--sensors", "weight"],
        ] {
            let capabilities = Capabilities::from_cli(&cli(&flags));
            let declared: Vec<MeasurementKind> = capabilities
                .declaration(|_| (true, 0))
                .sensors
                .into_iter()
                .flat_map(|s| s.kinds)
                .collect();
            assert_eq!(
                declared,
                capabilities.sampled_kinds(),
                "a Node must not declare what it does not publish: {flags:?}"
            );
        }
    }
}
