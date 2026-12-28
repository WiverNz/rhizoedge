//! TI INA260 power monitor: bus voltage, current and power over I2C (TI
//! INA260 datasheet). Address 0x40-0x4F by its A0/A1 straps; the manufacturer
//! (0xFE = 0x5449) and die (0xFF >> 4 = 0x227) ids are checked before the
//! configuration is written, so another chip at the address is not present.
//! LSBs: 1.25 mA, 1.25 mV, 10 mW. MOD-10: the second family moved out of
//! `env.rs`; several instances, each with its own address and point.
use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;

/// Averaging 16, 1.1 ms conversions, continuous shunt and bus.
pub const CONFIG: u16 = 0x6527;

/// Volts, amps and watts from the three measurement registers.
#[must_use]
pub fn decode(current: u16, bus_voltage: u16, power: u16) -> (f64, f64, f64) {
    let amps = f64::from(current as i16) * 0.001_25;
    let volts = f64::from(bus_voltage) * 0.001_25;
    let watts = f64::from(power) * 0.01;
    (volts, amps, watts)
}

fn register(bus: &mut dyn I2cBus, address: u8, reg: u8) -> Result<u16, SensorError> {
    let mut out = [0u8; 2];
    bus.write_read(address, &[reg], &mut out)?;
    Ok(u16::from_be_bytes(out))
}

/// Checks the IDs and writes the configuration.
pub fn configure(bus: &mut dyn I2cBus, address: u8) -> Result<(), SensorError> {
    if register(bus, address, 0xFE)? != 0x5449 || register(bus, address, 0xFF)? >> 4 != 0x227 {
        return Err(SensorError::NotPresent);
    }
    let [msb, lsb] = CONFIG.to_be_bytes();
    bus.write(address, &[0x00, msb, lsb])
}

/// Volts, amps, watts.
pub fn read(bus: &mut dyn I2cBus, address: u8) -> Result<(f64, f64, f64), SensorError> {
    let current = register(bus, address, 0x01)?;
    let voltage = register(bus, address, 0x02)?;
    let power = register(bus, address, 0x03)?;
    Ok(decode(current, voltage, power))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[allow(unused_imports)]
    use crate::prelude::*;

    #[test]
    fn the_ids_are_checked_before_the_configuration_is_written() {
        struct Bus(Vec<Vec<u8>>);
        impl I2cBus for Bus {
            fn write(&mut self, _: u8, bytes: &[u8]) -> Result<(), SensorError> {
                self.0.push(bytes.to_vec());
                Ok(())
            }
            fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
                Ok(())
            }
            fn write_read(&mut self, _: u8, w: &[u8], r: &mut [u8]) -> Result<(), SensorError> {
                let v: u16 = match w[0] {
                    0xFE => 0x5449,
                    0xFF => 0x2270,
                    _ => 0,
                };
                r.copy_from_slice(&v.to_be_bytes());
                Ok(())
            }
            fn delay_ms(&mut self, _: u32) {}
        }
        let mut bus = Bus(Vec::new());
        configure(&mut bus, 0x40).unwrap();
        assert_eq!(bus.0, vec![vec![0x00, 0x65, 0x27]]);
    }
}
