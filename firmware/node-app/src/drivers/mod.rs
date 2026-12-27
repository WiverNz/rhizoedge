//! Reviewed sensor drivers, one module each, and the static table that
//! composes the simple ones (MOD-10).
//!
//! A fixed-address I2C sensor with no state of its own between readings is
//! one [`FixedI2c`] row: the shared loop in [`crate::env`] declares it,
//! samples it and claims its address from this row alone. A driver with a
//! configuration step, several instances or its own fault semantics keeps its
//! own integration until it needs no more than a row. Nothing is loaded at
//! run time; an unknown configuration stays refused by
//! [`crate::env::Peripherals`] validation.
use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{MeasurementKind, Quality};

pub mod sht4x;

/// What one reading of a sensor gives: kind, value and quality per sample.
pub type Readings = Vec<(MeasurementKind, f64, Quality)>;

/// A fixed-address I2C sensor the shared loop runs.
pub struct FixedI2c {
    /// Model id of the hardware catalog and the shared model table.
    pub model: &'static str,
    /// Its I2C address.
    pub address: u8,
    /// The sensor id it reports under.
    pub sensor_id: &'static str,
    /// The measurement point it reports under.
    pub point: &'static str,
    /// The kinds it declares, in reading order.
    pub kinds: fn() -> Vec<MeasurementKind>,
    /// Whether the provisioning turns it on.
    pub enabled: fn(&crate::env::Peripherals) -> bool,
    /// One reading; an error is a fault sample per kind, never a value.
    pub read: fn(&mut dyn I2cBus) -> Result<Readings, SensorError>,
}

/// Every fixed-address I2C sensor of the shared loop, in declaration order.
pub const FIXED_I2C: &[FixedI2c] = &[FixedI2c {
    model: "sht45",
    address: sht4x::ADDRESS,
    sensor_id: "air-0",
    point: "air",
    kinds: || {
        vec![
            MeasurementKind::AmbientTemperature,
            MeasurementKind::AmbientHumidity,
        ]
    },
    enabled: |p| p.sht45,
    read: sht4x::readings,
}];

/// The row of a sensor id, if the table runs it.
#[must_use]
pub fn fixed_i2c(sensor_id: &str) -> Option<&'static FixedI2c> {
    FIXED_I2C.iter().find(|d| d.sensor_id == sensor_id)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_board_resources::models::{self, Need};

    /// Each row matches the shared model table (its address is allowed
    /// there), and ids are unique. Expected addresses are the datasheet's,
    /// written here, not taken from the drivers.
    #[test]
    fn rows_agree_with_the_model_table() {
        let datasheet = [("sht45", 0x44)];
        assert_eq!(FIXED_I2C.len(), datasheet.len());
        for (row, (model, address)) in FIXED_I2C.iter().zip(datasheet) {
            assert_eq!((row.model, row.address), (model, address));
            let spec = models::spec(row.model).expect("a model row");
            let Need::I2c { allowed, .. } = spec.need else {
                panic!("{} is no I2C model", row.model)
            };
            assert!(allowed.contains(&row.address), "{}", row.model);
            assert_eq!(
                FIXED_I2C
                    .iter()
                    .filter(|o| o.sensor_id == row.sensor_id)
                    .count(),
                1
            );
        }
    }

    /// A compatible commercial variant on the same driver is one more row:
    /// no new kind, no new transport, no change to the loop. Here an SHT40
    /// breakout at the same address, read by the SHT4x driver.
    #[test]
    fn a_compatible_variant_needs_only_a_row() {
        let sht40 = FixedI2c {
            model: "sht40-test-only",
            address: sht4x::ADDRESS,
            sensor_id: "air-1",
            point: "air",
            kinds: (FIXED_I2C[0].kinds),
            enabled: |_| true,
            read: sht4x::readings,
        };
        let mut bus = crate::fakes::FakeI2c::default();
        let [a, b] = 0x6666u16.to_be_bytes();
        let [c, d] = 0x8000u16.to_be_bytes();
        bus.reply(
            0x44,
            0xFD,
            &[a, b, sht4x::crc8(&[a, b]), c, d, sht4x::crc8(&[c, d])],
        );
        let r = (sht40.read)(&mut bus).unwrap();
        let kinds: Vec<_> = r.iter().map(|(k, ..)| k.clone()).collect();
        assert_eq!(kinds, (sht40.kinds)());
        assert!(kinds.iter().all(MeasurementKind::is_known));
    }
}
