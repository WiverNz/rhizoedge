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
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Contacts {
    /// Float switch closed: water present.
    pub tank_closed: bool,
    /// Leak relay closed: dry.
    pub leak_closed: bool,
}

/// Which inputs an operator has declared fitted. None, on an old NVS record.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WaterInputs {
    /// A float switch is fitted.
    pub tank: bool,
    /// A leak detector is fitted.
    pub leak: bool,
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
        }]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BOTH: WaterInputs = WaterInputs {
        tank: true,
        leak: true,
    };

    #[test]
    fn unfitted_inputs_are_unknown_and_offer_no_pump() {
        let none = WaterInputs::default();
        let closed = Contacts {
            tank_closed: true,
            leak_closed: true,
        };
        assert_eq!(none.tank_percent(closed), None);
        assert_eq!(none.leak(closed), LeakState::Unknown);
        assert!(none.sensors().is_empty() && none.actuators(true).is_empty());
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
