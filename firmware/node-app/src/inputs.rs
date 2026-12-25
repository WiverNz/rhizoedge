//! The two contact inputs that can veto a dose: tank level and leak (M11-005, M11-006).
//!
//! Both are wired so that a **closed contact means safe**. A broken wire, an
//! unplugged connector or a missing sensor therefore reads as unsafe. Until an
//! input is provisioned it is *unknown*, which the shared gate also refuses.
#[allow(unused_imports)]
use crate::prelude::*;

use rhizo_mqtt_contract::payload::{
    ActuatorCapability, ActuatorKind, MeasurementKind, MeasurementPoint, MeasurementSample,
    MeasurementValue, Quality, SensorCapability, SensorId, TelemetryBatch, Unit,
};
use rhizo_mqtt_contract::safety::LeakState;
use serde::{Deserialize, Serialize};

/// Debounced contact levels, before anyone has said what is fitted.
///
/// "Closed" is the level after [`CONTACT_SENSE`] is applied, so it always
/// means *safe* for the tank and leak inputs.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Contacts {
    /// Float switch closed: water present.
    pub tank_closed: bool,
    /// Leak relay closed: dry.
    pub leak_closed: bool,
    /// High-level switch closed: the reservoir is at or above it. Reported
    /// only; it never gates the pump. A board without the input reads open.
    pub tank_high_closed: bool,
}

/// Per-input inversion, set once from provisioning and applied by the board
/// to every read, for the pump's in-run veto and the app alike.
///
/// Until it is set, nothing is inverted: an input is closed when its pin is
/// pulled to ground, and an open contact or a broken wire is unsafe. An
/// inverted input reads an open contact as safe and **cannot detect a broken
/// wire**; prefer inverting at the sensor (SEN0368 IO1) or in the interface.
pub struct ContactSense(core::sync::atomic::AtomicU8);

/// The one instance the board reads.
pub static CONTACT_SENSE: ContactSense = ContactSense(core::sync::atomic::AtomicU8::new(0));

impl ContactSense {
    const TANK: u8 = 1;
    const LEAK: u8 = 2;
    const TANK_HIGH: u8 = 4;

    /// Stores the provisioned inversion.
    pub fn set(&self, peripherals: &crate::env::Peripherals) {
        let bits = (u8::from(peripherals.invert_tank) * Self::TANK)
            | (u8::from(peripherals.invert_leak) * Self::LEAK)
            | (u8::from(peripherals.invert_tank_high) * Self::TANK_HIGH);
        self.0.store(bits, core::sync::atomic::Ordering::SeqCst);
    }

    /// Raw pin-to-ground levels to contacts.
    #[must_use]
    pub fn apply(&self, raw: Contacts) -> Contacts {
        let bits = self.0.load(core::sync::atomic::Ordering::SeqCst);
        Contacts {
            tank_closed: raw.tank_closed != (bits & Self::TANK != 0),
            leak_closed: raw.leak_closed != (bits & Self::LEAK != 0),
            tank_high_closed: raw.tank_high_closed != (bits & Self::TANK_HIGH != 0),
        }
    }
}

/// Appends the high-level switch, if fitted.
pub fn append_tank_high(fitted: bool, contacts: Contacts, batch: &mut TelemetryBatch) {
    if fitted {
        batch.samples.push(MeasurementSample {
            point: point("reservoir"),
            kind: MeasurementKind::TankHigh,
            value: Some(MeasurementValue::Boolean(contacts.tank_high_closed)),
            unit: Unit::Boolean,
            quality: Quality::Ok,
            sensor_id: Some(id("tank-high-0")),
            calibration_ref: None,
        });
    }
}

/// Declares the high-level switch, if fitted.
#[must_use]
pub fn tank_high_sensor(fitted: bool) -> Vec<SensorCapability> {
    if !fitted {
        return Vec::new();
    }
    vec![SensorCapability {
        sensor_id: id("tank-high-0"),
        point: point("reservoir"),
        kinds: vec![MeasurementKind::TankHigh],
        present: true,
        healthy: true,
        errors: 0,
        calibrated: None,
        hardware: rhizo_mqtt_contract::payload::ComponentHardware::unverifiable("contact"),
    }]
}

/// Which inputs an operator has declared fitted. None, on an old NVS record.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WaterInputs {
    /// A float switch is fitted.
    pub tank: bool,
    /// A leak detector is fitted.
    pub leak: bool,
    /// A supply switch (DFR0457) is fitted in the pump driver's power line and
    /// takes the board's `pump.switch` pin (M11-019). Old NVS records have none,
    /// so an existing Node keeps its always-powered driver.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub pump_switch: bool,
}

/// The rates the fitted pump can really have, in ml/min, set only over serial.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct PumpRate {
    /// Slowest plausible rate.
    pub min_ml_per_min: u16,
    /// Fastest plausible rate.
    pub max_ml_per_min: u16,
}

impl PumpRate {
    /// Parses `<min> <max>` in ml/min.
    ///
    /// # Errors
    /// The usage, for a range that is empty or faster than the firmware allows.
    pub fn parse(args: &[&str]) -> Result<Self, &'static str> {
        const USAGE: &str = "pump-rate <min> <max>|none, in ml/min, at most 90";
        let [min, max] = args else {
            return Err(USAGE);
        };
        let range = Self {
            min_ml_per_min: min.parse().map_err(|_| USAGE)?,
            max_ml_per_min: max.parse().map_err(|_| USAGE)?,
        };
        range.is_valid().then_some(range).ok_or(USAGE)
    }

    fn is_valid(self) -> bool {
        (1..=self.max_ml_per_min).contains(&self.min_ml_per_min)
            && self.max_ml_per_min <= rhizo_mqtt_contract::safety::FIRMWARE_MAX_PUMP_ML_PER_MIN
    }

    /// Whether a configured rate is plausible for this pump.
    #[must_use]
    pub fn contains(self, ml_per_second: f32) -> bool {
        // A small tolerance, so that a limit entered in ml/min and the same rate
        // rounded to ml/s still agree.
        let per_minute = ml_per_second * 60.0;
        self.is_valid()
            && per_minute >= f32::from(self.min_ml_per_min) - 0.1
            && per_minute <= f32::from(self.max_ml_per_min) + 0.1
    }
}

fn id(name: &str) -> SensorId {
    SensorId::parse(name).unwrap_or_else(|_| unreachable!("literal is a valid id"))
}
fn point(name: &str) -> MeasurementPoint {
    MeasurementPoint::parse(name).unwrap_or_else(|_| unreachable!("literal is a valid point"))
}

impl WaterInputs {
    /// Reservoir level. A float switch knows two: usable (100) and not (0).
    #[must_use]
    pub fn tank_percent(self, contacts: Contacts) -> Option<f32> {
        self.tank
            .then_some(if contacts.tank_closed { 100.0 } else { 0.0 })
    }

    /// Leak state; an unfitted detector is `Unknown`, never `Clear`.
    #[must_use]
    pub fn leak(self, contacts: Contacts) -> LeakState {
        match (self.leak, contacts.leak_closed) {
            (false, _) => LeakState::Unknown,
            (true, true) => LeakState::Clear,
            (true, false) => LeakState::Detected,
        }
    }

    /// Appends one sample per fitted input.
    pub fn append(self, contacts: Contacts, batch: &mut TelemetryBatch) {
        let mut push = |name, at, kind, value, unit| {
            batch.samples.push(MeasurementSample {
                point: point(at),
                kind,
                value: Some(value),
                unit,
                quality: Quality::Ok,
                sensor_id: Some(id(name)),
                calibration_ref: None,
            });
        };
        if let Some(percent) = self.tank_percent(contacts) {
            push(
                "tank-0",
                "reservoir",
                MeasurementKind::TankLevel,
                MeasurementValue::Scalar(f64::from(percent)),
                Unit::Percent,
            );
        }
        if self.leak {
            push(
                "leak-0",
                "tray",
                MeasurementKind::LeakState,
                MeasurementValue::Boolean(!contacts.leak_closed),
                Unit::Boolean,
            );
        }
    }

    /// Sensor declarations matching [`Self::append`].
    #[must_use]
    pub fn sensors(self) -> Vec<SensorCapability> {
        [
            (self.tank, "tank-0", "reservoir", MeasurementKind::TankLevel),
            (self.leak, "leak-0", "tray", MeasurementKind::LeakState),
        ]
        .into_iter()
        .filter(|(fitted, ..)| *fitted)
        .map(|(_, name, at, kind)| SensorCapability {
            sensor_id: id(name),
            point: point(at),
            kinds: vec![kind],
            present: true,
            healthy: true,
            errors: 0,
            calibrated: None,
            hardware: rhizo_mqtt_contract::payload::ComponentHardware::unverifiable("contact"),
        })
        .collect()
    }

    /// The pump, declared only once both vetoes exist: without them every dose
    /// would be refused, so there is no watering path to offer.
    #[must_use]
    pub fn actuators(self, pump_healthy: bool) -> Vec<ActuatorCapability> {
        if !(self.tank && self.leak) {
            return Vec::new();
        }
        vec![ActuatorCapability {
            actuator_id: id("pump-0"),
            kind: ActuatorKind::IrrigationPump,
            present: true,
            healthy: pump_healthy,
            // The driver takes pulses and answers nothing.
            hardware: rhizo_mqtt_contract::payload::ComponentHardware::new(
                "dfr0523",
                "servo_pwm",
                rhizo_mqtt_contract::payload::Evidence::NotVerifiable,
            ),
            // A claim of the operator, like the model: nobody can read it back.
            supply_switch: self.pump_switch.then(|| "dfr0457".to_owned()),
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: WaterInputs = WaterInputs {
        tank: true,
        leak: true,
        pump_switch: false,
    };

    #[test]
    fn the_pump_declares_its_supply_switch() {
        let plain = BOTH.actuators(true);
        assert_eq!(plain[0].supply_switch, None);
        let switched = WaterInputs {
            pump_switch: true,
            ..BOTH
        }
        .actuators(true);
        assert_eq!(switched[0].supply_switch.as_deref(), Some("dfr0457"));
        // No vetoes, no pump, switch or not.
        assert!(
            WaterInputs {
                pump_switch: true,
                ..WaterInputs::default()
            }
            .actuators(true)
            .is_empty()
        );
    }

    #[test]
    fn unfitted_inputs_are_unknown_and_offer_no_pump() {
        let none = WaterInputs::default();
        let closed = Contacts {
            tank_closed: true,
            leak_closed: true,
            tank_high_closed: false,
        };
        assert_eq!(none.tank_percent(closed), None);
        assert_eq!(none.leak(closed), LeakState::Unknown);
        assert!(none.sensors().is_empty() && none.actuators(true).is_empty());
    }

    #[test]
    fn inversion_is_applied_per_input_and_off_until_provisioned() {
        let sense = ContactSense(core::sync::atomic::AtomicU8::new(0));
        let raw = Contacts {
            tank_closed: true,
            leak_closed: false,
            tank_high_closed: true,
        };
        assert_eq!(
            sense.apply(raw),
            raw,
            "nothing inverted before provisioning"
        );
        sense.set(&crate::env::Peripherals {
            invert_leak: true,
            ..Default::default()
        });
        let applied = sense.apply(raw);
        assert!(applied.tank_closed && applied.leak_closed && applied.tank_high_closed);
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: Vec::new(),
        };
        append_tank_high(true, applied, &mut batch);
        append_tank_high(false, applied, &mut batch);
        assert_eq!(batch.samples.len(), 1);
        assert!(batch.samples[0].validate().is_valid());
        assert_eq!(
            tank_high_sensor(true)[0].sensor_id,
            batch.samples[0].sensor_id.clone().unwrap()
        );
    }

    #[test]
    fn an_open_contact_or_broken_wire_is_unsafe() {
        let open = Contacts::default();
        assert_eq!(BOTH.tank_percent(open), Some(0.0));
        assert_eq!(BOTH.leak(open), LeakState::Detected);
    }

    #[test]
    fn samples_match_the_declared_sensors_and_validate() {
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::from_u128(1),
            samples: Vec::new(),
        };
        let closed = Contacts {
            tank_closed: true,
            leak_closed: true,
            tank_high_closed: false,
        };
        BOTH.append(closed, &mut batch);
        assert!(batch.validate().is_ok());
        for (sample, sensor) in batch.samples.iter().zip(BOTH.sensors()) {
            assert_eq!(sample.sensor_id.as_ref(), Some(&sensor.sensor_id));
            assert_eq!(sample.point, sensor.point);
            assert_eq!(sensor.kinds, vec![sample.kind.clone()]);
        }
        assert_eq!(BOTH.actuators(true).len(), 1);
    }
}
