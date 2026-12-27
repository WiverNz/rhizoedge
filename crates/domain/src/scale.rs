//! Scale arithmetic (M16, ADR-020): a calibration from a zero and a
//! reference series, grams from raw counts, stillness, the excitation load of
//! a NAU7802 and what a mass before and after says about a dose (MOD-13).
//!
//! Pure and deterministic: no storage, no clock, no JSON. The Hub reads the
//! series and settings, binds each calibration to its physical unit and turns
//! the results into responses. A scale is never a safety input and never a
//! reason to water; the dose check is diagnostic.
use serde::Serialize;

/// Readings this close to either rail of the 24-bit converter are an
/// overload or a wiring fault.
pub const RAIL: f64 = 8_388_607.0 - 64.0;

/// The accepted calibration of the scale's current physical unit.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Calibration {
    /// Raw reading with nothing on the platform.
    pub zero_raw: f64,
    /// Counts per gram (sign as the wiring gives it).
    pub counts_per_gram: f64,
    /// One-sigma noise of a reading, grams.
    pub noise_g: f64,
    /// Reference mass used, grams.
    pub reference_g: f64,
}

impl Calibration {
    /// Grams for a raw reading.
    #[must_use]
    pub fn grams(&self, raw: f64) -> f64 {
        (raw - self.zero_raw) / self.counts_per_gram
    }
    /// The smallest change this scale can tell from its noise: three sigma
    /// of two readings plus one count of resolution.
    #[must_use]
    pub fn min_detectable_g(&self) -> f64 {
        3.0 * self.noise_g * std::f64::consts::SQRT_2 + 1.0 / self.counts_per_gram.abs()
    }
}

/// The NAU7802's excitation limit (datasheet: LDO load at most 10 mA).
pub const EXCITATION_MAX_MA: f64 = 10.0;

/// Excitation current of the bridges on one NAU7802, mA, from the
/// excitation and each bridge's input resistance. `None` when a resistance
/// is unknown: the configuration then needs a measurement first.
#[must_use]
pub fn excitation_ma(excitation_mv: u16, bridges_ohm: &[Option<f64>]) -> Option<f64> {
    let conductance: f64 = bridges_ohm
        .iter()
        .map(|r| r.filter(|r| r.is_finite() && *r > 0.0).map(|r| 1.0 / r))
        .sum::<Option<f64>>()?;
    Some(f64::from(excitation_mv) * conductance)
}

/// One burst as the Node reported it.
#[derive(Clone, Debug, PartialEq)]
pub struct Raw {
    /// When the Hub received it, Unix ms.
    pub at: i64,
    /// Mean raw counts, absent for a failed read.
    pub raw: Option<f64>,
    /// Burst spread, counts.
    pub spread: Option<f64>,
    /// Quality the Node gave.
    pub quality: String,
}

impl Raw {
    /// At a rail: overload or wiring fault.
    #[must_use]
    pub fn saturated(&self) -> bool {
        self.raw.is_some_and(|r| r.abs() >= RAIL)
    }
    /// A reading the Node could not take.
    #[must_use]
    pub fn fault(&self) -> bool {
        self.quality == "fault" || self.raw.is_none()
    }
}

/// One reading in grams.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Mass {
    /// When the Hub received it, Unix ms.
    pub at: i64,
    /// Grams on the platform.
    pub gross_g: f64,
    /// Grams after this unit's tare.
    pub net_g: f64,
    /// Burst spread in grams.
    pub spread_g: f64,
    /// Whether the reading was still.
    pub stable: bool,
}

/// Grams of the readings that have them: calibrated, answered, not at a rail.
/// A reading is still when its burst spread is at most `stability_g`.
#[must_use]
pub fn masses(raws: &[Raw], cal: &Calibration, stability_g: f64, tare: Option<f64>) -> Vec<Mass> {
    raws.iter()
        .filter(|r| !r.fault() && !r.saturated())
        .filter_map(|r| {
            let gross = cal.grams(r.raw?);
            let spread_g = r.spread.unwrap_or(0.0) / cal.counts_per_gram.abs();
            Some(Mass {
                at: r.at,
                gross_g: gross,
                net_g: gross - tare.unwrap_or(0.0),
                spread_g,
                stable: r.quality == "ok" && spread_g <= stability_g,
            })
        })
        .collect()
}

/// Mean, standard deviation and count of stable readings in `[from, to]`.
#[must_use]
pub fn steady(ms: &[Mass], from: i64, to: i64) -> Option<(f64, f64, usize)> {
    let inside: Vec<&Mass> = ms.iter().filter(|m| m.at >= from && m.at <= to).collect();
    let newest = inside.iter().rev().find(|m| m.stable)?;
    let tolerance = (newest.spread_g * 2.0).max(1.0);
    // The latest still run in the window: a load that changed inside it (a
    // reference put on, a pot moved) starts a new run.
    let v: Vec<f64> = inside
        .iter()
        .rev()
        .skip_while(|m| !m.stable)
        .map_while(|m| (m.stable && (m.net_g - newest.net_g).abs() <= tolerance).then_some(m.net_g))
        .collect();
    if v.len() < 2 {
        return None;
    }
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    Some((mean, sd, v.len()))
}

/// Mean and spread of raw counts: the zero and reference of a calibration.
#[must_use]
pub fn raw_series(raws: &[Raw]) -> Option<(f64, f64, usize)> {
    let ok: Vec<&Raw> = raws
        .iter()
        .filter(|r| !r.fault() && !r.saturated() && r.quality == "ok")
        .collect();
    let newest = ok.last()?.raw?;
    let mut spreads: Vec<f64> = ok.iter().filter_map(|r| r.spread).collect();
    spreads.sort_by(f64::total_cmp);
    let tolerance = spreads
        .get(spreads.len() / 2)
        .copied()
        .unwrap_or(0.0)
        .mul_add(4.0, 64.0);
    // Only the latest still run: readings from before the load changed (the
    // empty platform before the reference went on) are not part of it.
    let v: Vec<f64> = ok
        .iter()
        .rev()
        .map_while(|r| r.raw.filter(|x| (x - newest).abs() <= tolerance))
        .collect();
    if v.len() < 3 {
        return None;
    }
    let n = v.len() as f64;
    let mean = v.iter().sum::<f64>() / n;
    let sd = (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0)).sqrt();
    Some((mean, sd, v.len()))
}

/// A calibration from a zero and a reference series, or the reason not.
///
/// # Errors
/// `too_small` when the reference barely moves the reading, `noisy` when
/// the scale is not still enough for the reference used.
pub fn compute(
    zero: (f64, f64),
    reference: (f64, f64),
    grams: f64,
) -> Result<Calibration, &'static str> {
    if !(grams.is_finite() && grams > 0.0 && grams <= 200_000.0) {
        return Err("invalid_reference");
    }
    let delta = reference.0 - zero.0;
    let noise_counts = zero.1.max(reference.1);
    if delta.abs() < 500.0 || delta.abs() < 30.0 * noise_counts.max(1.0) {
        return Err("too_small");
    }
    let counts_per_gram = delta / grams;
    let noise_g = noise_counts / counts_per_gram.abs();
    if noise_g > grams * 0.02 {
        return Err("noisy");
    }
    Ok(Calibration {
        zero_raw: zero.0,
        counts_per_gram,
        noise_g,
        reference_g: grams,
    })
}

/// The outcome of one scale for one dose.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct DoseCheck {
    /// confirmed, not_detected, inconclusive or unavailable.
    pub outcome: &'static str,
    /// Measured change, grams (sign: water delivered).
    pub measured_g: Option<f64>,
    /// The same at the configured density.
    pub measured_ml: Option<f64>,
    /// Smallest change this check can tell from noise.
    pub min_detectable_g: Option<f64>,
    /// Measured and estimated differ by more than 30 %.
    pub mismatch: bool,
    /// Why the outcome is not stronger.
    pub reason: Option<&'static str>,
}

/// What a scale's mass before and after says about a dose of `expected_ml`.
///
/// A reservoir scale can only show water *leaving* the reservoir, never
/// that it reached the plant; a plant or receiving-container scale shows it
/// arriving. Not enough evidence is `inconclusive` or `unavailable`, never
/// a success or a failure.
#[must_use]
pub fn check_dose(
    role: &str,
    cal: Option<&Calibration>,
    density: f64,
    before: Option<(f64, f64, usize)>,
    after: Option<(f64, f64, usize)>,
    expected_ml: f64,
) -> DoseCheck {
    let none = |outcome, reason| DoseCheck {
        outcome,
        measured_g: None,
        measured_ml: None,
        min_detectable_g: None,
        mismatch: false,
        reason: Some(reason),
    };
    let Some(cal) = cal else {
        return none("unavailable", "not_calibrated");
    };
    let (Some(b), Some(a)) = (before, after) else {
        return DoseCheck {
            min_detectable_g: Some(cal.min_detectable_g()),
            ..none("inconclusive", "not_steady")
        };
    };
    let floor = cal.min_detectable_g() + 2.0 * b.1.max(a.1);
    let change = if role == "reservoir" {
        b.0 - a.0
    } else {
        a.0 - b.0
    };
    let expected_g = expected_ml * density;
    let base = DoseCheck {
        outcome: "inconclusive",
        measured_g: Some(change),
        measured_ml: Some(change / density),
        min_detectable_g: Some(floor),
        mismatch: false,
        reason: None,
    };
    if expected_g < 2.0 * floor {
        return DoseCheck {
            reason: Some("below_resolution"),
            ..base
        };
    }
    if change >= 0.5 * expected_g {
        let mismatch = (change - expected_g).abs() > 0.3 * expected_g;
        return DoseCheck {
            outcome: "confirmed",
            mismatch,
            ..base
        };
    }
    if change < floor.max(0.2 * expected_g) {
        return DoseCheck {
            outcome: "not_detected",
            ..base
        };
    }
    DoseCheck {
        reason: Some("partial"),
        ..base
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    fn cal() -> Calibration {
        compute(
            (-12_480.0, 80.0),
            (-12_480.0 + 418.6 * 1_000.0, 85.0),
            1_000.0,
        )
        .unwrap()
    }

    #[test]
    fn calibration_from_zero_and_reference() {
        let c = cal();
        assert!((c.counts_per_gram - 418.6).abs() < 1e-9);
        assert!((c.grams(-12_480.0 + 418.6 * 250.0) - 250.0).abs() < 1e-9);
        assert!(c.noise_g < 0.25 && c.min_detectable_g() < 1.1);
        assert_eq!(compute((0.0, 10.0), (200.0, 10.0), 100.0), Err("too_small"));
        // Noise between 1/50 and 1/30 of the step: large enough to refuse.
        assert_eq!(
            compute((0.0, 30_000.0), (1_200_000.0, 30_000.0), 100.0).map(|_| ()),
            Err("noisy")
        );
        assert_eq!(
            compute((0.0, 1.0), (1e6, 1.0), -5.0).map(|_| ()),
            Err("invalid_reference")
        );
    }

    #[test]
    fn dose_outcomes_never_overclaim() {
        let c = cal();
        let steady = |g: f64| Some((g, 0.2, 5));
        assert_eq!(
            check_dose("dose", None, 1.0, steady(0.0), steady(40.0), 40.0).outcome,
            "unavailable"
        );
        assert_eq!(
            check_dose("dose", Some(&c), 1.0, None, steady(40.0), 40.0).outcome,
            "inconclusive"
        );
        let ok = check_dose("dose", Some(&c), 1.0, steady(100.0), steady(139.0), 40.0);
        assert_eq!((ok.outcome, ok.mismatch), ("confirmed", false));
        let low = check_dose("dose", Some(&c), 1.0, steady(100.0), steady(124.0), 40.0);
        assert_eq!((low.outcome, low.mismatch), ("confirmed", true));
        assert_eq!(
            check_dose(
                "plant",
                Some(&c),
                1.0,
                steady(1_900.0),
                steady(1_900.3),
                40.0
            )
            .outcome,
            "not_detected"
        );
        // A reservoir that went down shows water left it, in the other sign.
        assert_eq!(
            check_dose(
                "reservoir",
                Some(&c),
                1.0,
                steady(3_000.0),
                steady(2_960.5),
                40.0
            )
            .outcome,
            "confirmed"
        );
        // A dose below what this scale can resolve proves nothing either way.
        assert_eq!(
            check_dose("dose", Some(&c), 1.0, steady(0.0), steady(0.0), 1.0).reason,
            Some("below_resolution")
        );
    }

    #[test]
    fn masses_mark_stillness_and_skip_faults_and_rails() {
        let c = cal();
        let raw = |at, grams: f64, spread: f64, quality: &str| Raw {
            at,
            raw: Some(-12_480.0 + 418.6 * grams),
            spread: Some(spread),
            quality: quality.into(),
        };
        let raws = [
            raw(1, 100.0, 418.6, "ok"),
            raw(2, 100.0, 4186.0, "ok"),
            raw(3, 100.0, 0.0, "suspect"),
            Raw {
                at: 4,
                raw: Some(RAIL + 1.0),
                spread: None,
                quality: "ok".into(),
            },
            Raw {
                at: 5,
                raw: None,
                spread: None,
                quality: "fault".into(),
            },
        ];
        let ms = masses(&raws, &c, 2.0, Some(40.0));
        assert_eq!(ms.len(), 3);
        assert!((ms[0].gross_g - 100.0).abs() < 1e-6 && (ms[0].net_g - 60.0).abs() < 1e-6);
        assert_eq!(
            ms.iter().map(|m| m.stable).collect::<Vec<_>>(),
            [true, false, false]
        );
    }

    #[test]
    fn excitation_of_two_bridges() {
        // 2 x 990 ohm in parallel at 3.0 V: 6.06 mA.
        let ma = excitation_ma(3_000, &[Some(990.0), Some(990.0)]).unwrap();
        assert!((ma - 6.0606).abs() < 1e-3, "{ma}");
        assert_eq!(excitation_ma(3_000, &[Some(990.0), None]), None);
        assert_eq!(excitation_ma(3_000, &[Some(-1.0)]), None);
    }
}
