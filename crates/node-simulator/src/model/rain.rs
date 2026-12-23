//! A SEN0575 tipping-bucket rain gauge (PRD 190).
//!
//! Rain fills the bucket; a full bucket tips and the counter advances by one
//! tip and one bucket of millimetres. Light rain therefore shows nothing for a
//! while, exactly as on the real gauge: 0.2 mm/h needs about 84 minutes to tip
//! a 0.2794 mm bucket. Restarting the gauge clears its counters, which the Hub
//! must not read as negative rain.

/// The library's default bucket, millimetres.
pub const MM_PER_TIP: f64 = 0.2794;

/// The gauge and the rain falling on it.
#[derive(Clone, Debug, Default)]
pub struct RainModel {
    /// Current rain rate, mm/h.
    pub rate_mm_h: f64,
    /// Water in the bucket that has not tipped yet, mm.
    bucket_mm: f64,
    /// Tips since the gauge's counter started.
    pub tips: u32,
    /// Millilitres one millimetre of rain puts into the simulated pot; zero
    /// for a plant under a roof.
    pub catch_ml_per_mm: f64,
    /// Rain that has fallen into the pot and not been handed to the soil, mm.
    pending_pot_mm: f64,
    /// Time since the gauge was powered, ms; its working-time register.
    powered_ms: u64,
    /// The gauge has no power: it neither counts nor answers.
    pub unpowered: bool,
}

impl RainModel {
    /// A dry gauge.
    #[must_use]
    pub fn new(rate_mm_h: f64, catch_ml_per_mm: f64) -> Self {
        Self {
            rate_mm_h: rate_mm_h.max(0.0),
            catch_ml_per_mm: catch_ml_per_mm.max(0.0),
            ..Self::default()
        }
    }

    /// Lets `dt_ms` of rain fall.
    pub fn step(&mut self, dt_ms: u64) {
        let mm = self.rate_mm_h * dt_ms as f64 / 3_600_000.0;
        self.pending_pot_mm += mm;
        if self.unpowered {
            // Rain still falls on the pot; the gauge counts nothing.
            return;
        }
        self.powered_ms += dt_ms;
        self.bucket_mm += mm;
        while self.bucket_mm >= MM_PER_TIP {
            self.bucket_mm -= MM_PER_TIP;
            self.tips = self.tips.wrapping_add(1);
        }
    }

    /// Cumulative rainfall as the gauge reports it, mm (1/10000 mm steps).
    #[must_use]
    pub fn total_mm(&self) -> f64 {
        (f64::from(self.tips) * MM_PER_TIP * 10_000.0).round() / 10_000.0
    }

    /// Restarts the gauge: counters, bucket and working time clear.
    pub fn restart_counter(&mut self) {
        self.tips = 0;
        self.bucket_mm = 0.0;
        self.powered_ms = 0;
    }

    /// Cuts or restores the gauge's power. Restoring it is a restart.
    pub fn set_powered(&mut self, on: bool) {
        if on && self.unpowered {
            self.restart_counter();
        }
        self.unpowered = !on;
    }

    /// The working-time register, minutes, a 16-bit counter.
    #[must_use]
    pub fn uptime_minutes(&self) -> u16 {
        ((self.powered_ms / 60_000) % 65_536) as u16
    }

    /// Rain water for the pot since the last call, ml.
    pub fn take_pot_ml(&mut self) -> f64 {
        let ml = self.pending_pot_mm * self.catch_ml_per_mm;
        self.pending_pot_mm = 0.0;
        ml
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_rain_tips_late_and_heavy_rain_tips_often() {
        let mut light = RainModel::new(0.2, 0.0);
        light.step(60 * 60_000);
        assert_eq!(light.tips, 0, "0.2 mm in an hour has not filled the bucket");
        light.step(30 * 60_000);
        assert_eq!(light.tips, 1);

        let mut heavy = RainModel::new(10.0, 0.0);
        heavy.step(3_600_000);
        assert_eq!(heavy.tips, 35);
        assert!((heavy.total_mm() - 9.779).abs() < 1e-9);
        heavy.restart_counter();
        assert_eq!((heavy.tips, heavy.total_mm()), (0, 0.0));
    }

    #[test]
    fn only_an_exposed_pot_catches_rain() {
        let mut exposed = RainModel::new(6.0, 20.0);
        exposed.step(600_000);
        assert!((exposed.take_pot_ml() - 20.0).abs() < 1e-9);
        assert_eq!(exposed.take_pot_ml(), 0.0);
        let mut roofed = RainModel::new(6.0, 0.0);
        roofed.step(600_000);
        assert_eq!(roofed.take_pot_ml(), 0.0);
    }
}
