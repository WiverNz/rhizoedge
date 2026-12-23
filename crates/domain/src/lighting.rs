//! Grow-light verification, statistics and the Adaptive Eco decision
//! ([ADR-029](../../../docs/adr/029-adaptive-lighting-and-plant-camera.md)).
//!
//! Pure functions over readings the Hub already stores. Nothing here sends a
//! command, and nothing here is an irrigation input.
//!
//! # Four states, kept apart
//!
//! - **Desired**: the level the Hub asked for.
//! - **Reported**: the level the Node says it drives (`light_output`).
//! - **Observed**: what a light or power sensor measured.
//! - **Verification**: whether the observations confirm the lamp works.
//!
//! # What the light check can and cannot tell
//!
//! Daylight and other lamps only ever *add* light. So a lit lamp must show at
//! least its own calibrated contribution, whatever the sun does, and a missing
//! contribution is evidence. A dark lamp cannot be confirmed by light alone in
//! daylight. The step at a switch (median before against median after a settle
//! time) is the best evidence; it is spoiled when another lamp on the same
//! sensor switched near the same moment. A sensor at its maximum cannot see a
//! step. Without a calibration nothing is judged, only reported.
//!
//! A failure is never pinned on one part: the result lists the causes the data
//! leaves open, and a shared sensor never names one lamp as the faulty one.

use serde::{Deserialize, Serialize};

/// One reading in time order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Reading {
    pub at_ms: i64,
    pub value: f64,
}

/// What a light sensor measures.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightQuantity {
    /// µmol/m²/s, a PAR sensor.
    Ppfd,
    /// lux, weighted for the human eye. Never converted to PPFD here.
    Illuminance,
}

/// One light sensor linked to a lamp.
#[derive(Clone, Debug)]
pub struct SensorView<'a> {
    pub quantity: LightQuantity,
    /// Readings in time order, at least the last hour.
    pub readings: &'a [Reading],
    /// The lamp's calibrated contribution at full output, in the sensor's
    /// unit. `None` until calibrated.
    pub on_delta: Option<f64>,
    /// The largest value the sensor reports; at or above it a step is unseen.
    pub saturation: Option<f64>,
    /// Other lamps linked to this sensor.
    pub shared_with: usize,
    /// Whether another lamp on this sensor switched within the step window.
    pub other_switched_near: bool,
}

/// A power monitor on the lamp's supply line.
#[derive(Clone, Copy, Debug)]
pub struct PowerView {
    pub at_ms: i64,
    pub watts: f64,
    pub volts: Option<f64>,
}

/// Everything one check needs.
#[derive(Clone, Debug)]
pub struct VerifyInput<'a> {
    pub now_ms: i64,
    /// Desired level, 0-100.
    pub desired: u8,
    /// When the desired level last changed between off and on.
    pub switched_at_ms: Option<i64>,
    /// Latest reported level and when.
    pub reported: Option<(i64, f64)>,
    /// A reading older than this is stale.
    pub stale_after_ms: i64,
    /// How long after a switch the light is judged.
    pub settle_ms: i64,
    pub sensors: Vec<SensorView<'a>>,
    pub power: Option<PowerView>,
    /// Nominal power at full output, W.
    pub nominal_w: Option<f64>,
}

/// The verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    /// The observations show the lamp in the desired state.
    Confirmed,
    /// The observations contradict the desired state.
    NotConfirmed,
    /// Just switched: waiting for the readings to settle.
    Pending,
    /// The readings neither confirm nor contradict (daylight, saturation,
    /// another lamp switching, disagreeing sensors).
    Inconclusive,
    /// A sensor is linked but has no calibration for this lamp.
    Uncalibrated,
    /// No sensor and no power monitor: nothing to verify with.
    Unverifiable,
    /// The readings needed are too old.
    Stale,
}

/// What the reported level says against the desired one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReportedState {
    Matches,
    Differs,
    Stale,
    Unknown,
}

/// A cause the data leaves open. Never one alone without evidence.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PossibleCause {
    LampFault,
    SupplyFault,
    ControllerFault,
    WireDisconnected,
    SensorFaultOrPlacement,
    StaleReadings,
    /// The Node refused the command, for example at a local limit.
    NodeRefused,
}

/// The result of one check.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Verification {
    pub status: VerificationStatus,
    pub reported: ReportedState,
    /// Latest light reading per linked sensor, in its unit.
    pub observed: Vec<Option<f64>>,
    /// The step seen at the last switch, per sensor, where measurable.
    pub step: Vec<Option<f64>>,
    /// Whether the power monitor shows the lamp drawing current.
    pub drawing_power: Option<bool>,
    pub causes: Vec<PossibleCause>,
    /// A shared sensor: a failure cannot be pinned on this lamp.
    pub ambiguous: bool,
}

impl Verification {
    /// Whether this deserves a warning to the owner.
    #[must_use]
    pub fn warns(&self) -> bool {
        self.status == VerificationStatus::NotConfirmed || self.reported == ReportedState::Differs
    }
}

fn median(mut values: Vec<f64>) -> Option<f64> {
    if values.is_empty() {
        return None;
    }
    values.sort_by(f64::total_cmp);
    let n = values.len();
    Some(if n % 2 == 1 {
        values[n / 2]
    } else {
        f64::midpoint(values[n / 2 - 1], values[n / 2])
    })
}

fn window(readings: &[Reading], from: i64, to: i64) -> Option<f64> {
    median(
        readings
            .iter()
            .filter(|r| r.at_ms >= from && r.at_ms < to)
            .map(|r| r.value)
            .collect(),
    )
}

/// Per-sensor verdict.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Seen {
    Yes,
    No,
    Unsure,
    Uncalibrated,
    Stale,
}

/// Checks one lamp.
#[must_use]
pub fn verify(input: &VerifyInput<'_>) -> Verification {
    let now = input.now_ms;
    let on = input.desired > 0;
    let level = f64::from(input.desired.min(100)) / 100.0;
    let reported = match input.reported {
        None => ReportedState::Unknown,
        Some((at, _)) if now - at > input.stale_after_ms => ReportedState::Stale,
        Some((_, v)) if (v > 0.0) == on => ReportedState::Matches,
        Some(_) => ReportedState::Differs,
    };
    let settling = input
        .switched_at_ms
        .is_some_and(|t| now >= t && now - t < input.settle_ms);
    let span = input.settle_ms.max(60_000);
    let mut observed = Vec::new();
    let mut steps = Vec::new();
    let mut seen = Vec::new();
    let mut ambiguous = false;
    for s in &input.sensors {
        let latest = s.readings.last().copied();
        observed.push(latest.map(|r| r.value));
        let step = input.switched_at_ms.and_then(|t| {
            let before = window(s.readings, t - span, t)?;
            let after = window(s.readings, t + input.settle_ms, t + input.settle_ms + span)?;
            Some(after - before)
        });
        steps.push(step);
        if s.shared_with > 0 {
            ambiguous = true;
        }
        let Some(latest) = latest.filter(|r| now - r.at_ms <= input.stale_after_ms) else {
            seen.push(Seen::Stale);
            continue;
        };
        let Some(delta) = s.on_delta.filter(|d| *d > 0.0) else {
            seen.push(Seen::Uncalibrated);
            continue;
        };
        let expected = delta * if on { level } else { 1.0 };
        let saturated = s.saturation.is_some_and(|max| latest.value >= max * 0.98);
        // The step at the switch, where it is clean.
        let by_step = step
            .filter(|_| !s.other_switched_near && !saturated)
            .map(|d| {
                let d = if on { d } else { -d };
                if d >= 0.5 * expected {
                    Seen::Yes
                } else if d < 0.2 * expected {
                    Seen::No
                } else {
                    Seen::Unsure
                }
            });
        // The level now: a lit lamp adds at least its own light.
        let by_level = if on {
            if latest.value >= 0.5 * expected || saturated {
                Seen::Yes
            } else if latest.value < 0.3 * expected {
                Seen::No
            } else {
                Seen::Unsure
            }
        } else if latest.value < 0.3 * delta {
            Seen::Yes
        } else {
            // Daylight or another lamp may explain it.
            Seen::Unsure
        };
        seen.push(match (by_step, by_level) {
            (Some(Seen::No), _) | (_, Seen::No) => Seen::No,
            (Some(Seen::Yes), Seen::Yes | Seen::Unsure) | (None, Seen::Yes) => Seen::Yes,
            _ => Seen::Unsure,
        });
    }
    let drawing_power = input
        .power
        .filter(|p| now - p.at_ms <= input.stale_after_ms)
        .and_then(|p| {
            let nominal = input.nominal_w.filter(|w| *w > 0.0)?;
            Some(p.watts >= 0.1 * nominal)
        });
    let power_says = drawing_power.map(|drawing| {
        let nominal = input.nominal_w.unwrap_or(0.0);
        let watts = input.power.map_or(0.0, |p| p.watts);
        match (on, drawing) {
            (true, true) if watts >= 0.5 * nominal * level => Seen::Yes,
            (true, true) => Seen::Unsure,
            (false, false) => Seen::Yes,
            _ => Seen::No,
        }
    });
    let light_says = {
        let judged: Vec<_> = seen
            .iter()
            .copied()
            .filter(|s| matches!(s, Seen::Yes | Seen::No | Seen::Unsure))
            .collect();
        if judged.is_empty() {
            None
        } else if judged.iter().all(|s| *s == Seen::Yes) {
            Some(Seen::Yes)
        } else if judged.iter().all(|s| *s == Seen::No) {
            Some(Seen::No)
        } else if judged.contains(&Seen::Yes) && judged.contains(&Seen::No) {
            Some(Seen::Unsure)
        } else if judged.contains(&Seen::No) {
            Some(Seen::No)
        } else if judged.contains(&Seen::Yes) {
            Some(Seen::Yes)
        } else {
            Some(Seen::Unsure)
        }
    };
    let status = if settling {
        VerificationStatus::Pending
    } else {
        match (light_says, power_says) {
            (Some(Seen::No), _) | (None, Some(Seen::No)) => VerificationStatus::NotConfirmed,
            (Some(Seen::Yes), Some(Seen::No)) => VerificationStatus::Inconclusive,
            (Some(Seen::Yes), _) | (None, Some(Seen::Yes)) => VerificationStatus::Confirmed,
            (Some(_), _) | (None, Some(_)) => VerificationStatus::Inconclusive,
            (None, None) if input.sensors.is_empty() && input.power.is_none() => {
                VerificationStatus::Unverifiable
            }
            (None, None) if seen.contains(&Seen::Uncalibrated) => VerificationStatus::Uncalibrated,
            (None, None) => VerificationStatus::Stale,
        }
    };
    let mut causes = Vec::new();
    if reported == ReportedState::Differs {
        causes.extend([PossibleCause::NodeRefused, PossibleCause::ControllerFault]);
    }
    if status == VerificationStatus::Stale || reported == ReportedState::Stale {
        causes.push(PossibleCause::StaleReadings);
    }
    if status == VerificationStatus::NotConfirmed {
        let volts = input.power.and_then(|p| p.volts);
        match (on, drawing_power) {
            // Current flows, the light is missing: most likely the sensor.
            (true, Some(true)) => causes.extend([
                PossibleCause::SensorFaultOrPlacement,
                PossibleCause::LampFault,
            ]),
            // Voltage present, no current: the lamp or its wire.
            (true, Some(false)) if volts.is_some_and(|v| v > 1.0) => {
                causes.extend([PossibleCause::LampFault, PossibleCause::WireDisconnected]);
            }
            (true, Some(false)) => causes.extend([
                PossibleCause::SupplyFault,
                PossibleCause::ControllerFault,
                PossibleCause::WireDisconnected,
                PossibleCause::LampFault,
            ]),
            // Current while it should be off: the switch.
            (false, Some(true)) => causes.push(PossibleCause::ControllerFault),
            (false, _) => causes.extend([
                PossibleCause::ControllerFault,
                PossibleCause::SensorFaultOrPlacement,
            ]),
            (true, None) => causes.extend([
                PossibleCause::LampFault,
                PossibleCause::SupplyFault,
                PossibleCause::ControllerFault,
                PossibleCause::WireDisconnected,
                PossibleCause::SensorFaultOrPlacement,
            ]),
        }
    }
    causes.sort();
    causes.dedup();
    Verification {
        status,
        reported,
        observed,
        step: steps,
        drawing_power,
        causes,
        ambiguous,
    }
}

/// Calibration: the lamp's contribution from two medians, lamp off and lamp
/// on, taken close together so daylight barely moves. `None` when the
/// difference is not clearly positive.
#[must_use]
pub fn calibrated_delta(off: f64, on: f64) -> Option<f64> {
    let delta = on - off;
    (delta.is_finite() && delta > 0.0 && delta >= 0.05 * on.abs().max(1.0)).then_some(delta)
}

// ------------------------------------------------------------ statistics

/// A span with the lamp at `level`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnInterval {
    pub start_ms: i64,
    pub end_ms: i64,
    pub level: u8,
}

/// Turns level changes `(at, level)` in time order into on-intervals up to
/// `until_ms`. The last level holds until `until_ms`.
#[must_use]
pub fn intervals(changes: &[(i64, u8)], until_ms: i64) -> Vec<OnInterval> {
    let mut out: Vec<OnInterval> = Vec::new();
    for (i, (at, level)) in changes.iter().enumerate() {
        if *level == 0 || *at >= until_ms {
            continue;
        }
        let end = changes
            .get(i + 1)
            .map_or(until_ms, |(next, _)| (*next).min(until_ms));
        if end <= *at {
            continue;
        }
        match out.last_mut() {
            Some(last) if last.end_ms == *at && last.level == *level => last.end_ms = end,
            _ => out.push(OnInterval {
                start_ms: *at,
                end_ms: end,
                level: *level,
            }),
        }
    }
    out
}

/// One local day of one lamp.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct DayStats {
    pub day_start_ms: i64,
    pub on_ms: i64,
    pub longest_on_ms: i64,
    /// Time of the day inside the known span with the lamp off.
    pub dark_ms: i64,
    pub switches_on: u32,
    /// Nominal power times level times on-time, Wh. An estimate.
    pub estimated_wh: f64,
}

/// Splits on-intervals into local days `[from_ms, to_ms)`.
#[must_use]
pub fn daily(
    on: &[OnInterval],
    from_ms: i64,
    to_ms: i64,
    utc_offset_minutes: i16,
    nominal_w: f64,
) -> Vec<DayStats> {
    const DAY: i64 = 86_400_000;
    let offset = i64::from(utc_offset_minutes) * 60_000;
    let mut start = (from_ms + offset).div_euclid(DAY) * DAY - offset;
    let mut out = Vec::new();
    while start < to_ms {
        let end = start + DAY;
        let (lo, hi) = (start.max(from_ms), end.min(to_ms));
        let mut stats = DayStats {
            day_start_ms: start,
            on_ms: 0,
            longest_on_ms: 0,
            dark_ms: 0,
            switches_on: 0,
            estimated_wh: 0.0,
        };
        for i in on {
            let (a, b) = (i.start_ms.max(lo), i.end_ms.min(hi));
            if b > a {
                stats.on_ms += b - a;
                stats.longest_on_ms = stats.longest_on_ms.max(b - a);
                stats.estimated_wh +=
                    nominal_w * f64::from(i.level) / 100.0 * (b - a) as f64 / 3_600_000.0;
            }
            if (lo..hi).contains(&i.start_ms) {
                stats.switches_on += 1;
            }
        }
        stats.dark_ms = (hi - lo - stats.on_ms).max(0);
        out.push(stats);
        start = end;
    }
    out
}

/// On-time per day of a fixed daily window, for the savings comparison.
#[must_use]
pub fn window_ms(on_minute: u16, off_minute: u16) -> i64 {
    let (on, off) = (i64::from(on_minute % 1440), i64::from(off_minute % 1440));
    (if off >= on { off - on } else { 1440 - on + off }) * 60_000
}

// ------------------------------------------------------- lighting targets

/// How much the owner can rely on a target.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Confidence {
    /// A source states the figure for this species.
    Source,
    /// A source states it for the group or genus.
    Group,
    /// The owner set it.
    Owner,
}

/// Light targets of one plant. Every figure is optional: a missing one is not
/// guessed.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LightingTargets {
    pub dli_min: Option<f64>,
    pub dli_max: Option<f64>,
    pub ppfd_min: Option<f64>,
    pub ppfd_max: Option<f64>,
    pub photoperiod_min_h: Option<f64>,
    pub photoperiod_max_h: Option<f64>,
    pub min_dark_h: Option<f64>,
}

impl LightingTargets {
    /// Checks ranges and order.
    ///
    /// # Errors
    /// Names the first problem.
    pub fn validate(&self) -> Result<(), &'static str> {
        let within = |v: Option<f64>, lo: f64, hi: f64| {
            v.is_none_or(|v| v.is_finite() && (lo..=hi).contains(&v))
        };
        if !within(self.dli_min, 0.0, 80.0) || !within(self.dli_max, 0.0, 80.0) {
            return Err("DLI must be 0-80 mol/m²/day");
        }
        if !within(self.ppfd_min, 0.0, 2500.0) || !within(self.ppfd_max, 0.0, 2500.0) {
            return Err("PPFD must be 0-2500 µmol/m²/s");
        }
        if !within(self.photoperiod_min_h, 0.0, 24.0)
            || !within(self.photoperiod_max_h, 0.0, 24.0)
            || !within(self.min_dark_h, 0.0, 24.0)
        {
            return Err("hours must be 0-24");
        }
        let ordered = |a: Option<f64>, b: Option<f64>| match (a, b) {
            (Some(a), Some(b)) => a <= b,
            _ => true,
        };
        if !ordered(self.dli_min, self.dli_max)
            || !ordered(self.ppfd_min, self.ppfd_max)
            || !ordered(self.photoperiod_min_h, self.photoperiod_max_h)
        {
            return Err("a minimum is above its maximum");
        }
        if let (Some(p), Some(d)) = (self.photoperiod_min_h, self.min_dark_h)
            && p + d > 24.0
        {
            return Err("the light and dark periods do not fit in a day");
        }
        Ok(())
    }

    /// The DLI Adaptive Eco aims for: the lower bound of the band.
    #[must_use]
    pub fn target_dli(&self) -> Option<f64> {
        self.dli_min.or(self.dli_max)
    }

    /// Longest light period a day, hours: the maximum photoperiod and what the
    /// dark period leaves.
    #[must_use]
    pub fn max_light_h(&self) -> f64 {
        let dark = 24.0 - self.min_dark_h.unwrap_or(0.0);
        self.photoperiod_max_h.unwrap_or(24.0).min(dark)
    }
}

// --------------------------------------------------------- Adaptive Eco

/// Inputs of one Adaptive Eco decision for one lamp.
#[derive(Clone, Debug)]
pub struct AdaptiveInput {
    pub now_ms: i64,
    pub utc_offset_minutes: i16,
    /// Local minute the light period may start.
    pub day_start_minute: u16,
    pub targets: LightingTargets,
    /// DLI received so far today, mol/m², and whether it is an estimate
    /// (lux with a factor) rather than a PPFD measurement.
    pub dli_so_far: Option<f64>,
    pub dli_is_estimate: bool,
    /// PPFD without this lamp now: the reading minus its calibrated share,
    /// that is daylight and any other lamp.
    pub natural_ppfd: Option<f64>,
    /// This lamp's PPFD at the plant at full output (calibrated).
    pub lamp_ppfd: Option<f64>,
    /// Hysteresis around the on threshold, as a fraction (0.2 = 20 %).
    pub hysteresis: f64,
    pub on_today_ms: i64,
    /// The owner's daily limit for this lamp.
    pub max_on_per_day_ms: i64,
    pub currently_on: bool,
    pub last_switch_ms: Option<i64>,
    pub min_switch_interval_ms: i64,
    /// Whether the light readings are fresh and valid.
    pub readings_valid: bool,
    /// The bounded schedule used when readings are missing.
    pub fallback_on_minute: u16,
    pub fallback_off_minute: u16,
}

/// Why Adaptive Eco chose what it chose.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AdaptiveReason {
    OutsideLightPeriod,
    DailyLimit,
    DliReached,
    NaturalLightEnough,
    Supplementing,
    CatchingUp,
    HoldingSwitchInterval,
    FallbackSchedule,
    NoTarget,
}

/// The decision.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct AdaptiveDecision {
    pub on: bool,
    pub reason: AdaptiveReason,
    /// Readings were missing: the bounded fallback schedule decided.
    pub fallback: bool,
}

fn local_minute(now_ms: i64, offset: i16) -> i64 {
    (now_ms.div_euclid(60_000) + i64::from(offset)).rem_euclid(1440)
}

fn in_window(minute: i64, on: u16, off: u16) -> bool {
    let (on, off) = (i64::from(on), i64::from(off));
    match on.cmp(&off) {
        std::cmp::Ordering::Less => (on..off).contains(&minute),
        std::cmp::Ordering::Greater => minute >= on || minute < off,
        std::cmp::Ordering::Equal => false,
    }
}

/// Decides whether one lamp should be on now.
///
/// Off at once when the light period ends, at the daily limit, and when the
/// DLI target is met and the minimum photoperiod has passed. Otherwise the
/// lamp supplements natural light below the PPFD minimum, with hysteresis, and
/// switches on early enough to reach the target before the period ends. A
/// switch on waits for the minimum interval; a switch off for natural light
/// waits too, so clouds do not flip the lamp every minute.
#[must_use]
pub fn adaptive(input: &AdaptiveInput) -> AdaptiveDecision {
    let decide = |on, reason| AdaptiveDecision {
        on,
        reason,
        fallback: false,
    };
    let minute = local_minute(input.now_ms, input.utc_offset_minutes);
    let max_light_min = (input.targets.max_light_h() * 60.0).round() as i64;
    let start = i64::from(input.day_start_minute % 1440);
    let since_start = (minute - start).rem_euclid(1440);
    let inside = since_start < max_light_min;
    if input.on_today_ms >= input.max_on_per_day_ms {
        return decide(false, AdaptiveReason::DailyLimit);
    }
    if !input.readings_valid {
        let on = inside && in_window(minute, input.fallback_on_minute, input.fallback_off_minute);
        return AdaptiveDecision {
            on,
            reason: AdaptiveReason::FallbackSchedule,
            fallback: true,
        };
    }
    if !inside {
        return decide(false, AdaptiveReason::OutsideLightPeriod);
    }
    let (Some(target), Some(natural), Some(got)) = (
        input.targets.target_dli(),
        input.natural_ppfd,
        input.dli_so_far,
    ) else {
        return decide(false, AdaptiveReason::NoTarget);
    };
    let ppfd_min = input.targets.ppfd_min.unwrap_or(0.0);
    let min_period_done = input
        .targets
        .photoperiod_min_h
        .is_none_or(|h| since_start as f64 >= h * 60.0);
    let held = |wanted: bool| {
        let too_soon = input
            .last_switch_ms
            .is_some_and(|t| input.now_ms - t < input.min_switch_interval_ms);
        if wanted != input.currently_on && too_soon {
            decide(input.currently_on, AdaptiveReason::HoldingSwitchInterval)
        } else {
            decide(
                wanted,
                if wanted {
                    AdaptiveReason::Supplementing
                } else {
                    AdaptiveReason::NaturalLightEnough
                },
            )
        }
    };
    if got >= target && (min_period_done || natural >= ppfd_min) {
        return decide(false, AdaptiveReason::DliReached);
    }
    // Catch up: what is left of the period, at the current natural light
    // (halved, since it may fall) plus the lamp, barely reaches the target.
    let remaining_s = ((max_light_min - since_start) * 60) as f64;
    let lamp = input.lamp_ppfd.unwrap_or(0.0);
    let need = target - got;
    let with_lamp = (0.5 * natural + lamp) * remaining_s / 1e6;
    if lamp > 0.0 && with_lamp <= 1.1 * need {
        let mut d = held(true);
        if d.on {
            d.reason = AdaptiveReason::CatchingUp;
        }
        return d;
    }
    let low = ppfd_min;
    let high = ppfd_min * (1.0 + input.hysteresis.clamp(0.0, 1.0));
    let wanted = if input.currently_on {
        natural < high
    } else {
        natural < low
    };
    held(wanted)
}

// ------------------------------------------------- catalog suggestion

/// Where one suggested figure came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SuggestedFrom {
    pub source_id: String,
    pub name: String,
    pub url: String,
    pub setting: String,
    /// `dli`, `ppfd` or `photoperiod`.
    pub used_for: Vec<String>,
}

/// Light targets the catalog supports for a species, with their sources.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Suggestion {
    pub targets: LightingTargets,
    pub confidence: Confidence,
    pub sources: Vec<SuggestedFrom>,
}

/// Light targets from a catalog entry: a DLI band only where a source charts
/// one ("good", the source's preferred band), PPFD only where the entry names
/// a category on a source's own scale that gives PPFD, and a longest light
/// period only where a scale's source states one. Nothing is converted or
/// guessed; `None` when no figure is supported.
#[must_use]
pub fn suggest(
    preset: &crate::preset::PlantPreset,
    scales: &[crate::preset::LightScale],
) -> Option<Suggestion> {
    let mut t = LightingTargets::default();
    let mut from: Vec<SuggestedFrom> = Vec::new();
    let mut note = |source: &str, setting: String, what: &str| {
        let s = preset.sources.iter().find(|s| s.id == source);
        let scale = scales.iter().find(|s| s.id == source);
        let (name, url) = match (s, scale) {
            (Some(s), _) => (s.name.clone(), s.url.clone()),
            (None, Some(s)) => (s.name.clone(), s.url.clone()),
            (None, None) => (source.to_owned(), String::new()),
        };
        match from
            .iter_mut()
            .find(|f| f.source_id == source && f.setting == setting)
        {
            Some(f) => f.used_for.push(what.to_owned()),
            None => from.push(SuggestedFrom {
                source_id: source.to_owned(),
                name,
                url,
                setting,
                used_for: vec![what.to_owned()],
            }),
        }
    };
    let setting = |c: &crate::preset::Care| {
        serde_json::to_value(c.setting)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default()
    };
    for care in &preset.care {
        let Some(light) = &care.light else { continue };
        if t.dli_min.is_none()
            && let Some(good) = light.dli.as_ref().and_then(|d| d.good)
        {
            t.dli_min = Some(good[0]);
            t.dli_max = Some(good[1]);
            note(&care.source, setting(care), "dli");
        }
        if t.ppfd_min.is_none()
            && let Some(code) = &light.category
            && let Some(cat) = scales
                .iter()
                .find(|s| s.id == care.source)
                .and_then(|s| s.categories.iter().find(|c| &c.code == code))
            && cat.ppfd_low.is_some()
        {
            t.ppfd_min = cat.ppfd_low;
            t.ppfd_max = cat.ppfd_high;
            note(&care.source, setting(care), "ppfd");
        }
        if t.photoperiod_max_h.is_none()
            && light.category.is_some()
            && let Some(hours) = scales
                .iter()
                .find(|s| s.id == care.source)
                .and_then(|s| s.max_light_hours)
        {
            t.photoperiod_max_h = Some(hours);
            note(&care.source, setting(care), "photoperiod");
        }
    }
    if t == LightingTargets::default() {
        return None;
    }
    let group =
        preset.scientific_name.contains("spp") || preset.source.to_lowercase().contains("group");
    Some(Suggestion {
        targets: t,
        confidence: if group {
            Confidence::Group
        } else {
            Confidence::Source
        },
        sources: from,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: i64 = 60_000;
    const HOUR: i64 = 60 * MIN;

    fn steady(value: f64, from: i64, to: i64) -> Vec<Reading> {
        (from..to)
            .step_by(MIN as usize)
            .map(|t| Reading { at_ms: t, value })
            .collect()
    }

    fn base<'a>(sensors: Vec<SensorView<'a>>) -> VerifyInput<'a> {
        VerifyInput {
            now_ms: 3 * HOUR,
            desired: 100,
            switched_at_ms: Some(2 * HOUR),
            reported: Some((3 * HOUR - MIN, 100.0)),
            stale_after_ms: 10 * MIN,
            settle_ms: 2 * MIN,
            sensors,
            power: None,
            nominal_w: Some(18.7),
        }
    }

    fn sensor(readings: &[Reading], delta: Option<f64>) -> SensorView<'_> {
        SensorView {
            quantity: LightQuantity::Ppfd,
            readings,
            on_delta: delta,
            saturation: Some(2500.0),
            shared_with: 0,
            other_switched_near: false,
        }
    }

    #[test]
    fn a_lit_lamp_is_confirmed_by_its_step_and_level_even_in_daylight() {
        let mut r = steady(300.0, HOUR, 2 * HOUR);
        r.extend(steady(540.0, 2 * HOUR, 3 * HOUR));
        let v = verify(&base(vec![sensor(&r, Some(238.0))]));
        assert_eq!(v.status, VerificationStatus::Confirmed);
        assert_eq!(v.reported, ReportedState::Matches);
        assert!((v.step[0].unwrap() - 240.0).abs() < 1e-9);
        assert!(!v.warns());
    }

    #[test]
    fn a_missing_contribution_warns_without_naming_one_cause() {
        let r = steady(20.0, HOUR, 3 * HOUR);
        let v = verify(&base(vec![sensor(&r, Some(238.0))]));
        assert_eq!(v.status, VerificationStatus::NotConfirmed);
        assert!(v.warns());
        assert!(v.causes.len() >= 4, "{:?}", v.causes);
        // With a power monitor showing current, the sensor is the first suspect.
        let mut input = base(vec![sensor(&r, Some(238.0))]);
        input.power = Some(PowerView {
            at_ms: 3 * HOUR - MIN,
            watts: 18.5,
            volts: Some(24.0),
        });
        let v = verify(&input);
        assert_eq!(
            v.causes,
            [
                PossibleCause::LampFault,
                PossibleCause::SensorFaultOrPlacement
            ]
        );
        // 24 V and no current: lamp or wire, not the supply.
        input.power = Some(PowerView {
            at_ms: 3 * HOUR - MIN,
            watts: 0.0,
            volts: Some(24.0),
        });
        assert_eq!(
            verify(&input).causes,
            [PossibleCause::LampFault, PossibleCause::WireDisconnected]
        );
    }

    #[test]
    fn daylight_cannot_confirm_an_off_lamp_and_shared_sensors_stay_ambiguous() {
        let r = steady(500.0, HOUR, 3 * HOUR);
        let mut input = base(vec![SensorView {
            shared_with: 1,
            ..sensor(&r, Some(238.0))
        }]);
        input.desired = 0;
        input.reported = Some((3 * HOUR - MIN, 0.0));
        let v = verify(&input);
        assert_eq!(
            v.status,
            VerificationStatus::NotConfirmed,
            "no step down seen"
        );
        assert!(v.ambiguous);
        // Without a clean step, daylight leaves it open.
        input.sensors[0].other_switched_near = true;
        assert_eq!(verify(&input).status, VerificationStatus::Inconclusive);
    }

    #[test]
    fn pending_uncalibrated_stale_saturated_and_mismatched() {
        let r = steady(100.0, HOUR, 3 * HOUR);
        let mut input = base(vec![sensor(&r, None)]);
        assert_eq!(verify(&input).status, VerificationStatus::Uncalibrated);
        input.switched_at_ms = Some(3 * HOUR - MIN);
        input.sensors[0].on_delta = Some(238.0);
        assert_eq!(verify(&input).status, VerificationStatus::Pending);
        input.now_ms = 5 * HOUR;
        input.switched_at_ms = None;
        let v = verify(&input);
        assert_eq!(v.status, VerificationStatus::Stale);
        assert_eq!(v.reported, ReportedState::Stale);
        assert!(v.causes.contains(&PossibleCause::StaleReadings));
        let sat = steady(2500.0, HOUR, 3 * HOUR);
        let mut input = base(vec![sensor(&sat, Some(238.0))]);
        input.switched_at_ms = None;
        assert_eq!(verify(&input).status, VerificationStatus::Confirmed);
        input.reported = Some((3 * HOUR - MIN, 0.0));
        let v = verify(&input);
        assert_eq!(v.reported, ReportedState::Differs);
        assert!(v.warns() && v.causes.contains(&PossibleCause::NodeRefused));
        assert_eq!(
            verify(&VerifyInput {
                sensors: vec![],
                ..base(vec![])
            })
            .status,
            VerificationStatus::Unverifiable
        );
    }

    #[test]
    fn calibration_needs_a_clear_step() {
        assert_eq!(calibrated_delta(120.0, 360.0), Some(240.0));
        assert_eq!(calibrated_delta(1000.0, 1010.0), None);
        assert_eq!(calibrated_delta(300.0, 200.0), None);
    }

    #[test]
    fn statistics_split_days_and_estimate_energy() {
        let changes = [
            (6 * HOUR, 100),
            (12 * HOUR, 0),
            (20 * HOUR, 50),
            (28 * HOUR, 0),
        ];
        let on = intervals(&changes, 48 * HOUR);
        assert_eq!(on.len(), 2);
        let days = daily(&on, 0, 48 * HOUR, 0, 20.0);
        assert_eq!(days.len(), 2);
        assert_eq!(days[0].on_ms, 10 * HOUR);
        assert_eq!(days[0].longest_on_ms, 6 * HOUR);
        assert_eq!(days[0].dark_ms, 14 * HOUR);
        assert_eq!(days[0].switches_on, 2);
        assert!((days[0].estimated_wh - (120.0 + 40.0)).abs() < 1e-9);
        assert_eq!(days[1].on_ms, 4 * HOUR);
        assert_eq!(days[1].switches_on, 0);
        assert_eq!(window_ms(22 * 60, 6 * 60), 8 * HOUR);
        assert_eq!(window_ms(6 * 60, 22 * 60), 16 * HOUR);
    }

    #[test]
    fn the_catalog_suggests_only_what_a_source_states() {
        let catalogue = crate::preset::catalogue::catalogue();
        let find = |id: &str| {
            catalogue
                .presets
                .iter()
                .find(|p| p.preset_id == id)
                .unwrap()
        };
        let tomato = suggest(find("solanum-lycopersicum"), &catalogue.light_scales).unwrap();
        assert_eq!(
            (tomato.targets.dli_min, tomato.targets.dli_max),
            (Some(14.0), Some(20.0))
        );
        assert!(
            tomato
                .sources
                .iter()
                .any(|s| s.source_id == "purdue" && s.setting == "greenhouse")
        );
        let monstera = suggest(find("monstera-deliciosa"), &catalogue.light_scales).unwrap();
        assert_eq!(monstera.targets.dli_min, None, "no source charts its DLI");
        assert_eq!(
            (monstera.targets.ppfd_min, monstera.targets.ppfd_max),
            (Some(150.0), Some(250.0))
        );
        for p in &catalogue.presets {
            if let Some(s) = suggest(p, &catalogue.light_scales) {
                assert!(s.targets.validate().is_ok(), "{}", p.preset_id);
                assert!(!s.sources.is_empty());
            }
        }
    }

    #[test]
    fn targets_are_checked() {
        let t = LightingTargets {
            dli_min: Some(6.0),
            dli_max: Some(12.0),
            photoperiod_max_h: Some(16.0),
            min_dark_h: Some(10.0),
            ..LightingTargets::default()
        };
        assert!(t.validate().is_ok());
        assert_eq!(t.max_light_h(), 14.0);
        assert!(
            LightingTargets {
                dli_min: Some(13.0),
                ..t.clone()
            }
            .validate()
            .is_err()
        );
        assert!(
            LightingTargets {
                photoperiod_min_h: Some(16.0),
                ..t
            }
            .validate()
            .is_err()
        );
    }

    fn eco() -> AdaptiveInput {
        AdaptiveInput {
            now_ms: 10 * HOUR,
            utc_offset_minutes: 0,
            day_start_minute: 6 * 60,
            targets: LightingTargets {
                dli_min: Some(8.0),
                ppfd_min: Some(100.0),
                photoperiod_max_h: Some(16.0),
                min_dark_h: Some(8.0),
                ..LightingTargets::default()
            },
            dli_so_far: Some(2.0),
            dli_is_estimate: false,
            natural_ppfd: Some(300.0),
            lamp_ppfd: Some(238.0),
            hysteresis: 0.2,
            on_today_ms: 0,
            max_on_per_day_ms: 16 * HOUR,
            currently_on: false,
            last_switch_ms: None,
            min_switch_interval_ms: 15 * MIN,
            readings_valid: true,
            fallback_on_minute: 8 * 60,
            fallback_off_minute: 18 * 60,
        }
    }

    #[test]
    fn eco_stays_off_in_sunlight_and_supplements_in_the_dark() {
        assert_eq!(adaptive(&eco()).reason, AdaptiveReason::NaturalLightEnough);
        let dark = AdaptiveInput {
            natural_ppfd: Some(40.0),
            ..eco()
        };
        let d = adaptive(&dark);
        assert!(d.on && d.reason == AdaptiveReason::Supplementing);
        // Hysteresis: once on, 110 is not enough to turn off; 130 is.
        let on = AdaptiveInput {
            currently_on: true,
            natural_ppfd: Some(110.0),
            ..eco()
        };
        assert!(adaptive(&on).on);
        assert!(
            !adaptive(&AdaptiveInput {
                natural_ppfd: Some(130.0),
                ..on.clone()
            })
            .on
        );
        // A cloud ten minutes after switching off does not switch it back.
        let cloud = AdaptiveInput {
            natural_ppfd: Some(40.0),
            last_switch_ms: Some(10 * HOUR - 10 * MIN),
            ..eco()
        };
        let d = adaptive(&cloud);
        assert!(!d.on && d.reason == AdaptiveReason::HoldingSwitchInterval);
    }

    #[test]
    fn eco_stops_at_the_target_the_period_and_the_limit() {
        let met = AdaptiveInput {
            dli_so_far: Some(8.5),
            natural_ppfd: Some(10.0),
            currently_on: true,
            ..eco()
        };
        assert_eq!(adaptive(&met).reason, AdaptiveReason::DliReached);
        // A minimum photoperiod keeps supplementing in the dark until it ends.
        let mut short = met.clone();
        short.targets.photoperiod_min_h = Some(12.0);
        assert!(adaptive(&short).on);
        let night = AdaptiveInput {
            now_ms: 23 * HOUR,
            natural_ppfd: Some(0.0),
            ..eco()
        };
        assert_eq!(adaptive(&night).reason, AdaptiveReason::OutsideLightPeriod);
        let spent = AdaptiveInput {
            on_today_ms: 16 * HOUR,
            natural_ppfd: Some(0.0),
            ..eco()
        };
        assert_eq!(adaptive(&spent).reason, AdaptiveReason::DailyLimit);
    }

    #[test]
    fn eco_catches_up_before_the_period_ends() {
        // 19:00, 3 h left, 4 mol to go: the sun at 150 is not enough.
        let late = AdaptiveInput {
            now_ms: 19 * HOUR,
            dli_so_far: Some(4.0),
            natural_ppfd: Some(150.0),
            ..eco()
        };
        let d = adaptive(&late);
        assert!(d.on && d.reason == AdaptiveReason::CatchingUp, "{d:?}");
    }

    #[test]
    fn missing_readings_use_the_bounded_fallback() {
        let blind = AdaptiveInput {
            readings_valid: false,
            natural_ppfd: None,
            ..eco()
        };
        let d = adaptive(&blind);
        assert!(d.on && d.fallback && d.reason == AdaptiveReason::FallbackSchedule);
        assert!(
            !adaptive(&AdaptiveInput {
                now_ms: 19 * HOUR,
                ..blind
            })
            .on
        );
        let no_target = AdaptiveInput {
            targets: LightingTargets::default(),
            ..eco()
        };
        assert_eq!(adaptive(&no_target).reason, AdaptiveReason::NoTarget);
    }
}
