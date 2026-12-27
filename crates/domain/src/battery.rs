//! Batteries and the fuel gauges that watch them (ADR-036, PRD 210).
//!
//! A battery is a **declarative profile**: chemistry, cells, voltages,
//! capacity, energy, protection, connector and charge limit, read from the
//! hardware catalog (`docs/hardware/catalog.json`, `parts[].battery`). Adding a
//! battery adds a catalog entry; no driver, firmware or rule changes. A
//! module (DFR0563, Battery Babysitter, DFR0528) is a catalog component whose
//! `gauge` block states what its board does: charge current, charge voltage,
//! battery connector and range.
//!
//! Three things come out of the two: the findings of [`compatibility`], the
//! BQ27441 parameters of [`gauge_parameters`], and the UPS cut-off of
//! [`ups_cutoff`]. None of it is physical evidence: a profile says what a
//! maker states, and every pairing stays unverified until it is measured.
use rhizo_board_resources::gauges::{self, Restart};
use rhizo_mqtt_contract::payload::{GaugeConfig, GaugeDriver};
use serde::{Deserialize, Serialize};

/// A battery as its maker describes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BatteryProfile {
    /// Catalog key.
    pub id: String,
    /// Display name.
    pub name: String,
    /// `lipo`, `li_ion`, `lifepo4`.
    pub chemistry: String,
    /// Cells in series.
    pub cells: u8,
    /// Nominal voltage of the pack, V.
    pub nominal_v: f64,
    /// Highest charge voltage, V.
    pub max_charge_v: f64,
    /// Rated capacity, mAh. For a generic profile the owner sets it.
    pub capacity_mah: Option<f64>,
    /// Rated energy, Wh.
    pub energy_wh: Option<f64>,
    /// A protection circuit is built in.
    pub protection: bool,
    /// Its discharge cut-off, V.
    pub protection_cutoff_v: Option<f64>,
    /// Connector, for example `jst_ph_2_0`.
    pub connector: Option<String>,
    /// Polarity of that connector as delivered: `unverified` until checked.
    pub polarity: Option<String>,
    /// Highest charge current, mA.
    pub max_charge_ma: Option<f64>,
    /// The charge current the maker recommends for a long life, mA (LaskaKit:
    /// 0.2C). Faster is allowed up to `max_charge_ma`, with a warning.
    pub recommended_charge_ma: Option<f64>,
    /// Highest continuous discharge current, mA.
    pub max_discharge_ma: Option<f64>,
    /// `planned`, `owned`, `verified`.
    pub status: String,
    /// The owner sets the capacity (a generic profile).
    pub capacity_set_by_owner: bool,
    /// Where the figures come from.
    pub sources: Vec<String>,
}

impl BatteryProfile {
    /// Checks the figures against physical sense.
    ///
    /// # Errors
    /// The code of the first figure out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        let pos = |v: f64, max: f64| v.is_finite() && v > 0.0 && v <= max;
        if self.id.is_empty() || self.cells == 0 || self.cells > 16 {
            return Err("cells");
        }
        if !pos(self.nominal_v, 80.0)
            || !pos(self.max_charge_v, 80.0)
            || self.max_charge_v < self.nominal_v
        {
            return Err("voltage");
        }
        if self.capacity_mah.is_some_and(|c| !pos(c, 1_000_000.0))
            || self.energy_wh.is_some_and(|e| !pos(e, 100_000.0))
        {
            return Err("capacity");
        }
        if self
            .protection_cutoff_v
            .is_some_and(|v| !pos(v, self.nominal_v))
        {
            return Err("protection");
        }
        Ok(())
    }

    /// Rated energy, Wh, and whether it was derived from capacity.
    #[must_use]
    pub fn rated_wh(&self, capacity_mah: Option<f64>) -> Option<(f64, bool)> {
        if capacity_mah.is_none()
            && let Some(wh) = self.energy_wh
        {
            return Some((wh, false));
        }
        let mah = capacity_mah.or(self.capacity_mah)?;
        Some((mah * self.nominal_v / 1000.0, true))
    }
}

/// What a gauge module's board does, from its catalog `gauge` block.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ModuleFacts {
    /// Driver-level gauge key (`max17043`, `bq27441-g1a`, `dfr0528`).
    pub gauge: String,
    /// Charge currents the board can be set to, mA; empty when it does not
    /// charge.
    pub charge_ma: Vec<f64>,
    /// Charge voltage of its charger, V.
    pub charge_v: Option<f64>,
    /// Battery voltage range it accepts, V.
    pub battery_v: Option<[f64; 2]>,
    /// Its battery connector.
    pub battery_connector: Option<String>,
    /// The charger's termination current at each of `charge_ma`, mA, for
    /// the BQ27441 Taper Rate. It follows the programmed fast-charge current,
    /// not the setting: on the Babysitter 10 % of 1.51 A except in USB100
    /// mode (3.3 %), BQ24075 datasheet SLUS810N.
    pub termination_ma: Vec<f64>,
}

/// How a finding stands.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Do not combine them.
    Refuse,
    /// Possible, with a check on the bench first.
    Warn,
    /// For information.
    Info,
}

/// One result of [`compatibility`].
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Check {
    /// Stable code, translated by the interface.
    pub code: &'static str,
    /// How it stands.
    pub level: Level,
    /// Figures behind it.
    pub detail: serde_json::Value,
}

fn check(code: &'static str, level: Level, detail: serde_json::Value) -> Check {
    Check {
        code,
        level,
        detail,
    }
}

/// The largest Design Capacity a BQ27441 takes, mAh (SLUUAC9A).
pub const BQ_MAX_CAPACITY_MAH: f64 = 8000.0;
/// The largest Design Energy, mWh.
pub const BQ_MAX_ENERGY_MWH: f64 = 32_767.0;
/// The lowest Terminate Voltage the gauge defaults to and the floor used
/// here, mV.
pub const TERMINATE_FLOOR_MV: u16 = 3200;
/// Margin above a protection cut-off for the Terminate Voltage, mV, so the
/// gauge reaches 0 % before the cell's protection opens.
pub const TERMINATE_MARGIN_MV: u16 = 200;

/// What combining `battery` and `module` means, at a capacity the owner may
/// have set. Every pairing carries `not_physically_verified` until a bench
/// record says otherwise.
#[must_use]
pub fn compatibility(
    battery: &BatteryProfile,
    module: &ModuleFacts,
    capacity_mah: Option<f64>,
) -> Vec<Check> {
    use serde_json::json;
    let mut out = Vec::new();
    let Some(family) = gauges::gauge(&module.gauge) else {
        out.push(check(
            "unknown_gauge",
            Level::Refuse,
            json!({"gauge": module.gauge}),
        ));
        return out;
    };
    if battery.cells != 1 {
        out.push(check(
            "single_cell_gauge",
            Level::Refuse,
            json!({"cells": battery.cells}),
        ));
    }
    let cell_mv = battery.max_charge_v * 1000.0 / f64::from(battery.cells.max(1));
    if family.charge_mv != 0 && (f64::from(family.charge_mv) - cell_mv).abs() > 60.0 {
        // G1A models 4.2 V cells, G1B 4.3-4.35 V: the wrong one misjudges
        // the charge all along the curve.
        out.push(check(
            "gauge_chemistry_mismatch",
            Level::Refuse,
            json!({"gauge_mv": family.charge_mv, "cell_mv": cell_mv}),
        ));
    }
    if let Some(v) = module.charge_v
        && v > battery.max_charge_v + 0.05
    {
        out.push(check(
            "charger_voltage_above_cell",
            Level::Refuse,
            json!({"charge_v": v, "max_charge_v": battery.max_charge_v}),
        ));
    }
    let capacity = capacity_mah.or(battery.capacity_mah);
    if let Some(max) = battery.max_charge_ma {
        for ma in &module.charge_ma {
            if *ma > max {
                out.push(check(
                    "charge_current_above_battery",
                    Level::Refuse,
                    json!({"charge_ma": ma, "max_charge_ma": max}),
                ));
            }
        }
    } else if !module.charge_ma.is_empty() {
        out.push(check(
            "battery_charge_limit_unknown",
            Level::Warn,
            json!({}),
        ));
    }
    if let Some(rec) = battery.recommended_charge_ma {
        for ma in module.charge_ma.iter().filter(|ma| **ma > rec) {
            out.push(check(
                "charge_above_recommended",
                Level::Warn,
                json!({"charge_ma": ma, "recommended_ma": rec}),
            ));
        }
    }
    if let Some(ma) = preferred_charge(battery, module) {
        out.push(check(
            "preferred_charge",
            Level::Info,
            json!({"charge_ma": ma}),
        ));
    }
    if let (Some(cap), Some(top)) = (capacity, module.charge_ma.iter().copied().reduce(f64::max))
        && top > cap
    {
        out.push(check(
            "charge_above_1c",
            Level::Warn,
            json!({"charge_ma": top, "capacity_mah": cap}),
        ));
    }
    if family.configurable {
        if capacity.is_some_and(|c| c > BQ_MAX_CAPACITY_MAH) {
            out.push(check(
                "design_capacity_above_gauge",
                Level::Refuse,
                json!({"capacity_mah": capacity, "max": BQ_MAX_CAPACITY_MAH}),
            ));
        }
        if battery
            .rated_wh(capacity_mah)
            .is_some_and(|(wh, _)| wh * 1000.0 > BQ_MAX_ENERGY_MWH)
        {
            out.push(check("design_energy_above_gauge", Level::Refuse, json!({})));
        }
        if capacity.is_none() {
            out.push(check("capacity_needed", Level::Refuse, json!({})));
        }
    }
    if let Some([lo, hi]) = module.battery_v
        && (battery.max_charge_v > hi + 0.05
            || battery.protection_cutoff_v.is_some_and(|c| c < lo - 0.05))
    {
        out.push(check(
            "battery_outside_module_range",
            Level::Warn,
            json!({"module_v": [lo, hi], "max_charge_v": battery.max_charge_v, "cutoff_v": battery.protection_cutoff_v}),
        ));
    }
    if battery.protection {
        out.push(check(
            "cell_protection",
            Level::Info,
            json!({"cutoff_v": battery.protection_cutoff_v, "terminate_mv": terminate_mv(battery)}),
        ));
    } else {
        out.push(check("no_cell_protection", Level::Warn, json!({})));
    }
    if battery.connector.is_some() && battery.connector == module.battery_connector {
        // JST PH bodies fit; the wire order of LiPo packs is not standard.
        out.push(check(
            "connector_polarity_check",
            Level::Warn,
            json!({"connector": battery.connector}),
        ));
    } else if module.battery_connector.is_some() {
        out.push(check(
            "connector_differs",
            Level::Warn,
            json!({"battery": battery.connector, "module": module.battery_connector}),
        ));
    }
    if let Some(cut) = family.cutoff(None) {
        out.push(check(
            "ups_cutoff",
            Level::Info,
            json!({"off_below_percent": cut.off_below_percent}),
        ));
    }
    if !family.measures.has(gauges::Measures::CURRENT) {
        out.push(check("no_current_measurement", Level::Info, json!({})));
    }
    out.push(check(
        "not_physically_verified",
        Level::Warn,
        json!({"status": battery.status}),
    ));
    out
}

/// Whether nothing refuses the pairing.
#[must_use]
pub fn allowed(checks: &[Check]) -> bool {
    !checks.iter().any(|c| c.level == Level::Refuse)
}

/// The Terminate Voltage for a battery, mV: 200 mV above its protection
/// cut-off, never below 3200 mV (the gauge's default) nor above 3700 mV.
#[must_use]
pub fn terminate_mv(battery: &BatteryProfile) -> u16 {
    let from_cutoff = battery.protection_cutoff_v.map_or(0, |v| {
        (v * 1000.0 / f64::from(battery.cells.max(1))).round() as u16 + TERMINATE_MARGIN_MV
    });
    from_cutoff.clamp(TERMINATE_FLOOR_MV, 3700)
}

/// The module setting to charge this battery with when speed does not
/// matter: the fastest setting at or below the maker's recommended current.
/// `None` without a recommendation or a charger.
#[must_use]
pub fn preferred_charge(battery: &BatteryProfile, module: &ModuleFacts) -> Option<f64> {
    let rec = battery.recommended_charge_ma?;
    module
        .charge_ma
        .iter()
        .copied()
        .filter(|ma| *ma <= rec)
        .reduce(f64::max)
}

/// Taper Rate (0.1 h): Design Capacity / (0.1 x taper current), with the
/// taper current 10 % above the charger's termination current as TI advises
/// a margin, so the gauge sees "full" before the charger stops.
#[must_use]
pub fn taper_rate(capacity_mah: f64, termination_ma: f64) -> Option<u16> {
    let taper_ma = termination_ma * 1.1;
    (taper_ma > 0.0 && capacity_mah > 0.0)
        .then(|| (capacity_mah * 10.0 / taper_ma).round().clamp(1.0, 2000.0) as u16)
}

/// The `battery_gauge` block for a gauge on a battery: driver, identity and,
/// for a BQ27441, Design Capacity, Design Energy, Terminate Voltage and Taper
/// Rate. `charge_ma` is the charge current the module is set to.
#[must_use]
pub fn gauge_parameters(
    module: &ModuleFacts,
    battery: Option<&BatteryProfile>,
    capacity_mah: Option<f64>,
    charge_ma: Option<f64>,
    low_power: bool,
) -> Option<GaugeConfig> {
    let family = gauges::gauge(&module.gauge)?;
    let driver = GaugeDriver::parse(family.driver)?;
    let mut g = GaugeConfig {
        driver,
        address: family.address,
        low_power: low_power && family.sleep == gauges::Sleep::Commanded,
        ..GaugeConfig::default()
    };
    if !family.configurable {
        return Some(g);
    }
    g.chem_id = family.identity;
    let Some(b) = battery else {
        return Some(g);
    };
    let capacity = capacity_mah.or(b.capacity_mah)?;
    g.design_capacity_mah = capacity.min(BQ_MAX_CAPACITY_MAH).round() as u16;
    g.design_energy_mwh = b.rated_wh(capacity_mah).map_or(0, |(wh, _)| {
        (wh * 1000.0).min(BQ_MAX_ENERGY_MWH).round() as u16
    });
    g.terminate_mv = terminate_mv(b);
    // The setting in use; the battery's preferred one when not said. Without
    // the termination of that setting the gauge keeps its own Taper Rate.
    let setting = charge_ma
        .or_else(|| preferred_charge(b, module))
        .or_else(|| module.charge_ma.first().copied());
    g.taper_rate = setting
        .and_then(|ma| module.charge_ma.iter().position(|m| (m - ma).abs() < 1.0))
        .and_then(|i| module.termination_ma.get(i).copied())
        .and_then(|term| taper_rate(capacity, term))
        .unwrap_or(0);
    Some(g)
}

/// A UPS module's cut-off as the Hub explains it.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct UpsCutoff {
    /// Version name, or `unknown`.
    pub version: &'static str,
    /// Whether the version register value is documented.
    pub version_documented: bool,
    /// Output off below this charge.
    pub off_below_percent: u8,
    /// `undocumented`, `manual` or `auto_with_charger`.
    pub restart: &'static str,
    /// The charge the restart needs.
    pub restart_percent: Option<u8>,
    /// The critical level the Hub uses at least: 5 points above the cut-off.
    pub critical_at_least: f64,
}

/// The cut-off of a gauge model at a firmware version string (`0x11`).
#[must_use]
pub fn ups_cutoff(gauge: &str, firmware: Option<&str>) -> Option<UpsCutoff> {
    let family = gauges::gauge(gauge)?;
    let version = firmware.and_then(|f| u8::from_str_radix(f.trim_start_matches("0x"), 16).ok());
    let known = version.is_some_and(|v| family.cutoffs.iter().any(|c| c.version == v));
    let cut = family.cutoff(version)?;
    let (restart, at) = match cut.restart {
        Restart::Undocumented => ("undocumented", None),
        Restart::Manual(p) => ("manual", Some(p)),
        Restart::AutoWithCharger(p) => ("auto_with_charger", Some(p)),
    };
    Some(UpsCutoff {
        version: if known { cut.name } else { "unknown" },
        version_documented: known && cut.register_documented,
        off_below_percent: cut.off_below_percent,
        restart,
        restart_percent: at,
        critical_at_least: f64::from(cut.off_below_percent) + 5.0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn laskakit() -> BatteryProfile {
        BatteryProfile {
            id: "laskakit-lipol-6060100-5000".into(),
            name: "LaskaKit LiPol 6060100 5000 mAh".into(),
            chemistry: "lipo".into(),
            cells: 1,
            nominal_v: 3.7,
            max_charge_v: 4.2,
            capacity_mah: Some(5000.0),
            energy_wh: Some(18.5),
            protection: true,
            protection_cutoff_v: Some(3.0),
            connector: Some("jst_ph_2_0".into()),
            polarity: Some("unverified".into()),
            max_charge_ma: Some(2000.0),
            recommended_charge_ma: Some(1000.0),
            max_discharge_ma: Some(2000.0),
            status: "planned".into(),
            capacity_set_by_owner: false,
            sources: vec![],
        }
    }

    fn babysitter() -> ModuleFacts {
        ModuleFacts {
            gauge: "bq27441-g1a".into(),
            // S2: USB100, USB500, ISET 590 ohm (890 / 590 = 1.51 A).
            charge_ma: vec![100.0, 500.0, 1508.0],
            charge_v: Some(4.2),
            battery_v: Some([3.3, 4.2]),
            battery_connector: Some("jst_ph_2_0".into()),
            // 3.3 % of 1.51 A in USB100, 10 % otherwise (BQ24075).
            termination_ma: vec![50.0, 151.0, 151.0],
        }
    }

    fn codes(c: &[Check]) -> Vec<&'static str> {
        c.iter().map(|c| c.code).collect()
    }

    #[test]
    fn the_laskakit_cell_fits_the_babysitter_after_bench_checks() {
        let c = compatibility(&laskakit(), &babysitter(), None);
        assert!(allowed(&c), "{:?}", codes(&c));
        let found = codes(&c);
        assert!(found.contains(&"connector_polarity_check"));
        assert!(found.contains(&"not_physically_verified"));
        // The cut-off at 3.0 V is under the module's 3.3 V battery range.
        assert!(found.contains(&"battery_outside_module_range"));
    }

    #[test]
    fn the_laskakit_cell_prefers_500_ma_and_warns_above_0_2c() {
        assert_eq!(preferred_charge(&laskakit(), &babysitter()), Some(500.0));
        let c = compatibility(&laskakit(), &babysitter(), None);
        let above: Vec<_> = c
            .iter()
            .filter(|c| c.code == "charge_above_recommended")
            .collect();
        assert_eq!(above.len(), 1, "only the 1.5 A setting");
        assert_eq!(above[0].level, Level::Warn);
        assert!(allowed(&c), "faster is allowed, below the cell's 2 A");
        // No recommendation: no preference.
        let mut b = laskakit();
        b.recommended_charge_ma = None;
        assert!(preferred_charge(&b, &babysitter()).is_none());
    }

    #[test]
    fn a_g1b_is_refused_for_a_4_2_v_cell() {
        let mut m = babysitter();
        m.gauge = "bq27441-g1b".into();
        let c = compatibility(&laskakit(), &m, None);
        assert!(!allowed(&c));
        assert!(codes(&c).contains(&"gauge_chemistry_mismatch"));
    }

    #[test]
    fn a_charger_faster_than_the_cell_allows_is_refused() {
        let mut b = laskakit();
        b.max_charge_ma = Some(1000.0);
        assert!(
            codes(&compatibility(&b, &babysitter(), None))
                .contains(&"charge_current_above_battery")
        );
        let mut hat = ModuleFacts {
            gauge: "dfr0528".into(),
            charge_ma: vec![1600.0],
            charge_v: Some(4.2),
            ..ModuleFacts::default()
        };
        let c = compatibility(&laskakit(), &hat, None);
        assert!(allowed(&c), "1.6 A into a 2 A cell");
        assert!(codes(&c).contains(&"ups_cutoff") && codes(&c).contains(&"no_current_measurement"));
        hat.charge_v = Some(4.35);
        assert!(!allowed(&compatibility(&laskakit(), &hat, None)));
    }

    #[test]
    fn bq27441_parameters_come_from_the_profile() {
        let g =
            gauge_parameters(&babysitter(), Some(&laskakit()), None, Some(500.0), true).unwrap();
        assert_eq!(g.driver, GaugeDriver::Bq27441);
        assert_eq!(g.chem_id, 0x0128);
        assert_eq!(g.design_capacity_mah, 5000);
        assert_eq!(g.design_energy_mwh, 18_500);
        assert_eq!(g.terminate_mv, 3200, "3.0 V cut-off + 0.2 V");
        // USB500: termination 10 % of the programmed 1.51 A, 151 mA; taper
        // 10 % above, 166 mA: 5000 x 10 / 166.1.
        assert_eq!(g.taper_rate, 301);
        // USB100 terminates at 3.3 % of 1.51 A, 50 mA: 5000 x 10 / 55.
        let slow =
            gauge_parameters(&babysitter(), Some(&laskakit()), None, Some(100.0), true).unwrap();
        assert_eq!(slow.taper_rate, 909);
        // Not said: the battery's preferred setting, 500 mA, not the first one.
        let default = gauge_parameters(&babysitter(), Some(&laskakit()), None, None, true).unwrap();
        assert_eq!(default.taper_rate, 301);
        // A setting the module does not have keeps the gauge's own rate.
        let odd =
            gauge_parameters(&babysitter(), Some(&laskakit()), None, Some(700.0), true).unwrap();
        assert_eq!(odd.taper_rate, 0);
        assert!(!g.low_power, "a BQ27441 sleeps by itself");
        assert!(g.is_valid());
        // The owner's capacity wins; energy follows it at the nominal voltage.
        let g = gauge_parameters(
            &babysitter(),
            Some(&laskakit()),
            Some(4500.0),
            Some(500.0),
            false,
        )
        .unwrap();
        assert_eq!(g.design_capacity_mah, 4500);
        assert_eq!(g.design_energy_mwh, 16_650);
        // A MAX17043 gets no parameter at all.
        let max = ModuleFacts {
            gauge: "max17043".into(),
            ..ModuleFacts::default()
        };
        let g = gauge_parameters(&max, Some(&laskakit()), None, None, true).unwrap();
        assert_eq!(g.design_capacity_mah, 0);
        assert!(g.low_power && g.is_valid());
    }

    #[test]
    fn the_ups_cutoff_follows_the_reported_version() {
        let v11 = ups_cutoff("dfr0528", Some("0x11")).unwrap();
        assert_eq!(
            (v11.version, v11.off_below_percent, v11.restart),
            ("V1.1", 5, "manual")
        );
        assert!(v11.version_documented);
        // V1.2 restarts by itself, but which value it reports is not
        // documented: 0x12 is an unknown version, with no automatic restart.
        let v12 = ups_cutoff("dfr0528", Some("0x12")).unwrap();
        assert_eq!((v12.version, v12.restart), ("unknown", "undocumented"));
        assert!(!v12.version_documented);
        let unknown = ups_cutoff("dfr0528", None).unwrap();
        assert_eq!(
            (unknown.version, unknown.off_below_percent),
            ("unknown", 10)
        );
        assert!((unknown.critical_at_least - 15.0).abs() < 1e-9);
        assert!(ups_cutoff("max17043", None).is_none());
    }

    #[test]
    fn a_profile_with_impossible_figures_is_refused() {
        assert!(laskakit().validate().is_ok());
        let mut b = laskakit();
        b.max_charge_v = 3.0;
        assert!(b.validate().is_err());
        assert!((laskakit().rated_wh(None).unwrap().0 - 18.5).abs() < 1e-9);
        assert!((laskakit().rated_wh(Some(4000.0)).unwrap().0 - 14.8).abs() < 1e-9);
    }
}
