//! MAX17043 ModelGauge fuel gauge (also on the DFRobot DFR0563).
//!
//! Register map as the DFRobot_MAX17043 and SparkFun MAX1704x libraries use
//! it; the Analog Devices datasheet could not be read when this was written,
//! so **confirm every value against the datasheet before the driver is
//! called hardware-verified**. 16-bit registers, MSB first:
//!
//! - `VCELL` 0x02: 12 bits in bits 15-4, 1.25 mV per count.
//! - `SOC` 0x04: high byte percent, low byte 1/256 percent.
//! - `MODE` 0x06 (quick start 0x4000), `VERSION` 0x08.
//! - `CONFIG` 0x0C, default 0x971C: RCOMP high byte (0x97), SLEEP bit 7,
//!   ALRT bit 5, ATHD bits 4-0 (32 minus the percent; 0x1C is 4 %).
//! - `COMMAND` 0xFE (power-on reset 0x5400).
//!
//! The chip measures no current. It needs no configuration: RCOMP stays at
//! its power-on value, quick start is never sent (it restarts the estimate
//! from one voltage, which under load is wrong) and no power-on reset either.
//! The first state of charge comes about 1 s after power-up (SparkFun), so a
//! reading in the first second after the Node starts is `suspect`: on the
//! DFR0563 the chip is powered from the Node's 3.3 V, not from the cell.
use super::{BatteryGauge, Event, Reading};
use crate::ports::{I2cBus, SensorError};

/// Fixed 7-bit address.
pub const ADDRESS: u8 = 0x36;
/// `VCELL`.
pub const VCELL: u8 = 0x02;
/// `SOC`.
pub const SOC: u8 = 0x04;
/// `VERSION`.
pub const VERSION: u8 = 0x08;
/// `CONFIG`.
pub const CONFIG: u8 = 0x0C;
/// `CONFIG` sleep bit.
pub const SLEEP: u16 = 1 << 7;
/// `CONFIG` alert flag.
pub const ALRT: u16 = 1 << 5;
/// How long a woken or newly powered chip needs for a fresh estimate, ms
/// (about 1 s after power-on, SparkFun; the wake time is not documented to
/// us, so the same is assumed).
pub const SETTLE_MS: u32 = 1000;

/// Volts from a `VCELL` word.
#[must_use]
pub fn volts(raw: u16) -> f64 {
    f64::from(raw >> 4) * 1.25 / 1000.0
}

/// Percent from a `SOC` word.
#[must_use]
pub fn percent(raw: u16) -> f64 {
    f64::from(raw) / 256.0
}

fn word(bus: &mut dyn I2cBus, address: u8, reg: u8) -> Result<u16, SensorError> {
    let mut out = [0u8; 2];
    bus.write_read(address, &[reg], &mut out)?;
    Ok(u16::from_be_bytes(out))
}

fn set(bus: &mut dyn I2cBus, address: u8, reg: u8, value: u16) -> Result<(), SensorError> {
    let [msb, lsb] = value.to_be_bytes();
    bus.write(address, &[reg, msb, lsb])
}

/// One MAX17043.
#[derive(Debug)]
pub struct Max17043 {
    address: u8,
    low_power: bool,
    seen: bool,
}

impl Max17043 {
    /// A gauge at `address`; with `low_power` it sleeps between readings.
    #[must_use]
    pub const fn new(address: u8, low_power: bool) -> Self {
        Self {
            address,
            low_power,
            seen: false,
        }
    }
}

impl BatteryGauge for Max17043 {
    fn model(&self) -> &'static str {
        "max17043"
    }

    fn identified(&self) -> bool {
        // VERSION has no documented value to compare: an answer is all.
        false
    }

    fn sample(
        &mut self,
        bus: &mut dyn I2cBus,
        now_ms: u64,
    ) -> Result<(Reading, Event), SensorError> {
        let _ = word(bus, self.address, VERSION)?;
        let mut config = word(bus, self.address, CONFIG)?;
        let mut unsettled = now_ms < u64::from(SETTLE_MS);
        if config & SLEEP != 0 {
            // Asleep since the last reading: wake and wait for a fresh value.
            config &= !SLEEP;
            set(bus, self.address, CONFIG, config)?;
            bus.delay_ms(SETTLE_MS);
            unsettled = false;
        }
        let mut event = Event::None;
        if config & ALRT != 0 {
            config &= !ALRT;
            set(bus, self.address, CONFIG, config)?;
            event = Event::Alert;
        }
        let v = volts(word(bus, self.address, VCELL)?);
        let soc = percent(word(bus, self.address, SOC)?);
        if self.low_power {
            // Best effort, as the NAU7802: a failed sleep is retried next time.
            let _ = set(bus, self.address, CONFIG, config | SLEEP);
        }
        self.seen = true;
        Ok((
            Reading {
                voltage_v: Some(v),
                // ModelGauge can report slightly above 100 %; that is a full
                // cell, not a fault.
                charge_percent: Some(soc.min(100.0)),
                unsettled: unsettled || soc > 102.0 || v < 2.0,
                ..Reading::default()
            },
            event,
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gauge::mock::Max17043Chip;

    #[test]
    fn decodes_the_library_examples() {
        // 0xD240 >> 4 = 3364 counts = 4.205 V; 0x3CFF = 60.996 %.
        assert!((volts(0xD240) - 4.205).abs() < 1e-9);
        assert!((percent(0x3CFF) - 60.996).abs() < 1e-3);
        assert!((percent(0x6480) - 100.5).abs() < 1e-9);
    }

    #[test]
    fn reads_voltage_and_charge_and_reports_no_current() {
        let mut chip = Max17043Chip::new(3.912, 71.5);
        let mut g = Max17043::new(ADDRESS, false);
        let (r, e) = g.sample(&mut chip, 5_000).unwrap();
        assert!((r.voltage_v.unwrap() - 3.912).abs() < 0.002);
        assert!((r.charge_percent.unwrap() - 71.5).abs() < 0.01);
        assert!(r.current_a.is_none() && r.remaining_mah.is_none());
        assert_eq!(e, Event::None);
        assert!(!r.unsettled);
        assert!(
            chip.writes.is_empty(),
            "nothing is written without a reason"
        );
    }

    #[test]
    fn a_reading_right_after_power_up_is_unsettled() {
        let mut chip = Max17043Chip::new(3.7, 40.0);
        let (r, _) = Max17043::new(ADDRESS, false)
            .sample(&mut chip, 200)
            .unwrap();
        assert!(r.unsettled);
    }

    #[test]
    fn low_power_sleeps_after_and_wakes_before_a_reading() {
        let mut chip = Max17043Chip::new(3.8, 55.0);
        let mut g = Max17043::new(ADDRESS, true);
        g.sample(&mut chip, 5_000).unwrap();
        assert!(chip.config & SLEEP != 0, "asleep after the reading");
        let (r, _) = g.sample(&mut chip, 65_000).unwrap();
        assert!(chip.delays.contains(&SETTLE_MS), "waited after waking");
        assert!(!r.unsettled);
        assert!(chip.config & SLEEP != 0, "asleep again");
        // RCOMP and the alert threshold were kept.
        assert_eq!(chip.config & 0xFF1F, 0x971C);
    }

    #[test]
    fn an_alert_is_reported_once_and_cleared() {
        let mut chip = Max17043Chip::new(3.5, 3.0);
        chip.config |= ALRT;
        let mut g = Max17043::new(ADDRESS, false);
        assert_eq!(g.sample(&mut chip, 5_000).unwrap().1, Event::Alert);
        assert_eq!(chip.config & ALRT, 0);
        assert_eq!(g.sample(&mut chip, 6_000).unwrap().1, Event::None);
    }

    #[test]
    fn a_missing_chip_is_an_error_not_a_value() {
        let mut chip = Max17043Chip::new(3.8, 50.0);
        chip.dead = true;
        assert_eq!(
            Max17043::new(ADDRESS, false).sample(&mut chip, 5_000),
            Err(SensorError::ReadFailed)
        );
    }
}
