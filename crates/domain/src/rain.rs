//! Rain from a tipping-bucket gauge, and when it postpones watering (PRD 190).
//!
//! Pure functions over readings; the Hub supplies them and the clock.
//!
//! A gauge reports counters. Rain is a **positive difference between two
//! consecutive readings of the same sensor**. A smaller counter is a restart
//! and counts as nothing, so neither a restarted gauge nor a restarted Node
//! or Hub ever turns old water into new rain.
//!
//! A tipping bucket cannot see drizzle until the bucket fills, so the absence
//! of new tips is never proof that it stopped raining: rain only "ends" after
//! [`RainSettings::rain_gap_ms`] without a tip, and a single isolated tip is not
//! rain at all until a second one follows within the gap.
//!
//! Rain **only ever postpones** an automatic dose, and only for a plant the
//! owner said receives rain. Every postponement is bounded by
//! [`RainSettings::max_defer_ms`] from the start of the rain, and an unknown,
//! stale or faulty gauge postpones nothing: a broken gauge cannot stop a plant
//! being watered.

use chrono::{DateTime, Duration, Utc};
use serde::{Deserialize, Serialize};

/// Where a plant stands, as the owner describes it.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlantLocation {
    /// Indoors.
    #[default]
    Indoor,
    /// In the open.
    Outdoor,
    /// On a balcony where rain reaches it.
    BalconyExposed,
    /// On a balcony under a roof.
    BalconyProtected,
    /// In a greenhouse.
    Greenhouse,
    /// Something else; the owner says whether rain reaches it.
    Custom,
}

impl PlantLocation {
    /// Whether rain reaches a plant here when the owner has not said.
    /// Only the open and an exposed balcony do.
    #[must_use]
    pub const fn rain_by_default(self) -> bool {
        matches!(self, Self::Outdoor | Self::BalconyExposed)
    }

    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Indoor => "indoor",
            Self::Outdoor => "outdoor",
            Self::BalconyExposed => "balcony_exposed",
            Self::BalconyProtected => "balcony_protected",
            Self::Greenhouse => "greenhouse",
            Self::Custom => "custom",
        }
    }

    /// From a wire name.
    #[must_use]
    pub fn parse(text: &str) -> Option<Self> {
        [
            Self::Indoor,
            Self::Outdoor,
            Self::BalconyExposed,
            Self::BalconyProtected,
            Self::Greenhouse,
            Self::Custom,
        ]
        .into_iter()
        .find(|l| l.as_str() == text)
    }
}

/// Where a rain figure comes from. Only `Measured` comes from a gauge here;
/// the others are kept apart so a forecast is never shown as a measurement.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RainSource {
    /// A gauge of this installation.
    Measured,
    /// An external weather station (a Weather Provider).
    Station,
    /// A forecast (a Weather Provider). Never postpones watering yet.
    Forecast,
    /// Entered by the owner.
    Manual,
}

/// The owner's settings for one plant, all bounded.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RainSettings {
    /// No tip for this long ends a rain, ms.
    pub rain_gap_ms: i64,
    /// After rain ends, automatic watering waits this long, ms.
    pub pause_after_ms: i64,
    /// No postponement lasts longer than this from the start of the rain, ms.
    pub max_defer_ms: i64,
    /// Tips within one rain before it counts as rain.
    pub min_tips: u32,
    /// A reading older than this makes the gauge unknown, ms.
    pub stale_ms: i64,
    /// More than one tip between two readings at a higher rate than this is
    /// not rain (a bumped, cleaned or hand-tipped gauge), mm/h.
    pub max_rate_mm_h: u32,
}

impl Default for RainSettings {
    fn default() -> Self {
        Self {
            rain_gap_ms: 60 * 60_000,
            pause_after_ms: 3 * 3_600_000,
            max_defer_ms: 24 * 3_600_000,
            min_tips: 2,
            stale_ms: 30 * 60_000,
            max_rate_mm_h: 150,
        }
    }
}

impl RainSettings {
    /// The hard ceiling on a postponement: 48 hours.
    pub const MAX_DEFER_CEILING_MS: i64 = 48 * 3_600_000;

    /// Rejects values outside the documented ranges.
    ///
    /// # Errors
    /// Names the first field out of range.
    pub fn validate(&self) -> Result<(), &'static str> {
        let minutes = |ms: i64| ms / 60_000;
        if !(10..=360).contains(&minutes(self.rain_gap_ms)) {
            return Err("rain_gap_minutes must be 10..=360");
        }
        if !(0..=1440).contains(&minutes(self.pause_after_ms)) {
            return Err("pause_after_minutes must be 0..=1440");
        }
        if !(60..=minutes(Self::MAX_DEFER_CEILING_MS)).contains(&minutes(self.max_defer_ms)) {
            return Err("max_defer_minutes must be 60..=2880");
        }
        if !(1..=20).contains(&self.min_tips) {
            return Err("min_tips must be 1..=20");
        }
        if !(1..=240).contains(&minutes(self.stale_ms)) {
            return Err("stale_minutes must be 1..=240");
        }
        if !(20..=500).contains(&self.max_rate_mm_h) {
            return Err("max_rate_mm_h must be 20..=500");
        }
        Ok(())
    }
}

/// One reading of a gauge, as stored.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GaugeReading {
    /// Hub receive time, ms.
    pub at_ms: i64,
    /// Cumulative rainfall, mm; `None` for a failed read.
    pub total_mm: Option<f64>,
    /// Tips; `None` for a failed read.
    pub tips: Option<f64>,
    /// The gauge's own working time, minutes, a 16-bit counter. `None` from
    /// firmware that does not report it.
    pub uptime_min: Option<f64>,
}

/// Rain counted between two readings.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Increment {
    /// When the later reading arrived, ms.
    pub at_ms: i64,
    /// Tips between the two readings.
    pub tips: u32,
    /// Millimetres between them.
    pub mm: f64,
}

/// What the readings add up to.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Counted {
    /// Rain between consecutive readings.
    pub increments: Vec<Increment>,
    /// Counter restarts seen.
    pub restarts: u32,
    /// Jumps of several tips faster than `max_rate_mm_h`, not counted.
    pub implausible: u32,
}

/// Whether `after` is `before` advanced by `elapsed_ms` past the 16-bit wrap.
fn wrapped(before: f64, after: f64, elapsed_ms: i64) -> bool {
    let minutes = elapsed_ms as f64 / 60_000.0;
    let expected = (before + minutes) % 65_536.0;
    (after - expected).abs() <= 2.0 + minutes * 0.02
}

/// Rain from readings in time order.
///
/// A restart is a smaller counter, or the gauge's working time going back
/// (other than its 16-bit wrap). After a restart the tips since it count only
/// when the working time shows that it happened after the earlier reading;
/// otherwise nothing counts. So old water is never new rain, and rain that
/// fell after a power loss is not lost when the gauge says when it restarted.
#[must_use]
pub fn increments(readings: &[GaugeReading], max_rate_mm_h: f64) -> Counted {
    let mut out = Counted::default();
    let mut previous: Option<(i64, f64, f64, Option<f64>)> = None;
    for r in readings {
        let (Some(total), Some(tips)) = (r.total_mm, r.tips) else {
            continue;
        };
        if !total.is_finite() || !tips.is_finite() || total < 0.0 || tips < 0.0 {
            continue;
        }
        let uptime = r.uptime_min.filter(|u| u.is_finite() && *u >= 0.0);
        if let Some((at, prev_total, prev_tips, prev_uptime)) = previous {
            let elapsed = (r.at_ms - at).max(0);
            let counter_back = tips < prev_tips || total < prev_total - 1e-6;
            let uptime_back = match (prev_uptime, uptime) {
                (Some(a), Some(b)) => b + 1.0 < a && !wrapped(a, b, elapsed),
                _ => false,
            };
            let (new_tips, new_mm) = if counter_back || uptime_back {
                out.restarts += 1;
                match uptime {
                    Some(up) if up * 60_000.0 <= elapsed as f64 + 120_000.0 => (tips, total),
                    _ => (0.0, 0.0),
                }
            } else {
                (tips - prev_tips, (total - prev_total).max(0.0))
            };
            if new_tips >= 1.0 {
                let hours = elapsed.max(60_000) as f64 / 3_600_000.0;
                if new_tips > 1.0 && new_mm / hours > max_rate_mm_h {
                    out.implausible += 1;
                } else {
                    let n = new_tips.round();
                    out.increments.push(Increment {
                        at_ms: r.at_ms,
                        tips: if n > f64::from(u32::MAX) {
                            u32::MAX
                        } else {
                            n as u32
                        },
                        mm: new_mm,
                    });
                }
            }
        }
        previous = Some((r.at_ms, total, tips, uptime));
    }
    out
}

/// One rain: consecutive tips no more than the gap apart.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Episode {
    /// The first tip, ms. The rain began at most one gap earlier.
    pub start_ms: i64,
    /// The last tip, ms.
    pub last_tip_ms: i64,
    /// Tips in it.
    pub tips: u32,
    /// Millimetres in it.
    pub mm: f64,
}

impl Episode {
    /// Whether it counts as rain under `settings`.
    #[must_use]
    pub const fn is_rain(&self, settings: &RainSettings) -> bool {
        self.tips >= settings.min_tips
    }
}

/// Groups increments into rains.
#[must_use]
pub fn episodes(increments: &[Increment], settings: &RainSettings) -> Vec<Episode> {
    let mut out: Vec<Episode> = Vec::new();
    for i in increments {
        match out.last_mut() {
            Some(e) if i.at_ms - e.last_tip_ms <= settings.rain_gap_ms => {
                e.last_tip_ms = i.at_ms;
                e.tips = e.tips.saturating_add(i.tips);
                e.mm += i.mm;
            }
            _ => out.push(Episode {
                start_ms: i.at_ms,
                last_tip_ms: i.at_ms,
                tips: i.tips,
                mm: i.mm,
            }),
        }
    }
    out
}

/// The five states the owner sees.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RainState {
    /// No rain within the gap and the pause.
    NoRecentRain,
    /// The last tip of a rain is within the gap.
    Raining,
    /// A rain ended within the pause after it.
    RecentlyEnded,
    /// No usable recent reading.
    Unknown,
    /// The gauge's latest reading failed.
    SensorFault,
}

/// What a gauge says now.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct RainStatus {
    /// The state.
    pub state: RainState,
    /// Rainfall in the last hour, mm.
    pub mm_last_hour: f64,
    /// Rainfall in the last 24 hours, mm.
    pub mm_last_24h: f64,
    /// Rainfall as a rate while raining, mm/h: the rain since it began, over
    /// at least 10 and at most 60 minutes.
    pub intensity_mm_h: Option<f64>,
    /// The latest rain, if it counts as rain.
    pub episode: Option<EpisodeView>,
    /// The last tip of anything, rain or not, ms.
    pub last_tip_ms: Option<i64>,
    /// The latest reading, ms.
    pub last_reading_ms: Option<i64>,
    /// Counter restarts seen in the readings.
    pub restarts: u32,
    /// Jumps too fast for rain, not counted.
    pub implausible: u32,
}

/// An episode for display.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct EpisodeView {
    /// First tip, ms.
    pub start_ms: i64,
    /// Last tip, ms.
    pub last_tip_ms: i64,
    /// When the rain is over by the gap rule, ms.
    pub ends_ms: i64,
    /// Millimetres.
    pub mm: f64,
    /// The pause after it, ms.
    pub pause_ms: i64,
    /// The first rain of the postponement this one belongs to, ms. The
    /// longest postponement counts from here, so neither a restart nor a new
    /// shower before the pause ends can start it again.
    pub postponement_start_ms: i64,
}

/// The gauge's state at `now_ms` from its readings in time order. The
/// readings should reach back at least 24 hours.
#[must_use]
pub fn status(readings: &[GaugeReading], now_ms: i64, settings: &RainSettings) -> RainStatus {
    let counted = increments(readings, f64::from(settings.max_rate_mm_h));
    let (inc, restarts) = (&counted.increments, counted.restarts);
    let sum = |since: i64| {
        inc.iter()
            .filter(|i| i.at_ms > since && i.at_ms <= now_ms)
            .map(|i| i.mm)
            .sum::<f64>()
    };
    let mm_last_hour = sum(now_ms - 3_600_000);
    let mm_last_24h = sum(now_ms - 86_400_000);
    let latest = readings.last();
    // Rains that follow each other before the pause after the last one ends
    // are one postponement: its limit counts from the first of them.
    let mut chain_start = None::<i64>;
    let mut chain_end = i64::MIN;
    let mut rain = None;
    for e in episodes(inc, settings)
        .into_iter()
        .filter(|e| e.is_rain(settings))
    {
        if e.start_ms > chain_end {
            chain_start = Some(e.start_ms);
        }
        chain_end = e.last_tip_ms + settings.rain_gap_ms + pause_after(&e, settings);
        rain = Some(e);
    }
    let episode = rain.map(|e| EpisodeView {
        start_ms: e.start_ms,
        last_tip_ms: e.last_tip_ms,
        ends_ms: e.last_tip_ms + settings.rain_gap_ms,
        mm: e.mm,
        pause_ms: pause_after(&e, settings),
        postponement_start_ms: chain_start.unwrap_or(e.start_ms),
    });
    let state = match latest {
        None => RainState::Unknown,
        Some(r) if now_ms - r.at_ms > settings.stale_ms => RainState::Unknown,
        Some(r) if r.total_mm.is_none() || r.tips.is_none() => RainState::SensorFault,
        Some(_) => match episode {
            Some(e) if now_ms <= e.ends_ms => RainState::Raining,
            Some(e) if now_ms <= e.ends_ms + e.pause_ms => RainState::RecentlyEnded,
            _ => RainState::NoRecentRain,
        },
    };
    RainStatus {
        state,
        mm_last_hour,
        mm_last_24h,
        intensity_mm_h: (state == RainState::Raining).then(|| {
            let lasted = episode.map_or(3_600_000, |e| now_ms - e.start_ms);
            let window = lasted.clamp(600_000, 3_600_000);
            sum(now_ms - window) * 3_600_000.0 / window as f64
        }),
        episode,
        last_tip_ms: inc.last().map(|i| i.at_ms),
        last_reading_ms: latest.map(|r| r.at_ms),
        restarts,
        implausible: counted.implausible,
    }
}

/// The pause after a rain. A rain of a single tip, possible with
/// `min_tips` 1, gets none: one tip from a bumped gauge postpones watering at
/// most for the rain gap.
fn pause_after(e: &Episode, settings: &RainSettings) -> i64 {
    if e.tips >= 2 {
        settings.pause_after_ms
    } else {
        0
    }
}

/// Why automatic watering of one plant is or is not postponed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case", tag = "reason")]
pub enum Deferral {
    /// The plant does not receive rain, or has no gauge.
    NotApplicable,
    /// The gauge cannot be trusted now; watering is **not** postponed.
    GaugeUnavailable,
    /// No rain to wait for.
    None,
    /// It is raining; wait until `until_ms` and decide again.
    Raining {
        /// Re-evaluation deadline, ms.
        until_ms: i64,
    },
    /// Rain ended; wait out the pause.
    AfterRain {
        /// End of the pause, ms.
        until_ms: i64,
    },
    /// Rain went on past the longest postponement; watering decides as usual.
    LimitReached,
}

impl Deferral {
    /// The deadline, when watering waits.
    #[must_use]
    pub const fn until_ms(&self) -> Option<i64> {
        match self {
            Self::Raining { until_ms } | Self::AfterRain { until_ms } => Some(*until_ms),
            _ => None,
        }
    }

    /// The deadline as a time.
    #[must_use]
    pub fn until(&self) -> Option<DateTime<Utc>> {
        self.until_ms().and_then(DateTime::from_timestamp_millis)
    }
}

/// Whether automatic watering waits now.
#[must_use]
pub fn deferral(
    status: &RainStatus,
    receives_rain: bool,
    now_ms: i64,
    settings: &RainSettings,
) -> Deferral {
    if !receives_rain {
        return Deferral::NotApplicable;
    }
    match status.state {
        RainState::Unknown | RainState::SensorFault => return Deferral::GaugeUnavailable,
        RainState::NoRecentRain => return Deferral::None,
        RainState::Raining | RainState::RecentlyEnded => {}
    }
    let Some(e) = status.episode else {
        return Deferral::None;
    };
    let limit = e.postponement_start_ms
        + settings
            .max_defer_ms
            .min(RainSettings::MAX_DEFER_CEILING_MS);
    if now_ms >= limit {
        return Deferral::LimitReached;
    }
    let pause_end = (e.ends_ms + e.pause_ms).min(limit);
    if status.state == RainState::Raining {
        // Decided again at the latest when the gap would end the rain.
        Deferral::Raining {
            until_ms: e.ends_ms.min(limit),
        }
    } else if now_ms < pause_end {
        Deferral::AfterRain {
            until_ms: pause_end,
        }
    } else {
        Deferral::None
    }
}

/// Rain periods for a chart: every episode that counts as rain, from first
/// tip to last, widened by nothing. The gauge cannot say more.
#[must_use]
pub fn periods(readings: &[GaugeReading], settings: &RainSettings) -> Vec<(i64, i64, f64)> {
    let inc = increments(readings, f64::from(settings.max_rate_mm_h)).increments;
    episodes(&inc, settings)
        .into_iter()
        .filter(|e| e.is_rain(settings))
        .map(|e| (e.start_ms, e.last_tip_ms, e.mm))
        .collect()
}

/// Rainfall per bucket of `bucket_ms` from `from_ms`, mm, for a chart.
#[must_use]
pub fn buckets(readings: &[GaugeReading], from_ms: i64, to_ms: i64, bucket_ms: i64) -> Vec<f64> {
    let n = ((to_ms - from_ms).max(0) / bucket_ms.max(1) + 1).min(10_000) as usize;
    let mut out = vec![0.0; n];
    for i in increments(readings, f64::from(RainSettings::default().max_rate_mm_h)).increments {
        if i.at_ms >= from_ms && i.at_ms <= to_ms {
            let k = ((i.at_ms - from_ms) / bucket_ms.max(1)) as usize;
            if let Some(slot) = out.get_mut(k) {
                *slot += i.mm;
            }
        }
    }
    out
}

/// Settings from minutes, as stored.
#[must_use]
pub fn settings_from_minutes(
    gap: i64,
    pause: i64,
    max_defer: i64,
    min_tips: i64,
    stale: i64,
    max_rate_mm_h: i64,
) -> RainSettings {
    let m = |v: i64| Duration::minutes(v).num_milliseconds();
    RainSettings {
        rain_gap_ms: m(gap),
        pause_after_ms: m(pause),
        max_defer_ms: m(max_defer),
        min_tips: u32::try_from(min_tips).unwrap_or(2),
        stale_ms: m(stale),
        max_rate_mm_h: u32::try_from(max_rate_mm_h).unwrap_or(150),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const TIP: f64 = 0.2794;

    /// Readings every `every` minutes for `minutes`, with tips from `tips(t)`.
    fn series(minutes: i64, every: i64, tips: impl Fn(i64) -> u32) -> Vec<GaugeReading> {
        (0..=minutes / every)
            .map(|k| {
                let t = k * every;
                let n = tips(t);
                GaugeReading {
                    at_ms: t * MIN,
                    total_mm: Some(f64::from(n) * TIP),
                    tips: Some(f64::from(n)),
                    uptime_min: None,
                }
            })
            .collect()
    }

    fn s() -> RainSettings {
        RainSettings::default()
    }

    #[test]
    fn no_rain_is_no_recent_rain() {
        let r = series(600, 1, |_| 40);
        let st = status(&r, 600 * MIN, &s());
        assert_eq!(st.state, RainState::NoRecentRain);
        assert_eq!(st.mm_last_24h, 0.0);
        assert_eq!(deferral(&st, true, 600 * MIN, &s()), Deferral::None);
    }

    #[test]
    fn old_water_in_the_counter_is_not_new_rain() {
        // The first reading after any restart holds 1000 tips: a baseline.
        let r = series(60, 1, |_| 1000);
        assert_eq!(status(&r, 60 * MIN, &s()).mm_last_hour, 0.0);
    }

    #[test]
    fn heavy_rain_is_raining_with_its_intensity() {
        // 10 mm/h: a tip about every 1.7 minutes for an hour.
        let r = series(120, 1, |t| {
            if t < 60 {
                0
            } else {
                ((t - 60) as f64 / 1.676) as u32
            }
        });
        let st = status(&r, 120 * MIN, &s());
        assert_eq!(st.state, RainState::Raining);
        let i = st.intensity_mm_h.expect("intensity");
        assert!((9.0..=10.5).contains(&i), "{i}");
        match deferral(&st, true, 120 * MIN, &s()) {
            Deferral::Raining { until_ms } => assert!(until_ms > 120 * MIN),
            other => panic!("{other:?}"),
        }
        // A roofed plant is never postponed.
        assert_eq!(
            deferral(&st, false, 120 * MIN, &s()),
            Deferral::NotApplicable
        );
    }

    #[test]
    fn a_single_tip_is_not_rain_but_two_are() {
        let one = series(30, 1, |t| u32::from(t >= 10));
        assert_eq!(status(&one, 30 * MIN, &s()).state, RainState::NoRecentRain);
        let two = series(30, 1, |t| u32::from(t >= 10) + u32::from(t >= 25));
        assert_eq!(status(&two, 30 * MIN, &s()).state, RainState::Raining);
    }

    #[test]
    fn light_rain_is_raining_between_sparse_tips() {
        // 0.2 mm/h: a tip every 84 minutes. With a 120-minute gap it is one
        // rain, not a string of dry spells.
        let settings = RainSettings {
            rain_gap_ms: 120 * MIN,
            ..s()
        };
        let r = series(400, 1, |t| (t / 84) as u32);
        let st = status(&r, 400 * MIN, &settings);
        assert_eq!(st.state, RainState::Raining);
    }

    #[test]
    fn short_rain_ends_then_the_pause_runs_out() {
        let r = series(600, 1, |t| {
            if (60..70).contains(&t) {
                (t - 59) as u32
            } else if t >= 70 {
                11
            } else {
                0
            }
        });
        let at = |m: i64| status(&r[..=(m as usize)], m * MIN, &s());
        assert_eq!(at(100).state, RainState::Raining);
        assert_eq!(at(200).state, RainState::RecentlyEnded);
        match deferral(&at(200), true, 200 * MIN, &s()) {
            // Last tip at 70 min, gap 60, pause 180.
            Deferral::AfterRain { until_ms } => assert_eq!(until_ms, 310 * MIN),
            other => panic!("{other:?}"),
        }
        assert_eq!(at(400).state, RainState::NoRecentRain);
        assert_eq!(deferral(&at(400), true, 400 * MIN, &s()), Deferral::None);
    }

    #[test]
    fn long_rain_cannot_postpone_past_the_limit() {
        let settings = RainSettings {
            max_defer_ms: 6 * 60 * MIN,
            ..s()
        };
        let r = series(600, 1, |t| (t / 5) as u32);
        let st = status(&r, 600 * MIN, &settings);
        assert_eq!(st.state, RainState::Raining);
        assert_eq!(
            deferral(&st, true, 600 * MIN, &settings),
            Deferral::LimitReached
        );
        let early = status(&r[..=100], 100 * MIN, &settings);
        assert!(
            deferral(&early, true, 100 * MIN, &settings)
                .until_ms()
                .expect("until")
                <= 365 * MIN
        );
    }

    #[test]
    fn a_restart_counts_as_nothing() {
        let mut r = series(30, 1, |t| 500 + u32::from(t >= 10));
        // The gauge restarts at 31 min, then one real tip.
        r.push(GaugeReading {
            at_ms: 31 * MIN,
            total_mm: Some(0.0),
            tips: Some(0.0),
            uptime_min: None,
        });
        r.push(GaugeReading {
            at_ms: 32 * MIN,
            total_mm: Some(TIP),
            tips: Some(1.0),
            uptime_min: None,
        });
        let st = status(&r, 32 * MIN, &s());
        assert_eq!(st.restarts, 1);
        assert!((st.mm_last_hour - 2.0 * TIP).abs() < 1e-9);
    }

    #[test]
    fn a_silent_or_failing_gauge_postpones_nothing() {
        let r = series(60, 1, |t| t as u32);
        // Stale: last reading 31 minutes ago.
        let st = status(&r, 91 * MIN, &s());
        assert_eq!(st.state, RainState::Unknown);
        assert_eq!(
            deferral(&st, true, 91 * MIN, &s()),
            Deferral::GaugeUnavailable
        );
        let mut faulty = r.clone();
        faulty.push(GaugeReading {
            at_ms: 61 * MIN,
            total_mm: None,
            tips: None,
            uptime_min: None,
        });
        let st = status(&faulty, 61 * MIN, &s());
        assert_eq!(st.state, RainState::SensorFault);
        assert_eq!(
            deferral(&st, true, 61 * MIN, &s()),
            Deferral::GaugeUnavailable
        );
        assert_eq!(status(&[], 0, &s()).state, RainState::Unknown);
    }

    #[test]
    fn periods_and_buckets_follow_the_tips() {
        let r = series(180, 1, |t| {
            if (60..90).contains(&t) {
                (t - 59) as u32
            } else if t >= 90 {
                30
            } else {
                0
            }
        });
        let p = periods(&r, &s());
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].0, p[0].1), (60 * MIN, 89 * MIN));
        let b = buckets(&r, 0, 180 * MIN, 60 * MIN);
        assert!((b[1] - 30.0 * TIP).abs() < 1e-6);
        assert_eq!(b[0], 0.0);
    }

    fn reading(at_min: i64, tips: u32, uptime: Option<f64>) -> GaugeReading {
        GaugeReading {
            at_ms: at_min * MIN,
            total_mm: Some(f64::from(tips) * TIP),
            tips: Some(f64::from(tips)),
            uptime_min: uptime,
        }
    }

    #[test]
    fn one_tip_can_count_as_rain_but_a_jump_cannot() {
        let one = RainSettings { min_tips: 1, ..s() };
        let r = series(30, 1, |t| u32::from(t >= 10));
        let st = status(&r, 30 * MIN, &one);
        assert_eq!(st.state, RainState::Raining);
        // A single tip gets no pause after it: it postpones at most the gap.
        let r = series(80, 1, |t| u32::from(t >= 10));
        let after = status(&r, 80 * MIN, &one);
        assert_eq!(after.state, RainState::NoRecentRain);
        assert_eq!(deferral(&after, true, 80 * MIN, &one), Deferral::None);
        // Twenty tips within one 10 s reading: a bumped or cleaned gauge.
        let r = vec![
            reading(0, 0, None),
            GaugeReading {
                at_ms: 10_000,
                ..reading(0, 20, None)
            },
        ];
        let st = status(&r, 60_000, &one);
        assert_eq!(
            (st.state, st.implausible, st.mm_last_hour),
            (RainState::NoRecentRain, 1, 0.0)
        );
    }

    #[test]
    fn showers_in_a_row_cannot_start_the_limit_again() {
        // One shower every 90 minutes, each three tips, for a day: separate
        // rains by the 60-minute gap, but each starts before the pause after
        // the last one ends, so the limit counts from the first.
        let settings = RainSettings {
            max_defer_ms: 6 * 60 * MIN,
            ..s()
        };
        let r = series(24 * 60, 1, |t| (t / 90 * 3 + (t % 90).min(2)) as u32);
        let st = status(&r, 24 * 60 * MIN, &settings);
        let e = st.episode.expect("rain");
        assert!(
            e.start_ms > 20 * 60 * MIN && e.postponement_start_ms <= MIN,
            "{e:?}"
        );
        assert_eq!(
            deferral(&st, true, 24 * 60 * MIN, &settings),
            Deferral::LimitReached
        );
    }

    #[test]
    fn the_working_time_tells_a_restart_and_its_new_rain() {
        // 50 tips, the gauge loses power for a while, then counts 60 tips in
        // the 30 minutes since: more than before, yet a restart by its clock.
        let r = vec![reading(0, 50, Some(1000.0)), reading(40, 60, Some(30.0))];
        let c = increments(&r, 150.0);
        assert_eq!((c.restarts, c.increments.len()), (1, 1));
        assert_eq!(c.increments[0].tips, 60);
        // A working time that says it restarted before the earlier reading
        // contradicts the counters: nothing counts.
        let r = vec![reading(0, 50, Some(1000.0)), reading(10, 60, Some(500.0))];
        let c = increments(&r, 150.0);
        assert_eq!((c.restarts, c.increments.len()), (1, 0));
        // Its 16-bit wrap is not a restart.
        let r = vec![reading(0, 50, Some(65_530.0)), reading(10, 51, Some(4.0))];
        let c = increments(&r, 150.0);
        assert_eq!((c.restarts, c.increments[0].tips), (0, 1));
        // A Node that slept 6 hours with the gauge powered: the difference is rain.
        let r = vec![reading(0, 50, Some(100.0)), reading(360, 80, Some(460.0))];
        assert_eq!(increments(&r, 150.0).increments[0].tips, 30);
    }

    #[test]
    fn settings_are_bounded() {
        assert!(s().validate().is_ok());
        let bad = RainSettings {
            max_defer_ms: 72 * 60 * MIN,
            ..s()
        };
        assert!(bad.validate().is_err());
        let bad = RainSettings { min_tips: 0, ..s() };
        assert!(bad.validate().is_err());
        let bad = RainSettings {
            max_rate_mm_h: 5,
            ..s()
        };
        assert!(bad.validate().is_err());
        assert!(PlantLocation::BalconyExposed.rain_by_default());
        assert!(!PlantLocation::BalconyProtected.rain_by_default());
        assert_eq!(
            PlantLocation::parse("greenhouse"),
            Some(PlantLocation::Greenhouse)
        );
    }
}
