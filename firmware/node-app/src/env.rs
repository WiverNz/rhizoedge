//! Environment, power and mass sensors: SHT45, VEML7700, INA260, SEN0641 and
//! the NAU7802 load-cell ADC.
//!
//! Each driver is split into a pure decoder, tested here against datasheet
//! values, and a small transaction over a board-owned port. Drivers never see a
//! pin. A failed read is a `fault` sample with a null value, never a stale or
//! guessed one.
//!
//! Every sensor here is optional and absent until provisioned
//! ([`Peripherals`]). None of them is an irrigation safety input, and the
//! contract keeps light and power kinds out of watering control.
//!
//! Datasheet values used:
//!
//! - **SHT45** (Sensirion SHT4x datasheet): address 0x44, command 0xFD (high
//!   repeatability, at most 8.3 ms), 6-byte reply with CRC-8 (polynomial 0x31,
//!   init 0xFF). T = −45 + 175·S/65535 °C, RH = −6 + 125·S/65535 %, clamped.
//! - **VEML7700** (Vishay datasheet and application note): address 0x10.
//!   Configured for gain 1/8 and 100 ms integration, about 35 klux full scale.
//!   Resolution is 0.0042 lux/count at gain 2 and 800 ms, scaled linearly
//!   (**confirm against the delivered part's datasheet revision**), with
//!   Vishay's high-lux correction polynomial.
//! - **INA260** (TI datasheet): address 0x40-0x4F (Adafruit 4226: 0x40, A0
//!   0x41, A1 0x44, both 0x45). Current 1.25 mA/LSB signed, bus voltage
//!   1.25 mV/LSB, power 10 mW/LSB. Manufacturer ID 0x5449, die ID 0x227x.
//! - **SEN0641** (DFRobot wiki): Modbus RTU, PPFD in holding register 0x0000,
//!   1 µmol/m²/s per count, range 0-2500. Factory address 1 at 4800 baud:
//!   it must be readdressed and set to 9600 baud before sharing the SEN0601 bus.
//! - **NAU7802** (Nuvoton datasheet; register map as published, **confirm
//!   every value against the delivered part's datasheet revision before the
//!   driver is called hardware-verified**): fixed address 0x2A, 24-bit
//!   two's-complement result in 0x12-0x14. PU_CTRL 0x00 (RR bit 0, PUD 1,
//!   PUA 2, PUR 3, CS 4, CR 5, AVDDS 7), CTRL1 0x01 (gain bits 2-0, LDO bits
//!   5-3), CTRL2 0x02 (CALS bit 2, CAL_ERR 3, rate bits 6-4), ADC 0x15,
//!   PGA_PWR 0x1C. Used: internal LDO 3.0 V, gain 128, 80 samples/s, internal
//!   offset calibration. Presence is the power-up-ready bit. The Node reports
//!   raw counts only; grams, tare and calibration live in the Hub, bound to
//!   the physical scale.

use crate::ports::{I2cBus, SensorError};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{
    Evidence, MeasurementKind, MeasurementPoint, MeasurementSample, MeasurementValue, Quality,
    SensorCapability, SensorId, TelemetryBatch, Unit,
};
use serde::{Deserialize, Serialize};

/// SHT45 driver.
pub mod sht45 {
    use crate::ports::{I2cBus, SensorError};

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
}

/// VEML7700 driver.
pub mod veml7700 {
    use crate::ports::{I2cBus, SensorError};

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
}

/// INA260 driver.
pub mod ina260 {
    use crate::ports::{I2cBus, SensorError};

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
}

/// HUSB238 USB Power Delivery sink (Adafruit 5807, 5991), read only.
///
/// Register map and fields as the Adafruit_HUSB238 library reads them
/// (`PD_STATUS0` 0x00: source voltage bits 7-4, current bits 3-0;
/// `PD_STATUS1` 0x01: attach bit 6, 5 V contract voltage bit 2 and current
/// bits 1-0). This driver **never writes**: it sends no request, selection or
/// reset, so the contract stays whatever the board's own jumpers or switch
/// chose. What it reports is the agreed contract, not a measured voltage, and
/// power is no input to any watering decision (ADR-018 §7).
pub mod husb238 {
    use crate::ports::{I2cBus, SensorError};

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
}

/// SEN0641 PAR sensor over the shared Modbus exchange.
pub mod sen0641 {
    use crate::ports::SensorError;
    use crate::sensors::crc16;

    /// Datasheet measuring range.
    pub const MAX_PPFD: u16 = 2500;

    /// Reads one register (PPFD) at 0x0000.
    #[must_use]
    pub fn request(address: u8) -> [u8; 8] {
        let mut frame = [address, 3, 0, 0, 0, 1, 0, 0];
        let crc = crc16(&frame[..6]).to_le_bytes();
        frame[6..].copy_from_slice(&crc);
        frame
    }

    /// PPFD from a complete reply.
    pub fn decode(address: u8, frame: &[u8]) -> Result<u16, SensorError> {
        if frame.len() != 7
            || frame[0] != address
            || frame[1] != 3
            || frame[2] != 2
            || crc16(&frame[..5]) != u16::from_le_bytes([frame[5], frame[6]])
        {
            return Err(SensorError::ReadFailed);
        }
        Ok(u16::from_be_bytes([frame[3], frame[4]]))
    }
}

/// Scale front ends (NAU7802 board, DFRobot KIT0176): [`crate::scale`].
pub use crate::scale::{kit0176, nau7802};

/// The scale on its NAU7802 and where it sits. Its role (reservoir, plant,
/// calibration, dose, generic), its load cell and its bindings live in the
/// Hub. Absent converter settings are the board library's defaults, so a
/// configuration stored before they existed reads the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScaleConfig {
    /// Measurement point of channel A, for example `scale`.
    pub point: String,
    /// Power the ADC down between readings.
    #[serde(default)]
    pub low_power: bool,
    /// PGA gain, 1-128 in powers of two; absent: 128.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<u8>,
    /// Samples/s, 10, 20, 40, 80 or 320; absent: 10.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<u16>,
    /// Excitation, mV, 2400, 2700 or 3000; absent: 3000.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ldo_mv: Option<u16>,
    /// Point of a second load cell on channel B (board rev C), read after
    /// channel A, never at the same time. Its component is `scale-1`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_b: Option<String>,
}

impl ScaleConfig {
    /// Channel A only, the board library's settings.
    #[must_use]
    pub fn new(point: &str) -> Self {
        Self {
            point: point.into(),
            low_power: false,
            gain: None,
            rate: None,
            ldo_mv: None,
            channel_b: None,
        }
    }

    /// The converter settings in use.
    #[must_use]
    pub fn settings(&self) -> nau7802::Settings {
        let d = nau7802::Settings::default();
        nau7802::Settings {
            gain: self.gain.unwrap_or(d.gain),
            rate: self.rate.unwrap_or(d.rate),
            ldo_mv: self.ldo_mv.unwrap_or(d.ldo_mv),
        }
    }
}

/// One DFRobot KIT0176 weight kit on the bus. Always powered: the kit has no
/// documented power-down. Its component is `scale-<address>`, for example
/// `scale-64`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kit0176Config {
    /// 7-bit address, 0x64-0x67 (its A0/A1 setting).
    pub address: u8,
    /// Measurement point.
    pub point: String,
}

/// One INA260 on the bus and the point it measures, for example `light-1`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PowerMonitor {
    /// 7-bit address, 0x40-0x4F.
    pub address: u8,
    /// Measurement point, usually the light it supplies.
    pub point: String,
}

/// One light channel.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LightChannel {
    /// Board channel, 1-based. Its actuator id is `light-<channel>`.
    pub channel: u8,
    /// Whether levels between 0 and 100 are passed on. Off means on/off only,
    /// the safe choice until PWM has been checked on the bench.
    #[serde(default)]
    pub dimming: bool,
    /// Longest continuous on-time, minutes. Absent: the compiled 18 h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_on_minutes: Option<u16>,
    /// Most on-time in any 24 hours, minutes. Absent: the compiled 18 h.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_day_minutes: Option<u16>,
    /// Least dark time in any 24 hours, minutes. Absent: none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_dark_minutes: Option<u16>,
    /// Least time between two switches, seconds. Never below the compiled 60 s.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_switch_seconds: Option<u16>,
}

impl LightChannel {
    /// The Node's own limits for this channel, never looser than compiled
    /// (`rhizo_policy::light`). Only USB provisioning sets them.
    #[must_use]
    pub fn limits(&self) -> rhizo_policy::light::LightLimits {
        use rhizo_policy::light::LightLimits;
        let c = LightLimits::COMPILED;
        let minutes = |m: Option<u16>, d: u64| m.map_or(d, |m| u64::from(m) * 60_000);
        LightLimits {
            max_continuous_ms: minutes(self.max_on_minutes, c.max_continuous_ms),
            max_per_day_ms: minutes(self.max_day_minutes, c.max_per_day_ms),
            min_dark_per_day_ms: minutes(self.min_dark_minutes, 0),
            min_switch_interval_ms: self
                .min_switch_seconds
                .map_or(c.min_switch_interval_ms, |s| u64::from(s) * 1000),
        }
        .clamped()
    }
}

/// Optional peripherals, all absent until provisioned. Old NVS records have
/// none, so an existing installation behaves exactly as before.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Peripherals {
    /// SHT45 air temperature and humidity at 0x44.
    #[serde(default)]
    pub sht45: bool,
    /// VEML7700 ambient light at 0x10.
    #[serde(default)]
    pub veml7700: bool,
    /// INA260 power monitors.
    #[serde(default)]
    pub ina260: Vec<PowerMonitor>,
    /// HUSB238 USB PD sink at 0x08, read only. Serial provisioning only.
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    pub husb238: bool,
    /// SEN0641 Modbus address on the shared RS485 bus.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub par: Option<u8>,
    /// Light channels.
    #[serde(default)]
    pub lights: Vec<LightChannel>,
    /// Reservoir high-level switch fitted.
    #[serde(default)]
    pub tank_high: bool,
    /// Contact inversion. An inverted input reads an open contact as safe and
    /// therefore **cannot detect a broken wire**.
    #[serde(default)]
    pub invert_tank: bool,
    /// See [`Self::invert_tank`].
    #[serde(default)]
    pub invert_leak: bool,
    /// See [`Self::invert_tank`].
    #[serde(default)]
    pub invert_tank_high: bool,
    /// SH1106 status display address (0x3C or 0x3D), monitoring only.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub oled: Option<u8>,
    /// SEN0575 rain gauge at 0x1D (PRD 190). Never a reason to water.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rain: Option<crate::rain::RainConfig>,
    /// NAU7802 load-cell scale at 0x2A. Monitoring only: never a safety input
    /// and never a reason to water.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleConfig>,
    /// DFRobot KIT0176 weight kits, at most one per address 0x64-0x67.
    /// Monitoring only, like the NAU7802.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub kit0176: Vec<Kit0176Config>,
    /// A battery fuel gauge (ADR-036, [`crate::gauge`]). Monitoring only:
    /// never a safety input, never a reason to water or not to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge: Option<rhizo_mqtt_contract::payload::GaugeConfig>,
    /// A camera (PRD 200). Absent claims nothing.
    #[cfg(feature = "camera")]
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<crate::camera::CameraProvision>,
}

impl Peripherals {
    /// The most light channels any board offers.
    pub const MAX_LIGHTS: u8 = 4;

    /// Rejects address conflicts and out-of-range values. `soil_addresses` are
    /// the Modbus addresses already used by SEN0601s on the same bus.
    pub fn validate(&self, soil_addresses: &[u8], board_lights: u8) -> Result<(), &'static str> {
        let mut seen: Vec<u8> = Vec::new();
        for m in &self.ina260 {
            if !(0x40..=0x4F).contains(&m.address) || seen.contains(&m.address) {
                return Err("ina260 needs distinct addresses in 0x40..=0x4f");
            }
            if self.sht45 && m.address == sht45::ADDRESS {
                return Err("ina260 at 0x44 conflicts with the sht45");
            }
            if MeasurementPoint::parse(&m.point).is_err() {
                return Err("ina260 point must be a lowercase id, for example light-1");
            }
            seen.push(m.address);
        }
        if self.ina260.len() > 4 {
            return Err("at most four ina260");
        }
        if let Some(address) = self.par {
            if !(1..=254).contains(&address) {
                return Err("par address must be in 1..=254");
            }
            if soil_addresses.contains(&address) {
                return Err("par address is already used by a soil sensor");
            }
        }
        if let Some(address) = self.oled
            && !crate::display::sh1106::ADDRESSES.contains(&address)
        {
            return Err("oled address must be 0x3c or 0x3d");
        }
        if let Some(rain) = &self.rain {
            rain.validate()?;
            if self
                .ina260
                .iter()
                .any(|m| m.address == crate::rain::sen0575::ADDRESS)
            {
                return Err("the rain gauge's 0x1d is already used");
            }
        }
        if let Some(scale) = &self.scale {
            if MeasurementPoint::parse(&scale.point).is_err()
                || scale
                    .channel_b
                    .as_ref()
                    .is_some_and(|b| MeasurementPoint::parse(b).is_err())
            {
                return Err("scale point must be a lowercase id, for example scale");
            }
            if !scale.settings().valid() {
                return Err(
                    "scale gain 1-128 (power of two), rate 10/20/40/80/320, ldo 2400/2700/3000 mV",
                );
            }
        }
        let mut kits: Vec<u8> = Vec::new();
        for k in &self.kit0176 {
            if !kit0176::ADDRESSES.contains(&k.address) || kits.contains(&k.address) {
                return Err("kit0176 needs distinct addresses in 0x64..=0x67");
            }
            if MeasurementPoint::parse(&k.point).is_err() {
                return Err("kit0176 point must be a lowercase id, for example scale");
            }
            kits.push(k.address);
        }
        if let Some(g) = &self.gauge {
            if !g.is_valid() || crate::gauge::expected_key(g).is_none() {
                return Err("gauge: unknown driver, address or battery parameter out of range");
            }
            // The addresses the shared model table offers (a DFR0528 can be
            // moved off 0x10 on the bench; the Node never moves it).
            let offered = crate::gauge::expected_key(g)
                .and_then(rhizo_board_resources::models::spec)
                .is_some_and(|s| match s.need {
                    rhizo_board_resources::models::Need::I2c { allowed, .. } => {
                        crate::gauge::address(g).is_some_and(|a| allowed.contains(&a))
                    }
                    _ => false,
                });
            if !offered {
                return Err("gauge: address not offered for this model");
            }
            if self.veml7700 && crate::gauge::address(g) == Some(veml7700::ADDRESS) {
                return Err("the dfr0528's 0x10 is already used by the veml7700");
            }
        }
        let mut channels: Vec<u8> = Vec::new();
        for l in &self.lights {
            if l.channel == 0
                || l.channel > board_lights.min(Self::MAX_LIGHTS)
                || channels.contains(&l.channel)
            {
                return Err("light channels must be distinct and exist on this board");
            }
            channels.push(l.channel);
        }
        Ok(())
    }

    /// The scale fields of a `peripherals` block (M16): the NAU7802 and its
    /// converter settings and channel B, and the KIT0176 addresses. An absent
    /// field keeps what is there; a kept kit keeps its point. Used by the
    /// typed remote configuration ([`crate::remote::next`]), which checks and
    /// persists the result.
    pub fn apply_scales(&mut self, remote: &rhizo_mqtt_contract::payload::PeripheralConfig) {
        if let Some(on) = remote.scale {
            self.scale = on.then(|| {
                self.scale
                    .clone()
                    .unwrap_or_else(|| ScaleConfig::new("scale"))
            });
        }
        if let Some(scale) = self.scale.as_mut() {
            if let Some(low) = remote.scale_low_power {
                scale.low_power = low;
            }
            if let Some(b) = remote.scale_channel_b {
                scale.channel_b =
                    b.then(|| scale.channel_b.clone().unwrap_or_else(|| "scale-b".into()));
            }
            if remote.scale_gain.is_some() {
                scale.gain = remote.scale_gain;
            }
            if remote.scale_rate.is_some() {
                scale.rate = remote.scale_rate;
            }
            if remote.scale_ldo_mv.is_some() {
                scale.ldo_mv = remote.scale_ldo_mv;
            }
        }
        if let Some(addresses) = remote.kit0176 {
            // A kept address keeps its point; a new one gets its own.
            let before = core::mem::take(&mut self.kit0176);
            self.kit0176 = addresses
                .iter()
                .filter(|a| **a != 0)
                .map(|a| {
                    before
                        .iter()
                        .find(|k| k.address == *a)
                        .cloned()
                        .unwrap_or_else(|| Kit0176Config {
                            address: *a,
                            point: format!("scale-{a:02x}"),
                        })
                })
                .collect();
        }
    }

    /// The peripherals after a `peripherals` block of `node.config` (PRD 132).
    ///
    /// Only the monitoring-only fields change; an absent field keeps what was
    /// provisioned. The result passes the same checks as USB provisioning, or
    /// nothing changes. The firmware images use [`crate::remote::next`]
    /// instead, which also checks the board and is persisted; this stays for
    /// host tests of the monitoring fields alone.
    ///
    /// # Errors
    /// The first check that fails, as for `provision`.
    pub fn with_remote(
        &self,
        remote: &rhizo_mqtt_contract::payload::PeripheralConfig,
        soil_addresses: &[u8],
        board_lights: u8,
    ) -> Result<Self, &'static str> {
        let mut next = self.clone();
        if let Some(on) = remote.sht45 {
            next.sht45 = on;
        }
        if let Some(on) = remote.veml7700 {
            next.veml7700 = on;
        }
        if let Some(address) = remote.par {
            next.par = (address != 0).then_some(address);
        }
        if let Some(address) = remote.oled {
            next.oled = (address != 0).then_some(address);
        }
        next.apply_scales(remote);
        next.validate(soil_addresses, board_lights)?;
        Ok(next)
    }

    /// Whether anything on the I2C bus is configured.
    #[must_use]
    pub fn needs_i2c(&self) -> bool {
        self.sht45
            || self.veml7700
            || !self.ina260.is_empty()
            || self.husb238
            || self.oled.is_some()
            || self.rain.is_some()
            || self.scale.is_some()
            || !self.kit0176.is_empty()
            || self.gauge.is_some()
    }
}

fn id(text: &str) -> SensorId {
    SensorId::parse(text).unwrap_or_else(|_| unreachable!("generated id is valid"))
}
fn at(text: &str) -> MeasurementPoint {
    MeasurementPoint::parse(text).unwrap_or_else(|_| unreachable!("validated point"))
}

#[derive(Clone, Debug)]
struct Slot {
    capability: SensorCapability,
    configured: bool,
}

/// Configured environment and power sensors, their health and their samples.
pub struct EnvSensors {
    config: Peripherals,
    slots: Vec<Slot>,
    rain: Option<crate::rain::RainGauge>,
    /// The NAU7802's state, shared by its two channels: configured since the
    /// last power-down or fault, and the channel last calibrated.
    nau: Option<nau7802::Channel>,
    /// The battery gauge's driver, with its own state (configured, variant).
    gauge: Option<Box<dyn crate::gauge::BatteryGauge + Send>>,
}

impl EnvSensors {
    /// Declares what is configured. Nothing is touched yet.
    #[must_use]
    pub fn new(config: Peripherals) -> Self {
        let mut slots = Vec::new();
        let mut declare =
            |model: &str, bus: &str, sensor: String, point: &str, kinds: Vec<MeasurementKind>| {
                slots.push(Slot {
                    capability: SensorCapability {
                        sensor_id: id(&sensor),
                        point: at(point),
                        kinds,
                        present: false,
                        healthy: false,
                        errors: 0,
                        calibrated: None,
                        hardware: rhizo_mqtt_contract::payload::ComponentHardware::new(
                            model,
                            bus,
                            Evidence::Configured,
                        ),
                    },
                    configured: false,
                });
            };
        if config.sht45 {
            declare(
                "sht45",
                "i2c",
                "air-0".into(),
                "air",
                vec![
                    MeasurementKind::AmbientTemperature,
                    MeasurementKind::AmbientHumidity,
                ],
            );
        }
        if config.veml7700 {
            declare(
                "veml7700",
                "i2c",
                "lux-0".into(),
                "canopy",
                vec![MeasurementKind::Illuminance],
            );
        }
        if let Some(address) = config.par {
            declare(
                "sen0641",
                "rs485_modbus",
                format!("par-{address}"),
                "canopy",
                vec![MeasurementKind::Ppfd],
            );
        }
        for m in &config.ina260 {
            declare(
                "ina260",
                "i2c",
                format!("power-{:02x}", m.address),
                &m.point,
                vec![
                    MeasurementKind::LoadVoltage,
                    MeasurementKind::LoadCurrent,
                    MeasurementKind::LoadPower,
                ],
            );
        }
        if config.husb238 {
            declare(
                "husb238",
                "i2c",
                "usb-pd-0".into(),
                "supply",
                vec![MeasurementKind::PdVoltage, MeasurementKind::PdCurrent],
            );
        }
        if config.rain.is_some() {
            declare(
                "sen0575",
                "i2c",
                "rain-0".into(),
                "rain",
                vec![
                    MeasurementKind::RainfallTotal,
                    MeasurementKind::RainTips,
                    MeasurementKind::RainGaugeUptime,
                ],
            );
        }
        if let Some(scale) = &config.scale {
            declare(
                "nau7802",
                "i2c",
                "scale-0".into(),
                &scale.point,
                vec![MeasurementKind::ScaleRaw, MeasurementKind::ScaleSpread],
            );
            if let Some(b) = &scale.channel_b {
                declare(
                    "nau7802",
                    "i2c",
                    "scale-1".into(),
                    b,
                    vec![MeasurementKind::ScaleRaw, MeasurementKind::ScaleSpread],
                );
            }
        }
        for k in &config.kit0176 {
            declare(
                "kit0176",
                "i2c",
                format!("scale-{:02x}", k.address),
                &k.point,
                vec![
                    MeasurementKind::ScaleRaw,
                    MeasurementKind::ScaleSpread,
                    MeasurementKind::ScaleEvent,
                ],
            );
        }
        if let Some(key) = config.gauge.as_ref().and_then(crate::gauge::expected_key) {
            declare(
                key,
                "i2c",
                "gauge-0".into(),
                "battery",
                crate::gauge::kinds(key),
            );
        }
        let rain = config.rain.map(crate::rain::RainGauge::new);
        let gauge = config.gauge.as_ref().and_then(crate::gauge::driver);
        Self {
            config,
            slots,
            rain,
            nau: None,
            gauge,
        }
    }

    /// Whether this Node's own offline watering waits after rain on its gauge,
    /// keeping the start in `since` across reboots ([`crate::rain::offline_hold`]).
    /// Returns whether to wait and whether `since` changed.
    pub fn rain_defers_offline(
        &self,
        since: &mut Option<i64>,
        now_ms: u64,
        wall_ms: Option<i64>,
    ) -> (bool, bool) {
        match &self.rain {
            Some(g) if self.config.rain.is_some_and(|r| r.defer_offline) => {
                crate::rain::offline_hold(
                    since,
                    g.defers_offline(now_ms),
                    g.dry_for_a_pause(now_ms),
                    wall_ms,
                )
            }
            // No gauge, or deferral off: forget any old start.
            _ => (false, since.take().is_some()),
        }
    }

    /// Status declarations.
    #[must_use]
    pub fn capabilities(&self) -> Vec<SensorCapability> {
        self.slots.iter().map(|s| s.capability.clone()).collect()
    }

    /// Samples everything configured and appends to `batch`. A missing port
    /// makes its sensors fault, it never makes them silently absent.
    pub fn sample(
        &mut self,
        now_ms: u64,
        mut i2c: Option<&mut dyn I2cBus>,
        mut modbus: Option<&mut crate::sensors::Exchange>,
        batch: &mut TelemetryBatch,
    ) {
        for index in 0..self.slots.len() {
            let sensor = self.slots[index].capability.sensor_id.as_str().to_owned();
            let readings: Result<Vec<(MeasurementKind, f64, Quality)>, SensorError> =
                if sensor == "air-0" {
                    i2c.as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|bus| {
                            let (t, rh) = sht45::measure(bus)?;
                            Ok(vec![
                                (
                                    MeasurementKind::AmbientTemperature,
                                    f64::from(t),
                                    Quality::Ok,
                                ),
                                (MeasurementKind::AmbientHumidity, f64::from(rh), Quality::Ok),
                            ])
                        })
                } else if sensor == "lux-0" {
                    let configured = self.slots[index].configured;
                    i2c.as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|bus| {
                            if !configured {
                                veml7700::configure(bus)?;
                                bus.delay_ms(110);
                            }
                            let count = veml7700::read_count(bus)?;
                            Ok(vec![match veml7700::lux(count) {
                                Some(lux) => (
                                    MeasurementKind::Illuminance,
                                    lux.min(200_000.0),
                                    Quality::Ok,
                                ),
                                // Saturated: the true level is higher than this.
                                None => (MeasurementKind::Illuminance, 35_000.0, Quality::Suspect),
                            }])
                        })
                } else if let Some(address) = sensor
                    .strip_prefix("par-")
                    .and_then(|a| a.parse::<u8>().ok())
                {
                    modbus
                        .as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|exchange| {
                            let mut response = [0u8; 11];
                            let len = exchange(&sen0641::request(address), &mut response)?;
                            let ppfd = sen0641::decode(
                                address,
                                response.get(..len).ok_or(SensorError::ReadFailed)?,
                            )?;
                            let quality = if ppfd > sen0641::MAX_PPFD {
                                Quality::Suspect
                            } else {
                                Quality::Ok
                            };
                            Ok(vec![(
                                MeasurementKind::Ppfd,
                                f64::from(ppfd.min(3000)),
                                quality,
                            )])
                        })
                } else if let Some(address) = sensor
                    .strip_prefix("power-")
                    .and_then(|a| u8::from_str_radix(a, 16).ok())
                {
                    let configured = self.slots[index].configured;
                    i2c.as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|bus| {
                            if !configured {
                                ina260::configure(bus, address)?;
                            }
                            let (v, a, w) = ina260::read(bus, address)?;
                            Ok(vec![
                                (MeasurementKind::LoadVoltage, v.min(36.0), Quality::Ok),
                                (
                                    MeasurementKind::LoadCurrent,
                                    a.clamp(-15.0, 15.0),
                                    Quality::Ok,
                                ),
                                (MeasurementKind::LoadPower, w.min(540.0), Quality::Ok),
                            ])
                        })
                } else if sensor == "usb-pd-0" {
                    i2c.as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|bus| {
                            let c = husb238::read(bus)?;
                            // Without a PD contract the value is the plain
                            // Type-C 5 V, or nothing attached: suspect.
                            let quality = if c.pd { Quality::Ok } else { Quality::Suspect };
                            Ok(vec![
                                (MeasurementKind::PdVoltage, c.volts, quality),
                                (MeasurementKind::PdCurrent, c.amps, quality),
                            ])
                        })
                } else if sensor == "scale-0" || sensor == "scale-1" {
                    let channel = if sensor == "scale-1" {
                        nau7802::Channel::B
                    } else {
                        nau7802::Channel::A
                    };
                    let scale = self.config.scale.clone();
                    let last =
                        self.slots.iter().rposition(|s| {
                            s.capability.hardware.model.as_deref() == Some("nau7802")
                        }) == Some(index);
                    let nau = &mut self.nau;
                    i2c.as_deref_mut()
                        .zip(scale)
                        .ok_or(SensorError::NotPresent)
                        .and_then(|(bus, scale)| {
                            let settings = scale.settings();
                            // The chip lost power (a switched rail in sleep):
                            // configure it again before reading.
                            if nau.is_some() && !nau7802::powered(bus)? {
                                *nau = None;
                            }
                            let mut settle = 1;
                            if *nau != Some(channel) {
                                if nau.is_none() {
                                    nau7802::configure(bus, &settings)?;
                                }
                                // A channel change needs its own internal
                                // calibration and fresh conversions.
                                *nau = None;
                                nau7802::select(bus, &settings, channel)?;
                                *nau = Some(channel);
                                settle = nau7802::SETTLE;
                            }
                            let b = nau7802::burst(bus, &settings, settle, nau7802::BURST)?;
                            if scale.low_power && last {
                                // Best effort: a failed power-down is retried
                                // with the next reading's full start.
                                let _ = nau7802::power_down(bus);
                                *nau = None;
                            }
                            // At a rail: an overload or a broken wire, not a mass.
                            let quality = if b.saturated {
                                Quality::Suspect
                            } else {
                                Quality::Ok
                            };
                            Ok(vec![
                                (MeasurementKind::ScaleRaw, b.mean, quality),
                                (MeasurementKind::ScaleSpread, b.spread, quality),
                            ])
                        })
                        .inspect_err(|_| self.nau = None)
                } else if let Some(address) = sensor
                    .strip_prefix("scale-")
                    .and_then(|a| u8::from_str_radix(a, 16).ok())
                    .filter(|a| kit0176::ADDRESSES.contains(a))
                {
                    let configured = self.slots[index].configured;
                    i2c.as_deref_mut()
                        .ok_or(SensorError::NotPresent)
                        .and_then(|bus| {
                            if !configured {
                                kit0176::start(bus, address)?;
                            }
                            let flag = kit0176::flag(bus, address)?;
                            let b = kit0176::burst(bus, address, kit0176::BURST)?;
                            let quality = if b.saturated {
                                Quality::Suspect
                            } else {
                                Quality::Ok
                            };
                            Ok(vec![
                                (MeasurementKind::ScaleRaw, b.mean, quality),
                                (MeasurementKind::ScaleSpread, b.spread, quality),
                                (
                                    MeasurementKind::ScaleEvent,
                                    f64::from(flag.code()),
                                    Quality::Ok,
                                ),
                            ])
                        })
                } else if sensor == "gauge-0" {
                    let gauge = self.gauge.as_mut();
                    i2c.as_deref_mut()
                        .zip(gauge)
                        .ok_or(SensorError::NotPresent)
                        .and_then(|(bus, g)| {
                            let (r, event) = g.sample(bus, now_ms)?;
                            // A gauge of another chemistry than configured
                            // estimates with the wrong cell model.
                            let quality = if r.unsettled || event == crate::gauge::Event::Variant {
                                Quality::Suspect
                            } else {
                                Quality::Ok
                            };
                            let mut values: Vec<(MeasurementKind, f64, Quality)> = r
                                .values()
                                .into_iter()
                                .map(|(k, v)| (k, v, quality))
                                .collect();
                            values.push((
                                MeasurementKind::BatteryGaugeEvent,
                                f64::from(event.code()),
                                Quality::Ok,
                            ));
                            Ok(values)
                        })
                } else if sensor == "rain-0" {
                    let gauge = self.rain.as_mut();
                    i2c.as_deref_mut()
                        .zip(gauge)
                        .ok_or(SensorError::NotPresent)
                        .and_then(|(bus, gauge)| {
                            let s = gauge.sample(bus, now_ms)?;
                            // A restarted counter is reported as it is; the
                            // Hub counts no rain across it.
                            let quality = if s.restarted {
                                Quality::Suspect
                            } else {
                                Quality::Ok
                            };
                            Ok(vec![
                                (
                                    MeasurementKind::RainfallTotal,
                                    s.total_mm.min(429_497.0),
                                    quality,
                                ),
                                (MeasurementKind::RainTips, f64::from(s.tips), quality),
                                (
                                    MeasurementKind::RainGaugeUptime,
                                    f64::from(s.uptime_minutes),
                                    quality,
                                ),
                            ])
                        })
                } else {
                    Err(SensorError::NotPresent)
                };
            let slot = &mut self.slots[index];
            let capability = &mut slot.capability;
            if sensor == "gauge-0"
                && let Some(g) = self.gauge.as_ref()
            {
                // What the chip said it is (a BQ27441's CHEM_ID), and the
                // firmware of a module with its own MCU.
                capability.hardware.model = Some(g.model().into());
                capability.hardware.firmware = g.firmware().map(|v| format!("0x{v:02x}"));
            }
            // The NAU7802's own state lives in `self.nau`.
            let powered_down = sensor == "scale-0" || sensor == "scale-1";
            match readings {
                Ok(values) => {
                    slot.configured = !powered_down;
                    capability.present = true;
                    // Only the INA260 returns an identity that is checked.
                    let identified =
                        sensor == "gauge-0" && self.gauge.as_ref().is_some_and(|g| g.identified());
                    capability.hardware.evidence = Some(
                        if identified
                            || matches!(
                                capability.hardware.model.as_deref(),
                                Some("ina260" | "sen0575" | "nau7802")
                            )
                        {
                            Evidence::Detected
                        } else {
                            Evidence::Responding
                        },
                    );
                    capability.healthy = values.iter().all(|(_, _, q)| *q == Quality::Ok);
                    for (kind, value, quality) in values {
                        batch
                            .samples
                            .push(sample(capability, kind, Some(value), quality));
                    }
                }
                Err(_) => {
                    slot.configured = false;
                    capability.present = false;
                    capability.hardware.evidence = Some(Evidence::Configured);
                    capability.healthy = false;
                    capability.errors = capability.errors.saturating_add(1);
                    for kind in capability.kinds.clone() {
                        batch
                            .samples
                            .push(sample(capability, kind, None, Quality::Fault));
                    }
                }
            }
        }
    }

    /// The configuration in use.
    #[must_use]
    pub const fn config(&self) -> &Peripherals {
        &self.config
    }
}

fn unit(kind: &MeasurementKind) -> Unit {
    kind.spec().map_or(Unit::Unknown, |s| s.unit)
}

fn sample(
    capability: &SensorCapability,
    kind: MeasurementKind,
    value: Option<f64>,
    quality: Quality,
) -> MeasurementSample {
    MeasurementSample {
        point: capability.point.clone(),
        unit: unit(&kind),
        kind,
        value: value.map(MeasurementValue::Scalar),
        quality,
        sensor_id: Some(capability.sensor_id.clone()),
        calibration_ref: None,
    }
}

/// Probes the I2C addresses of parts the catalog knows and returns those that
/// acknowledge (M13-057). Each probe is a write of no bytes: none of these
/// parts acts on it. Never a full scan, and never while a dose is in flight:
/// the caller checks that. An acknowledgement is no proof of a model.
pub fn probe_known(bus: &mut dyn crate::ports::I2cBus) -> Vec<u8> {
    let mut known: Vec<u8> = rhizo_board_resources::models::MODELS
        .iter()
        .filter_map(|m| match m.need {
            rhizo_board_resources::models::Need::I2c { allowed, .. } => Some(allowed),
            _ => None,
        })
        .flatten()
        .copied()
        .collect();
    known.sort_unstable();
    known.dedup();
    known
        .into_iter()
        .filter(|a| bus.write(*a, &[]).is_ok())
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_remote_block_changes_only_monitoring_peripherals() {
        use rhizo_mqtt_contract::payload::PeripheralConfig;
        let provisioned = Peripherals {
            lights: vec![LightChannel {
                channel: 1,
                ..LightChannel::default()
            }],
            invert_leak: true,
            ..Peripherals::default()
        };
        let next = provisioned
            .with_remote(
                &PeripheralConfig {
                    sht45: Some(true),
                    par: Some(12),
                    ..PeripheralConfig::default()
                },
                &[1],
                2,
            )
            .unwrap();
        assert!(next.sht45 && next.par == Some(12));
        assert_eq!(next.lights, provisioned.lights);
        assert!(next.invert_leak);
        // A conflict with a soil probe changes nothing.
        let clash = PeripheralConfig {
            par: Some(1),
            ..PeripheralConfig::default()
        };
        assert!(provisioned.with_remote(&clash, &[1], 2).is_err());
        let off = next
            .with_remote(
                &PeripheralConfig {
                    sht45: Some(false),
                    par: Some(0),
                    ..PeripheralConfig::default()
                },
                &[1],
                2,
            )
            .unwrap();
        assert!(!off.sht45 && off.par.is_none());
    }

    use super::*;
    use std::collections::BTreeMap;

    /// A bus with register maps per address, recording writes.
    #[derive(Default)]
    struct FakeBus {
        registers: BTreeMap<(u8, u8), Vec<u8>>,
        reads: BTreeMap<u8, Vec<u8>>,
        writes: Vec<(u8, Vec<u8>)>,
        dead: Vec<u8>,
    }
    impl I2cBus for FakeBus {
        fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
            if self.dead.contains(&address) {
                return Err(SensorError::ReadFailed);
            }
            self.writes.push((address, bytes.to_vec()));
            Ok(())
        }
        fn write_read(
            &mut self,
            address: u8,
            bytes: &[u8],
            out: &mut [u8],
        ) -> Result<(), SensorError> {
            if self.dead.contains(&address) {
                return Err(SensorError::ReadFailed);
            }
            let data = self
                .registers
                .get(&(address, bytes[0]))
                .ok_or(SensorError::ReadFailed)?;
            out.copy_from_slice(&data[..out.len()]);
            Ok(())
        }
        fn read(&mut self, address: u8, out: &mut [u8]) -> Result<(), SensorError> {
            let data = self.reads.get(&address).ok_or(SensorError::ReadFailed)?;
            out.copy_from_slice(&data[..out.len()]);
            Ok(())
        }
        fn delay_ms(&mut self, _ms: u32) {}
    }

    #[test]
    fn a_rain_gauge_reports_both_counters_or_faults() {
        let config = Peripherals {
            rain: Some(crate::rain::RainConfig::default()),
            ..Peripherals::default()
        };
        assert!(config.validate(&[], 0).is_ok());
        let mut env = EnvSensors::new(config);
        let mut bus = crate::fakes::FakeI2c::default();
        bus.reply(0x1D, 0x00, &[0xC0, 0x00, 0x43, 0x73]);
        bus.reply(0x1D, 0x0A, &[0x10, 0x01]);
        bus.reply(0x1D, 0x10, &5588u32.to_le_bytes());
        bus.reply(0x1D, 0x14, &2u32.to_le_bytes());
        bus.reply(0x1D, 0x18, &1u16.to_le_bytes());
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: Vec::new(),
        };
        env.sample(0, Some(&mut bus), None, &mut batch);
        let kinds: Vec<_> = batch
            .samples
            .iter()
            .map(|s| (s.kind.as_str().to_owned(), s.quality))
            .collect();
        assert_eq!(
            kinds,
            [
                ("rainfall_total".to_owned(), Quality::Ok),
                ("rain_tips".to_owned(), Quality::Ok),
                ("rain_gauge_uptime".to_owned(), Quality::Ok)
            ]
        );
        assert!(
            batch.samples.iter().all(|s| s.validate().is_valid()),
            "{:?}",
            batch.samples
        );
        assert_eq!(
            env.capabilities()[0].hardware.evidence,
            Some(Evidence::Detected)
        );
        bus.dead.push(0x1D);
        batch.samples.clear();
        env.sample(1, Some(&mut bus), None, &mut batch);
        assert!(
            batch
                .samples
                .iter()
                .all(|s| s.quality == Quality::Fault && s.value.is_none())
        );
    }

    fn sht_frame(t: u16, rh: u16) -> Vec<u8> {
        let [a, b] = t.to_be_bytes();
        let [c, d] = rh.to_be_bytes();
        vec![a, b, sht45::crc8(&[a, b]), c, d, sht45::crc8(&[c, d])]
    }

    #[test]
    fn sht45_crc_and_conversion_follow_the_datasheet() {
        // Sensirion's worked example: CRC(0xBEEF) = 0x92.
        assert_eq!(sht45::crc8(&[0xBE, 0xEF]), 0x92);
        let (t, rh) = sht45::decode(&sht_frame(0x6666, 0x8000).try_into().unwrap()).unwrap();
        assert!((t - 25.0).abs() < 0.01, "{t}");
        assert!((rh - 56.5).abs() < 0.01, "{rh}");
        let (_, low) = sht45::decode(&sht_frame(0, 0).try_into().unwrap()).unwrap();
        assert_eq!(low, 0.0, "clamped, not negative");
        let mut bad: [u8; 6] = sht_frame(0x6666, 0x8000).try_into().unwrap();
        bad[1] ^= 1;
        assert!(sht45::decode(&bad).is_err());
    }

    #[test]
    fn veml7700_scales_corrects_and_flags_saturation() {
        assert!((veml7700::LUX_PER_COUNT - 0.5376).abs() < 1e-12);
        assert_eq!(veml7700::lux(0), Some(0.0));
        let lux = veml7700::lux(1000).unwrap();
        // 537.6 lux raw, corrected upward slightly.
        assert!(lux > 537.6 && lux < 565.0, "{lux}");
        assert_eq!(veml7700::lux(u16::MAX), None);
        assert_eq!(veml7700::CONFIG.to_le_bytes(), [0x00, 0x10]);
    }

    #[test]
    fn husb238_status_decodes_as_the_adafruit_library_reads_it() {
        // 15 V (code 4), 3 A (code 10), attached.
        let c = husb238::decode(0x4A, 0x40);
        assert_eq!((c.attached, c.pd, c.volts, c.amps), (true, true, 15.0, 3.0));
        // 20 V, 5 A.
        assert_eq!(husb238::decode(0x6F, 0x40).volts, 20.0);
        // Attached without PD: Type-C 5 V at 1.5 A.
        let c = husb238::decode(0x00, 0x45);
        assert_eq!((c.pd, c.volts, c.amps), (false, 5.0, 1.5));
        // Nothing attached.
        let c = husb238::decode(0x00, 0x00);
        assert_eq!((c.attached, c.volts, c.amps), (false, 0.0, 0.0));
    }

    #[test]
    fn husb238_is_sampled_read_only_and_marks_a_missing_contract() {
        /// Answers register reads and records every write.
        struct Sink {
            status: [u8; 2],
            writes: Vec<Vec<u8>>,
        }
        impl crate::ports::I2cBus for Sink {
            fn write(&mut self, _: u8, bytes: &[u8]) -> Result<(), SensorError> {
                self.writes.push(bytes.to_vec());
                Ok(())
            }
            fn write_read(
                &mut self,
                address: u8,
                bytes: &[u8],
                out: &mut [u8],
            ) -> Result<(), SensorError> {
                assert_eq!(address, husb238::ADDRESS);
                assert_eq!(bytes.len(), 1, "only a register pointer");
                out[0] = self.status[usize::from(bytes[0])];
                Ok(())
            }
            fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
                Ok(())
            }
            fn delay_ms(&mut self, _: u32) {}
        }
        let mut env = EnvSensors::new(Peripherals {
            husb238: true,
            ..Peripherals::default()
        });
        for (status, quality) in [
            ([0x4A, 0x40], Quality::Ok),
            ([0x00, 0x40], Quality::Suspect),
        ] {
            let mut bus = Sink {
                status,
                writes: Vec::new(),
            };
            let mut batch = TelemetryBatch {
                age_ms: None,
                batch_id: uuid::Uuid::nil(),
                samples: Vec::new(),
            };
            env.sample(0, Some(&mut bus), None, &mut batch);
            assert!(bus.writes.is_empty(), "the driver never writes");
            assert!(batch.samples.iter().all(|s| s.validate().is_valid()));
            assert_eq!(batch.samples.len(), 2);
            assert!(batch.samples.iter().all(|s| s.quality == quality));
            assert!(batch.samples.iter().all(|s| !s.kind.control_eligible()));
        }
    }

    fn batch() -> TelemetryBatch {
        TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: Vec::new(),
        }
    }

    fn values(batch: &TelemetryBatch) -> Vec<(String, String, Option<MeasurementValue>, Quality)> {
        batch
            .samples
            .iter()
            .map(|s| {
                (
                    s.sensor_id
                        .as_ref()
                        .map(|i| i.as_str().to_owned())
                        .unwrap_or_default(),
                    s.kind.as_str().to_owned(),
                    s.value,
                    s.quality,
                )
            })
            .collect()
    }

    fn nau_bus(raw: [u8; 3]) -> crate::fakes::FakeI2c {
        let mut bus = crate::fakes::FakeI2c::default();
        // Power-up ready and a conversion ready, calibration done, revision.
        bus.reply(nau7802::ADDRESS, 0x00, &[0b0010_1100]);
        bus.reply(nau7802::ADDRESS, 0x02, &[0x00]);
        bus.reply(nau7802::ADDRESS, 0x1F, &[0x0F]);
        bus.reply(nau7802::ADDRESS, 0x12, &raw);
        bus
    }

    #[test]
    fn nau7802_reports_raw_counts_only_and_powers_down() {
        let mut bus = nau_bus([0x01, 0x86, 0xA0]);
        let mut sc = ScaleConfig::new("scale");
        sc.low_power = true;
        let config = Peripherals {
            scale: Some(sc),
            ..Peripherals::default()
        };
        config.validate(&[], 2).unwrap();
        let mut sensors = EnvSensors::new(config);
        let caps = sensors.capabilities();
        assert_eq!(caps[0].sensor_id.as_str(), "scale-0");
        assert_eq!(caps[0].hardware.model.as_deref(), Some("nau7802"));
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        assert_eq!(
            values(&b)
                .into_iter()
                .map(|(_, k, v, q)| (k, v, q))
                .collect::<Vec<_>>(),
            [
                (
                    "scale_raw".to_owned(),
                    Some(MeasurementValue::Scalar(100_000.0)),
                    Quality::Ok
                ),
                (
                    "scale_spread".to_owned(),
                    Some(MeasurementValue::Scalar(0.0)),
                    Quality::Ok
                ),
            ]
        );
        let writes: Vec<Vec<u8>> = bus.writes.iter().map(|(_, w)| w.clone()).collect();
        assert_eq!(&writes[..2], &[vec![0x00, 0x01], vec![0x00, 0x02]]);
        assert!(writes.contains(&vec![0x01, 0b0010_1111]));
        assert!(writes.contains(&vec![0x1C, 0x00]), "PGA_CAP_EN stays off");
        assert!(
            writes.contains(&vec![0x02, 0x04]),
            "internal calibration, channel 1, 10 SPS"
        );
        // Low power: everything off after the burst, and a full start next time.
        assert_eq!(writes.last(), Some(&vec![0x00, 0x00]));
        bus.writes.clear();
        sensors.sample(0, Some(&mut bus), None, &mut batch());
        assert_eq!(
            bus.writes[0].1,
            vec![0x00, 0x01],
            "reset again after power-down"
        );
        // No answer: a fault sample, never a guessed value.
        let mut dead = crate::fakes::FakeI2c::default();
        dead.dead.push(nau7802::ADDRESS);
        let mut b = batch();
        sensors.sample(0, Some(&mut dead), None, &mut b);
        assert!(
            b.samples
                .iter()
                .all(|s| s.value.is_none() && s.quality == Quality::Fault)
        );
        // A reading at the rail is suspect: an overload, not a mass.
        bus.reply(nau7802::ADDRESS, 0x12, &[0x7F, 0xFF, 0xFF]);
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        assert_eq!(b.samples[0].quality, Quality::Suspect);
    }

    #[test]
    fn nau7802_channel_b_is_its_own_component_read_after_channel_a() {
        let mut bus = nau_bus([0xFF, 0xFE, 0x0C]);
        let mut sc = ScaleConfig::new("scale");
        sc.channel_b = Some("pot".into());
        let config = Peripherals {
            scale: Some(sc),
            ..Peripherals::default()
        };
        config.validate(&[], 2).unwrap();
        let mut sensors = EnvSensors::new(config);
        let ids: Vec<String> = sensors
            .capabilities()
            .iter()
            .map(|c| format!("{}@{}", c.sensor_id.as_str(), c.point.as_str()))
            .collect();
        assert_eq!(ids, ["scale-0@scale", "scale-1@pot"]);
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        let v = values(&b);
        assert_eq!(v[0].0, "scale-0");
        assert_eq!(v[2].0, "scale-1");
        assert_eq!(
            v[2].2,
            Some(MeasurementValue::Scalar(-500.0)),
            "negative counts kept"
        );
        let ctrl2: Vec<u8> = bus
            .writes
            .iter()
            .filter(|(_, w)| w[0] == 0x02)
            .map(|(_, w)| w[1])
            .collect();
        assert_eq!(
            ctrl2,
            [0x00, 0x04, 0x80, 0x84],
            "each channel calibrated when selected"
        );
        // The next pass starts on channel A again: calibrated again, once each.
        bus.writes.clear();
        sensors.sample(0, Some(&mut bus), None, &mut batch());
        let resets = bus
            .writes
            .iter()
            .filter(|(_, w)| w == &vec![0x00, 0x01])
            .count();
        assert_eq!(resets, 0, "configured once while powered");
        assert_eq!(bus.writes.iter().filter(|(_, w)| w[0] == 0x02).count(), 4);
        // A switched sensor rail cut the chip in sleep: PU_CTRL reads 0, so
        // the driver starts again instead of failing the first reading.
        bus.reply(nau7802::ADDRESS, 0x00, &[0x00]);
        bus.writes.clear();
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        assert_eq!(
            bus.writes[0].1,
            vec![0x00, 0x01],
            "reset after a power loss"
        );
    }

    #[test]
    fn kit0176_kits_share_the_bus_with_a_nau7802() {
        let mut bus = nau_bus([0x00, 0x00, 0x10]);
        for (address, value) in [
            (0x64, [0x12, 0x00, 0x01, 0x00]),
            (0x67, [0x12, 0xFF, 0xFF, 0x00]),
        ] {
            bus.reply(address, 0x66, &value);
            bus.reply(address, 0x69, &[if address == 0x67 { 1 } else { 0 }]);
        }
        let config = Peripherals {
            scale: Some(ScaleConfig::new("scale")),
            kit0176: vec![
                Kit0176Config {
                    address: 0x64,
                    point: "tank".into(),
                },
                Kit0176Config {
                    address: 0x67,
                    point: "catch".into(),
                },
            ],
            ..Peripherals::default()
        };
        config.validate(&[], 2).unwrap();
        let mut sensors = EnvSensors::new(config);
        let models: Vec<(String, Option<String>)> = sensors
            .capabilities()
            .iter()
            .map(|c| (c.sensor_id.as_str().to_owned(), c.hardware.model.clone()))
            .collect();
        assert_eq!(
            models,
            [
                ("scale-0".to_owned(), Some("nau7802".to_owned())),
                ("scale-64".to_owned(), Some("kit0176".to_owned())),
                ("scale-67".to_owned(), Some("kit0176".to_owned())),
            ]
        );
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        let v = values(&b);
        let get = |id: &str, kind: &str| {
            v.iter()
                .find(|(i, k, _, _)| i == id && k == kind)
                .map(|(_, _, v, q)| (*v, *q))
                .unwrap()
        };
        assert_eq!(
            get("scale-64", "scale_raw").0,
            Some(MeasurementValue::Scalar(256.0))
        );
        assert_eq!(
            get("scale-67", "scale_raw").0,
            Some(MeasurementValue::Scalar(-256.0))
        );
        assert_eq!(
            get("scale-67", "scale_event").0,
            Some(MeasurementValue::Scalar(1.0))
        );
        assert_eq!(
            get("scale-64", "scale_event").0,
            Some(MeasurementValue::Scalar(0.0))
        );
        // Each kit got its init command once, and no button command.
        let kit_writes: Vec<&(u8, Vec<u8>)> = bus
            .writes
            .iter()
            .filter(|(a, _)| (0x64..=0x67).contains(a))
            .collect();
        assert_eq!(
            kit_writes
                .iter()
                .filter(|(_, w)| w == &vec![0x70, 0x65])
                .count(),
            2
        );
        assert!(
            kit_writes
                .iter()
                .all(|(_, w)| !(0x71..=0x74).contains(&w[0]))
        );
        // A kit that stops answering faults alone; it is started again.
        bus.dead.push(0x67);
        let mut b = batch();
        sensors.sample(0, Some(&mut bus), None, &mut b);
        assert!(
            values(&b)
                .iter()
                .filter(|(i, ..)| i == "scale-67")
                .all(|(.., q)| *q == Quality::Fault)
        );
        assert!(
            values(&b)
                .iter()
                .filter(|(i, ..)| i == "scale-64")
                .all(|(.., q)| *q == Quality::Ok)
        );
        bus.dead.clear();
        bus.writes.clear();
        sensors.sample(0, Some(&mut bus), None, &mut batch());
        assert!(
            bus.writes.contains(&(0x67, vec![0x70, 0x65])),
            "restarted after the fault"
        );
    }

    #[test]
    fn scale_addresses_settings_and_remote_set_up_are_checked() {
        let kit = |a: u8| Kit0176Config {
            address: a,
            point: "scale".into(),
        };
        for (config, why) in [
            (
                Peripherals {
                    kit0176: vec![kit(0x64), kit(0x64)],
                    ..Peripherals::default()
                },
                "same address twice",
            ),
            (
                Peripherals {
                    kit0176: vec![kit(0x2A)],
                    ..Peripherals::default()
                },
                "not a kit address",
            ),
            (
                Peripherals {
                    scale: Some(ScaleConfig {
                        gain: Some(3),
                        ..ScaleConfig::new("scale")
                    }),
                    ..Peripherals::default()
                },
                "gain",
            ),
            (
                Peripherals {
                    scale: Some(ScaleConfig {
                        ldo_mv: Some(4500),
                        ..ScaleConfig::new("scale")
                    }),
                    ..Peripherals::default()
                },
                "excitation above DVDD",
            ),
        ] {
            assert!(config.validate(&[], 2).is_err(), "{why}");
        }
        // Remote set-up from the Hub, as the M13-057 plan sends it.
        let remote = rhizo_mqtt_contract::payload::PeripheralConfig {
            scale: Some(true),
            scale_channel_b: Some(true),
            scale_rate: Some(80),
            kit0176: Some([0x65, 0, 0, 0]),
            ..Default::default()
        };
        let next = Peripherals::default().with_remote(&remote, &[], 2).unwrap();
        let sc = next.scale.clone().unwrap();
        assert_eq!(
            (
                sc.channel_b.as_deref(),
                sc.settings().rate,
                sc.settings().gain
            ),
            (Some("scale-b"), 80, 128)
        );
        assert_eq!(
            next.kit0176,
            vec![Kit0176Config {
                address: 0x65,
                point: "scale-65".into()
            }]
        );
        assert!(next.needs_i2c());
        // A conflicting remote block changes nothing.
        let twice = rhizo_mqtt_contract::payload::PeripheralConfig {
            kit0176: Some([0x65, 0x65, 0, 0]),
            ..Default::default()
        };
        assert!(next.with_remote(&twice, &[], 2).is_err());
        let off = rhizo_mqtt_contract::payload::PeripheralConfig {
            scale: Some(false),
            kit0176: Some([0; 4]),
            ..Default::default()
        };
        let cleared = next.with_remote(&off, &[], 2).unwrap();
        assert!(cleared.scale.is_none() && cleared.kit0176.is_empty());
        // A configuration stored before the new fields reads as before.
        let stored: Peripherals =
            serde_json::from_str(r#"{"scale":{"point":"scale","low_power":true}}"#).unwrap();
        let sc = stored.scale.clone().unwrap();
        assert_eq!(
            (sc.low_power, sc.settings(), sc.channel_b),
            (true, nau7802::Settings::default(), None)
        );
        assert!(stored.kit0176.is_empty());
        assert_eq!(
            serde_json::to_string(&stored.scale).unwrap(),
            r#"{"point":"scale","low_power":true}"#
        );
    }

    #[test]
    fn ina260_lsbs_and_sign_follow_the_datasheet() {
        let (v, a, w) = ina260::decode(624, 19200, 1870);
        assert!((a - 0.78).abs() < 1e-9 && (v - 24.0).abs() < 1e-9 && (w - 18.7).abs() < 1e-9);
        let (_, reverse, _) = ina260::decode((-8i16) as u16, 0, 0);
        assert!((reverse + 0.01).abs() < 1e-9);
    }

    #[test]
    fn sen0641_frames_match_the_wiki_example() {
        // DFRobot's example request: 01 03 00 00 00 01 84 0A.
        assert_eq!(
            sen0641::request(1),
            [0x01, 0x03, 0x00, 0x00, 0x00, 0x01, 0x84, 0x0A]
        );
        let mut reply = vec![0x0A, 0x03, 0x02, 0x00, 0x64];
        reply.extend(crate::sensors::crc16(&reply).to_le_bytes());
        assert_eq!(sen0641::decode(10, &reply), Ok(100));
        assert!(sen0641::decode(11, &reply).is_err());
        let mut corrupt = reply.clone();
        corrupt[4] ^= 1;
        assert!(sen0641::decode(10, &corrupt).is_err());
        assert!(sen0641::decode(10, &reply[..6]).is_err());
    }

    #[test]
    fn validation_rejects_address_conflicts() {
        let ok = Peripherals {
            sht45: true,
            ina260: vec![
                PowerMonitor {
                    address: 0x40,
                    point: "light-1".into(),
                },
                PowerMonitor {
                    address: 0x41,
                    point: "light-2".into(),
                },
            ],
            par: Some(10),
            lights: vec![
                LightChannel {
                    channel: 1,
                    ..LightChannel::default()
                },
                LightChannel {
                    channel: 2,
                    dimming: true,
                    ..LightChannel::default()
                },
            ],
            ..Peripherals::default()
        };
        assert_eq!(ok.validate(&[1, 2, 3], 2), Ok(()));
        let mut bad = ok.clone();
        bad.ina260[1].address = 0x44;
        assert!(bad.validate(&[], 2).is_err(), "0x44 is the sht45");
        let mut bad = ok.clone();
        bad.ina260[1].address = 0x40;
        assert!(bad.validate(&[], 2).is_err(), "duplicate ina260");
        assert!(ok.validate(&[10], 2).is_err(), "par shares a soil address");
        assert!(ok.validate(&[], 1).is_err(), "board has one light");
        assert_eq!(Peripherals::default().validate(&[1], 0), Ok(()));
        assert!(!Peripherals::default().needs_i2c());
    }

    #[test]
    fn configured_sensors_sample_and_failures_are_fault_samples() {
        let config = Peripherals {
            sht45: true,
            veml7700: true,
            ina260: vec![
                PowerMonitor {
                    address: 0x40,
                    point: "light-1".into(),
                },
                PowerMonitor {
                    address: 0x41,
                    point: "light-2".into(),
                },
            ],
            par: Some(10),
            ..Peripherals::default()
        };
        let mut env = EnvSensors::new(config);
        assert_eq!(env.capabilities().len(), 5);
        let mut bus = FakeBus::default();
        bus.reads.insert(0x44, sht_frame(0x6666, 0x8000));
        bus.registers
            .insert((0x10, 0x04), 1000u16.to_le_bytes().to_vec());
        for (reg, value) in [
            (0xFE, 0x5449u16),
            (0xFF, 0x2270),
            (0x01, 624),
            (0x02, 19200),
            (0x03, 1870),
        ] {
            bus.registers
                .insert((0x40, reg), value.to_be_bytes().to_vec());
        }
        bus.dead.push(0x41);
        let mut modbus: Box<crate::sensors::Exchange> = Box::new(|request, out| {
            assert_eq!(request[0], 10);
            let mut reply = vec![10, 3, 2, 0x01, 0x9A];
            reply.extend(crate::sensors::crc16(&reply).to_le_bytes());
            out[..7].copy_from_slice(&reply);
            Ok(7)
        });
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: vec![],
        };
        env.sample(0, Some(&mut bus), Some(&mut *modbus), &mut batch);
        assert!(batch.validate().is_ok());
        for s in &batch.samples {
            assert!(s.validate().is_valid(), "{} invalid", s.kind.as_str());
        }
        let value = |kind: &str, point: &str| {
            batch
                .samples
                .iter()
                .find(|s| s.kind.as_str() == kind && s.point.as_str() == point)
                .map(|s| (s.value, s.quality))
        };
        assert_eq!(
            value("ppfd", "canopy"),
            Some((Some(MeasurementValue::Scalar(410.0)), Quality::Ok))
        );
        assert!(
            matches!(value("load_current", "light-1"), Some((Some(MeasurementValue::Scalar(a)), Quality::Ok)) if (a - 0.78).abs() < 1e-9)
        );
        assert_eq!(value("load_power", "light-2"), Some((None, Quality::Fault)));
        assert!(
            bus.writes.contains(&(0x40, vec![0x00, 0x65, 0x27])),
            "configured once"
        );
        assert!(bus.writes.contains(&(0x10, vec![0x00, 0x00, 0x10])));
        let caps = env.capabilities();
        assert!(
            caps.iter()
                .find(|c| c.sensor_id.as_str() == "power-41")
                .is_some_and(|c| !c.present && c.errors == 1)
        );
        assert!(
            caps.iter()
                .find(|c| c.sensor_id.as_str() == "air-0")
                .is_some_and(|c| c.healthy)
        );

        // No bus at all: every I2C sensor faults, the PAR sensor still reads.
        let mut batch = TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: vec![],
        };
        env.sample(0, None, Some(&mut *modbus), &mut batch);
        assert_eq!(
            batch
                .samples
                .iter()
                .filter(|s| s.quality == Quality::Fault)
                .count(),
            9
        );
    }

    #[test]
    fn only_known_addresses_are_probed_and_answers_are_reported() {
        struct Bus(Vec<u8>, Vec<u8>);
        impl crate::ports::I2cBus for Bus {
            fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
                assert!(bytes.is_empty(), "a probe writes no bytes");
                self.1.push(address);
                if self.0.contains(&address) {
                    Ok(())
                } else {
                    Err(SensorError::ReadFailed)
                }
            }
            fn write_read(&mut self, _: u8, _: &[u8], _: &mut [u8]) -> Result<(), SensorError> {
                panic!("a probe reads nothing")
            }
            fn read(&mut self, _: u8, _: &mut [u8]) -> Result<(), SensorError> {
                panic!("a probe reads nothing")
            }
            fn delay_ms(&mut self, _: u32) {}
        }
        let mut bus = Bus(vec![0x44, 0x3C, 0x77], Vec::new());
        assert_eq!(super::probe_known(&mut bus), [0x3C, 0x44]);
        assert!(
            !bus.1.contains(&0x77),
            "never an address the catalog does not know"
        );
    }
}
