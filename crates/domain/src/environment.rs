//! Derived environment figures: VPD, DLI and energy.
//!
//! Pure functions over readings Edge already stores. Nothing here is sent to a
//! device or used by the irrigation gate.
//!
//! # Assumptions
//!
//! - **VPD** is the *air* vapour pressure deficit. Saturation pressure uses the
//!   FAO-56 form `0.6108 · exp(17.27·T / (T + 237.3))` kPa, valid for ordinary
//!   room temperatures. Leaf temperature is assumed equal to air temperature,
//!   because no leaf sensor exists; a lit leaf is usually a little warmer, so
//!   the true leaf VPD is usually a little higher.
//! - **DLI** integrates PPFD (µmol/m²/s) over time with the trapezoid rule and
//!   divides by 10⁶, giving mol/m²/day for the window. Lux is never used: lux
//!   is weighted for the human eye and is not convertible to PPFD without the
//!   lamp's spectrum.
//! - Gaps longer than `max_gap_ms` are **not bridged**. Missing time adds
//!   nothing, so a DLI or energy figure with gaps is a lower bound, and the
//!   covered time is returned so a caller can say so.

/// Saturation vapour pressure over water, kPa (FAO-56 eq. 11).
#[must_use]
pub fn saturation_vapour_pressure_kpa(temperature_c: f64) -> f64 {
    0.6108 * (17.27 * temperature_c / (temperature_c + 237.3)).exp()
}

/// Air vapour pressure deficit, kPa, or `None` for an implausible input.
#[must_use]
pub fn vpd_kpa(temperature_c: f64, relative_humidity: f64) -> Option<f64> {
    if !temperature_c.is_finite()
        || !relative_humidity.is_finite()
        || !(-40.0..=85.0).contains(&temperature_c)
        || !(0.0..=100.0).contains(&relative_humidity)
    {
        return None;
    }
    Some(saturation_vapour_pressure_kpa(temperature_c) * (1.0 - relative_humidity / 100.0))
}

/// Result of integrating a reading over time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Integral {
    /// The integral, in the reading's unit times seconds.
    pub value_seconds: f64,
    /// How much of the span between the first and last reading was covered.
    pub covered_ms: i64,
}

/// Trapezoidal integral of `(time_ms, value)` readings in time order.
///
/// An interval longer than `max_gap_ms`, or between unordered times, adds
/// nothing. Non-finite values are skipped.
#[must_use]
pub fn integrate(points: &[(i64, f64)], max_gap_ms: i64) -> Integral {
    let mut out = Integral {
        value_seconds: 0.0,
        covered_ms: 0,
    };
    let mut previous: Option<(i64, f64)> = None;
    for &(t, v) in points {
        if !v.is_finite() {
            continue;
        }
        if let Some((t0, v0)) = previous {
            let dt = t - t0;
            if dt > 0 && dt <= max_gap_ms {
                out.value_seconds += (v0 + v) / 2.0 * dt as f64 / 1000.0;
                out.covered_ms += dt;
            }
        }
        previous = Some((t, v));
    }
    out
}

/// Daily light integral, mol/m², from PPFD readings in µmol/m²/s.
#[must_use]
pub fn dli_mol_m2(ppfd: &[(i64, f64)], max_gap_ms: i64) -> Integral {
    let mut sum = integrate(ppfd, max_gap_ms);
    sum.value_seconds /= 1_000_000.0;
    sum
}

/// Energy, watt-hours, from power readings in watts.
#[must_use]
pub fn energy_wh(power_w: &[(i64, f64)], max_gap_ms: i64) -> Integral {
    let mut sum = integrate(power_w, max_gap_ms);
    sum.value_seconds /= 3600.0;
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vpd_matches_reference_values() {
        // FAO-56 Table 2.3 gives es(20 °C) = 2.338 kPa and es(30 °C) = 4.243 kPa.
        assert!((saturation_vapour_pressure_kpa(20.0) - 2.338).abs() < 0.001);
        assert!((saturation_vapour_pressure_kpa(30.0) - 4.243).abs() < 0.001);
        let vpd = vpd_kpa(25.0, 60.0).unwrap();
        assert!((vpd - 1.267).abs() < 0.001, "{vpd}");
        assert_eq!(vpd_kpa(25.0, 100.0), Some(0.0));
        assert_eq!(vpd_kpa(25.0, 101.0), None);
        assert_eq!(vpd_kpa(f64::NAN, 50.0), None);
    }

    #[test]
    fn dli_integrates_ppfd_and_does_not_bridge_gaps() {
        // 12 h at a constant 200 µmol/m²/s is 8.64 mol/m².
        let hour = 3_600_000;
        let steady: Vec<_> = (0..=12).map(|h| (h * hour, 200.0)).collect();
        let dli = dli_mol_m2(&steady, hour);
        assert!((dli.value_seconds - 8.64).abs() < 1e-9);
        assert_eq!(dli.covered_ms, 12 * hour);
        // A 2 h hole adds nothing and is reported as uncovered.
        let gapped = [(0, 200.0), (hour, 200.0), (3 * hour, 200.0)];
        let dli = dli_mol_m2(&gapped, hour);
        assert!((dli.value_seconds - 0.72).abs() < 1e-9);
        assert_eq!(dli.covered_ms, hour);
        assert_eq!(dli_mol_m2(&[], hour).value_seconds, 0.0);
    }

    #[test]
    fn energy_integrates_power_in_watt_hours() {
        let minute = 60_000;
        let lamp: Vec<_> = (0..=60).map(|m| (m * minute, 18.7)).collect();
        let e = energy_wh(&lamp, 5 * minute);
        assert!((e.value_seconds - 18.7).abs() < 1e-9);
        let ramp = [(0, 0.0), (3_600_000, 20.0)];
        assert!((energy_wh(&ramp, 3_600_000).value_seconds - 10.0).abs() < 1e-9);
        assert_eq!(energy_wh(&[(0, f64::NAN), (1000, 1.0)], 5000).covered_ms, 0);
    }
}
