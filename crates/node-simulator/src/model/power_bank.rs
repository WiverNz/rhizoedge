//! A virtual USB power bank (PRD 210). **Every figure here is simulated.**
//!
//! It answers one question a sleeping Node raises: what happens when the
//! source runs down, or switches its output off because a Node in deep sleep
//! draws less than it expects. The currents are command-line settings, not
//! measurements of any board, and a runtime seen here is a property of those
//! settings, never of real hardware (M10-012 measures that).
//!
//! Energy is counted in Wh at the output, after the conversion loss, like
//! `rhizo_domain::energy` does. Nothing here reaches an irrigation decision.

/// Settings of the virtual power bank.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PowerBankParams {
    /// Rated energy, Wh (for example 37 Wh for 10 000 mAh at 3.7 V).
    pub rated_wh: f64,
    /// Conversion efficiency to the 5 V output, 0..1.
    pub efficiency: f64,
    /// Output voltage.
    pub output_volts: f64,
    /// Current while the Node is awake, mA, simulated.
    pub awake_ma: f64,
    /// Current while it sleeps, mA, simulated.
    pub asleep_ma: f64,
    /// The output switches off below this current, if set.
    pub auto_off_below_ma: Option<f64>,
    /// After the current has stayed below it this long.
    pub auto_off_after_ms: u64,
}

/// Why the output is off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum OffReason {
    /// The stored energy is spent.
    Depleted,
    /// The load stayed below the switch-off current.
    LowLoad,
    /// Cut through the control API.
    Cut,
}

impl OffReason {
    /// Name in the control API.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Depleted => "depleted",
            Self::LowLoad => "low_load",
            Self::Cut => "cut",
        }
    }
}

/// The virtual power bank.
#[derive(Clone, Debug, PartialEq)]
pub struct PowerBank {
    params: PowerBankParams,
    drawn_wh: f64,
    low_for_ms: u64,
    off: Option<OffReason>,
    restored: bool,
    switch_offs: u32,
}

impl PowerBank {
    /// A full bank.
    #[must_use]
    pub const fn new(params: PowerBankParams) -> Self {
        Self {
            params,
            drawn_wh: 0.0,
            low_for_ms: 0,
            off: None,
            restored: false,
            switch_offs: 0,
        }
    }

    /// Usable energy when full.
    #[must_use]
    pub fn usable_wh(&self) -> f64 {
        self.params.rated_wh * self.params.efficiency
    }

    /// Energy left, Wh.
    #[must_use]
    pub fn remaining_wh(&self) -> f64 {
        (self.usable_wh() - self.drawn_wh).max(0.0)
    }

    /// Energy drawn since full, Wh.
    #[must_use]
    pub const fn drawn_wh(&self) -> f64 {
        self.drawn_wh
    }

    /// Whether the output is on.
    #[must_use]
    pub const fn output_on(&self) -> bool {
        self.off.is_none()
    }

    /// Why it is off.
    #[must_use]
    pub const fn off_reason(&self) -> Option<OffReason> {
        self.off
    }

    /// How often the output went off.
    #[must_use]
    pub const fn switch_offs(&self) -> u32 {
        self.switch_offs
    }

    /// The current the Node draws in a phase.
    #[must_use]
    pub const fn load_ma(&self, asleep: bool) -> f64 {
        if asleep {
            self.params.asleep_ma
        } else {
            self.params.awake_ma
        }
    }

    /// Advances by `dt_ms` with the Node awake or asleep. Returns whether the
    /// output is on afterwards.
    pub fn step(&mut self, dt_ms: u64, asleep: bool) -> bool {
        if self.off.is_some() {
            return false;
        }
        let ma = self.load_ma(asleep);
        self.drawn_wh += self.params.output_volts * ma / 1000.0 * dt_ms as f64 / 3_600_000.0;
        if self.drawn_wh >= self.usable_wh() {
            self.switch_off(OffReason::Depleted);
            return false;
        }
        match self.params.auto_off_below_ma {
            Some(limit) if ma < limit => {
                self.low_for_ms = self.low_for_ms.saturating_add(dt_ms);
                if self.low_for_ms >= self.params.auto_off_after_ms {
                    self.switch_off(OffReason::LowLoad);
                    return false;
                }
            }
            _ => self.low_for_ms = 0,
        }
        true
    }

    fn switch_off(&mut self, reason: OffReason) {
        self.off = Some(reason);
        self.switch_offs = self.switch_offs.saturating_add(1);
        tracing::warn!(
            reason = reason.id(),
            remaining_wh = self.remaining_wh(),
            "simulated power bank output off"
        );
    }

    /// Cuts the output, as pulling the cable would.
    pub fn cut(&mut self) {
        if self.off.is_none() {
            self.switch_off(OffReason::Cut);
        }
    }

    /// Output on again: a button press, or a recharged bank when `refill`.
    pub fn restore(&mut self, refill: bool) {
        if refill || self.off == Some(OffReason::Depleted) {
            self.drawn_wh = 0.0;
        }
        self.low_for_ms = 0;
        if self.off.take().is_some() {
            self.restored = true;
        }
    }

    /// Whether the output came back since this was last asked: the Node
    /// then boots cold.
    pub fn take_restored(&mut self) -> bool {
        std::mem::take(&mut self.restored)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn params(auto_off: Option<f64>) -> PowerBankParams {
        PowerBankParams {
            rated_wh: 37.0,
            efficiency: 0.85,
            output_volts: 5.0,
            awake_ma: 60.0,
            asleep_ma: 6.0,
            auto_off_below_ma: auto_off,
            auto_off_after_ms: 30_000,
        }
    }

    #[test]
    fn an_always_on_node_runs_the_bank_down_in_the_expected_time() {
        let mut bank = PowerBank::new(params(None));
        let hour = 3_600_000;
        let mut hours = 0;
        while bank.step(hour, false) {
            hours += 1;
        }
        // 37 Wh * 0.85 / 0.3 W = 104.8 h.
        assert_eq!(hours, 104);
        assert_eq!(bank.off_reason(), Some(OffReason::Depleted));
        bank.restore(false);
        assert!(bank.output_on() && bank.take_restored());
        assert!((bank.remaining_wh() - 37.0 * 0.85).abs() < 1e-9);
    }

    #[test]
    fn a_sleeping_node_below_the_threshold_loses_its_supply() {
        let mut bank = PowerBank::new(params(Some(50.0)));
        assert!(bank.step(20_000, true));
        assert!(bank.step(5_000, false), "a wake resets the count");
        assert!(bank.step(20_000, true));
        assert!(!bank.step(10_000, true));
        assert_eq!(bank.off_reason(), Some(OffReason::LowLoad));
        assert!(!bank.step(1_000, false), "off stays off until restored");
        bank.restore(false);
        assert!(bank.step(1_000, false));
        assert_eq!(bank.switch_offs(), 1);
    }
}
