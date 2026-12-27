//! Battery fuel gauges: what each chip family measures and how it behaves
//! (ADR-036). One table, read by the firmware (which readings to publish, what
//! to configure), the Hub (what is unavailable, which battery parameters it may
//! send) and the simulator (what a simulated gauge reports).
//!
//! Keys are **driver-level** models, the ones a Node reports in its
//! capabilities: `max17043`, `bq27441-g1a`, `bq27441-g1b`, `dfr0528`. A
//! commercial module built on one of them (DFRobot DFR0563 on the MAX17043,
//! SparkFun Battery Babysitter on the BQ27441-G1A) is a catalog entry with a
//! `driver_model` and needs nothing here. A new chip family needs a driver in
//! `firmware/node-app/src/gauge/` and one row below.
//!
//! Figures carry their source. Self-consumption is the chip's, not the
//! module's: LEDs, regulators and pull-ups of a module add to it.

/// What a gauge can report. A reading the gauge does not have is never sent,
/// so the Hub shows it as unavailable rather than zero.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Measures(u16);

impl Measures {
    /// Cell or pack voltage.
    pub const VOLTAGE: Self = Self(1);
    /// State of charge, the gauge's own estimate.
    pub const CHARGE: Self = Self(1 << 1);
    /// Battery current through a sense resistor.
    pub const CURRENT: Self = Self(1 << 2);
    /// Battery power.
    pub const POWER: Self = Self(1 << 3);
    /// Remaining capacity, mAh, the gauge's own estimate.
    pub const REMAINING: Self = Self(1 << 4);
    /// Full-charge capacity, mAh, as learnt.
    pub const FULL: Self = Self(1 << 5);
    /// Temperature the gauge works with.
    pub const TEMPERATURE: Self = Self(1 << 6);
    /// State of health.
    pub const HEALTH: Self = Self(1 << 7);

    /// Both sets.
    #[must_use]
    pub const fn with(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }
    /// Whether every reading of `other` is here.
    #[must_use]
    pub const fn has(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

/// How a gauge saves power.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Sleep {
    /// The host can put it to sleep and wake it (MAX17043 CONFIG.SLEEP). It
    /// tracks no charge while asleep.
    Commanded,
    /// It sleeps on its own below a load current and keeps gauging
    /// (BQ27441 SLEEP mode, OpConfig SLEEP, default on).
    Automatic,
    /// No documented low-power mode (DFR0528).
    None,
}

/// What a low-charge cut-off of a UPS module does, by its firmware version.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Cutoff {
    /// Version register value, as read from the module.
    pub version: u8,
    /// Version name in the maker's table.
    pub name: &'static str,
    /// The module switches its output off below this charge, percent.
    pub off_below_percent: u8,
    /// How the output comes back.
    pub restart: Restart,
    /// Whether the version register value itself is documented. When not,
    /// the row is an inference from the maker's version table.
    pub register_documented: bool,
}

/// How a UPS output comes back after a low-charge cut-off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Restart {
    /// Nothing documented: assume it needs a person.
    Undocumented,
    /// A person restarts it (the module's button) once the charge reaches
    /// this level.
    Manual(u8),
    /// It restarts by itself at this charge with a charger connected.
    AutoWithCharger(u8),
}

/// One gauge family.
#[derive(Clone, Copy, Debug)]
pub struct Gauge {
    /// Driver-level model key, as the Node reports it.
    pub key: &'static str,
    /// Driver family, the wire name of `GaugeDriver` in the MQTT contract.
    pub driver: &'static str,
    /// Default 7-bit address.
    pub address: u8,
    /// What it reports.
    pub measures: Measures,
    /// Whether it takes battery parameters (Design Capacity and so on).
    pub configurable: bool,
    /// Expected identity: BQ27441 CHEM_ID, DFR0528 product id; 0 none.
    pub identity: u16,
    /// How it saves power.
    pub sleep: Sleep,
    /// Highest charge voltage of the cells its built-in model is for, mV,
    /// where the gauge has one; 0 when it adapts (ModelGauge) or is unknown.
    pub charge_mv: u16,
    /// Chip supply current while measuring, microamperes, and its source.
    pub active_ua: (f32, &'static str),
    /// Chip supply current in its lowest working mode, and its source; NaN
    /// when not documented.
    pub sleep_ua: (f32, &'static str),
    /// Factory battery parameters: Design Capacity mAh, Design Energy mWh,
    /// Terminate Voltage mV, Taper Rate (0.1 h), Taper Voltage mV.
    pub defaults: Option<[u16; 5]>,
    /// Low-charge cut-off by firmware version (UPS modules only).
    pub cutoffs: &'static [Cutoff],
}

const ALL: Measures = Measures::VOLTAGE
    .with(Measures::CHARGE)
    .with(Measures::CURRENT)
    .with(Measures::POWER)
    .with(Measures::REMAINING)
    .with(Measures::FULL)
    .with(Measures::TEMPERATURE)
    .with(Measures::HEALTH);

const TRM: &str = "TI SLUSBH1C 8.5 (supply current), SLUUAC9A";

/// Every gauge family with a firmware driver.
pub const GAUGES: &[Gauge] = &[
    Gauge {
        key: "max17043",
        driver: "max17043",
        address: 0x36,
        measures: Measures::VOLTAGE.with(Measures::CHARGE),
        configurable: false,
        identity: 0,
        sleep: Sleep::Commanded,
        charge_mv: 0,
        active_ua: (50.0, "ADI MAX17043 datasheet Rev 7: 50 typ, 75 max"),
        sleep_ua: (
            0.5,
            "ADI MAX17043 datasheet Rev 7: 0.5 typ, 1.0 max at VDD 2.0 V",
        ),
        defaults: None,
        cutoffs: &[],
    },
    Gauge {
        key: "bq27441-g1a",
        driver: "bq27441",
        address: 0x55,
        measures: ALL,
        configurable: true,
        identity: 0x0128,
        sleep: Sleep::Automatic,
        charge_mv: 4200,
        active_ua: (93.0, TRM),
        sleep_ua: (21.0, TRM),
        defaults: Some([1340, 4960, 3200, 100, 4100]),
        cutoffs: &[],
    },
    Gauge {
        key: "bq27441-g1b",
        driver: "bq27441",
        address: 0x55,
        measures: ALL,
        configurable: true,
        identity: 0x0312,
        sleep: Sleep::Automatic,
        charge_mv: 4350,
        active_ua: (93.0, TRM),
        sleep_ua: (21.0, TRM),
        defaults: Some([1000, 3800, 3200, 100, 4200]),
        cutoffs: &[],
    },
    Gauge {
        key: "dfr0528",
        driver: "dfr0528",
        address: 0x10,
        measures: Measures::VOLTAGE.with(Measures::CHARGE),
        configurable: false,
        identity: 0xDF,
        sleep: Sleep::None,
        charge_mv: 4200,
        active_ua: (f32::NAN, "not stated by DFRobot"),
        sleep_ua: (f32::NAN, "no sleep command documented"),
        defaults: None,
        // wiki.dfrobot.com/dfr0528/docs/19883, firmware table. Version
        // register values are documented for V1.0 (0x10) and V1.1 (0x11) only:
        // V1.2 and V1.3 restart by themselves, but nobody says which value
        // they report, so any other value is unknown and gets the earliest
        // cut-off and no automatic restart.
        cutoffs: &[
            Cutoff {
                version: 0x10,
                name: "V1.0",
                off_below_percent: 10,
                restart: Restart::Undocumented,
                register_documented: true,
            },
            Cutoff {
                version: 0x11,
                name: "V1.1",
                off_below_percent: 5,
                restart: Restart::Manual(7),
                register_documented: true,
            },
        ],
    },
];

/// The gauge of a driver-level key.
#[must_use]
pub fn gauge(key: &str) -> Option<&'static Gauge> {
    GAUGES.iter().find(|g| g.key == key)
}

/// The gauge family a BQ27441 CHEM_ID or any other identity names.
#[must_use]
pub fn by_identity(driver: &str, identity: u16) -> Option<&'static Gauge> {
    GAUGES
        .iter()
        .find(|g| g.driver == driver && g.identity == identity)
}

impl Gauge {
    /// The cut-off of a firmware version; the strictest documented one when
    /// the version is unknown, never none.
    #[must_use]
    pub fn cutoff(&self, version: Option<u8>) -> Option<Cutoff> {
        if self.cutoffs.is_empty() {
            return None;
        }
        version
            .and_then(|v| self.cutoffs.iter().find(|c| c.version == v))
            .or_else(|| self.cutoffs.iter().max_by_key(|c| c.off_below_percent))
            .copied()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_gauge_has_a_model_entry_on_its_address() {
        for g in GAUGES {
            let spec = crate::models::spec(g.key).unwrap_or_else(|| panic!("{}", g.key));
            match spec.need {
                crate::models::Need::I2c { allowed, default } => {
                    assert_eq!(default, g.address, "{}", g.key);
                    assert!(allowed.contains(&g.address));
                }
                _ => panic!("{} is on I2C", g.key),
            }
            assert_eq!(spec.max_per_node, Some(1), "one gauge per Node");
            assert!(g.measures.has(Measures::VOLTAGE));
            assert_eq!(g.configurable, g.defaults.is_some());
        }
    }

    #[test]
    fn the_chemistry_variant_follows_the_chem_id() {
        assert_eq!(
            by_identity("bq27441", 0x0128).map(|g| g.key),
            Some("bq27441-g1a")
        );
        assert_eq!(
            by_identity("bq27441", 0x0312).map(|g| g.key),
            Some("bq27441-g1b")
        );
        assert!(by_identity("bq27441", 0x1234).is_none());
    }

    #[test]
    fn an_unknown_ups_version_gets_the_earliest_cut_off() {
        let hat = gauge("dfr0528").unwrap_or_else(|| unreachable!());
        assert_eq!(hat.cutoff(Some(0x11)).map(|c| c.off_below_percent), Some(5));
        assert_eq!(
            hat.cutoff(Some(0x11)).map(|c| c.restart),
            Some(Restart::Manual(7))
        );
        // Unknown version: assume the 10 % of V1.0, which cuts off earliest.
        assert_eq!(hat.cutoff(None).map(|c| c.off_below_percent), Some(10));
        assert_eq!(
            hat.cutoff(Some(0x99)).map(|c| c.off_below_percent),
            Some(10)
        );
        assert!(gauge("max17043").and_then(|g| g.cutoff(None)).is_none());
    }

    #[test]
    fn an_unknown_ups_version_never_restarts_by_itself() {
        let hat = gauge("dfr0528").unwrap_or_else(|| unreachable!());
        // 0x12 and 0x13 are what V1.2 and V1.3 might report; DFRobot does not say.
        for version in [None, Some(0x12), Some(0x13), Some(0xFF)] {
            let cut = hat.cutoff(version).unwrap_or_else(|| unreachable!());
            assert!(
                !matches!(cut.restart, Restart::AutoWithCharger(_)),
                "{version:?}"
            );
        }
    }

    #[test]
    fn a_dfr0528_can_move_off_the_veml7700_address() {
        let spec = crate::models::spec("dfr0528").unwrap_or_else(|| unreachable!());
        let crate::models::Need::I2c { allowed, default } = spec.need else {
            unreachable!()
        };
        assert_eq!(default, 0x10);
        assert!(
            allowed.len() > 1 && allowed.len() <= 4,
            "a short list: probed at setup"
        );
        let veml = crate::models::spec("veml7700").unwrap_or_else(|| unreachable!());
        let crate::models::Need::I2c { default: lux, .. } = veml.need else {
            unreachable!()
        };
        assert!(allowed.iter().any(|a| *a != lux));
    }
}
