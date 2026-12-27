//! Hynetek HUSB238 USB Power Delivery sink controller over I2C: the contract
//! the source agreed to, read from two status registers. A contract, not a
//! measurement, and like all power telemetry never a watering input.
use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{MeasurementKind, Quality};

/// Fixed 7-bit address.
pub const ADDRESS: u8 = 0x08;

/// Contract volts for the `PD_SRC_VOLTAGE` codes 1-6.
const VOLTS: [f64; 6] = [5.0, 9.0, 12.0, 15.0, 18.0, 20.0];
/// Amps for the `PD_SRC_CURRENT` codes 0-15.
const AMPS: [f64; 16] = [
    0.5, 0.7, 1.0, 1.25, 1.5, 1.75, 2.0, 2.25, 2.5, 2.75, 3.0, 3.25, 3.5, 4.0, 4.5, 5.0,
];
/// Amps for the 5 V Type-C current codes; 0 is USB default power.
const TYPE_C_AMPS: [f64; 4] = [0.5, 1.5, 2.4, 3.0];

/// What the sink agreed with its source.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Contract {
    /// A source is attached.
    pub attached: bool,
    /// A PD contract exists; false means plain 5 V Type-C or nothing.
    pub pd: bool,
    /// Contract voltage, 0 when nothing is attached.
    pub volts: f64,
    /// Contract current limit, 0 when nothing is attached.
    pub amps: f64,
}

/// Decodes the two status registers.
#[must_use]
pub fn decode(status0: u8, status1: u8) -> Contract {
    let attached = status1 & 0x40 != 0;
    let code = usize::from(status0 >> 4);
    if (1..=6).contains(&code) {
        return Contract {
            attached,
            pd: true,
            volts: VOLTS[code - 1],
            amps: AMPS[usize::from(status0 & 0x0F)],
        };
    }
    if attached {
        // No PD contract: 5 V at the Type-C current the source offers.
        return Contract {
            attached,
            pd: false,
            volts: 5.0,
            amps: TYPE_C_AMPS[usize::from(status1 & 0x03)],
        };
    }
    Contract {
        attached: false,
        pd: false,
        volts: 0.0,
        amps: 0.0,
    }
}

fn register(bus: &mut dyn I2cBus, reg: u8) -> Result<u8, SensorError> {
    let mut out = [0u8; 1];
    bus.write_read(ADDRESS, &[reg], &mut out)?;
    Ok(out[0])
}

/// Reads the contract. Writes only the register pointer.
pub fn read(bus: &mut dyn I2cBus) -> Result<Contract, SensorError> {
    let status0 = register(bus, 0x00)?;
    let status1 = register(bus, 0x01)?;
    Ok(decode(status0, status1))
}

/// One reading for the shared loop ([`crate::drivers::FIXED_I2C`]). Without a
/// PD contract the value is the plain Type-C 5 V, or nothing attached:
/// suspect.
pub fn readings(
    bus: &mut dyn I2cBus,
    _configured: bool,
) -> Result<crate::drivers::Readings, SensorError> {
    let c = read(bus)?;
    let quality = if c.pd { Quality::Ok } else { Quality::Suspect };
    Ok(vec![
        (MeasurementKind::PdVoltage, c.volts, quality),
        (MeasurementKind::PdCurrent, c.amps, quality),
    ])
}
