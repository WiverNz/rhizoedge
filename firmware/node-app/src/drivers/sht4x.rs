//! Sensirion SHT4x (SHT45 on the Adafruit 5665): air temperature and
//! humidity over I2C (Sensirion SHT4x datasheet).
//!
//! Address 0x44, command 0xFD (high repeatability, at most 8.3 ms), 6-byte
//! reply with CRC-8 (polynomial 0x31, init 0xFF). T = −45 + 175·S/65535 °C,
//! RH = −6 + 125·S/65535 %, clamped. A CRC mismatch is a failed read, never a
//! value.
use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{MeasurementKind, Quality};

/// Fixed I2C address of the Adafruit 5665.
pub const ADDRESS: u8 = 0x44;
const MEASURE_HIGH: u8 = 0xFD;

/// Sensirion CRC-8, polynomial 0x31, init 0xFF.
#[must_use]
pub fn crc8(bytes: &[u8]) -> u8 {
    let mut crc = 0xFFu8;
    for byte in bytes {
        crc ^= byte;
        for _ in 0..8 {
            crc = if crc & 0x80 != 0 {
                (crc << 1) ^ 0x31
            } else {
                crc << 1
            };
        }
    }
    crc
}

/// Temperature °C and relative humidity % from a measurement reply.
pub fn decode(frame: &[u8; 6]) -> Result<(f32, f32), SensorError> {
    if crc8(&frame[..2]) != frame[2] || crc8(&frame[3..5]) != frame[5] {
        return Err(SensorError::ReadFailed);
    }
    let t = f32::from(u16::from_be_bytes([frame[0], frame[1]]));
    let rh = f32::from(u16::from_be_bytes([frame[3], frame[4]]));
    let temperature = -45.0 + 175.0 * t / 65535.0;
    let humidity = (-6.0 + 125.0 * rh / 65535.0).clamp(0.0, 100.0);
    Ok((temperature, humidity))
}

/// One high-repeatability measurement.
pub fn measure(bus: &mut dyn I2cBus) -> Result<(f32, f32), SensorError> {
    bus.write(ADDRESS, &[MEASURE_HIGH])?;
    bus.delay_ms(10);
    let mut frame = [0u8; 6];
    bus.read(ADDRESS, &mut frame)?;
    decode(&frame)
}

/// The readings of one measurement, in the shape the shared sampling loop
/// takes, for the registration in [`crate::drivers::FIXED_I2C`].
pub fn readings(bus: &mut dyn I2cBus) -> Result<Vec<(MeasurementKind, f64, Quality)>, SensorError> {
    let (t, rh) = measure(bus)?;
    Ok(vec![
        (
            MeasurementKind::AmbientTemperature,
            f64::from(t),
            Quality::Ok,
        ),
        (MeasurementKind::AmbientHumidity, f64::from(rh), Quality::Ok),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn frame(t: u16, rh: u16) -> [u8; 6] {
        let [a, b] = t.to_be_bytes();
        let [c, d] = rh.to_be_bytes();
        [a, b, crc8(&[a, b]), c, d, crc8(&[c, d])]
    }

    #[test]
    fn crc_and_conversion_follow_the_datasheet() {
        // Sensirion's worked example: CRC(0xBEEF) = 0x92.
        assert_eq!(crc8(&[0xBE, 0xEF]), 0x92);
        let (t, rh) = decode(&frame(0x6666, 0x8000)).unwrap();
        assert!((t - 25.0).abs() < 0.01, "{t}");
        assert!((rh - 56.5).abs() < 0.01, "{rh}");
        let (_, low) = decode(&frame(0, 0)).unwrap();
        assert_eq!(low, 0.0, "clamped, not negative");
        let mut bad = frame(0x6666, 0x8000);
        bad[1] ^= 1;
        assert!(decode(&bad).is_err());
    }

    #[test]
    fn a_measurement_is_one_command_then_one_read() {
        let mut bus = crate::fakes::FakeI2c::default();
        bus.reply(ADDRESS, 0xFD, &frame(0x6666, 0x8000));
        let r = readings(&mut bus).unwrap();
        assert_eq!(bus.writes, [(ADDRESS, alloc::vec![0xFD])]);
        assert_eq!(r[0].0, MeasurementKind::AmbientTemperature);
        assert_eq!(r[1].0, MeasurementKind::AmbientHumidity);
        bus.dead.push(ADDRESS);
        assert_eq!(readings(&mut bus), Err(SensorError::ReadFailed));
    }
}
