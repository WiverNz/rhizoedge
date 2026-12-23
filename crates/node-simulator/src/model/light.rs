//! Grow lights, daylight and the light they put on the canopy.
//!
//! Each channel holds an output level for a lease. When the lease runs out the
//! channel turns off, exactly as the firmware does, so a light never stays on
//! because the Hub stopped renewing it. The Node's own limits are the shared
//! [`rhizo_policy::light::LightGuard`] with the compiled ceilings, so the
//! simulator is never more permissive than firmware.
//!
//! The optical figures are simulation constants, not measurements: the full
//! output PPFD is the COP20FS datasheet's average at 15 cm (238 µmol/m²/s), and
//! the lux figure is a fixed ratio for a white LED. Lux and PPFD are different
//! quantities with different spectral weighting. This model only keeps both
//! moving together, it does not convert one into the other.

use rhizo_policy::light::{GuardRefusal, LightGuard, LightLimits};
use std::collections::BTreeMap;

/// Canopy PPFD from one lamp at full output, µmol/m²/s (COP20FS datasheet).
pub const PPFD_AT_FULL: f64 = 238.0;
/// Illustrative lux per µmol/m²/s for a white LED. Simulation only.
pub const LUX_PER_PPFD: f64 = 70.0;
/// Supply voltage of a lamp channel (COM20).
pub const SUPPLY_VOLTS: f64 = 24.0;
/// Lamp current at full output (COP20FS datasheet).
pub const FULL_AMPS: f64 = 0.78;

#[derive(Clone, Debug, PartialEq, Eq)]
struct Channel {
    output: u8,
    remaining_ms: u64,
    guard: LightGuard,
    last_issued_ms: i64,
}

/// Faults of the light path, set from the fault catalogue.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LightFaults {
    /// LEDs dead: driven, 24 V present, no current, no light.
    pub lamp_dead: bool,
    /// Supply unplugged: no voltage, no current, no light.
    pub supply_off: bool,
    /// Sensors covered: they read 3 % of the light.
    pub sensor_covered: bool,
}

/// Every light channel, by actuator id, and the daylight around them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LightModel {
    channels: BTreeMap<String, Channel>,
    /// Monotonic time since boot.
    now_ms: u64,
    /// Peak natural PPFD at noon.
    pub daylight_peak: f64,
    /// Active faults.
    pub faults: LightFaults,
    /// The Node's wall time, set before each reading; `None` unsynchronised.
    pub wall_ms: Option<i64>,
}

impl LightModel {
    /// A model with daylight peaking at `daylight_peak` µmol/m²/s.
    #[must_use]
    pub fn with_daylight(daylight_peak: f64) -> Self {
        Self {
            daylight_peak,
            ..Self::default()
        }
    }

    /// Drives a channel at `output` percent for `lease_ms`, if the Node's
    /// limits allow it. A command not newer than the last applied one is
    /// refused as a replay.
    ///
    /// # Errors
    /// The local limit that refused it; the channel is then off.
    pub fn command(
        &mut self,
        actuator_id: &str,
        output: u8,
        lease_ms: u64,
        issued_ms: i64,
    ) -> Result<(), LightCommandRefusal> {
        let now = self.now_ms;
        let channel = self
            .channels
            .entry(actuator_id.to_owned())
            .or_insert_with(|| Channel {
                output: 0,
                remaining_ms: 0,
                // The boot is the last switch, as in firmware.
                guard: LightGuard::new(LightLimits::COMPILED, 0),
                last_issued_ms: i64::MIN,
            });
        if issued_ms <= channel.last_issued_ms {
            return Err(LightCommandRefusal::Replayed);
        }
        channel.last_issued_ms = issued_ms;
        let output = output.min(100);
        if let Err(limit) = channel.guard.request(output > 0, now) {
            channel.output = 0;
            channel.remaining_ms = 0;
            return Err(LightCommandRefusal::Limit(limit));
        }
        channel.output = output;
        channel.remaining_ms = if output == 0 { 0 } else { lease_ms };
        Ok(())
    }

    /// Advances leases and limits; an expired or limited channel turns off.
    pub fn step(&mut self, dt_ms: u64) {
        self.now_ms = self.now_ms.saturating_add(dt_ms);
        let now = self.now_ms;
        for channel in self.channels.values_mut() {
            channel.remaining_ms = channel.remaining_ms.saturating_sub(dt_ms);
            if channel.guard.tick(now).is_some() {
                channel.output = 0;
                channel.remaining_ms = 0;
            } else if channel.remaining_ms == 0 && channel.output > 0 {
                channel.output = 0;
                let _ = channel.guard.request(false, now);
            }
        }
    }

    /// The level a channel is driven at, as the Node reports it. Unknown
    /// channels are off.
    #[must_use]
    pub fn output(&self, actuator_id: &str) -> u8 {
        self.channels.get(actuator_id).map_or(0, |c| c.output)
    }

    fn emitting(&self) -> bool {
        !self.faults.lamp_dead && !self.faults.supply_off
    }

    /// Canopy PPFD from every channel.
    #[must_use]
    pub fn lamp_ppfd(&self) -> f64 {
        if !self.emitting() {
            return 0.0;
        }
        self.channels
            .values()
            .map(|c| f64::from(c.output) / 100.0 * PPFD_AT_FULL)
            .sum()
    }

    /// Natural PPFD at wall time `wall_ms`: a half sine from 07:00 to 19:00
    /// UTC under slow clouds.
    #[must_use]
    pub fn daylight_ppfd(&self, wall_ms: Option<i64>) -> f64 {
        let Some(wall) = wall_ms else { return 0.0 };
        let hour = (wall.rem_euclid(86_400_000)) as f64 / 3_600_000.0;
        if !(7.0..19.0).contains(&hour) {
            return 0.0;
        }
        let sun = ((hour - 7.0) / 12.0 * std::f64::consts::PI).sin();
        let clouds = 0.7 + 0.3 * (wall as f64 / 2_400_000.0).sin();
        self.daylight_peak * sun * clouds
    }

    /// What a light sensor at the canopy sees at [`Self::wall_ms`].
    #[must_use]
    pub fn sensed_ppfd(&self) -> f64 {
        let total = self.lamp_ppfd() + self.daylight_ppfd(self.wall_ms);
        if self.faults.sensor_covered {
            total * 0.03
        } else {
            total
        }
    }

    /// Supply voltage on a channel's output.
    #[must_use]
    pub fn volts(&self, actuator_id: &str) -> f64 {
        if self.output(actuator_id) > 0 && !self.faults.supply_off {
            SUPPLY_VOLTS
        } else {
            0.0
        }
    }

    /// Average current a channel draws, assuming PWM averages linearly.
    #[must_use]
    pub fn amps(&self, actuator_id: &str) -> f64 {
        if !self.emitting() {
            return 0.0;
        }
        f64::from(self.output(actuator_id)) / 100.0 * FULL_AMPS
    }

    /// Fraction of total lamp output, 0 to 1 per channel summed.
    #[must_use]
    pub fn load(&self) -> f64 {
        if !self.emitting() {
            return 0.0;
        }
        self.channels
            .values()
            .map(|c| f64::from(c.output) / 100.0)
            .sum()
    }
}

/// Why a simulated light command was not applied.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LightCommandRefusal {
    /// Not newer than the last applied command for the channel.
    Replayed,
    /// A local limit.
    Limit(GuardRefusal),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_independent_and_leases_expire_off() {
        let mut lights = LightModel::default();
        assert_eq!(
            lights.command("light-1", 100, 1000, 1),
            Err(LightCommandRefusal::Limit(GuardRefusal::TooSoon)),
            "the boot counts as a switch"
        );
        lights.step(60_000);
        lights.command("light-1", 100, 1000, 2).unwrap();
        lights.command("light-2", 50, 3000, 2).unwrap();
        assert_eq!(
            lights.command("light-2", 50, 3000, 2),
            Err(LightCommandRefusal::Replayed)
        );
        assert!((lights.lamp_ppfd() - 1.5 * PPFD_AT_FULL).abs() < 1e-9);
        lights.step(1000);
        assert_eq!(
            (lights.output("light-1"), lights.output("light-2")),
            (0, 50)
        );
        lights.step(2000);
        assert_eq!(lights.output("light-2"), 0);
        assert_eq!(lights.output("light-9"), 0);
    }

    #[test]
    fn faults_separate_the_reported_level_from_light_and_current() {
        let mut lights = LightModel::with_daylight(300.0);
        lights.step(60_000);
        lights.command("light-1", 100, 600_000, 1).unwrap();
        lights.wall_ms = Some(13 * 3_600_000);
        assert!(lights.sensed_ppfd() > PPFD_AT_FULL);
        assert_eq!(lights.daylight_ppfd(Some(2 * 3_600_000)), 0.0);
        lights.faults.lamp_dead = true;
        assert_eq!(lights.output("light-1"), 100, "still reported as driven");
        assert_eq!(
            (lights.amps("light-1"), lights.volts("light-1")),
            (0.0, SUPPLY_VOLTS)
        );
        assert_eq!(lights.lamp_ppfd(), 0.0);
        lights.faults = LightFaults {
            supply_off: true,
            ..LightFaults::default()
        };
        assert_eq!(lights.volts("light-1"), 0.0);
        lights.faults = LightFaults {
            sensor_covered: true,
            ..LightFaults::default()
        };
        lights.wall_ms = None;
        assert!(lights.sensed_ppfd() < 0.05 * PPFD_AT_FULL);
        assert_eq!(lights.amps("light-1"), FULL_AMPS);
    }
}
