//! Grow lights and the light they put on the canopy.
//!
//! Each channel holds an output level for a lease. When the lease runs out the
//! channel turns off, exactly as the firmware does, so a light never stays on
//! because the edge stopped renewing it.
//!
//! The optical figures are simulation constants, not measurements: the full
//! output PPFD is the COP20FS datasheet's average at 15 cm (238 µmol/m²/s), and
//! the lux figure is a fixed ratio for a white LED. Lux and PPFD are different
//! quantities with different spectral weighting. This model only keeps both
//! moving together, it does not convert one into the other.

use std::collections::BTreeMap;

/// Canopy PPFD from one lamp at full output, µmol/m²/s (COP20FS datasheet).
pub const PPFD_AT_FULL: f64 = 238.0;
/// Illustrative lux per µmol/m²/s for a white LED. Simulation only.
pub const LUX_PER_PPFD: f64 = 70.0;
/// Supply voltage of a lamp channel (COM20).
pub const SUPPLY_VOLTS: f64 = 24.0;
/// Lamp current at full output (COP20FS datasheet).
pub const FULL_AMPS: f64 = 0.78;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Channel {
    output: u8,
    remaining_ms: u64,
}

/// Every light channel, by actuator id.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LightModel {
    channels: BTreeMap<String, Channel>,
}

impl LightModel {
    /// Drives a channel at `output` percent for `lease_ms`.
    pub fn set(&mut self, actuator_id: &str, output: u8, lease_ms: u64) {
        let output = output.min(100);
        self.channels.insert(
            actuator_id.to_owned(),
            Channel {
                output,
                remaining_ms: if output == 0 { 0 } else { lease_ms },
            },
        );
    }

    /// Advances leases; an expired channel turns off.
    pub fn step(&mut self, dt_ms: u64) {
        for channel in self.channels.values_mut() {
            channel.remaining_ms = channel.remaining_ms.saturating_sub(dt_ms);
            if channel.remaining_ms == 0 {
                channel.output = 0;
            }
        }
    }

    /// The level a channel is driven at. Unknown channels are off.
    #[must_use]
    pub fn output(&self, actuator_id: &str) -> u8 {
        self.channels.get(actuator_id).map_or(0, |c| c.output)
    }

    /// Canopy PPFD from every channel.
    #[must_use]
    pub fn ppfd(&self) -> f64 {
        self.channels
            .values()
            .map(|c| f64::from(c.output) / 100.0 * PPFD_AT_FULL)
            .sum()
    }

    /// Average current a channel draws, assuming PWM averages linearly.
    #[must_use]
    pub fn amps(&self, actuator_id: &str) -> f64 {
        f64::from(self.output(actuator_id)) / 100.0 * FULL_AMPS
    }

    /// Fraction of total lamp output, 0 to 1 per channel summed.
    #[must_use]
    pub fn load(&self) -> f64 {
        self.channels
            .values()
            .map(|c| f64::from(c.output) / 100.0)
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_are_independent_and_leases_expire_off() {
        let mut lights = LightModel::default();
        lights.set("light-1", 100, 1000);
        lights.set("light-2", 50, 3000);
        assert!((lights.ppfd() - 1.5 * PPFD_AT_FULL).abs() < 1e-9);
        lights.step(1000);
        assert_eq!(
            (lights.output("light-1"), lights.output("light-2")),
            (0, 50)
        );
        lights.step(2000);
        assert_eq!(lights.output("light-2"), 0);
        assert_eq!(lights.output("light-9"), 0);
        lights.set("light-1", 0, 5000);
        assert_eq!(lights.output("light-1"), 0);
    }
}
