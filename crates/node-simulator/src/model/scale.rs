//! A load cell on a NAU7802 channel or a DFRobot KIT0176, reported as the
//! firmware reports it. Each component has its own constants (see
//! [`ScaleParams::for_component`]); the numbers are plausible for the model,
//! not measured on one.
//!
//! ```text
//! raw    = zero + counts_per_gram * load_g + drift + noise
//! spread = max - min of one burst of eight conversions
//! ```
//!
//! The Node never sends grams: the Hub converts with the calibration of this
//! physical scale and applies its tare. The simulator therefore has a *true*
//! zero and factor the Hub does not know, so a calibration through the Hub UI
//! is a real measurement against this model rather than an echo of it.
//!
//! What sits on the platform depends on the role:
//!
//! - reservoir: the empty container plus the water the tank model holds, so a
//!   dose drawn from the tank is a step down;
//! - plant: the pot on its scale (the weight model);
//! - catch: a receiving container that collects what the pump delivers, the
//!   setup for a pump calibration or a dose check;
//! - generic: whatever mass a test puts on it.

use crate::rng::SplitMix64;

/// Where the scale sits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ScaleRole {
    /// Under the reservoir.
    #[default]
    Reservoir,
    /// Under the plant pot.
    Plant,
    /// Under a receiving container (calibration, dose check).
    Catch,
    /// Anything else.
    Generic,
}

impl ScaleRole {
    /// The name used by `/sim/state`.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Reservoir => "reservoir",
            Self::Plant => "plant",
            Self::Catch => "catch",
            Self::Generic => "generic",
        }
    }

    /// Parses a name from `/sim/state`.
    #[must_use]
    pub fn parse(name: &str) -> Option<Self> {
        [Self::Reservoir, Self::Plant, Self::Catch, Self::Generic]
            .into_iter()
            .find(|r| r.as_str() == name)
    }
}

/// The physical constants of the simulated scale.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScaleParams {
    /// Raw reading with nothing on the platform.
    pub zero_counts: f64,
    /// Counts per gram.
    pub counts_per_gram: f64,
    /// Rated capacity; well above it the converter saturates.
    pub capacity_g: f64,
    /// Mass of the reservoir or catch container.
    pub container_g: f64,
    /// Noise on one conversion, counts.
    pub noise_sigma_counts: f64,
    /// How long the reading rings after the load changes.
    pub settle_ms: u64,
}

impl ScaleParams {
    /// The constants of the simulated part behind a component id: `scale-0`
    /// a 5 kg cell on NAU7802 channel A, `scale-1` a 1 kg cell on channel B,
    /// `scale-64`..`scale-67` the 1 kg cell of a KIT0176 behind its HX711.
    #[must_use]
    pub fn for_component(id: &str) -> Self {
        match id {
            "scale-1" => Self {
                zero_counts: 31_200.0,
                counts_per_gram: 2_093.0,
                capacity_g: 1_000.0,
                container_g: 120.0,
                noise_sigma_counts: 140.0,
                settle_ms: 4_000,
            },
            id if id.starts_with("scale-6") => Self {
                zero_counts: -84_300.0,
                counts_per_gram: 2_236.0,
                capacity_g: 1_000.0,
                container_g: 90.0,
                noise_sigma_counts: 60.0,
                settle_ms: 3_000,
            },
            _ => Self::default(),
        }
    }
}

impl Default for ScaleParams {
    fn default() -> Self {
        Self {
            zero_counts: -12_480.0,
            counts_per_gram: 418.6,
            capacity_g: 10_000.0,
            container_g: 640.0,
            noise_sigma_counts: 90.0,
            settle_ms: 4_000,
        }
    }
}

/// Faults a test can switch on.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScaleFaults {
    /// The converter sits at its rail.
    pub overload: bool,
    /// Vibration or a draught: the reading never settles.
    pub unstable: bool,
}

/// The scale and what is on it.
#[derive(Clone, Debug)]
pub struct ScaleModel {
    params: ScaleParams,
    /// Role in force.
    pub role: ScaleRole,
    /// Water caught in the receiving container.
    catch_g: f64,
    /// Mass a test put on the platform beyond the role's own load.
    extra_g: f64,
    /// Drift accumulated since boot, counts, and its rate per hour.
    drift_counts: f64,
    /// Drift rate, counts per hour.
    pub drift_per_hour: f64,
    unsettled_ms: u64,
    /// Faults in force.
    pub faults: ScaleFaults,
    /// A module button pressed since the last reading: 1 RST (tare), 2 CAL
    /// finished. Only a KIT0176 has them; the raw counts do not change.
    pub button: u8,
}

impl ScaleModel {
    /// A scale with these constants.
    #[must_use]
    pub const fn new(params: ScaleParams) -> Self {
        Self {
            params,
            role: ScaleRole::Reservoir,
            catch_g: 0.0,
            extra_g: 0.0,
            drift_counts: 0.0,
            drift_per_hour: 0.0,
            unsettled_ms: 0,
            faults: ScaleFaults {
                overload: false,
                unstable: false,
            },
            button: 0,
        }
    }

    /// The module event since the last reading, cleared by reading it.
    pub fn take_button(&mut self) -> u8 {
        core::mem::take(&mut self.button)
    }

    /// The constants, which only a test may read: the Hub must calibrate.
    #[must_use]
    pub const fn params(&self) -> &ScaleParams {
        &self.params
    }

    /// The true mass on the platform.
    #[must_use]
    pub fn load_g(&self, tank_ml: f64, pot_g: f64) -> f64 {
        let own = match self.role {
            ScaleRole::Reservoir => self.params.container_g + tank_ml,
            ScaleRole::Plant => pot_g,
            ScaleRole::Catch => self.params.container_g + self.catch_g,
            ScaleRole::Generic => 0.0,
        };
        own + self.extra_g
    }

    /// Water the pump delivered; a receiving container catches it.
    pub fn deliver(&mut self, ml: f64) {
        if ml.is_finite() && ml > 0.0 {
            if self.role == ScaleRole::Catch {
                self.catch_g += ml;
            }
            self.unsettled_ms = self.params.settle_ms;
        }
    }

    /// Something put on or taken off the platform (refill, pot moved, the
    /// reference mass of a calibration).
    pub fn add_g(&mut self, grams: f64) {
        if grams.is_finite() {
            self.extra_g += grams;
            self.unsettled_ms = self.params.settle_ms;
        }
    }

    /// Empties the receiving container.
    pub fn empty_catch(&mut self) {
        self.catch_g = 0.0;
        self.unsettled_ms = self.params.settle_ms;
    }

    /// The load changed for another reason (the tank was refilled).
    pub fn disturb(&mut self) {
        self.unsettled_ms = self.params.settle_ms;
    }

    /// Advances drift and settling.
    pub fn step(&mut self, dt_ms: u64) {
        self.drift_counts += self.drift_per_hour * (dt_ms as f64) / 3_600_000.0;
        self.unsettled_ms = self.unsettled_ms.saturating_sub(dt_ms);
    }

    /// One burst: the mean raw reading and its spread, as the firmware
    /// reports them. `noise` false gives exact values for tests.
    #[must_use]
    pub fn sample(
        &self,
        tank_ml: f64,
        pot_g: f64,
        rng: &mut SplitMix64,
        noise: bool,
    ) -> (f64, f64) {
        let load = self.load_g(tank_ml, pot_g);
        if self.faults.overload || load > self.params.capacity_g * 1.5 {
            return (8_388_607.0, 0.0);
        }
        let ringing = self.faults.unstable || self.unsettled_ms > 0;
        let sigma = match (noise, ringing) {
            (_, true) => self.params.noise_sigma_counts.max(1.0) * 40.0,
            (true, false) => self.params.noise_sigma_counts,
            (false, false) => 0.0,
        };
        let base = self.params.zero_counts + self.params.counts_per_gram * load + self.drift_counts;
        let mut min = f64::MAX;
        let mut max = f64::MIN;
        let mut sum = 0.0;
        for _ in 0..8 {
            let v = (base + rng.gaussian(sigma)).round();
            min = min.min(v);
            max = max.max(v);
            sum += v;
        }
        ((sum / 8.0).clamp(-8_388_608.0, 8_388_607.0), max - min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roles_overload_and_settling() {
        let mut rng = SplitMix64::new(7);
        let mut s = ScaleModel::new(ScaleParams::default());
        let p = *s.params();
        let (raw, spread) = s.sample(2_000.0, 0.0, &mut rng, false);
        assert_eq!(
            raw,
            (p.zero_counts + p.counts_per_gram * (p.container_g + 2_000.0)).round()
        );
        assert_eq!(spread, 0.0);
        s.role = ScaleRole::Catch;
        s.deliver(40.0);
        let (_, ringing) = s.sample(0.0, 0.0, &mut rng, false);
        assert!(ringing > 1_000.0, "a fresh load rings");
        s.step(10_000);
        let (raw, _) = s.sample(0.0, 0.0, &mut rng, false);
        assert_eq!(
            raw,
            (p.zero_counts + p.counts_per_gram * (p.container_g + 40.0)).round()
        );
        s.faults.overload = true;
        assert_eq!(s.sample(0.0, 0.0, &mut rng, false).0, 8_388_607.0);
        assert_eq!(ScaleRole::parse("plant"), Some(ScaleRole::Plant));
    }

    #[test]
    fn each_component_has_its_own_part_and_buttons_do_not_move_the_counts() {
        let a = ScaleParams::for_component("scale-0");
        let b = ScaleParams::for_component("scale-1");
        let kit = ScaleParams::for_component("scale-66");
        assert_eq!(a, ScaleParams::default());
        assert!(a != b && b != kit && kit.capacity_g == 1_000.0);
        let mut rng = SplitMix64::new(1);
        let mut s = ScaleModel::new(kit);
        s.role = ScaleRole::Generic;
        let before = s.sample(0.0, 0.0, &mut rng, false);
        s.button = 1;
        assert_eq!(s.sample(0.0, 0.0, &mut rng, false), before);
        assert_eq!((s.take_button(), s.take_button()), (1, 0));
    }
}
