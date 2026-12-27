//! A battery behind a fuel gauge (ADR-036), on virtual time.
//!
//! The pack is counted in mAh at the battery: the Node's awake and asleep
//! currents run it down, a charger fills it. What the gauge reports follows
//! its family in `rhizo_board_resources::gauges`: a MAX17043 or DFR0528 gives
//! voltage and charge only, a BQ27441 everything. A UPS HAT (DFR0528) switches
//! its output off below its version's cut-off and comes back as that version
//! does, which takes the Node down and up with it.
//!
//! An independent model, not the firmware's arithmetic: its voltage curve is a
//! plain linear stand-in, not a cell model. Telemetry only (ADR-018 §7).
use rhizo_board_resources::gauges::{self, Gauge, Measures, Restart};

/// Why a UPS output is off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UpsOff {
    /// Below the version's cut-off.
    LowCharge,
}

/// The simulated pack and its gauge.
#[derive(Clone, Debug)]
pub struct GaugeModel {
    /// Driver-level key.
    pub key: String,
    family: &'static Gauge,
    /// Firmware version a UPS reports.
    pub version: Option<u8>,
    /// Where it answers on the bus (a DFR0528 can be moved off 0x10).
    pub address: u8,
    /// Capacity of the pack, mAh.
    pub capacity_mah: f64,
    /// Charge in it, mAh.
    pub charge_mah: f64,
    /// Charger current into the pack while connected, mA; 0 without one.
    pub charger_ma: f64,
    /// Current the Node draws from the pack awake and asleep, mA.
    pub awake_ma: f64,
    /// Asleep.
    pub asleep_ma: f64,
    /// The current of the last step, mA, positive into the pack.
    current_ma: f64,
    /// Event code waiting for the next reading.
    event: u8,
    ups_off: Option<UpsOff>,
    restored: bool,
}

impl GaugeModel {
    /// A pack of `capacity_mah` at `percent` behind the gauge `key`.
    #[must_use]
    pub fn new(
        key: &str,
        capacity_mah: f64,
        percent: f64,
        awake_ma: f64,
        asleep_ma: f64,
    ) -> Option<Self> {
        let family = gauges::gauge(key)?;
        Some(Self {
            key: key.to_owned(),
            family,
            version: (key == "dfr0528").then_some(0x11),
            address: family.address,
            capacity_mah,
            charge_mah: capacity_mah * percent.clamp(0.0, 100.0) / 100.0,
            charger_ma: 0.0,
            awake_ma,
            asleep_ma,
            current_ma: -awake_ma,
            // A BQ27441 starts with its ROM defaults: the Node writes the
            // owner's parameters, which it reports as event 2.
            event: if family.configurable { 2 } else { 0 },
            ups_off: None,
            restored: false,
        })
    }

    /// The family row.
    #[must_use]
    pub const fn family(&self) -> &'static Gauge {
        self.family
    }

    /// State of charge, percent.
    #[must_use]
    pub fn percent(&self) -> f64 {
        (self.charge_mah / self.capacity_mah * 100.0).clamp(0.0, 100.0)
    }

    /// Sets the charge, percent.
    pub fn set_percent(&mut self, percent: f64) {
        self.charge_mah = self.capacity_mah * percent.clamp(0.0, 100.0) / 100.0;
    }

    /// Advances by `dt_ms`. Returns whether the Node has power afterwards.
    pub fn step(&mut self, dt_ms: u64, asleep: bool) -> bool {
        let load = if self.ups_off.is_some() {
            0.0
        } else if asleep {
            self.asleep_ma
        } else {
            self.awake_ma
        };
        self.current_ma = self.charger_ma - load;
        self.charge_mah = (self.charge_mah + self.current_ma * dt_ms as f64 / 3_600_000.0)
            .clamp(0.0, self.capacity_mah);
        if let Some(cut) = self.family.cutoff(self.version) {
            let p = self.percent();
            match self.ups_off {
                None if p < f64::from(cut.off_below_percent) => {
                    tracing::warn!(percent = p, "simulated UPS output off at low charge");
                    self.ups_off = Some(UpsOff::LowCharge);
                }
                Some(_) => {
                    if let Restart::AutoWithCharger(at) = cut.restart
                        && self.charger_ma > 0.0
                        && p >= f64::from(at)
                    {
                        self.ups_off = None;
                        self.restored = true;
                    }
                }
                None => {}
            }
        }
        // An empty pack without a UPS: its protection cuts the cell off.
        self.ups_off.is_none() && self.charge_mah > 0.0
    }

    /// The person presses the HAT's button (V1.1 restarts manually at 7 %).
    /// Returns whether the output came back.
    pub fn press_button(&mut self) -> bool {
        let Some(cut) = self.family.cutoff(self.version) else {
            return false;
        };
        let ok = match cut.restart {
            Restart::Manual(at) | Restart::AutoWithCharger(at) => self.percent() >= f64::from(at),
            Restart::Undocumented => true,
        };
        if ok && self.ups_off.take().is_some() {
            self.restored = true;
        }
        ok
    }

    /// Whether the UPS output is off.
    #[must_use]
    pub const fn ups_off(&self) -> bool {
        self.ups_off.is_some()
    }

    /// Whether power came back since last asked: the Node boots cold.
    pub fn take_restored(&mut self) -> bool {
        core::mem::take(&mut self.restored)
    }

    /// The gauge lost its configuration (its supply dipped): the Node writes
    /// it again and reports event 1.
    pub fn reset(&mut self) {
        if self.family.configurable {
            self.event = 1;
        }
    }

    /// The event for the next reading, then nothing.
    pub fn take_event(&mut self) -> u8 {
        core::mem::take(&mut self.event)
    }

    /// Cell voltage, a linear stand-in from 3.3 V empty to 4.2 V full.
    #[must_use]
    pub fn volts(&self) -> f64 {
        3.3 + 0.9 * self.percent() / 100.0 + self.current_ma * 0.0001
    }

    /// Battery current, A, positive into the pack.
    #[must_use]
    pub fn amps(&self) -> f64 {
        self.current_ma / 1000.0
    }

    /// Whether the family reports `m`.
    #[must_use]
    pub const fn has(&self, m: Measures) -> bool {
        self.family.measures.has(m)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ups_v1_1_cuts_at_5_percent_and_needs_the_button_at_7() {
        let mut g = GaugeModel::new("dfr0528", 1000.0, 5.2, 60.0, 6.0).unwrap();
        // 60 mA for 3 minutes takes 3 mAh, 0.3 %: below 5 %.
        assert!(!g.step(180_000, false));
        assert!(g.ups_off());
        g.charger_ma = 500.0;
        g.step(10_000, false);
        assert!(g.ups_off(), "V1.1 does not restart by itself");
        assert!(!g.press_button(), "not yet at 7 %");
        g.step(180_000, false);
        assert!(g.press_button());
        assert!(g.take_restored());
    }

    #[test]
    fn an_unknown_ups_version_cuts_at_10_percent_and_waits_for_a_person() {
        // 0x12 may be V1.2, which restarts by itself, but DFRobot does not
        // document the value: no automatic restart is assumed.
        let mut g = GaugeModel::new("dfr0528", 1000.0, 10.1, 60.0, 6.0).unwrap();
        g.version = Some(0x12);
        g.step(120_000, false);
        assert!(g.ups_off(), "the earliest documented cut-off, 10 %");
        g.charger_ma = 500.0;
        g.step(3_600_000, false);
        assert!(g.ups_off(), "a charger alone does not bring it back");
        assert!(g.press_button() && g.take_restored());
    }

    #[test]
    fn only_a_configurable_gauge_reports_a_reset() {
        let mut bq = GaugeModel::new("bq27441-g1a", 5000.0, 80.0, 60.0, 6.0).unwrap();
        assert_eq!(bq.take_event(), 2);
        bq.reset();
        assert_eq!(bq.take_event(), 1);
        assert_eq!(bq.take_event(), 0);
        let mut max = GaugeModel::new("max17043", 5000.0, 80.0, 60.0, 6.0).unwrap();
        max.reset();
        assert_eq!(max.take_event(), 0);
        assert!(!max.has(Measures::CURRENT) && bq.has(Measures::CURRENT));
    }
}
