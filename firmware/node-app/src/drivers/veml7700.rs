//! Vishay VEML7700 ambient light sensor (Adafruit 4162) over I2C (Vishay
//! datasheet and application note): address 0x10, gain 1/8 and 100 ms
//! integration, about 35 klux full scale, with Vishay's high-lux correction.
//! **Confirm the resolution against the delivered part's datasheet revision.**
use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{MeasurementKind, Quality};

/// Fixed I2C address of the Adafruit 4162.
pub const ADDRESS: u8 = 0x10;
/// ALS_CONF: gain 1/8 (bits 12:11 = 10), 100 ms (bits 9:6 = 0000), on.
pub const CONFIG: u16 = 0x1000;
/// Lux per count at gain 1/8 and 100 ms: 0.0042 · (800/100) · (2/0.125).
pub const LUX_PER_COUNT: f64 = 0.0042 * 8.0 * 16.0;

/// Lux from a raw ALS count, with Vishay's correction for gain 1/8.
/// `None` when the count is saturated.
#[must_use]
pub fn lux(count: u16) -> Option<f64> {
    if count == u16::MAX {
        return None;
    }
    let x = f64::from(count) * LUX_PER_COUNT;
    // Horner form; `powi` is not in `core`.
    Some((((6.0135e-13 * x - 9.3924e-9) * x + 8.1488e-5) * x + 1.0023) * x)
}

/// Writes the configuration. The first valid reading follows one
/// integration time later.
pub fn configure(bus: &mut dyn I2cBus) -> Result<(), SensorError> {
    let [lsb, msb] = CONFIG.to_le_bytes();
    bus.write(ADDRESS, &[0x00, lsb, msb])
}

/// Reads the ALS register.
pub fn read_count(bus: &mut dyn I2cBus) -> Result<u16, SensorError> {
    let mut out = [0u8; 2];
    bus.write_read(ADDRESS, &[0x04], &mut out)?;
    Ok(u16::from_le_bytes(out))
}

/// One reading for the shared loop ([`crate::drivers::FIXED_I2C`]): the
/// configuration is written once after power-up or a failed read, then one
/// integration time is waited. A saturated count is the full-scale value,
/// suspect, since the true level is higher.
pub fn readings(
    bus: &mut dyn I2cBus,
    configured: bool,
) -> Result<crate::drivers::Readings, SensorError> {
    if !configured {
        configure(bus)?;
        bus.delay_ms(110);
    }
    let count = read_count(bus)?;
    Ok(vec![match lux(count) {
        Some(lux) => (
            MeasurementKind::Illuminance,
            lux.min(200_000.0),
            Quality::Ok,
        ),
        None => (MeasurementKind::Illuminance, 35_000.0, Quality::Suspect),
    }])
}
