//! Calibration arithmetic shared by the Hub's calibration pages (M13-057):
//! the delivery rate of a pump from cup measurements, and the stability of a
//! series of readings. Pure, so the interface never computes a coefficient
//! of its own.

/// The spread of a series.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Stability {
    /// How many values.
    pub n: usize,
    /// Their mean.
    pub mean: f64,
    /// Sample standard deviation; 0 for one value.
    pub stdev: f64,
    /// Smallest.
    pub min: f64,
    /// Largest.
    pub max: f64,
}

impl Stability {
    /// Standard deviation relative to the mean, or `None` for a mean of 0.
    #[must_use]
    pub fn relative(&self) -> Option<f64> {
        (self.mean.abs() > f64::EPSILON).then(|| self.stdev / self.mean.abs())
    }
}

/// The spread of finite values; `None` without any.
#[must_use]
pub fn stability(values: &[f64]) -> Option<Stability> {
    let v: Vec<f64> = values.iter().copied().filter(|x| x.is_finite()).collect();
    if v.is_empty() {
        return None;
    }
    let n = v.len();
    #[allow(clippy::cast_precision_loss)]
    let mean = v.iter().sum::<f64>() / n as f64;
    #[allow(clippy::cast_precision_loss)]
    let stdev = if n > 1 {
        (v.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1) as f64).sqrt()
    } else {
        0.0
    };
    Some(Stability {
        n,
        mean,
        stdev,
        min: v.iter().copied().fold(f64::INFINITY, f64::min),
        max: v.iter().copied().fold(f64::NEG_INFINITY, f64::max),
    })
}

/// One run of a pump into a cup: the volume a person measured and how long
/// the Node reports the pump ran.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CupRun {
    /// Measured volume, ml.
    pub measured_ml: f64,
    /// Run time the Node reported, ms.
    pub run_ms: u64,
}

/// Why a rate cannot be used.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RateProblem {
    /// Fewer runs than needed.
    TooFewRuns,
    /// A run without water or time.
    EmptyRun,
    /// Outside 0.1-100 ml/s, the range of `node.config` (mqtt-v1 §5.7).
    OutOfContract,
    /// Outside the range the Node was provisioned with (`provision pump-rate`).
    OutsideNodeRange,
    /// The runs differ by more than [`MAX_RELATIVE_SPREAD`].
    Unstable,
}

impl RateProblem {
    /// Stable code.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::TooFewRuns => "too_few_runs",
            Self::EmptyRun => "empty_run",
            Self::OutOfContract => "out_of_contract",
            Self::OutsideNodeRange => "outside_node_range",
            Self::Unstable => "unstable",
        }
    }
}

/// Runs a calibration needs.
pub const MIN_RUNS: usize = 3;
/// Largest spread of the per-run rates a calibration accepts.
pub const MAX_RELATIVE_SPREAD: f64 = 0.10;

/// A pump's rate from cup runs.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rate {
    /// The rate to configure: total volume over total time, ml/s.
    pub ml_per_second: f64,
    /// The spread of the per-run rates.
    pub runs: Stability,
}

/// The rate of a pump, or why it cannot be used. `node_range_ml_per_min` is
/// what the Node reports it was provisioned with, if it does.
///
/// # Errors
/// The first problem in the order of [`RateProblem`].
pub fn pump_rate(
    runs: &[CupRun],
    node_range_ml_per_min: Option<[u16; 2]>,
) -> Result<Rate, (RateProblem, Option<Rate>)> {
    if runs
        .iter()
        .any(|r| !(r.measured_ml.is_finite() && r.measured_ml > 0.0) || r.run_ms == 0)
    {
        return Err((RateProblem::EmptyRun, None));
    }
    #[allow(clippy::cast_precision_loss)]
    let per_run: Vec<f64> = runs
        .iter()
        .map(|r| r.measured_ml / (r.run_ms as f64 / 1000.0))
        .collect();
    let Some(spread) = stability(&per_run) else {
        return Err((RateProblem::TooFewRuns, None));
    };
    let ml: f64 = runs.iter().map(|r| r.measured_ml).sum();
    #[allow(clippy::cast_precision_loss)]
    let seconds: f64 = runs.iter().map(|r| r.run_ms as f64).sum::<f64>() / 1000.0;
    let rate = Rate {
        ml_per_second: ml / seconds,
        runs: spread,
    };
    if runs.len() < MIN_RUNS {
        return Err((RateProblem::TooFewRuns, Some(rate)));
    }
    if !(0.1..=100.0).contains(&rate.ml_per_second) {
        return Err((RateProblem::OutOfContract, Some(rate)));
    }
    if let Some([lo, hi]) = node_range_ml_per_min {
        let per_min = rate.ml_per_second * 60.0;
        if per_min < f64::from(lo) || per_min > f64::from(hi) {
            return Err((RateProblem::OutsideNodeRange, Some(rate)));
        }
    }
    if spread.relative().is_none_or(|r| r > MAX_RELATIVE_SPREAD) {
        return Err((RateProblem::Unstable, Some(rate)));
    }
    Ok(rate)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn run(ml: f64, ms: u64) -> CupRun {
        CupRun {
            measured_ml: ml,
            run_ms: ms,
        }
    }

    #[test]
    fn three_steady_runs_give_the_total_over_the_time() {
        let r = pump_rate(&[run(20.0, 5000), run(21.0, 5000), run(19.5, 5000)], None).unwrap();
        assert!((r.ml_per_second - 4.033).abs() < 0.001);
        assert_eq!(r.runs.n, 3);
        assert!(r.runs.relative().unwrap() < 0.05);
    }

    #[test]
    fn problems_are_named_and_the_estimate_is_still_shown() {
        assert_eq!(pump_rate(&[], None).unwrap_err().0, RateProblem::TooFewRuns);
        let (p, est) = pump_rate(&[run(20.0, 5000)], None).unwrap_err();
        assert_eq!(p, RateProblem::TooFewRuns);
        assert!((est.unwrap().ml_per_second - 4.0).abs() < 1e-9);
        assert_eq!(
            pump_rate(&[run(0.0, 5000)], None).unwrap_err().0,
            RateProblem::EmptyRun
        );
        let unsteady = [run(10.0, 5000), run(20.0, 5000), run(30.0, 5000)];
        assert_eq!(
            pump_rate(&unsteady, None).unwrap_err().0,
            RateProblem::Unstable
        );
        let steady = [run(20.0, 5000), run(20.0, 5000), run(20.0, 5000)];
        // 4 ml/s is 240 ml/min, outside a Node provisioned for 50-200.
        assert_eq!(
            pump_rate(&steady, Some([50, 200])).unwrap_err().0,
            RateProblem::OutsideNodeRange
        );
        assert!(pump_rate(&steady, Some([50, 300])).is_ok());
        let slow = [run(0.1, 5000), run(0.1, 5000), run(0.1, 5000)];
        assert_eq!(
            pump_rate(&slow, None).unwrap_err().0,
            RateProblem::OutOfContract
        );
    }

    #[test]
    fn stability_of_one_value_has_no_spread() {
        let s = stability(&[3.0, f64::NAN]).unwrap();
        assert_eq!((s.n, s.stdev, s.min, s.max), (1, 0.0, 3.0, 3.0));
        assert!(stability(&[]).is_none());
    }
}
