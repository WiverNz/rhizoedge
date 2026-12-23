//! DFRobot SEN0575 tipping-bucket rain gauge (PRD 190, M13-041).
//!
//! The gauge counts bucket tips. It never reports "it is raining": it reports
//! how much water its bucket has emptied since its own counter started. This
//! driver therefore publishes two counters, `rainfall_total` (mm) and
//! `rain_tips`, and the Hub turns differences between readings into rain. A
//! smaller value than last time is a restarted counter, never negative rain,
//! and the first reading after a boot is a baseline, never new rain.
//!
//! Protocol, from DFRobot's MIT-licensed `DFRobot_RainfallSensor` library and
//! wiki (read 2026-12-23; no code copied, values re-derived here):
//!
//! - I2C address **0x1D**, fixed: one gauge per I2C bus.
//! - Registers are byte addressed, little-endian: PID/VID block 0x00 (4 bytes),
//!   firmware version 0x0A (2), rainfall over the last N hours 0x0C (4),
//!   cumulative rainfall 0x10 (4, 1/10000 mm), tips 0x14 (4), working time
//!   0x18 (2, minutes), hour window 0x26 (1, write), mm per tip 0x28 (2, write,
//!   1/10000 mm).
//! - Identity: VID 0x3343, PID 0x100C0, packed as the library unpacks them.
//! - UART mode is Modbus RTU at device address 0xC0 with the same values in
//!   16-bit input registers 0x0000-0x000C and holding registers 0x0006 (hours)
//!   and 0x0007 (mm per tip). **The function codes (0x04, 0x06) are the Modbus
//!   standard and were not confirmed from DFRobot's RTU library.** UART frames
//!   are provided and tested, but no board wires the gauge's UART: the soil bus
//!   is RS485 and the gauge is 3.3 V TTL.
//! - The library writes, then waits 100 ms on I2C (30 ms on UART) although its
//!   comments say 12 ms. This driver waits 100 ms.
//! - The wiki states 0.28 mm resolution, the library's default is 0.2794 mm
//!   (0.011 in, the usual tipping-bucket size). This driver keeps whatever
//!   the gauge holds unless a calibration is provisioned, and refuses zero.
#[allow(unused_imports)]
use crate::prelude::*;

use crate::ports::{I2cBus, SensorError};
use serde::{Deserialize, Serialize};

/// The register map and transactions.
pub mod sen0575 {
    use crate::ports::{I2cBus, SensorError};

    /// Fixed I2C address.
    pub const ADDRESS: u8 = 0x1D;
    /// Expected vendor id.
    pub const VID: u16 = 0x3343;
    /// Expected product id (17 bits).
    pub const PID: u32 = 0x100C0;
    /// Modbus device address in UART mode.
    pub const MODBUS_ADDRESS: u8 = 0xC0;
    /// The library's default bucket size, 1/10000 mm.
    pub const DEFAULT_TIP: u16 = 2794;
    /// Smallest calibration accepted, 1/10000 mm (0.1 mm).
    pub const MIN_TIP: u16 = 1000;
    /// Largest calibration accepted, 1/10000 mm (1.0 mm). The register holds
    /// up to 6.5535 mm, which no gauge of this size has.
    pub const MAX_TIP: u16 = 10_000;

    const REG_IDS: u8 = 0x00;
    const REG_VERSION: u8 = 0x0A;
    const REG_WINDOW_RAIN: u8 = 0x0C;
    const REG_TOTAL: u8 = 0x10;
    const REG_TIPS: u8 = 0x14;
    const REG_UPTIME: u8 = 0x18;
    const REG_HOURS: u8 = 0x26;
    const REG_TIP: u8 = 0x28;

    /// `(pid, vid)` from the 4-byte identity block.
    #[must_use]
    pub fn decode_ids(b: &[u8; 4]) -> (u32, u16) {
        let pid = u32::from(b[0]) | (u32::from(b[1]) << 8) | (u32::from(b[3] & 0xC0) << 10);
        let vid = u16::from(b[2]) | (u16::from(b[3] & 0x3F) << 8);
        (pid, vid)
    }

    /// The firmware version as `a.b.c.d`, one nibble each.
    #[must_use]
    pub fn version_text(raw: u16) -> [u8; 4] {
        [
            (raw >> 12) as u8,
            ((raw >> 8) & 0xF) as u8,
            ((raw >> 4) & 0xF) as u8,
            (raw & 0xF) as u8,
        ]
    }

    /// A calibration in mm as the register value, rounded, or `None` when it
    /// is zero, negative, not finite or outside 0.1-1.0 mm.
    #[must_use]
    pub fn tip_register(mm: f32) -> Option<u16> {
        if !mm.is_finite() {
            return None;
        }
        let raw = mm * 10_000.0 + 0.5;
        if !(f32::from(MIN_TIP)..=f32::from(MAX_TIP) + 0.5).contains(&raw) {
            return None;
        }
        Some(raw as u16)
    }

    fn read<const N: usize>(bus: &mut dyn I2cBus, reg: u8) -> Result<[u8; N], SensorError> {
        let mut out = [0u8; N];
        bus.write_read(ADDRESS, &[reg], &mut out)?;
        Ok(out)
    }

    /// Reads and checks the identity. Another device at 0x1D is `NotPresent`.
    pub fn identify(bus: &mut dyn I2cBus) -> Result<u16, SensorError> {
        let (pid, vid) = decode_ids(&read::<4>(bus, REG_IDS)?);
        if pid != PID || vid != VID {
            return Err(SensorError::NotPresent);
        }
        Ok(u16::from_le_bytes(read::<2>(bus, REG_VERSION)?))
    }

    /// One reading of the counters.
    pub fn counters(bus: &mut dyn I2cBus) -> Result<Counters, SensorError> {
        Ok(Counters {
            total_raw: u32::from_le_bytes(read::<4>(bus, REG_TOTAL)?),
            tips: u32::from_le_bytes(read::<4>(bus, REG_TIPS)?),
            uptime_minutes: u16::from_le_bytes(read::<2>(bus, REG_UPTIME)?),
        })
    }

    /// Rainfall over the last `hours` (1-24), 1/10000 mm.
    pub fn over_hours(bus: &mut dyn I2cBus, hours: u8) -> Result<u32, SensorError> {
        if !(1..=24).contains(&hours) {
            return Err(SensorError::ReadFailed);
        }
        bus.write(ADDRESS, &[REG_HOURS, hours])?;
        bus.delay_ms(100);
        Ok(u32::from_le_bytes(read::<4>(bus, REG_WINDOW_RAIN)?))
    }

    /// Writes the bucket size. Refuses anything [`tip_register`] refuses.
    pub fn set_tip(bus: &mut dyn I2cBus, raw: u16) -> Result<(), SensorError> {
        if !(MIN_TIP..=MAX_TIP).contains(&raw) {
            return Err(SensorError::ReadFailed);
        }
        let [lsb, msb] = raw.to_le_bytes();
        bus.write(ADDRESS, &[REG_TIP, lsb, msb])?;
        bus.delay_ms(100);
        Ok(())
    }

    /// Raw counter values.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
    pub struct Counters {
        /// Cumulative rainfall, 1/10000 mm.
        pub total_raw: u32,
        /// Bucket tips.
        pub tips: u32,
        /// Working time, minutes; wraps after about 45 days.
        pub uptime_minutes: u16,
    }

    impl Counters {
        /// Cumulative rainfall, mm.
        #[must_use]
        pub fn total_mm(&self) -> f64 {
            f64::from(self.total_raw) / 10_000.0
        }
    }

    /// Modbus RTU frames for UART mode.
    pub mod modbus {
        use crate::sensors::crc16;

        /// Input register: cumulative rainfall, low word (high word follows).
        pub const INPUT_TOTAL_LOW: u16 = 0x0008;
        /// Input register: tips, low word.
        pub const INPUT_TIPS_LOW: u16 = 0x000A;
        /// Holding register: bucket size.
        pub const HOLDING_TIP: u16 = 0x0007;

        fn framed(body: [u8; 6]) -> [u8; 8] {
            let mut frame = [0u8; 8];
            frame[..6].copy_from_slice(&body);
            frame[6..].copy_from_slice(&crc16(&body).to_le_bytes());
            frame
        }

        /// Reads `count` input registers from `reg` (function 0x04).
        #[must_use]
        pub fn read_input(reg: u16, count: u16) -> [u8; 8] {
            let [rh, rl] = reg.to_be_bytes();
            let [ch, cl] = count.to_be_bytes();
            framed([super::MODBUS_ADDRESS, 0x04, rh, rl, ch, cl])
        }

        /// Writes one holding register (function 0x06).
        #[must_use]
        pub fn write_holding(reg: u16, value: u16) -> [u8; 8] {
            let [rh, rl] = reg.to_be_bytes();
            let [vh, vl] = value.to_be_bytes();
            framed([super::MODBUS_ADDRESS, 0x06, rh, rl, vh, vl])
        }

        /// A 32-bit value from a two-register reply, low word first as the
        /// gauge orders them.
        #[must_use]
        pub fn decode_u32(frame: &[u8]) -> Option<u32> {
            if frame.len() != 9
                || frame[0] != super::MODBUS_ADDRESS
                || frame[1] != 0x04
                || frame[2] != 4
                || crc16(&frame[..7]) != u16::from_le_bytes([frame[7], frame[8]])
            {
                return None;
            }
            let low = u32::from(u16::from_be_bytes([frame[3], frame[4]]));
            let high = u32::from(u16::from_be_bytes([frame[5], frame[6]]));
            Some((high << 16) | low)
        }
    }
}

/// Provisioned gauge settings. Absent: no gauge.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RainConfig {
    /// Bucket size to write, 1/10000 mm. Absent: keep what the gauge holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tip_raw: Option<u16>,
    /// Whether this Node's own offline watering waits after rain. Only for a
    /// Node whose plant really is in the rain; off by default.
    #[serde(default)]
    pub defer_offline: bool,
    /// Pause after the last tip, minutes, for `defer_offline`. Absent: 120.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pause_minutes: Option<u16>,
}

impl RainConfig {
    /// Longest one offline deferral may last, whatever the gauge says: 24 h.
    pub const MAX_DEFER_MS: u64 = 24 * 3_600_000;
    /// Default pause after the last tip.
    pub const PAUSE_MINUTES: u16 = 120;

    /// Rejects an out-of-range calibration or pause.
    pub fn validate(&self) -> Result<(), &'static str> {
        if let Some(raw) = self.tip_raw
            && !(sen0575::MIN_TIP..=sen0575::MAX_TIP).contains(&raw)
        {
            return Err("rain tip must be 0.1..=1.0 mm");
        }
        if let Some(m) = self.pause_minutes
            && !(10..=1440).contains(&m)
        {
            return Err("rain pause must be 10..=1440 minutes");
        }
        Ok(())
    }
}

/// What one sample of the gauge produced.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct RainSample {
    /// Cumulative rainfall, mm.
    pub total_mm: f64,
    /// The gauge's working time, minutes.
    pub uptime_minutes: u16,
    /// Bucket tips.
    pub tips: u32,
    /// The counter is smaller than last time: the gauge restarted.
    pub restarted: bool,
}

/// One gauge's runtime state. Lives in RAM: after a Node restart the first
/// reading is a new baseline, so old water is never counted again.
#[derive(Clone, Debug, Default)]
pub struct RainGauge {
    config: RainConfig,
    identified: bool,
    version: Option<u16>,
    last_tips: Option<u32>,
    last_tip_ms: Option<u64>,
    episode_start_ms: Option<u64>,
    first_reading_ms: Option<u64>,
    restarts: u32,
}

impl RainGauge {
    /// A gauge that has not been read yet.
    #[must_use]
    pub fn new(config: RainConfig) -> Self {
        Self {
            config,
            ..Self::default()
        }
    }

    /// Identifies on first contact, writes a provisioned calibration once,
    /// then reads the counters. `now_ms` is the monotonic clock.
    pub fn sample(&mut self, bus: &mut dyn I2cBus, now_ms: u64) -> Result<RainSample, SensorError> {
        if !self.identified {
            self.version = Some(sen0575::identify(bus)?);
            if let Some(raw) = self.config.tip_raw {
                sen0575::set_tip(bus, raw)?;
            }
            self.identified = true;
        }
        let counters = sen0575::counters(bus).inspect_err(|_| self.identified = false)?;
        Ok(self.observe(counters, now_ms))
    }

    /// Folds one reading into the state. Pure, for the simulator and tests.
    pub fn observe(&mut self, c: sen0575::Counters, now_ms: u64) -> RainSample {
        self.first_reading_ms.get_or_insert(now_ms);
        let restarted = self.last_tips.is_some_and(|last| c.tips < last);
        if restarted {
            self.restarts = self.restarts.saturating_add(1);
        } else if self.last_tips.is_some_and(|last| c.tips > last) {
            let gap = RainConfig::MAX_DEFER_MS.min(self.pause_ms());
            if self
                .last_tip_ms
                .is_none_or(|t| now_ms.saturating_sub(t) > gap)
            {
                self.episode_start_ms = Some(now_ms);
            }
            self.last_tip_ms = Some(now_ms);
        }
        self.last_tips = Some(c.tips);
        RainSample {
            total_mm: c.total_mm(),
            uptime_minutes: c.uptime_minutes,
            tips: c.tips,
            restarted,
        }
    }

    fn pause_ms(&self) -> u64 {
        u64::from(
            self.config
                .pause_minutes
                .unwrap_or(RainConfig::PAUSE_MINUTES),
        ) * 60_000
    }

    /// Whether this Node's offline watering should wait now. Only with
    /// `defer_offline`, only after a tip this boot has seen, only for the pause
    /// after it, and never more than 24 h after the rain began: a stuck or
    /// chattering gauge cannot hold watering forever.
    #[must_use]
    pub fn defers_offline(&self, now_ms: u64) -> bool {
        if !self.config.defer_offline {
            return false;
        }
        let (Some(last), Some(start)) = (self.last_tip_ms, self.episode_start_ms) else {
            return false;
        };
        now_ms.saturating_sub(last) < self.pause_ms()
            && now_ms.saturating_sub(start) < RainConfig::MAX_DEFER_MS
    }

    /// Whether this boot has watched the gauge for a whole pause without a
    /// tip. Only then may a persisted postponement be forgotten: a reboot in
    /// the middle of rain must not start the 24-hour limit again.
    #[must_use]
    pub fn dry_for_a_pause(&self, now_ms: u64) -> bool {
        let since = self.last_tip_ms.or(self.first_reading_ms);
        since.is_some_and(|t| now_ms.saturating_sub(t) >= self.pause_ms())
    }

    /// The firmware version read at identification.
    #[must_use]
    pub const fn version(&self) -> Option<u16> {
        self.version
    }

    /// How many counter restarts this boot has seen.
    #[must_use]
    pub const fn restarts(&self) -> u32 {
        self.restarts
    }
}

/// Whether offline watering waits now, across reboots (PRD 190 F-190-09).
///
/// `defers` is the gauge's own answer for this boot, `dry` whether this boot
/// has seen a whole pause without a tip, `wall_ms` the synchronised clock.
/// The start of the postponement is kept in `since` (persisted state), so a
/// reboot cannot restart the 24-hour limit, and it is forgotten only after a
/// pause without rain. Without a synchronised clock nothing is postponed.
/// Returns whether to wait and whether `since` changed (store it).
pub fn offline_hold(
    since: &mut Option<i64>,
    defers: bool,
    dry: bool,
    wall_ms: Option<i64>,
) -> (bool, bool) {
    let limit = RainConfig::MAX_DEFER_MS as i64;
    if dry && !defers {
        return (false, since.take().is_some());
    }
    let Some(now) = wall_ms else {
        return (false, false);
    };
    if !defers {
        return (false, false);
    }
    match *since {
        None => {
            *since = Some(now);
            (true, true)
        }
        // A clock that went backwards past the start: keep the start, wait
        // no longer than the limit from it.
        Some(start) => (now >= start && now - start < limit, false),
    }
}

#[cfg(test)]
mod tests {
    use super::sen0575::{self, Counters, modbus};
    use super::*;
    use crate::fakes::FakeI2c;

    #[test]
    fn identity_unpacks_as_the_library_does() {
        // PID 0x100C0: low bytes C0 01, bit 16 in the top bits of byte 3.
        // VID 0x3343: low byte 43, 0x33 in the low six bits of byte 3.
        let block = [0xC0, 0x00, 0x43, 0x40 | 0x33];
        assert_eq!(sen0575::decode_ids(&block), (0x100C0, 0x3343));
        assert_eq!(sen0575::version_text(0x1023), [1, 0, 2, 3]);
    }

    #[test]
    fn calibration_is_rounded_and_never_zero() {
        assert_eq!(sen0575::tip_register(0.2794), Some(2794));
        assert_eq!(sen0575::tip_register(0.28), Some(2800));
        for bad in [0.0, -0.28, 0.05, 1.2, f32::NAN, f32::INFINITY] {
            assert_eq!(sen0575::tip_register(bad), None, "{bad}");
        }
        assert!(
            RainConfig {
                tip_raw: Some(0),
                ..RainConfig::default()
            }
            .validate()
            .is_err()
        );
        let mut bus = FakeI2c::default();
        assert!(sen0575::set_tip(&mut bus, 0).is_err());
        assert!(bus.writes.is_empty(), "a zero calibration is never written");
        sen0575::set_tip(&mut bus, 2794).expect("write");
        assert_eq!(bus.writes, vec![(0x1D, vec![0x28, 0xEA, 0x0A])]);
    }

    #[test]
    fn a_reading_is_identified_then_decoded() {
        let mut bus = FakeI2c::default();
        bus.reply(0x1D, 0x00, &[0xC0, 0x00, 0x43, 0x73]);
        bus.reply(0x1D, 0x0A, &[0x10, 0x01]);
        bus.reply(0x1D, 0x10, &27_940u32.to_le_bytes());
        bus.reply(0x1D, 0x14, &10u32.to_le_bytes());
        bus.reply(0x1D, 0x18, &90u16.to_le_bytes());
        let mut gauge = RainGauge::new(RainConfig::default());
        let s = gauge.sample(&mut bus, 0).expect("sample");
        assert!((s.total_mm - 2.794).abs() < 1e-9);
        assert_eq!((s.tips, s.restarted), (10, false));
        assert_eq!(gauge.version(), Some(0x0110));
    }

    #[test]
    fn another_device_at_the_address_is_not_a_gauge() {
        let mut bus = FakeI2c::default();
        bus.reply(0x1D, 0x00, &[1, 2, 3, 4]);
        let mut gauge = RainGauge::new(RainConfig::default());
        assert_eq!(gauge.sample(&mut bus, 0), Err(SensorError::NotPresent));
    }

    fn c(tips: u32) -> Counters {
        Counters {
            total_raw: tips * 2794,
            tips,
            uptime_minutes: 0,
        }
    }

    #[test]
    fn the_first_reading_is_a_baseline_and_a_restart_is_not_rain() {
        let config = RainConfig {
            defer_offline: true,
            ..RainConfig::default()
        };
        let mut gauge = RainGauge::new(config);
        // A boot with 500 old tips in the counter: not rain.
        gauge.observe(c(500), 0);
        assert!(!gauge.defers_offline(1000));
        // The gauge restarts: smaller counter, flagged, still not rain.
        let s = gauge.observe(c(0), 60_000);
        assert!(s.restarted);
        assert_eq!(gauge.restarts(), 1);
        assert!(!gauge.defers_offline(61_000));
        // A real tip.
        gauge.observe(c(1), 120_000);
        assert!(gauge.defers_offline(121_000));
    }

    #[test]
    fn offline_deferral_ends_after_the_pause_and_after_a_day_at_most() {
        let config = RainConfig {
            defer_offline: true,
            pause_minutes: Some(60),
            ..RainConfig::default()
        };
        let mut gauge = RainGauge::new(config);
        gauge.observe(c(0), 0);
        gauge.observe(c(1), 1_000);
        assert!(gauge.defers_offline(1_000 + 59 * 60_000));
        assert!(!gauge.defers_offline(1_000 + 61 * 60_000));
        // A gauge that tips every 10 minutes for two days.
        let mut gauge = RainGauge::new(config);
        gauge.observe(c(0), 0);
        let mut t = 0;
        for tips in 1..=288 {
            t = u64::from(tips) * 600_000;
            gauge.observe(c(tips), t);
            // The rain began with the first tip, at 10 minutes.
            if t - 600_000 >= RainConfig::MAX_DEFER_MS {
                assert!(!gauge.defers_offline(t), "held past 24 h at {t}");
            }
        }
        assert!(t > RainConfig::MAX_DEFER_MS);
        // Without the flag nothing is deferred.
        let mut gauge = RainGauge::new(RainConfig::default());
        gauge.observe(c(0), 0);
        gauge.observe(c(1), 1);
        assert!(!gauge.defers_offline(2));
    }

    #[test]
    fn a_reboot_does_not_restart_the_offline_limit() {
        let day = RainConfig::MAX_DEFER_MS as i64;
        let mut since = None;
        assert_eq!(
            offline_hold(&mut since, true, false, Some(1_000)),
            (true, true)
        );
        // Reboot: RAM is gone, the persisted start is not. No tip seen yet and
        // no whole dry pause either: the start stays.
        assert_eq!(
            offline_hold(&mut since, false, false, Some(2_000)),
            (false, false)
        );
        assert_eq!(since, Some(1_000));
        // Rain goes on after the reboot, past the day: watering decides again.
        assert_eq!(
            offline_hold(&mut since, true, false, Some(1_000 + day - 1)),
            (true, false)
        );
        assert_eq!(
            offline_hold(&mut since, true, false, Some(1_000 + day)),
            (false, false)
        );
        // No clock: nothing postponed, start kept.
        assert_eq!(offline_hold(&mut since, true, false, None), (false, false));
        // A clock jump backwards cannot extend it.
        assert_eq!(
            offline_hold(&mut since, true, false, Some(0)),
            (false, false)
        );
        // A whole dry pause watched by this boot forgets it.
        assert_eq!(
            offline_hold(&mut since, false, true, Some(1_000 + 2 * day)),
            (false, true)
        );
        assert_eq!(since, None);
    }

    #[test]
    fn modbus_frames_round_trip() {
        let request = modbus::read_input(modbus::INPUT_TIPS_LOW, 2);
        assert_eq!(&request[..6], &[0xC0, 0x04, 0x00, 0x0A, 0x00, 0x02]);
        let write = modbus::write_holding(modbus::HOLDING_TIP, sen0575::DEFAULT_TIP);
        assert_eq!(&write[..6], &[0xC0, 0x06, 0x00, 0x07, 0x0A, 0xEA]);
        let mut reply = vec![0xC0, 0x04, 4, 0x00, 0x05, 0x00, 0x01];
        let crc = crate::sensors::crc16(&reply).to_le_bytes();
        reply.extend_from_slice(&crc);
        assert_eq!(modbus::decode_u32(&reply), Some(0x0001_0005));
        reply[3] ^= 1;
        assert_eq!(modbus::decode_u32(&reply), None);
    }
}
