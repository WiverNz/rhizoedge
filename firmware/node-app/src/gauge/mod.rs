//! Battery fuel gauges (ADR-036): MAX17043, BQ27441-G1A/G1B and the DFRobot
//! DFR0528 UPS HAT, behind one interface.
//!
//! # One interface, capabilities from one table
//!
//! [`BatteryGauge`] is what the sampling code sees. What a family can report
//! comes from [`rhizo_board_resources::gauges`], the table the Hub and the
//! simulator read too, so a reading a gauge does not have is never published:
//! the Hub shows it as unavailable, never as zero. A commercial module on a
//! known chip (DFR0563, SparkFun Battery Babysitter) needs no code here.
//!
//! # Monitoring only
//!
//! No reading reaches `IrrigationInputs` (ADR-018 §7), and no driver sends a
//! power or charge command. The only writes are the MAX17043 sleep and alert
//! bits, and the BQ27441 data memory parameters the owner set (Design
//! Capacity, Design Energy, Terminate Voltage, Taper Rate) with the CONFIG
//! UPDATE procedure of TI SLUUAC9A §3.1.
//!
//! # A gauge that lost its configuration
//!
//! The BQ27441 keeps its data memory in RAM: a power-on reset brings back the
//! ROM defaults and sets `Flags()[ITPOR]`. The driver checks that bit at every
//! reading and writes the parameters again, reporting event 1.
#[allow(unused_imports)]
use crate::prelude::*;

use crate::ports::{I2cBus, SensorError};
pub use rhizo_board_resources::gauges::{GAUGES, Gauge as Family, Measures, Restart};
use rhizo_mqtt_contract::payload::{GaugeConfig, GaugeDriver, MeasurementKind};

pub mod bq27441;
pub mod dfr0528;
pub mod max17043;
#[cfg(test)]
pub(crate) mod mock;

/// One reading. `None` is a value this gauge does not report, or not yet.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Reading {
    /// Volts.
    pub voltage_v: Option<f64>,
    /// State of charge, percent, the gauge's own estimate.
    pub charge_percent: Option<f64>,
    /// Amperes, positive into the battery.
    pub current_a: Option<f64>,
    /// Watts, positive into the battery.
    pub power_w: Option<f64>,
    /// Remaining capacity, mAh.
    pub remaining_mah: Option<f64>,
    /// Full-charge capacity, mAh.
    pub full_mah: Option<f64>,
    /// Degrees Celsius.
    pub temperature_c: Option<f64>,
    /// State of health, percent.
    pub health_percent: Option<f64>,
    /// The values are not yet settled (initialising, just woken, no battery
    /// detected): published as `suspect`.
    pub unsettled: bool,
}

/// What the gauge did since the last reading, the `battery_gauge_event` code.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Event {
    /// Nothing.
    #[default]
    None = 0,
    /// The gauge had lost its configuration (reset) and it was written again.
    Restored = 1,
    /// The configuration was written.
    Configured = 2,
    /// Sealed with a key the Node does not have: monitored with the gauge's
    /// own parameters.
    Sealed = 3,
    /// Another chemistry variant than configured: never configured.
    Variant = 4,
    /// The configuration update did not complete.
    UpdateFailed = 5,
    /// A low-charge alert flag was set and has been cleared.
    Alert = 6,
    /// Still initialising.
    Initialising = 7,
}

impl Event {
    /// The wire code.
    #[must_use]
    pub const fn code(self) -> u8 {
        self as u8
    }
}

/// A battery fuel gauge on the board's I2C bus.
pub trait BatteryGauge {
    /// The driver-level model it reports: detected where the chip says.
    fn model(&self) -> &'static str;
    /// The part's own firmware version, where it has one.
    fn firmware(&self) -> Option<u8> {
        None
    }
    /// Whether the chip's identity was checked, not only its acknowledgement.
    fn identified(&self) -> bool;
    /// One reading, with any configuration it needs first.
    fn sample(
        &mut self,
        bus: &mut dyn I2cBus,
        now_ms: u64,
    ) -> Result<(Reading, Event), SensorError>;
}

/// The family table row of a driver-level key.
#[must_use]
pub fn family(key: &str) -> Option<&'static Family> {
    rhizo_board_resources::gauges::gauge(key)
}

/// The key a configuration starts as, before the chip is read.
#[must_use]
pub fn expected_key(config: &GaugeConfig) -> Option<&'static str> {
    match config.driver {
        GaugeDriver::None => None,
        GaugeDriver::Max17043 => Some("max17043"),
        GaugeDriver::Dfr0528 => Some("dfr0528"),
        GaugeDriver::Bq27441 => Some(
            rhizo_board_resources::gauges::by_identity("bq27441", config.chem_id)
                .map_or("bq27441-g1a", |g| g.key),
        ),
    }
}

/// The address in use.
#[must_use]
pub fn address(config: &GaugeConfig) -> Option<u8> {
    let key = expected_key(config)?;
    Some(if config.address == 0 {
        family(key).map_or(0, |f| f.address)
    } else {
        config.address
    })
}

/// The kinds a family publishes, in order. The event code comes with every
/// family, so the Hub sees a reset and a refusal.
#[must_use]
pub fn kinds(key: &str) -> Vec<MeasurementKind> {
    let Some(f) = family(key) else {
        return Vec::new();
    };
    let m = f.measures;
    let mut out = Vec::new();
    for (flag, kind) in [
        (Measures::VOLTAGE, MeasurementKind::BatteryVoltage),
        (Measures::CHARGE, MeasurementKind::BatteryPercent),
        (Measures::CURRENT, MeasurementKind::BatteryCurrent),
        (Measures::POWER, MeasurementKind::BatteryPower),
        (
            Measures::REMAINING,
            MeasurementKind::BatteryRemainingCapacity,
        ),
        (Measures::FULL, MeasurementKind::BatteryFullCapacity),
        (Measures::TEMPERATURE, MeasurementKind::BatteryTemperature),
        (Measures::HEALTH, MeasurementKind::BatteryHealth),
    ] {
        if m.has(flag) {
            out.push(kind);
        }
    }
    out.push(MeasurementKind::BatteryGaugeEvent);
    out
}

impl Reading {
    /// The readings as `(kind, value)`, absent ones left out.
    #[must_use]
    pub fn values(&self) -> Vec<(MeasurementKind, f64)> {
        [
            (MeasurementKind::BatteryVoltage, self.voltage_v),
            (MeasurementKind::BatteryPercent, self.charge_percent),
            (MeasurementKind::BatteryCurrent, self.current_a),
            (MeasurementKind::BatteryPower, self.power_w),
            (
                MeasurementKind::BatteryRemainingCapacity,
                self.remaining_mah,
            ),
            (MeasurementKind::BatteryFullCapacity, self.full_mah),
            (MeasurementKind::BatteryTemperature, self.temperature_c),
            (MeasurementKind::BatteryHealth, self.health_percent),
        ]
        .into_iter()
        .filter_map(|(k, v)| v.map(|v| (k, v)))
        .collect()
    }
}

/// The driver for a configuration; `None` for no gauge.
#[must_use]
pub fn driver(config: &GaugeConfig) -> Option<Box<dyn BatteryGauge + Send>> {
    let address = address(config)?;
    Some(match config.driver {
        GaugeDriver::None => return None,
        GaugeDriver::Max17043 => Box::new(max17043::Max17043::new(address, config.low_power)),
        GaugeDriver::Bq27441 => Box::new(bq27441::Bq27441::new(address, *config)),
        GaugeDriver::Dfr0528 => Box::new(dfr0528::Dfr0528::new(address)),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kinds_follow_the_shared_table_and_unknown_readings_stay_absent() {
        assert_eq!(
            kinds("max17043"),
            [
                MeasurementKind::BatteryVoltage,
                MeasurementKind::BatteryPercent,
                MeasurementKind::BatteryGaugeEvent
            ]
        );
        assert_eq!(kinds("bq27441-g1a").len(), 9);
        assert_eq!(kinds("dfr0528"), kinds("max17043"));
        let r = Reading {
            voltage_v: Some(3.9),
            charge_percent: Some(71.0),
            ..Reading::default()
        };
        assert_eq!(r.values().len(), 2, "no current, no zero current");
    }

    #[test]
    fn the_expected_model_and_address_follow_the_configuration() {
        let mut c = GaugeConfig {
            driver: GaugeDriver::Bq27441,
            chem_id: 0x0312,
            ..GaugeConfig::default()
        };
        assert_eq!(expected_key(&c), Some("bq27441-g1b"));
        assert_eq!(address(&c), Some(0x55));
        c.chem_id = 0;
        assert_eq!(expected_key(&c), Some("bq27441-g1a"));
        c.driver = GaugeDriver::Dfr0528;
        assert_eq!(address(&c), Some(0x10));
        c.address = 0x11;
        assert_eq!(address(&c), Some(0x11));
        c.driver = GaugeDriver::None;
        assert!(driver(&c).is_none());
    }
}

#[cfg(test)]
mod through_the_node {
    use super::mock::{Bq27441Chip, Dfr0528Chip, Max17043Chip};
    use crate::env::{EnvSensors, Peripherals};
    use crate::persist::Provisioning;
    #[allow(unused_imports)]
    use crate::prelude::*;
    use rhizo_mqtt_contract::payload::{
        Evidence, GaugeConfig, GaugeDriver, MeasurementKind, PeripheralConfig, Quality,
        TelemetryBatch,
    };

    fn batch() -> TelemetryBatch {
        TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: Vec::new(),
        }
    }

    fn with(g: GaugeConfig) -> EnvSensors {
        EnvSensors::new(Peripherals {
            gauge: Some(g),
            ..Peripherals::default()
        })
    }

    fn values(b: &TelemetryBatch) -> Vec<(&str, Option<f64>, Quality)> {
        b.samples
            .iter()
            .map(|s| {
                (
                    s.kind.as_str(),
                    s.value.and_then(|v| match v {
                        rhizo_mqtt_contract::payload::MeasurementValue::Scalar(x) => Some(x),
                        rhizo_mqtt_contract::payload::MeasurementValue::Boolean(_) => None,
                    }),
                    s.quality,
                )
            })
            .collect()
    }

    #[test]
    fn a_max17043_publishes_voltage_and_charge_only() {
        let mut env = with(GaugeConfig {
            driver: GaugeDriver::Max17043,
            ..GaugeConfig::default()
        });
        let mut chip = Max17043Chip::new(3.95, 77.0);
        let mut b = batch();
        env.sample(5_000, Some(&mut chip), None, &mut b);
        let v = values(&b);
        let kinds: Vec<&str> = v.iter().map(|x| x.0).collect();
        assert_eq!(
            kinds,
            ["battery_voltage", "battery_percent", "battery_gauge_event"]
        );
        assert!(v.iter().all(|x| x.2 == Quality::Ok));
        assert!(
            !kinds.contains(&"battery_current"),
            "no current is published, not even zero"
        );
        let cap = &env.capabilities()[0];
        assert_eq!(cap.sensor_id.as_str(), "gauge-0");
        assert_eq!(cap.point.as_str(), "battery");
        assert_eq!(cap.hardware.evidence, Some(Evidence::Responding));
        for k in &cap.kinds {
            assert!(k.is_power_telemetry() && !k.control_eligible(), "{k:?}");
        }
    }

    #[test]
    fn a_bq27441_is_configured_identified_and_fully_reported() {
        let mut env = with(GaugeConfig {
            driver: GaugeDriver::Bq27441,
            chem_id: 0x0128,
            design_capacity_mah: 5000,
            design_energy_mwh: 18_500,
            terminate_mv: 3200,
            taper_rate: 833,
            ..GaugeConfig::default()
        });
        let mut chip = Bq27441Chip::g1a();
        let mut b = batch();
        env.sample(5_000, Some(&mut chip), None, &mut b);
        let v = values(&b);
        assert_eq!(v.len(), 9);
        assert!(v.contains(&("battery_gauge_event", Some(2.0), Quality::Ok)));
        assert!(v.contains(&("battery_current", Some(-0.152), Quality::Ok)));
        assert_eq!(chip.dm_word(10), 5000);
        let cap = &env.capabilities()[0];
        assert_eq!(cap.hardware.model.as_deref(), Some("bq27441-g1a"));
        assert_eq!(cap.hardware.evidence, Some(Evidence::Detected));
        assert!(cap.healthy);
    }

    #[test]
    fn a_dfr0528_reports_its_firmware_and_a_lost_bus_is_a_fault() {
        let mut env = with(GaugeConfig {
            driver: GaugeDriver::Dfr0528,
            ..GaugeConfig::default()
        });
        let mut hat = Dfr0528Chip::new(0x11, 4.02, 88.0);
        let mut b = batch();
        env.sample(5_000, Some(&mut hat), None, &mut b);
        assert_eq!(
            env.capabilities()[0].hardware.firmware.as_deref(),
            Some("0x11")
        );
        // No bus: every declared kind faults with a null value, never zero.
        let mut b = batch();
        env.sample(6_000, None, None, &mut b);
        assert!(
            values(&b)
                .iter()
                .all(|x| x.1.is_none() && x.2 == Quality::Fault)
        );
        assert!(!env.capabilities()[0].present);
    }

    #[test]
    fn a_dfr0528_and_a_veml7700_cannot_share_0x10() {
        let p = Peripherals {
            veml7700: true,
            gauge: Some(GaugeConfig {
                driver: GaugeDriver::Dfr0528,
                ..GaugeConfig::default()
            }),
            ..Peripherals::default()
        };
        assert!(p.validate(&[], 0).is_err());
        let wanted = crate::resources::wanted(&p, false, crate::inputs::WaterInputs::default());
        assert!(
            crate::resources::allocate(&crate::resources::boards::devkitm1::RESOURCES, &wanted)
                .is_err(),
            "the shared allocator refuses the pair too"
        );
    }

    #[test]
    fn a_dfr0528_moved_to_0x11_shares_the_bus_with_a_veml7700() {
        let mut p = Peripherals {
            veml7700: true,
            gauge: Some(GaugeConfig {
                driver: GaugeDriver::Dfr0528,
                address: 0x11,
                ..GaugeConfig::default()
            }),
            ..Peripherals::default()
        };
        assert!(p.validate(&[], 0).is_ok());
        let wanted = crate::resources::wanted(&p, false, crate::inputs::WaterInputs::default());
        assert!(
            crate::resources::allocate(&crate::resources::boards::devkitm1::RESOURCES, &wanted)
                .is_ok()
        );
        // The driver reads the HAT where it was moved to, and only there.
        let mut hat = Dfr0528Chip::new(0x11, 3.9, 50.0);
        hat.address = 0x11;
        let mut env = EnvSensors::new(p.clone());
        let mut b = batch();
        env.sample(5_000, Some(&mut hat), None, &mut b);
        assert!(
            values(&b)
                .iter()
                .any(|x| x.0 == "battery_percent" && x.1.is_some())
        );
        assert!(
            hat.writes.is_empty(),
            "the Node never writes the address register"
        );
        // An address the table does not offer is refused before any bus use.
        p.gauge = Some(GaugeConfig {
            driver: GaugeDriver::Dfr0528,
            address: 0x30,
            ..GaugeConfig::default()
        });
        assert!(p.validate(&[], 0).is_err());
    }

    #[test]
    fn the_hub_sets_and_removes_a_gauge_and_provisioning_reads_the_same() {
        let p = Provisioning::default();
        let remote = PeripheralConfig {
            battery_gauge: Some(GaugeConfig {
                driver: GaugeDriver::Bq27441,
                design_capacity_mah: 5000,
                ..GaugeConfig::default()
            }),
            ..PeripheralConfig::default()
        };
        let hw = crate::remote::next(&p, &remote, None, false).unwrap();
        assert_eq!(
            hw.peripherals.gauge.map(|g| g.design_capacity_mah),
            Some(5000)
        );
        let mut q = p.clone();
        hw.store(&mut q);
        let off = PeripheralConfig {
            battery_gauge: Some(GaugeConfig::default()),
            ..PeripheralConfig::default()
        };
        assert!(
            crate::remote::next(&q, &off, None, false)
                .unwrap()
                .peripherals
                .gauge
                .is_none()
        );
        // A MAX17043 with a capacity is refused: it would be ignored.
        let bad = PeripheralConfig {
            battery_gauge: Some(GaugeConfig {
                driver: GaugeDriver::Max17043,
                design_capacity_mah: 5000,
                ..GaugeConfig::default()
            }),
            ..PeripheralConfig::default()
        };
        assert!(crate::remote::next(&p, &bad, None, false).is_err());
        let _ = MeasurementKind::BatteryHealth;
    }
}
