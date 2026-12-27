//! DFRobot DFR0528 UPS HAT for Raspberry Pi Zero, monitoring only.
//!
//! The HAT has a MAX17043, but its own MCU answers on I2C with its own
//! registers (wiki.dfrobot.com/dfr0528/docs/19883), so the MAX17043 driver is
//! not used. One byte per register, read one at a time as DFRobot's example
//! does:
//!
//! - 0x00 address (1-127, the only writable register; never written here),
//! - 0x01 product id 0xDF,
//! - 0x02 firmware version (0x10 V1.0, 0x11 V1.1; later values undocumented),
//! - 0x03/0x04 voltage, high/low, 12 bits (low nibble of 0x03), 1.25 mV,
//! - 0x05/0x06 state of charge, high/low, 1/256 percent.
//!
//! No power or charge command is documented and none is sent. The output
//! cut-off at low charge and its restart differ by firmware version; the Hub
//! reads them from `rhizo_board_resources::gauges` with the version this
//! driver reports.
use super::{BatteryGauge, Event, Reading};
use crate::ports::{I2cBus, SensorError};

/// Default 7-bit address.
pub const ADDRESS: u8 = 0x10;
/// Product id register.
pub const PID: u8 = 0x01;
/// The product id.
pub const PRODUCT: u8 = 0xDF;
/// Firmware version register.
pub const VERSION: u8 = 0x02;

fn byte(bus: &mut dyn I2cBus, address: u8, reg: u8) -> Result<u8, SensorError> {
    let mut out = [0u8; 1];
    bus.write_read(address, &[reg], &mut out)?;
    Ok(out[0])
}

/// A 16-bit value from two byte registers, read so that a change of the high
/// byte between the two reads is noticed and read again.
fn pair(bus: &mut dyn I2cBus, address: u8, high: u8) -> Result<u16, SensorError> {
    for _ in 0..3 {
        let h = byte(bus, address, high)?;
        let l = byte(bus, address, high + 1)?;
        if byte(bus, address, high)? == h {
            return Ok(u16::from_be_bytes([h, l]));
        }
    }
    Err(SensorError::ReadFailed)
}

/// Volts from the voltage registers.
#[must_use]
pub fn volts(raw: u16) -> f64 {
    f64::from(raw & 0x0FFF) * 1.25 / 1000.0
}

/// Percent from the charge registers.
#[must_use]
pub fn percent(raw: u16) -> f64 {
    f64::from(raw) / 256.0
}

/// One DFR0528.
#[derive(Debug)]
pub struct Dfr0528 {
    address: u8,
    version: Option<u8>,
}

impl Dfr0528 {
    /// A HAT at `address`.
    #[must_use]
    pub const fn new(address: u8) -> Self {
        Self {
            address,
            version: None,
        }
    }
}

impl BatteryGauge for Dfr0528 {
    fn model(&self) -> &'static str {
        "dfr0528"
    }

    fn firmware(&self) -> Option<u8> {
        self.version
    }

    fn identified(&self) -> bool {
        self.version.is_some()
    }

    fn sample(
        &mut self,
        bus: &mut dyn I2cBus,
        _now_ms: u64,
    ) -> Result<(Reading, Event), SensorError> {
        if byte(bus, self.address, PID)? != PRODUCT {
            // Something else answers here (a VEML7700 shares 0x10).
            self.version = None;
            return Err(SensorError::NotPresent);
        }
        self.version = Some(byte(bus, self.address, VERSION)?);
        let v = volts(pair(bus, self.address, 0x03)?);
        let soc = percent(pair(bus, self.address, 0x05)?);
        Ok((
            Reading {
                voltage_v: Some(v),
                charge_percent: Some(soc.min(100.0)),
                unsettled: soc > 102.0,
                ..Reading::default()
            },
            Event::None,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gauge::mock::Dfr0528Chip;

    #[test]
    fn decodes_the_wiki_examples() {
        // 0x0A50 x 1.25 mV = 3300 mV; 0x3CFF x 0.003906 % = 60.99 %.
        assert!((volts(0x0A50) - 3.3).abs() < 1e-9);
        assert!((percent(0x3CFF) - 60.996).abs() < 1e-3);
        // Only 12 bits count.
        assert!((volts(0xFA50) - 3.3).abs() < 1e-9);
    }

    #[test]
    fn reads_identity_version_voltage_and_charge_and_writes_nothing() {
        let mut hat = Dfr0528Chip::new(0x11, 3.95, 64.25);
        let mut g = Dfr0528::new(ADDRESS);
        let (r, e) = g.sample(&mut hat, 0).unwrap();
        assert!((r.voltage_v.unwrap() - 3.95).abs() < 0.002);
        assert!((r.charge_percent.unwrap() - 64.25).abs() < 0.01);
        assert!(r.current_a.is_none() && r.power_w.is_none());
        assert_eq!(e, Event::None);
        assert_eq!(g.firmware(), Some(0x11));
        assert!(g.identified());
        assert!(
            hat.writes.is_empty(),
            "no control command, no address change"
        );
    }

    #[test]
    fn another_part_on_the_address_is_not_a_battery() {
        let mut hat = Dfr0528Chip::new(0x11, 3.9, 50.0);
        hat.pid = 0x00;
        assert_eq!(
            Dfr0528::new(ADDRESS).sample(&mut hat, 0),
            Err(SensorError::NotPresent)
        );
    }

    #[test]
    fn a_value_changing_between_byte_reads_is_read_again() {
        let mut hat = Dfr0528Chip::new(0x10, 3.9, 50.0);
        // The charge crosses a high-byte boundary while it is being read.
        hat.tear_soc = Some((0x32FF, 0x3300));
        let (r, _) = Dfr0528::new(ADDRESS).sample(&mut hat, 0).unwrap();
        let p = r.charge_percent.unwrap();
        assert!(
            (p - percent(0x3300)).abs() < 1e-9,
            "a torn read would give 0x3200: {p}"
        );
    }
}
