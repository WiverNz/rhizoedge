//! Load-cell scale front ends: the Adafruit NAU7802 board (product 4538) and
//! the DFRobot KIT0176 I2C weight kit. Both report raw counts only; grams,
//! zero, tare and the calibration of each physical unit belong to the Hub
//! (ADR-020 amendment, M16). A scale is never a safety input and never a
//! reason to water.
//!
//! Sources, checked against the text of the documents on 2026-12-26:
//! - Nuvoton NAU7802 datasheet Rev 2.7 (register map 0x00-0x1F, power-on
//!   sequencing 8.1, TRDY 600 ms, calibration 7.12, PGA_CAP_EN 8.4);
//! - Adafruit_NAU7802 `begin()`/`enable()` (the 4538 board's own library);
//! - SparkFun Qwiic Scale `begin()`, `calibrateAFE()`, `setChannel()`;
//! - DFRobot_HX711_I2C (the KIT0176 library) for the kit's register protocol.
//!
//! Nothing here is hardware verified: no board has been connected.

use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;

/// Readings this close to either rail of a 24-bit converter are treated as
/// saturated: an overload or a wiring fault, never a mass.
pub const RAIL_MARGIN: i32 = 64;

/// The 24-bit two's-complement result, sign-extended.
#[must_use]
pub const fn decode(bytes: [u8; 3]) -> i32 {
    let v = ((bytes[0] as i32) << 16) | ((bytes[1] as i32) << 8) | bytes[2] as i32;
    (v << 8) >> 8
}

/// Whether a reading sits at a rail of the converter.
#[must_use]
pub const fn saturated(raw: i32) -> bool {
    raw >= 0x7F_FFFF - RAIL_MARGIN || raw <= -0x80_0000 + RAIL_MARGIN
}

/// Mean and spread of one short burst.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Burst {
    /// Mean of the conversions, counts.
    pub mean: f64,
    /// Largest minus smallest, counts.
    pub spread: f64,
    /// Whether any conversion was at a rail.
    pub saturated: bool,
}

/// Summary of conversions already read.
#[must_use]
pub fn summary(values: &[i32]) -> Burst {
    let n = values.len().max(1) as f64;
    let mean = values.iter().map(|v| f64::from(*v)).sum::<f64>() / n;
    let max = values.iter().copied().max().unwrap_or(0);
    let min = values.iter().copied().min().unwrap_or(0);
    Burst {
        mean,
        spread: f64::from(max - min),
        saturated: values.iter().any(|v| saturated(*v)),
    }
}

/// NAU7802 24-bit bridge ADC, as on the Adafruit 4538 board.
///
/// Rev B of the board breaks out channel 1 only (A+/A-); rev C adds channel 2
/// (B+/B-). Both bridges share the excitation E+ (the chip's internal LDO,
/// AVDD), whose load must stay below 10 mA (datasheet 7.x note). The chip has
/// one converter: the two channels are read one after the other, each after
/// its own internal calibration, never at the same time.
pub mod nau7802 {
    use super::{Burst, I2cBus, SensorError, decode, summary};
    #[allow(unused_imports)]
    use crate::prelude::*;

    /// Fixed 7-bit address (datasheet; Adafruit: "fixed I2C address of 0x2A").
    pub const ADDRESS: u8 = 0x2A;
    pub(crate) const PU_CTRL: u8 = 0x00;
    pub(crate) const CTRL1: u8 = 0x01;
    pub(crate) const CTRL2: u8 = 0x02;
    pub(crate) const ADCO_B2: u8 = 0x12;
    pub(crate) const ADC: u8 = 0x15;
    pub(crate) const PGA_PWR: u8 = 0x1C;
    pub(crate) const REVISION: u8 = 0x1F;
    const RR: u8 = 1 << 0;
    const PUD: u8 = 1 << 1;
    const PUA: u8 = 1 << 2;
    const PUR: u8 = 1 << 3;
    const CS: u8 = 1 << 4;
    const CR: u8 = 1 << 5;
    const AVDDS: u8 = 1 << 7;
    const CALS: u8 = 1 << 2;
    const CAL_ERR: u8 = 1 << 3;
    const CHS: u8 = 1 << 7;
    /// REG0x15: REG_CHPS `11`, the recommended value (8.1 step 4b).
    pub const ADC_VALUE: u8 = 0x30;
    /// REG0x1C: PGA_CAP_EN off. The datasheet recommends the capacitor across
    /// VIN2P/VIN2N for single-channel use only; on a rev C board those pins
    /// are the B+/B- terminal. The Adafruit library leaves it off too.
    pub const PGA_PWR_VALUE: u8 = 0x00;
    /// TRDY: analog wake-up plus data ready after power-down, 600 ms at
    /// 10 samples/s (datasheet 7.3); the Adafruit library waits the same.
    pub const TRDY_MS: u32 = 600;
    /// Longest internal calibration the driver waits for (SparkFun: 1000 ms).
    pub const CAL_TIMEOUT_MS: u32 = 1000;
    /// Conversions thrown away after a start or a channel change.
    pub const SETTLE: usize = 4;
    /// Conversions averaged into one reading.
    pub const BURST: usize = 8;

    /// Analog input pair.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Channel {
        /// Channel 1, terminal A+/A-.
        A,
        /// Channel 2, terminal B+/B- (board rev C only).
        B,
    }

    /// Converter settings. The default is the Adafruit library's for this
    /// board: LDO 3.0 V, gain 128, 10 samples/s.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub struct Settings {
        /// PGA gain, a power of two up to 128.
        pub gain: u8,
        /// Samples/s: 10, 20, 40, 80 or 320.
        pub rate: u16,
        /// Excitation, mV: 2400, 2700 or 3000. Higher settings are refused:
        /// AVDD must not exceed DVDD, which is 3.3 V on every board here.
        pub ldo_mv: u16,
    }

    impl Default for Settings {
        fn default() -> Self {
            Self {
                gain: 128,
                rate: 10,
                ldo_mv: 3000,
            }
        }
    }

    impl Settings {
        /// REG0x01 CTRL1: VLDO bits 5-3, PGA bits 2-0. None for a value the
        /// driver does not accept.
        #[must_use]
        pub fn ctrl1(&self) -> Option<u8> {
            let vldo = match self.ldo_mv {
                2400 => 0b111,
                2700 => 0b110,
                3000 => 0b101,
                _ => return None,
            };
            if !self.gain.is_power_of_two() || self.gain > 128 {
                return None;
            }
            let pga = self.gain.trailing_zeros() as u8;
            Some((vldo << 3) | pga)
        }

        /// CRS bits 6-4 of REG0x02.
        #[must_use]
        pub fn crs(&self) -> Option<u8> {
            Some(
                match self.rate {
                    10 => 0b000,
                    20 => 0b001,
                    40 => 0b010,
                    80 => 0b011,
                    320 => 0b111,
                    _ => return None,
                } << 4,
            )
        }

        /// Whether the driver accepts these settings.
        #[must_use]
        pub fn valid(&self) -> bool {
            self.ctrl1().is_some() && self.crs().is_some()
        }

        /// One conversion period, ms, rounded up.
        #[must_use]
        pub fn period_ms(&self) -> u32 {
            1000u32.div_ceil(u32::from(self.rate.max(1)))
        }
    }

    fn get(bus: &mut dyn I2cBus, register: u8) -> Result<u8, SensorError> {
        let mut out = [0u8; 1];
        bus.write_read(ADDRESS, &[register], &mut out)?;
        Ok(out[0])
    }

    fn set(bus: &mut dyn I2cBus, register: u8, value: u8) -> Result<(), SensorError> {
        bus.write(ADDRESS, &[register, value])
    }

    /// Power-on sequencing (datasheet 8.1): register reset, digital power-up,
    /// wait for PUR, identity (REVISION low nibble `1111`), LDO and gain,
    /// analog power with the internal LDO, REG0x15, PGA_CAP off, then TRDY
    /// for the analog part. Conversions start with [`select`].
    ///
    /// # Errors
    /// `NotPresent` when nothing answers, the part never reports power-up
    /// ready, or another chip answers at 0x2A; `ReadFailed` for a bus error
    /// or settings the driver does not accept.
    pub fn configure(bus: &mut dyn I2cBus, settings: &Settings) -> Result<(), SensorError> {
        let ctrl1 = settings.ctrl1().ok_or(SensorError::ReadFailed)?;
        settings.crs().ok_or(SensorError::ReadFailed)?;
        set(bus, PU_CTRL, RR)?;
        bus.delay_ms(1);
        set(bus, PU_CTRL, PUD)?;
        let mut ready = false;
        for _ in 0..10 {
            bus.delay_ms(1);
            if get(bus, PU_CTRL)? & PUR != 0 {
                ready = true;
                break;
            }
        }
        if !ready {
            return Err(SensorError::NotPresent);
        }
        if get(bus, REVISION)? & 0x0F != 0x0F {
            return Err(SensorError::NotPresent);
        }
        set(bus, CTRL1, ctrl1)?;
        set(bus, PU_CTRL, PUD | PUA | AVDDS)?;
        set(bus, ADC, ADC_VALUE)?;
        set(bus, PGA_PWR, PGA_PWR_VALUE)?;
        bus.delay_ms(TRDY_MS);
        Ok(())
    }

    /// Selects `channel`, runs the internal offset calibration for it
    /// (recommended after power-up and every channel change, 7.12), checks
    /// CAL_ERR, then starts a fresh conversion with a 0 to 1 edge on CS.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error, a calibration error or a calibration
    /// that does not end within [`CAL_TIMEOUT_MS`].
    pub fn select(
        bus: &mut dyn I2cBus,
        settings: &Settings,
        channel: Channel,
    ) -> Result<(), SensorError> {
        let crs = settings.crs().ok_or(SensorError::ReadFailed)?;
        let chs = if channel == Channel::B { CHS } else { 0 };
        set(bus, CTRL2, crs | chs)?;
        set(bus, CTRL2, crs | chs | CALS)?;
        let mut waited = 0;
        loop {
            bus.delay_ms(5);
            waited += 5;
            let ctrl2 = get(bus, CTRL2)?;
            if ctrl2 & CALS == 0 {
                if ctrl2 & CAL_ERR != 0 {
                    return Err(SensorError::ReadFailed);
                }
                break;
            }
            if waited >= CAL_TIMEOUT_MS {
                return Err(SensorError::ReadFailed);
            }
        }
        set(bus, PU_CTRL, PUD | PUA | AVDDS)?;
        set(bus, PU_CTRL, PUD | PUA | AVDDS | CS)
    }

    /// One conversion: polls CR, then a 3-byte burst read from 0x12, which
    /// latches all three bytes of one sample (4.9, option 1). Waits at most
    /// three conversion periods.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error or no data ready in time.
    pub fn read_one(bus: &mut dyn I2cBus, settings: &Settings) -> Result<i32, SensorError> {
        let polls = (3 * settings.period_ms()).div_ceil(2).max(4);
        for _ in 0..polls {
            if get(bus, PU_CTRL)? & CR != 0 {
                let mut out = [0u8; 3];
                bus.write_read(ADDRESS, &[ADCO_B2], &mut out)?;
                return Ok(decode(out));
            }
            bus.delay_ms(2);
        }
        Err(SensorError::ReadFailed)
    }

    /// `settle` conversions discarded, then `n` averaged.
    ///
    /// # Errors
    /// As [`read_one`].
    pub fn burst(
        bus: &mut dyn I2cBus,
        settings: &Settings,
        settle: usize,
        n: usize,
    ) -> Result<Burst, SensorError> {
        for _ in 0..settle {
            read_one(bus, settings)?;
        }
        let mut values = Vec::with_capacity(n.max(1));
        for _ in 0..n.max(1) {
            values.push(read_one(bus, settings)?);
        }
        Ok(summary(&values))
    }

    /// Whether the chip is still powered and configured: PUR and PUA set. A
    /// switched sensor rail, a brown-out or a reset clears them, and the
    /// driver must start again from [`configure`] (otherwise every first
    /// reading after a wake fails).
    ///
    /// # Errors
    /// `ReadFailed` for a bus error.
    pub fn powered(bus: &mut dyn I2cBus) -> Result<bool, SensorError> {
        Ok(get(bus, PU_CTRL)? & (PUR | PUA) == PUR | PUA)
    }

    /// PUA and PUD off (8.1 step 5): 0.2 µA typical for the chip alone
    /// (7.2). The board's regulator, LEDs and the load cell are not part of
    /// that figure. Configuration is kept while the supply holds, but the
    /// driver configures and calibrates again after every power-down
    /// (recommended after a long power-down, 7.12).
    ///
    /// # Errors
    /// `ReadFailed` for a bus error.
    pub fn power_down(bus: &mut dyn I2cBus) -> Result<(), SensorError> {
        set(bus, PU_CTRL, 0)
    }
}

/// DFRobot KIT0176 "Gravity: I2C 1Kg Weight Sensor Kit - HX711": an HX711
/// read by the kit's own MCU, which answers on I2C at 0x64-0x67 (A0/A1;
/// a new address takes effect after a power cycle, DFRobot wiki).
///
/// Protocol from DFRobot_HX711_I2C, the vendor library, and nothing else:
/// - init: write `0x70, 0x65` in one transaction (`begin()`);
/// - every read: write the register, stop, wait 22 ms, then read
///   (`readReg()`; a repeated-start read is not what the library does);
/// - `0x66`: 4 bytes, `0x12` then the 24-bit HX711 result (`getValue()`;
///   any other first byte is "DATA ERROR");
/// - `0x69`: 1 byte, 1 after the RST (tare) button, 2 after a CAL (module
///   calibration) finished (`peelFlag()`);
/// - `0x67`: the module's own calibration factor, a big-endian f32.
///
/// The library applies tare and the factor on the host: the raw value does
/// not change when the buttons are pressed. This driver therefore reports
/// raw counts and the button flag; it never writes 0x71-0x74 (threshold,
/// trigger weight, simulated RST and CAL), so the Hub's calibration is the
/// only one in use. No power-down command is documented: the kit stays on
/// (DFRobot: working current below 20 mA).
pub mod kit0176 {
    use super::{Burst, I2cBus, SensorError, decode, summary};
    #[allow(unused_imports)]
    use crate::prelude::*;

    /// The four addresses the A0/A1 setting selects.
    pub const ADDRESSES: [u8; 4] = [0x64, 0x65, 0x66, 0x67];
    pub(crate) const INIT: u8 = 0x70;
    pub(crate) const CLEAR: u8 = 0x65;
    pub(crate) const RAW: u8 = 0x66;
    pub(crate) const CALIBRATION: u8 = 0x67;
    pub(crate) const FLAG: u8 = 0x69;
    /// First byte of a valid raw reply.
    pub const VALID: u8 = 0x12;
    /// The library's wait between the register write and the read.
    pub const READ_DELAY_MS: u32 = 22;
    /// Reads averaged into one reading.
    pub const BURST: usize = 8;
    /// Fewest valid reads a burst needs.
    pub const MIN_VALID: usize = 4;

    /// What the module did on its own, from register 0x69.
    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub enum Flag {
        /// Nothing.
        None,
        /// The RST (tare) button was pressed.
        Tare,
        /// The module's own calibration finished.
        Calibrated,
        /// A value the library does not define.
        Other(u8),
    }

    impl Flag {
        /// The `scale_event` value: 0, 1, 2, or the unknown byte itself.
        #[must_use]
        pub const fn code(self) -> u8 {
            match self {
                Self::None => 0,
                Self::Tare => 1,
                Self::Calibrated => 2,
                Self::Other(v) => v,
            }
        }
    }

    fn read_reg(
        bus: &mut dyn I2cBus,
        address: u8,
        register: u8,
        out: &mut [u8],
    ) -> Result<(), SensorError> {
        bus.write(address, &[register])?;
        bus.delay_ms(READ_DELAY_MS);
        bus.read(address, out)
    }

    /// `begin()`: the init command.
    ///
    /// # Errors
    /// `ReadFailed` for an address the kit cannot have or a bus error.
    pub fn start(bus: &mut dyn I2cBus, address: u8) -> Result<(), SensorError> {
        if !ADDRESSES.contains(&address) {
            return Err(SensorError::ReadFailed);
        }
        bus.write(address, &[INIT, CLEAR])
    }

    /// One raw HX711 result, sign-extended. `None` when the reply does not
    /// start with [`VALID`]. The library XORs `0x800000` instead, which is
    /// the same reading moved by a constant the Hub's zero removes.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error.
    pub fn read_raw(bus: &mut dyn I2cBus, address: u8) -> Result<Option<i32>, SensorError> {
        let mut out = [0u8; 4];
        read_reg(bus, address, RAW, &mut out)?;
        Ok((out[0] == VALID).then(|| decode([out[1], out[2], out[3]])))
    }

    /// `n` reads, invalid ones skipped.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error or fewer than [`MIN_VALID`] valid reads.
    pub fn burst(bus: &mut dyn I2cBus, address: u8, n: usize) -> Result<Burst, SensorError> {
        let mut values = Vec::with_capacity(n);
        for _ in 0..n.max(1) {
            if let Some(v) = read_raw(bus, address)? {
                values.push(v);
            }
        }
        if values.len() < MIN_VALID.min(n.max(1)) {
            return Err(SensorError::ReadFailed);
        }
        Ok(summary(&values))
    }

    /// Register 0x69. The vendor library reads it before every weight and
    /// acts on 1 or 2, so it is taken as an event; whether reading clears
    /// it is not documented and is checked on the bench.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error.
    pub fn flag(bus: &mut dyn I2cBus, address: u8) -> Result<Flag, SensorError> {
        let mut out = [0u8; 1];
        read_reg(bus, address, FLAG, &mut out)?;
        Ok(match out[0] {
            0 => Flag::None,
            1 => Flag::Tare,
            2 => Flag::Calibrated,
            v => Flag::Other(v),
        })
    }

    /// The module's own calibration factor (counts per gram), diagnostic
    /// only: the Hub never uses it for a mass.
    ///
    /// # Errors
    /// `ReadFailed` for a bus error.
    pub fn module_factor(bus: &mut dyn I2cBus, address: u8) -> Result<f32, SensorError> {
        let mut out = [0u8; 4];
        read_reg(bus, address, CALIBRATION, &mut out)?;
        Ok(f32::from_bits(u32::from_be_bytes(out)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::collections::BTreeMap;

    /// A register-level NAU7802: writes land in a register file, PUR follows
    /// PUD, CALS clears after `cal_polls` reads of CTRL2, CR is set while a
    /// sample waits, and each channel has its own result queue.
    #[derive(Default)]
    struct Nau {
        regs: [u8; 0x20],
        cal_polls: u32,
        cal_left: u32,
        cal_error: bool,
        samples: BTreeMap<u8, Vec<[u8; 3]>>,
        log: Vec<(u8, u8)>,
        slept: u32,
        nack: bool,
        never_ready: bool,
        revision: u8,
    }

    impl Nau {
        fn new() -> Self {
            Self {
                revision: 0x0F,
                cal_polls: 2,
                ..Self::default()
            }
        }
        fn channel(&self) -> u8 {
            u8::from(self.regs[0x02] & 0x80 != 0)
        }
    }

    impl I2cBus for Nau {
        fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
            if self.nack || address != nau7802::ADDRESS {
                return Err(SensorError::ReadFailed);
            }
            let (reg, value) = (bytes[0], bytes[1]);
            self.log.push((reg, value));
            if reg == 0x00 {
                let pur = if value & 0x02 != 0 && !self.never_ready {
                    0x08
                } else {
                    0
                };
                self.regs[0] = (value & !0x28) | pur;
            } else if reg == 0x02 && value & 0x04 != 0 {
                self.regs[2] = value;
                self.cal_left = self.cal_polls;
            } else {
                self.regs[usize::from(reg)] = value;
            }
            Ok(())
        }
        fn write_read(
            &mut self,
            address: u8,
            bytes: &[u8],
            out: &mut [u8],
        ) -> Result<(), SensorError> {
            if self.nack || address != nau7802::ADDRESS {
                return Err(SensorError::ReadFailed);
            }
            match bytes[0] {
                0x00 => {
                    let ch = self.channel();
                    let ready = self.regs[0] & 0x10 != 0
                        && self.samples.get(&ch).is_some_and(|q| !q.is_empty());
                    out[0] = self.regs[0] | if ready { 0x20 } else { 0 };
                }
                0x02 => {
                    if self.regs[2] & 0x04 != 0 {
                        if self.cal_left == 0 {
                            self.regs[2] &= !0x04;
                            if self.cal_error {
                                self.regs[2] |= 0x08;
                            }
                        } else {
                            self.cal_left -= 1;
                        }
                    }
                    out[0] = self.regs[2];
                }
                0x12 => {
                    let ch = self.channel();
                    let q = self.samples.get_mut(&ch).ok_or(SensorError::ReadFailed)?;
                    out.copy_from_slice(&q.remove(0));
                }
                0x1F => out[0] = self.revision,
                r => out[0] = self.regs[usize::from(r)],
            }
            Ok(())
        }
        fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
            Err(SensorError::ReadFailed)
        }
        fn delay_ms(&mut self, ms: u32) {
            self.slept += ms;
        }
    }

    fn bytes(v: i32) -> [u8; 3] {
        let u = (v as u32) & 0xFF_FFFF;
        [(u >> 16) as u8, (u >> 8) as u8, u as u8]
    }

    #[test]
    fn signed_24_bit_values_extend_their_sign() {
        assert_eq!(decode([0x00, 0x00, 0x01]), 1);
        assert_eq!(decode([0xFF, 0xFF, 0xFF]), -1);
        assert_eq!(decode([0xFF, 0xFE, 0x0C]), -500);
        assert_eq!(decode([0x7F, 0xFF, 0xFF]), 8_388_607);
        assert_eq!(decode([0x80, 0x00, 0x00]), -8_388_608);
        assert!(saturated(8_388_607) && saturated(-8_388_600) && !saturated(-1_000_000));
        let b = summary(&[-100, -104, -98]);
        assert!((b.mean + 100.666).abs() < 0.01 && b.spread == 6.0 && !b.saturated);
    }

    #[test]
    fn settings_map_to_the_datasheet_bits() {
        let d = nau7802::Settings::default();
        // VLDO 101 (3.0 V) and PGA 111 (x128), as the Adafruit library sets.
        assert_eq!(d.ctrl1(), Some(0b0010_1111));
        assert_eq!(d.crs(), Some(0b0000_0000), "10 samples/s");
        assert_eq!(d.period_ms(), 100);
        let fast = nau7802::Settings {
            gain: 1,
            rate: 320,
            ldo_mv: 2400,
        };
        assert_eq!(fast.ctrl1(), Some(0b0011_1000));
        assert_eq!(fast.crs(), Some(0b0111_0000));
        assert_eq!(nau7802::Settings { rate: 80, ..d }.crs(), Some(0b0011_0000));
        for bad in [
            nau7802::Settings { gain: 3, ..d },
            nau7802::Settings { rate: 100, ..d },
            nau7802::Settings { ldo_mv: 3300, ..d },
        ] {
            assert!(!bad.valid());
        }
    }

    #[test]
    fn nau7802_starts_in_the_datasheet_order_and_reads_negative_counts() {
        let mut bus = Nau::new();
        bus.samples.insert(0, vec![bytes(-500); 12]);
        let s = nau7802::Settings::default();
        nau7802::configure(&mut bus, &s).unwrap();
        nau7802::select(&mut bus, &s, nau7802::Channel::A).unwrap();
        let writes: Vec<(u8, u8)> = bus.log.clone();
        assert_eq!(
            writes,
            vec![
                (0x00, 0x01),        // RR
                (0x00, 0x02),        // RR off, PUD on
                (0x01, 0b0010_1111), // LDO 3.0 V, gain 128
                (0x00, 0x86),        // AVDDS, PUA, PUD
                (0x15, 0x30),        // REG_CHPS 11
                (0x1C, 0x00),        // PGA_CAP_EN off
                (0x02, 0x00),        // channel 1, 10 SPS
                (0x02, 0x04),        // CALS, internal offset
                (0x00, 0x86),
                (0x00, 0x96), // CS edge
            ]
        );
        assert!(
            bus.slept >= nau7802::TRDY_MS,
            "TRDY waited before calibration"
        );
        let b = nau7802::burst(&mut bus, &s, nau7802::SETTLE, nau7802::BURST).unwrap();
        assert_eq!(b.mean, -500.0);
        assert_eq!(bus.samples[&0].len(), 0, "settle and burst consumed 12");
    }

    #[test]
    fn nau7802_faults_are_reported_not_hidden() {
        let s = nau7802::Settings::default();
        let mut absent = Nau::new();
        absent.nack = true;
        assert_eq!(
            nau7802::configure(&mut absent, &s),
            Err(SensorError::ReadFailed)
        );
        let mut stuck = Nau::new();
        stuck.never_ready = true;
        assert_eq!(
            nau7802::configure(&mut stuck, &s),
            Err(SensorError::NotPresent)
        );
        let mut other = Nau::new();
        other.revision = 0x02;
        assert_eq!(
            nau7802::configure(&mut other, &s),
            Err(SensorError::NotPresent),
            "another chip at 0x2A"
        );
        let mut cal = Nau::new();
        cal.cal_error = true;
        nau7802::configure(&mut cal, &s).unwrap();
        assert_eq!(
            nau7802::select(&mut cal, &s, nau7802::Channel::A),
            Err(SensorError::ReadFailed)
        );
        let mut slow = Nau::new();
        slow.cal_polls = 10_000;
        nau7802::configure(&mut slow, &s).unwrap();
        let before = slow.slept;
        assert_eq!(
            nau7802::select(&mut slow, &s, nau7802::Channel::A),
            Err(SensorError::ReadFailed)
        );
        assert!(
            slow.slept - before <= nau7802::CAL_TIMEOUT_MS + 5,
            "bounded wait"
        );
        let mut silent = Nau::new();
        nau7802::configure(&mut silent, &s).unwrap();
        nau7802::select(&mut silent, &s, nau7802::Channel::A).unwrap();
        let before = silent.slept;
        assert_eq!(
            nau7802::read_one(&mut silent, &s),
            Err(SensorError::ReadFailed)
        );
        assert!(
            silent.slept - before <= 3 * s.period_ms() + 4,
            "no data: bounded timeout"
        );
        assert_eq!(nau7802::Settings { gain: 3, ..s }.ctrl1(), None);
        assert_eq!(
            nau7802::configure(&mut Nau::new(), &nau7802::Settings { gain: 3, ..s }),
            Err(SensorError::ReadFailed)
        );
    }

    #[test]
    fn nau7802_reads_channel_b_after_its_own_calibration() {
        let mut bus = Nau::new();
        bus.samples.insert(0, vec![bytes(1000); 12]);
        bus.samples.insert(1, vec![bytes(-2000); 12]);
        let s = nau7802::Settings::default();
        nau7802::configure(&mut bus, &s).unwrap();
        nau7802::select(&mut bus, &s, nau7802::Channel::A).unwrap();
        let a = nau7802::burst(&mut bus, &s, nau7802::SETTLE, nau7802::BURST).unwrap();
        bus.log.clear();
        nau7802::select(&mut bus, &s, nau7802::Channel::B).unwrap();
        assert_eq!(
            bus.log[..2],
            [(0x02, 0x80), (0x02, 0x84)],
            "CHS, then CALS on channel 2"
        );
        let b = nau7802::burst(&mut bus, &s, nau7802::SETTLE, nau7802::BURST).unwrap();
        assert_eq!((a.mean, b.mean), (1000.0, -2000.0));
        nau7802::power_down(&mut bus).unwrap();
        assert_eq!(bus.log.last(), Some(&(0x00, 0x00)));
    }

    /// The KIT0176 as its library talks to it: a register write, then a read.
    #[derive(Default)]
    struct Kit {
        address: u8,
        pending: Option<u8>,
        raw: Vec<[u8; 4]>,
        flag: u8,
        factor: f32,
        log: Vec<Vec<u8>>,
        waited: Vec<u32>,
        down: bool,
    }

    impl I2cBus for Kit {
        fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
            if self.down || address != self.address {
                return Err(SensorError::ReadFailed);
            }
            self.log.push(bytes.to_vec());
            self.pending = Some(bytes[0]);
            Ok(())
        }
        fn write_read(&mut self, _: u8, _: &[u8], _: &mut [u8]) -> Result<(), SensorError> {
            panic!("the kit is read with a stop and a delay, as its library does")
        }
        fn read(&mut self, address: u8, out: &mut [u8]) -> Result<(), SensorError> {
            if self.down || address != self.address {
                return Err(SensorError::ReadFailed);
            }
            match self.pending.take() {
                Some(0x66) => out.copy_from_slice(&self.raw.remove(0)),
                Some(0x69) => out[0] = self.flag,
                Some(0x67) => out.copy_from_slice(&self.factor.to_bits().to_be_bytes()),
                _ => return Err(SensorError::ReadFailed),
            }
            Ok(())
        }
        fn delay_ms(&mut self, ms: u32) {
            self.waited.push(ms);
        }
    }

    fn reply(v: i32) -> [u8; 4] {
        let b = bytes(v);
        [kit0176::VALID, b[0], b[1], b[2]]
    }

    #[test]
    fn kit0176_speaks_its_library_protocol() {
        let mut kit = Kit {
            address: 0x66,
            factor: 2236.0,
            ..Kit::default()
        };
        kit0176::start(&mut kit, 0x66).unwrap();
        assert_eq!(kit.log[0], vec![0x70, 0x65]);
        kit.raw = vec![
            reply(-20),
            reply(-24),
            [0x00, 1, 2, 3],
            reply(-16),
            reply(-20),
        ];
        kit.raw.extend([reply(-20); 3]);
        let b = kit0176::burst(&mut kit, 0x66, kit0176::BURST).unwrap();
        assert_eq!(b.mean, -20.0, "the reply without 0x12 is skipped");
        assert_eq!(b.spread, 8.0);
        assert!(kit.waited.iter().all(|w| *w == 22));
        kit.flag = 1;
        assert_eq!(kit0176::flag(&mut kit, 0x66).unwrap(), kit0176::Flag::Tare);
        kit.flag = 2;
        assert_eq!(kit0176::flag(&mut kit, 0x66).unwrap().code(), 2);
        kit.flag = 9;
        assert_eq!(
            kit0176::flag(&mut kit, 0x66).unwrap(),
            kit0176::Flag::Other(9)
        );
        assert!((kit0176::module_factor(&mut kit, 0x66).unwrap() - 2236.0).abs() < f32::EPSILON);
        // The driver never presses the kit's buttons or sets its calibration.
        assert!(kit.log.iter().all(|w| !(0x71..=0x74).contains(&w[0])));
    }

    #[test]
    fn kit0176_errors_and_addresses() {
        let mut kit = Kit {
            address: 0x64,
            ..Kit::default()
        };
        assert_eq!(kit0176::start(&mut kit, 0x2A), Err(SensorError::ReadFailed));
        assert_eq!(
            kit0176::start(&mut kit, 0x65),
            Err(SensorError::ReadFailed),
            "nothing at 0x65"
        );
        kit.raw = vec![[0, 0, 0, 0]; 8];
        assert_eq!(
            kit0176::burst(&mut kit, 0x64, 8),
            Err(SensorError::ReadFailed),
            "never a valid reply"
        );
        kit.down = true;
        assert_eq!(
            kit0176::read_raw(&mut kit, 0x64),
            Err(SensorError::ReadFailed)
        );
    }
}
