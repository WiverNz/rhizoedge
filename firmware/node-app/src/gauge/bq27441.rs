//! TI BQ27441-G1A / -G1B Impedance Track fuel gauge (also on the SparkFun
//! Battery Babysitter, G1A).
//!
//! From TI SLUSBH1C (datasheet) and SLUUAC9A (Technical Reference Manual):
//!
//! - Address 0x55. Standard commands are 16-bit little-endian words:
//!   `Control` 0x00, `Temperature` 0x02 (0.1 K), `Voltage` 0x04 (mV), `Flags`
//!   0x06, `RemainingCapacity` 0x0C, `FullChargeCapacity` 0x0E (mAh),
//!   `AverageCurrent` 0x10 (mA, signed, positive charging), `AveragePower`
//!   0x18 (mW, signed), `StateOfCharge` 0x1C (%), `StateOfHealth` 0x20 (low
//!   byte %, high byte status, 3 = ready).
//! - `Control` subcommands: CONTROL_STATUS 0x0000 (SS bit 13 sealed, INITCOMP
//!   bit 7), DEVICE_TYPE 0x0001 (0x0421), CHEM_ID 0x0008 (G1A 0x0128, G1B
//!   0x0312), SET_CFGUPDATE 0x0013, SEALED 0x0020, SOFT_RESET 0x0042,
//!   EXIT_CFGUPDATE 0x0043. Unseal: 0x8000 written twice. RESET, SHUTDOWN and
//!   HIBERNATE are never sent.
//! - `Flags`: ITPOR bit 5 (RAM back at ROM defaults), CFGUPMODE bit 4,
//!   BAT_DET bit 3.
//! - Data memory: `BlockDataControl` 0x61, `DataClass` 0x3E, `DataBlock`
//!   0x3F, `BlockData` 0x40-0x5F, `BlockDataChecksum` 0x60 = 255 minus the
//!   8-bit sum of the 32 bytes. State subclass 82, block 0: Design Capacity
//!   offset 10 (mAh), Design Energy 12 (mWh), Terminate Voltage 16 (mV),
//!   Taper Rate 27 (0.1 h), all big-endian.
//! - Datasheet §9.5.4.3: at 400 kHz a 66 µs bus-free time between packets
//!   and single-byte writes; the driver waits 1 ms after every write and
//!   writes the block one byte at a time.
//!
//! Configuration follows SLUUAC9A §3.1: unseal if sealed, SET_CFGUPDATE, wait
//! for CFGUPMODE (up to 1 s), select the block, check its checksum, change only
//! the bytes that differ, write the checksum, read the block back, leave with
//! SOFT_RESET (new values, new OCV and resimulation) or EXIT_CFGUPDATE (values
//! already right), wait for CFGUPMODE to clear, seal again if it was sealed.
//! The gauge leaves CONFIG UPDATE by itself after about 240 s, so an
//! interrupted update never leaves it there.
use super::{BatteryGauge, Event, Reading};
use crate::ports::{I2cBus, SensorError};
use rhizo_mqtt_contract::payload::GaugeConfig;

/// Fixed 7-bit address.
pub const ADDRESS: u8 = 0x55;
/// DEVICE_TYPE of the BQ27441.
pub const DEVICE_TYPE: u16 = 0x0421;
/// CHEM_ID of the G1A (4.2 V cells).
pub const CHEM_G1A: u16 = 0x0128;
/// CHEM_ID of the G1B (4.3-4.35 V cells).
pub const CHEM_G1B: u16 = 0x0312;
/// Default unseal key, sent twice.
pub const UNSEAL_KEY: u16 = 0x8000;

/// Standard commands.
pub mod cmd {
    /// Control.
    pub const CONTROL: u8 = 0x00;
    /// Temperature, 0.1 K.
    pub const TEMPERATURE: u8 = 0x02;
    /// Voltage, mV.
    pub const VOLTAGE: u8 = 0x04;
    /// Flags.
    pub const FLAGS: u8 = 0x06;
    /// RemainingCapacity, mAh.
    pub const REMAINING: u8 = 0x0C;
    /// FullChargeCapacity, mAh.
    pub const FULL: u8 = 0x0E;
    /// AverageCurrent, mA.
    pub const CURRENT: u8 = 0x10;
    /// AveragePower, mW.
    pub const POWER: u8 = 0x18;
    /// StateOfCharge, %.
    pub const SOC: u8 = 0x1C;
    /// StateOfHealth.
    pub const SOH: u8 = 0x20;
    /// DataClass.
    pub const DATA_CLASS: u8 = 0x3E;
    /// DataBlock.
    pub const DATA_BLOCK: u8 = 0x3F;
    /// BlockData start.
    pub const BLOCK_DATA: u8 = 0x40;
    /// BlockDataChecksum.
    pub const CHECKSUM: u8 = 0x60;
    /// BlockDataControl.
    pub const BLOCK_CONTROL: u8 = 0x61;
}

/// Control subcommands.
pub mod sub {
    /// CONTROL_STATUS.
    pub const STATUS: u16 = 0x0000;
    /// DEVICE_TYPE.
    pub const DEVICE_TYPE: u16 = 0x0001;
    /// CHEM_ID.
    pub const CHEM_ID: u16 = 0x0008;
    /// SET_CFGUPDATE.
    pub const SET_CFGUPDATE: u16 = 0x0013;
    /// SEALED.
    pub const SEALED: u16 = 0x0020;
    /// SOFT_RESET.
    pub const SOFT_RESET: u16 = 0x0042;
    /// EXIT_CFGUPDATE.
    pub const EXIT_CFGUPDATE: u16 = 0x0043;
}

/// `Flags` bits.
pub mod flag {
    /// RAM returned to ROM defaults (power-on reset or RESET).
    pub const ITPOR: u16 = 1 << 5;
    /// In CONFIG UPDATE mode.
    pub const CFGUPMODE: u16 = 1 << 4;
    /// A battery is detected.
    pub const BAT_DET: u16 = 1 << 3;
}

/// CONTROL_STATUS: sealed.
pub const STATUS_SS: u16 = 1 << 13;
/// CONTROL_STATUS: initialisation complete.
pub const STATUS_INITCOMP: u16 = 1 << 7;
/// State subclass id.
pub const STATE: u8 = 82;
/// Polls of CFGUPMODE, 50 ms apart: 2 s, twice the TRM's "up to 1 second".
const POLLS: u32 = 40;
/// Configuration attempts before the driver stops trying until a restart.
const ATTEMPTS: u8 = 3;

/// The battery parameters to write; 0 keeps the gauge's value.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Params {
    /// Design Capacity, mAh.
    pub design_capacity_mah: u16,
    /// Design Energy, mWh.
    pub design_energy_mwh: u16,
    /// Terminate Voltage, mV.
    pub terminate_mv: u16,
    /// Taper Rate, 0.1 h.
    pub taper_rate: u16,
}

impl Params {
    /// From the wire configuration.
    #[must_use]
    pub const fn of(c: &GaugeConfig) -> Self {
        Self {
            design_capacity_mah: c.design_capacity_mah,
            design_energy_mwh: c.design_energy_mwh,
            terminate_mv: c.terminate_mv,
            taper_rate: c.taper_rate,
        }
    }
    /// Whether anything is to be written.
    #[must_use]
    pub const fn any(&self) -> bool {
        self.design_capacity_mah != 0
            || self.design_energy_mwh != 0
            || self.terminate_mv != 0
            || self.taper_rate != 0
    }
    /// `(offset, value)` of each parameter set.
    fn fields(&self) -> [(usize, u16); 4] {
        [
            (10, self.design_capacity_mah),
            (12, self.design_energy_mwh),
            (16, self.terminate_mv),
            (27, self.taper_rate),
        ]
    }
    /// The block with these parameters in it.
    #[must_use]
    pub fn apply(&self, block: &[u8; 32]) -> [u8; 32] {
        let mut out = *block;
        for (offset, value) in self.fields() {
            if value != 0 {
                out[offset..offset + 2].copy_from_slice(&value.to_be_bytes());
            }
        }
        out
    }
}

/// The checksum the gauge expects for a block.
#[must_use]
pub fn checksum(block: &[u8; 32]) -> u8 {
    255 - block.iter().fold(0u8, |s, b| s.wrapping_add(*b))
}

/// Why a configuration did not complete.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    /// Still sealed after the default key.
    Sealed,
    /// CFGUPMODE did not come or go in time, or the block did not read back.
    Failed,
    /// The bus failed.
    Bus,
}

impl From<SensorError> for ConfigError {
    fn from(_: SensorError) -> Self {
        Self::Bus
    }
}

/// What a configuration did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// The values were already right; ITPOR cleared without resimulation.
    Unchanged,
    /// Values written; the gauge resimulated with a new OCV.
    Written,
}

fn settle(bus: &mut dyn I2cBus) {
    bus.delay_ms(1);
}

fn write(bus: &mut dyn I2cBus, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
    let r = bus.write(address, bytes);
    settle(bus);
    r
}

/// One standard command word.
pub fn word(bus: &mut dyn I2cBus, address: u8, command: u8) -> Result<u16, SensorError> {
    let mut out = [0u8; 2];
    bus.write_read(address, &[command], &mut out)?;
    settle(bus);
    Ok(u16::from_le_bytes(out))
}

/// Sends a Control subcommand.
pub fn control(bus: &mut dyn I2cBus, address: u8, subcommand: u16) -> Result<(), SensorError> {
    let [lo, hi] = subcommand.to_le_bytes();
    write(bus, address, &[cmd::CONTROL, lo, hi])
}

/// Sends a Control subcommand and reads its result.
pub fn control_read(
    bus: &mut dyn I2cBus,
    address: u8,
    subcommand: u16,
) -> Result<u16, SensorError> {
    control(bus, address, subcommand)?;
    word(bus, address, cmd::CONTROL)
}

fn wait_flags(bus: &mut dyn I2cBus, address: u8, set: bool) -> Result<(), ConfigError> {
    for _ in 0..POLLS {
        let on = word(bus, address, cmd::FLAGS)? & flag::CFGUPMODE != 0;
        if on == set {
            return Ok(());
        }
        bus.delay_ms(50);
    }
    Err(ConfigError::Failed)
}

fn select_state_block(bus: &mut dyn I2cBus, address: u8) -> Result<([u8; 32], u8), SensorError> {
    write(bus, address, &[cmd::BLOCK_CONTROL, 0x00])?;
    write(bus, address, &[cmd::DATA_CLASS, STATE])?;
    write(bus, address, &[cmd::DATA_BLOCK, 0x00])?;
    let mut block = [0u8; 32];
    bus.write_read(address, &[cmd::BLOCK_DATA], &mut block)?;
    settle(bus);
    let mut sum = [0u8; 1];
    bus.write_read(address, &[cmd::CHECKSUM], &mut sum)?;
    settle(bus);
    Ok((block, sum[0]))
}

/// Whether the gauge is sealed.
pub fn sealed(bus: &mut dyn I2cBus, address: u8) -> Result<bool, SensorError> {
    Ok(control_read(bus, address, sub::STATUS)? & STATUS_SS != 0)
}

/// Writes `params` into State subclass 82 (SLUUAC9A §3.1). Leaves the
/// gauge sealed if it was.
///
/// # Errors
/// [`ConfigError`]; the gauge then leaves CONFIG UPDATE by its own timeout
/// if the exit was not reached.
pub fn configure(
    bus: &mut dyn I2cBus,
    address: u8,
    params: Params,
) -> Result<Outcome, ConfigError> {
    let was_sealed = sealed(bus, address)?;
    if was_sealed {
        control(bus, address, UNSEAL_KEY)?;
        control(bus, address, UNSEAL_KEY)?;
        if sealed(bus, address)? {
            return Err(ConfigError::Sealed);
        }
    }
    let result = update(bus, address, params);
    if was_sealed {
        // SOFT_RESET seals by itself when Update Status says so; EXIT_CFGUPDATE
        // too. Sealing again explicitly covers both and an aborted update.
        control(bus, address, sub::SEALED)?;
    }
    result
}

fn update(bus: &mut dyn I2cBus, address: u8, params: Params) -> Result<Outcome, ConfigError> {
    control(bus, address, sub::SET_CFGUPDATE)?;
    wait_flags(bus, address, true)?;
    let (block, sum) = select_state_block(bus, address)?;
    if checksum(&block) != sum {
        // A block that does not match its own checksum is not read right.
        control(bus, address, sub::EXIT_CFGUPDATE)?;
        return Err(ConfigError::Failed);
    }
    let wanted = params.apply(&block);
    if wanted == block {
        control(bus, address, sub::EXIT_CFGUPDATE)?;
        wait_flags(bus, address, false)?;
        return Ok(Outcome::Unchanged);
    }
    for (i, (old, new)) in block.iter().zip(wanted.iter()).enumerate() {
        if old != new {
            let reg = cmd::BLOCK_DATA + u8::try_from(i).unwrap_or(0);
            write(bus, address, &[reg, *new])?;
        }
    }
    write(bus, address, &[cmd::CHECKSUM, checksum(&wanted)])?;
    // The gauge takes the block when the checksum is right; read it back.
    let (stored, stored_sum) = select_state_block(bus, address)?;
    if stored != wanted || stored_sum != checksum(&wanted) {
        control(bus, address, sub::EXIT_CFGUPDATE)?;
        return Err(ConfigError::Failed);
    }
    control(bus, address, sub::SOFT_RESET)?;
    wait_flags(bus, address, false)?;
    Ok(Outcome::Written)
}

/// The measurement words, decoded. `status` is CONTROL_STATUS, `flags` Flags.
#[must_use]
pub fn decode(words: &Words) -> Reading {
    let soh_status = words.soh >> 8;
    Reading {
        voltage_v: Some(f64::from(words.voltage) / 1000.0),
        charge_percent: Some(f64::from(words.soc.min(100))),
        current_a: Some(f64::from(words.current as i16) / 1000.0),
        power_w: Some(f64::from(words.power as i16) / 1000.0),
        remaining_mah: Some(f64::from(words.remaining)),
        full_mah: Some(f64::from(words.full)),
        temperature_c: Some(f64::from(words.temperature) / 10.0 - 273.15),
        // Only a ready value: status 0 is "not valid", 1 and 2 early values.
        health_percent: (soh_status == 3).then(|| f64::from((words.soh & 0xFF).min(100))),
        unsettled: words.status & STATUS_INITCOMP == 0 || words.flags & flag::BAT_DET == 0,
    }
}

/// Raw words of one reading.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Words {
    /// CONTROL_STATUS.
    pub status: u16,
    /// Flags.
    pub flags: u16,
    /// Voltage.
    pub voltage: u16,
    /// AverageCurrent.
    pub current: u16,
    /// AveragePower.
    pub power: u16,
    /// RemainingCapacity.
    pub remaining: u16,
    /// FullChargeCapacity.
    pub full: u16,
    /// StateOfCharge.
    pub soc: u16,
    /// Temperature.
    pub temperature: u16,
    /// StateOfHealth.
    pub soh: u16,
}

/// Reads every measurement word.
pub fn read(bus: &mut dyn I2cBus, address: u8) -> Result<Words, SensorError> {
    Ok(Words {
        status: control_read(bus, address, sub::STATUS)?,
        flags: word(bus, address, cmd::FLAGS)?,
        voltage: word(bus, address, cmd::VOLTAGE)?,
        current: word(bus, address, cmd::CURRENT)?,
        power: word(bus, address, cmd::POWER)?,
        remaining: word(bus, address, cmd::REMAINING)?,
        full: word(bus, address, cmd::FULL)?,
        soc: word(bus, address, cmd::SOC)?,
        temperature: word(bus, address, cmd::TEMPERATURE)?,
        soh: word(bus, address, cmd::SOH)?,
    })
}

/// One BQ27441.
#[derive(Debug)]
pub struct Bq27441 {
    address: u8,
    config: GaugeConfig,
    /// The model the CHEM_ID names, once read.
    model: Option<&'static str>,
    /// The CHEM_ID differs from the configured one: never configured.
    mismatch: bool,
    /// Configured since the driver started.
    configured: bool,
    /// Sealed with an unknown key: no more attempts until a restart.
    locked: bool,
    attempts: u8,
}

impl Bq27441 {
    /// A gauge at `address` with the owner's parameters.
    #[must_use]
    pub const fn new(address: u8, config: GaugeConfig) -> Self {
        Self {
            address,
            config,
            model: None,
            mismatch: false,
            configured: false,
            locked: false,
            attempts: 0,
        }
    }

    fn identify(&mut self, bus: &mut dyn I2cBus) -> Result<(), SensorError> {
        if control_read(bus, self.address, sub::DEVICE_TYPE)? != DEVICE_TYPE {
            return Err(SensorError::NotPresent);
        }
        let chem = control_read(bus, self.address, sub::CHEM_ID)?;
        self.model = rhizo_board_resources::gauges::by_identity("bq27441", chem).map(|g| g.key);
        self.mismatch =
            self.model.is_none() || (self.config.chem_id != 0 && chem != self.config.chem_id);
        Ok(())
    }
}

impl BatteryGauge for Bq27441 {
    fn model(&self) -> &'static str {
        self.model
            .or_else(|| super::expected_key(&self.config))
            .unwrap_or("bq27441-g1a")
    }

    fn identified(&self) -> bool {
        self.model.is_some()
    }

    fn sample(
        &mut self,
        bus: &mut dyn I2cBus,
        _now_ms: u64,
    ) -> Result<(Reading, Event), SensorError> {
        if self.model.is_none() && !self.mismatch {
            self.identify(bus)?;
        }
        let params = Params::of(&self.config);
        let mut event = Event::None;
        // A lasting condition is reported at every reading, so the Hub's alert
        // stays open while it lasts; a completed configuration only once.
        if self.mismatch {
            event = Event::Variant;
        } else if self.locked {
            event = Event::Sealed;
        } else if self.attempts >= ATTEMPTS {
            event = Event::UpdateFailed;
        } else if params.any() {
            let reset = word(bus, self.address, cmd::FLAGS)? & flag::ITPOR != 0;
            if reset || !self.configured {
                match configure(bus, self.address, params) {
                    Ok(outcome) => {
                        event = match (self.configured, outcome) {
                            (true, _) => Event::Restored,
                            (false, Outcome::Written) => Event::Configured,
                            (false, Outcome::Unchanged) => Event::None,
                        };
                        self.configured = true;
                        self.attempts = 0;
                    }
                    Err(ConfigError::Sealed) => {
                        self.locked = true;
                        event = Event::Sealed;
                    }
                    Err(ConfigError::Failed) => {
                        self.attempts += 1;
                        event = Event::UpdateFailed;
                    }
                    Err(ConfigError::Bus) => return Err(SensorError::ReadFailed),
                }
            }
        }
        let words = read(bus, self.address)?;
        let reading = decode(&words);
        if event == Event::None && words.status & STATUS_INITCOMP == 0 {
            event = Event::Initialising;
        }
        Ok((reading, event))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::gauge::mock::Bq27441Chip;
    use rhizo_mqtt_contract::payload::GaugeDriver;

    fn laskakit() -> GaugeConfig {
        // LaskaKit 6060100: 5000 mAh, 18.5 Wh; 3.2 V terminate; taper 60 mA.
        GaugeConfig {
            driver: GaugeDriver::Bq27441,
            address: ADDRESS,
            chem_id: CHEM_G1A,
            design_capacity_mah: 5000,
            design_energy_mwh: 18_500,
            terminate_mv: 3200,
            taper_rate: 833,
            low_power: false,
        }
    }

    #[test]
    fn the_checksum_matches_the_trm_example() {
        // SLUUAC9A §3.1, G1B: old checksum 0xE8 with Design Capacity 0x03E8,
        // new capacity 0x04B0 gives 0x1F (the TRM's own example).
        let mut block = [0u8; 32];
        block[10..12].copy_from_slice(&1000u16.to_be_bytes());
        // Fill the rest so the old checksum is 0xE8, as on the part.
        let rest = 255u8
            .wrapping_sub(0xE8)
            .wrapping_sub(0x03)
            .wrapping_sub(0xE8);
        block[0] = rest;
        assert_eq!(checksum(&block), 0xE8);
        let new = Params {
            design_capacity_mah: 1200,
            ..Params::default()
        }
        .apply(&block);
        assert_eq!(&new[10..12], &[0x04, 0xB0]);
        assert_eq!(checksum(&new), 0x1F);
    }

    #[test]
    fn a_sealed_gauge_is_unsealed_configured_and_sealed_again() {
        let mut chip = Bq27441Chip::g1a();
        let mut g = Bq27441::new(ADDRESS, laskakit());
        let (r, e) = g.sample(&mut chip, 0).unwrap();
        assert_eq!(e, Event::Configured);
        assert_eq!(chip.dm_word(10), 5000);
        assert_eq!(chip.dm_word(12), 18_500);
        assert_eq!(chip.dm_word(16), 3200);
        assert_eq!(chip.dm_word(27), 833);
        assert!(chip.sealed, "sealed again");
        assert!(!chip.cfgupmode, "left CONFIG UPDATE");
        assert!(chip.soft_resets == 1, "resimulated with the new values");
        assert_eq!(chip.flags & flag::ITPOR, 0);
        assert!(chip.single_byte_block_writes, "one byte per write");
        assert_eq!(g.model(), "bq27441-g1a");
        assert!(r.current_a.is_some() && r.health_percent.is_some());
        // A second reading writes nothing.
        let writes = chip.dm_writes;
        assert_eq!(g.sample(&mut chip, 1).unwrap().1, Event::None);
        assert_eq!(chip.dm_writes, writes);
    }

    #[test]
    fn a_gauge_reset_is_seen_and_the_configuration_restored() {
        let mut chip = Bq27441Chip::g1a();
        let mut g = Bq27441::new(ADDRESS, laskakit());
        g.sample(&mut chip, 0).unwrap();
        chip.power_on_reset();
        assert_eq!(chip.dm_word(10), 1340, "ROM default after the reset");
        let (_, e) = g.sample(&mut chip, 2).unwrap();
        assert_eq!(e, Event::Restored);
        assert_eq!(chip.dm_word(10), 5000);
        assert!(chip.sealed);
    }

    #[test]
    fn values_already_right_only_clear_itpor_without_resimulation() {
        let mut chip = Bq27441Chip::g1a();
        let defaults = GaugeConfig {
            design_capacity_mah: 1340,
            design_energy_mwh: 0,
            terminate_mv: 3200,
            taper_rate: 0,
            ..laskakit()
        };
        let (_, e) = Bq27441::new(ADDRESS, defaults)
            .sample(&mut chip, 0)
            .unwrap();
        assert_eq!(e, Event::None);
        assert_eq!(chip.dm_writes, 0);
        assert_eq!(chip.soft_resets, 0);
        assert_eq!(chip.flags & flag::ITPOR, 0, "EXIT_CFGUPDATE cleared it");
    }

    #[test]
    fn an_unknown_seal_key_leaves_the_gauge_alone_and_still_reads() {
        let mut chip = Bq27441Chip::g1a();
        chip.custom_key = true;
        let mut g = Bq27441::new(ADDRESS, laskakit());
        let (r, e) = g.sample(&mut chip, 0).unwrap();
        assert_eq!(e, Event::Sealed);
        assert!(r.voltage_v.is_some());
        assert_eq!(chip.dm_word(10), 1340);
        // No further attempts, and the condition is reported while it lasts.
        let before = chip.unseal_attempts;
        assert_eq!(g.sample(&mut chip, 1).unwrap().1, Event::Sealed);
        assert_eq!(chip.unseal_attempts, before);
    }

    #[test]
    fn a_g1b_is_never_configured_for_a_g1a_battery() {
        let mut chip = Bq27441Chip::g1b();
        let mut g = Bq27441::new(ADDRESS, laskakit());
        let (_, e) = g.sample(&mut chip, 0).unwrap();
        assert_eq!(e, Event::Variant);
        assert_eq!(chip.dm_writes, 0);
        assert_eq!(chip.dm_word(10), 1000, "G1B default kept");
        assert_eq!(g.model(), "bq27441-g1b", "reported as what it is");
    }

    #[test]
    fn a_configuration_that_does_not_take_is_retried_then_given_up() {
        let mut chip = Bq27441Chip::g1a();
        chip.reject_checksum = true;
        let mut g = Bq27441::new(ADDRESS, laskakit());
        for t in 0..3 {
            assert_eq!(g.sample(&mut chip, t).unwrap().1, Event::UpdateFailed);
        }
        let tries = chip.cfgupdate_entries;
        assert_eq!(
            g.sample(&mut chip, 9).unwrap().1,
            Event::UpdateFailed,
            "still reported while it lasts"
        );
        assert_eq!(chip.cfgupdate_entries, tries, "no fourth attempt");
        assert!(chip.sealed && !chip.cfgupmode);
    }

    #[test]
    fn readings_decode_with_signs_and_units() {
        let w = Words {
            status: STATUS_INITCOMP,
            flags: flag::BAT_DET,
            voltage: 3871,
            current: (-152i16) as u16,
            power: (-588i16) as u16,
            remaining: 3120,
            full: 4870,
            soc: 64,
            temperature: 2981,
            soh: 0x0362,
        };
        let r = decode(&w);
        assert!((r.voltage_v.unwrap() - 3.871).abs() < 1e-9);
        assert!((r.current_a.unwrap() + 0.152).abs() < 1e-9, "discharging");
        assert!((r.power_w.unwrap() + 0.588).abs() < 1e-9);
        assert!((r.temperature_c.unwrap() - 24.95).abs() < 1e-9);
        assert_eq!(r.health_percent, Some(98.0));
        assert!(!r.unsettled);
        let early = decode(&Words {
            soh: 0x0162,
            status: 0,
            ..w
        });
        assert!(early.health_percent.is_none(), "no early SOH");
        assert!(early.unsettled, "initialising");
    }

    #[test]
    fn something_else_at_0x55_is_not_a_gauge() {
        let mut chip = Bq27441Chip::g1a();
        chip.device_type = 0x0426;
        assert_eq!(
            Bq27441::new(ADDRESS, laskakit()).sample(&mut chip, 0),
            Err(SensorError::NotPresent)
        );
    }
}
