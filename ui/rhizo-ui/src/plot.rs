//! Chart geometry and time labels. Pure, so it runs in host tests.
use crate::i18n::{decimal, t};
use crate::model::{Point, Stream};
use chrono::{DateTime, Datelike, NaiveDateTime};
use std::fmt::Write;

const MINUTE: i64 = 60_000;
const DAY: i64 = 86_400_000;
const TIME_STEPS: [i64; 24] = [
    1000,
    5000,
    10_000,
    30_000,
    MINUTE,
    2 * MINUTE,
    5 * MINUTE,
    10 * MINUTE,
    15 * MINUTE,
    30 * MINUTE,
    60 * MINUTE,
    120 * MINUTE,
    180 * MINUTE,
    360 * MINUTE,
    720 * MINUTE,
    DAY,
    2 * DAY,
    5 * DAY,
    10 * DAY,
    20 * DAY,
    70 * DAY,
    140 * DAY,
    365 * DAY,
    730 * DAY,
];

/// SVG paths in a 1000 by 100 box that stretches to the plot area.
#[derive(Clone, Default, PartialEq)]
pub struct Plot {
    pub line: String,
    /// Minimum to maximum of reduced points.
    pub band: String,
    /// Points with no joined neighbor.
    pub dots: String,
    /// Windows without a valid sample, as (left, width) percentages.
    pub gaps: Vec<(f64, f64)>,
    pub faults: Vec<(f64, f64)>,
    pub suspects: Vec<(f64, f64)>,
    /// (Distance from the top in percent, label).
    pub ticks: Vec<(f64, String)>,
    pub low: f64,
    pub high: f64,
}

impl Plot {
    pub fn y(&self, v: f64) -> f64 {
        100. * (self.high - v) / (self.high - self.low)
    }
}

/// `least` keeps sensor noise from filling the whole axis height.
fn axis(low: f64, high: f64, least: f64, not_negative: bool) -> (f64, f64, f64) {
    let pad = ((least - (high - low)) / 2.).max((high - low) * 0.06);
    let (mut low, high) = (low - pad, high + pad);
    if not_negative {
        low = low.max(0.);
    }
    let rough = (high - low) / 4.;
    let unit = 10f64.powf(rough.log10().floor());
    let step = [1., 2., 2.5, 5., 10.]
        .into_iter()
        .map(|m| m * unit)
        .find(|s| *s >= rough * 0.999)
        .unwrap_or(10. * unit);
    (
        (low / step).floor() * step,
        (high / step).ceil() * step,
        step,
    )
}

pub fn plot(
    stream: &Stream,
    (start, end): (i64, i64),
    as_of: i64,
    join_ms: i64,
    least: f64,
    not_negative: bool,
) -> Option<Plot> {
    let points = &stream.points;
    let (first, last) = (points.first()?, points.last()?);
    let (low, high) = points
        .iter()
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), p| {
            (l.min(p.low()), h.max(p.high()))
        });
    let (low, high, step) = axis(low, high, least, not_negative);
    let mut out = Plot {
        low,
        high,
        ..Plot::default()
    };
    let decimals = (0..4)
        .find(|d| (step * 10f64.powi(*d) % 1.).min(1. - step * 10f64.powi(*d) % 1.) < 1e-6)
        .unwrap_or(4) as usize;
    for i in 0..=((high - low) / step).round() as i64 {
        let v = low + i as f64 * step;
        out.ticks
            .push((out.y(v), decimal(format!("{v:.decimals$}"))));
    }
    // A stored summary can begin a little before the window.
    let x = |t: i64| 1000. * (t.clamp(start, end) - start) as f64 / (end - start) as f64;
    let y = |v: f64| 100. * (high - v) / (high - low);
    let span = |from: i64, to: i64| {
        let (from, to) = (from.clamp(start, end), to.clamp(start, end));
        (x(from) / 10., (x(to) - x(from)) / 10.)
    };
    let mut run = 0;
    for (i, p) in points.iter().enumerate() {
        let starts = i == 0 || !p.joined();
        let ends = points.get(i + 1).is_none_or(|next| !next.joined());
        let (px, py) = (x(p.mid()), y(p.v));
        if starts {
            run = i;
            if i > 0 && p.gap.as_deref() != Some("scale") {
                out.gaps.push(span(points[i - 1].until(), p.t));
            }
        }
        if starts && ends {
            // A zero length stroke with round caps is a dot.
            let _ = write!(out.dots, "M{px:.2},{py:.2}h0");
            if p.n.is_some() {
                let _ = write!(
                    out.band,
                    "M{:.2},{:.2}H{:.2}V{:.2}H{0:.2}Z",
                    x(p.t),
                    y(p.high()),
                    x(p.until()),
                    y(p.low())
                );
            }
            continue;
        }
        let _ = write!(
            out.line,
            "{}{px:.2},{py:.2}",
            if starts { "M" } else { "L" }
        );
        if ends && points[run..=i].iter().any(|p| p.n.is_some()) {
            let upper = points[run..=i].iter().map(|p| (p.mid(), p.high()));
            let lower = points[run..=i].iter().rev().map(|p| (p.mid(), p.low()));
            for (n, (t, v)) in upper.chain(lower).enumerate() {
                let _ = write!(
                    out.band,
                    "{}{:.2},{:.2}",
                    if n == 0 { "M" } else { "L" },
                    x(t),
                    y(v)
                );
            }
            out.band.push('Z');
        }
    }
    if first.t - start > join_ms {
        out.gaps.insert(0, span(start, first.t));
    }
    let known = end.min(as_of);
    if known - last.until() > join_ms {
        out.gaps.push(span(last.until(), known));
    }
    let spans = |runs: &[crate::model::Fault]| runs.iter().map(|f| span(f.start, f.end)).collect();
    out.faults = spans(&stream.faults);
    out.suspects = spans(&stream.suspects);
    Some(out)
}

/// The point under `t`, or the closest one no further than `reach` away. Between
/// two readings with announced sleep in between, the closer one.
pub fn nearest(points: &[Point], t: i64, reach: i64) -> Option<usize> {
    let after = points.partition_point(|p| p.until() < t);
    let asleep = after > 0 && points.get(after).is_some_and(Point::after_sleep);
    [after.checked_sub(1), Some(after)]
        .into_iter()
        .flatten()
        .filter_map(|i| {
            let p = points.get(i)?;
            let distance = (p.t - t).max(t - p.until()).max(0);
            (asleep || distance <= reach).then_some((distance, i))
        })
        .min()
        .map(|(_, i)| i)
}

/// Labelled instants on round wall-clock times, as (left percent, label).
/// `offset` gives the zone's milliseconds east of UTC at an instant.
pub fn time_ticks(
    (start, end): (i64, i64),
    offset: impl Fn(i64) -> i64,
    most: i64,
) -> Vec<(f64, String)> {
    let step = TIME_STEPS
        .into_iter()
        .find(|s| (end - start) / s <= most)
        .unwrap_or(730 * DAY);
    let mut wall = (start + offset(start)).div_euclid(step) * step;
    let mut out = Vec::new();
    loop {
        let t = wall_to_utc(wall, &offset);
        if t > end {
            return out;
        }
        if t >= start {
            let format = if step > 20 * DAY {
                "%b %Y"
            } else if wall.rem_euclid(DAY) == 0 {
                "%b %-d"
            } else if step < MINUTE {
                "%H:%M:%S"
            } else {
                "%H:%M"
            };
            out.push((
                100. * (t - start) as f64 / (end - start) as f64,
                formatted(wall, format),
            ));
        }
        wall += step;
    }
}

/// Reads a wall-clock time in a zone. The second pass settles on the offset
/// that applies at the result, which matters next to a daylight saving change.
pub fn wall_to_utc(wall: i64, offset: impl Fn(i64) -> i64) -> i64 {
    let guess = wall - offset(wall);
    wall - offset(guess)
}

pub fn formatted(wall: i64, format: &str) -> String {
    DateTime::from_timestamp_millis(wall)
        .map(|time| {
            if !format.contains("%b") {
                return time.format(format).to_string();
            }
            let month = t("months")
                .split_whitespace()
                .nth(time.month0() as usize)
                .unwrap_or_default();
            let pattern = format.replace("%b %-d", t("date"));
            time.format(&pattern.replace("%b", month)).to_string()
        })
        .unwrap_or_default()
}

/// Parses the value of a `datetime-local` input.
pub fn parse_wall(text: &str) -> Option<i64> {
    [
        "%Y-%m-%dT%H:%M",
        "%Y-%m-%dT%H:%M:%S",
        "%Y-%m-%dT%H:%M:%S%.f",
    ]
    .into_iter()
    .find_map(|f| NaiveDateTime::parse_from_str(text, f).ok())
    .map(|t| t.and_utc().timestamp_millis())
}

pub fn zone_label(offset_ms: i64) -> String {
    let minutes = offset_ms / MINUTE;
    let sign = if minutes < 0 { '-' } else { '+' };
    let (h, m) = (minutes.abs() / 60, minutes.abs() % 60);
    match (h, m) {
        (0, 0) => "UTC".into(),
        (_, 0) => format!("UTC{sign}{h}"),
        _ => format!("UTC{sign}{h}:{m:02}"),
    }
}

pub fn age_label(seconds: f64) -> String {
    let n = seconds as u64;
    let age = match n {
        0..3600 => duration_label(n as i64),
        3600..86400 => format!("{} {}", msg!("hours", n / 3600), msg!("mins", n / 60 % 60)),
        _ => format!(
            "{} {}",
            msg!("days_short", n / 86400),
            msg!("hours", n / 3600 % 24)
        ),
    };
    msg!("ago", age)
}

pub fn duration_label(seconds: i64) -> String {
    match seconds {
        0..60 => msg!("secs", seconds),
        60..3600 => msg!("mins", seconds / 60),
        3600..86400 => msg!("hours", seconds / 3600),
        _ => msg!("days_short", seconds / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::tests::{converted, row};

    fn ec(rows: &[(i64, Option<f64>, &str)], interval: i64) -> (Stream, Option<Plot>) {
        let rows = rows
            .iter()
            .map(|(t, v, q)| row(*t, *v, q, "live"))
            .collect();
        let series = converted(rows, interval);
        let stream = series.streams[0].clone();
        let plot = plot(&stream, (0, 600_000), 600_000, series.join_ms(), 10., true);
        (stream, plot)
    }

    #[test]
    fn invalid_readings_and_silence_break_lines_and_shade_the_gap() {
        let (_, silent) = ec(
            &[
                (0, Some(1.), "ok"),
                (10, Some(1.), "ok"),
                (300, Some(1.), "ok"),
                (310, Some(1.), "ok"),
            ],
            10,
        );
        let silent = silent.unwrap();
        assert_eq!(silent.line.matches('M').count(), 2);
        assert!((silent.gaps[0].0 - 100. / 60.).abs() < 0.01);
        assert_eq!(silent.gaps.len(), 2, "the silence and the missing tail");
        let (_, faulty) = ec(
            &[
                (0, Some(1.), "ok"),
                (10, None, "fault"),
                (20, Some(1.), "ok"),
            ],
            30,
        );
        let faulty = faulty.unwrap();
        assert!(faulty.line.is_empty());
        assert_eq!(faulty.dots.matches('M').count(), 2);
        assert_eq!(faulty.faults.len(), 1);
        assert!(ec(&[(0, None, "fault")], 10).1.is_none());
    }

    #[test]
    fn axes_use_round_steps_and_do_not_magnify_noise() {
        assert_eq!(axis(19.2, 19.2, 1., true), (18.5, 19.75, 0.25));
        assert_eq!(axis(0., 0., 10., true), (0., 6., 2.));
        let (low, high, step) = axis(150., 214., 10., true);
        assert!(low <= 150. && high >= 214. && step == 20.);
    }

    #[test]
    fn the_cursor_reports_nothing_inside_a_gap() {
        let (stream, _) = ec(&[(0, Some(1.), "ok"), (100, Some(2.), "ok")], 10);
        assert_eq!(nearest(&stream.points, 14_000, 15_000), Some(0));
        assert_eq!(nearest(&stream.points, 50_000, 15_000), None);
        assert_eq!(nearest(&stream.points, 90_000, 15_000), Some(1));
        assert_eq!(nearest(&[], 0, 1), None);
    }

    #[test]
    fn announced_sleep_keeps_the_line_and_the_cursor() {
        let (mut stream, _) = ec(&[(0, Some(1.), "ok"), (120, Some(2.), "ok")], 10);
        stream.points[1].gap = Some("sleep".into());
        let plot = plot(&stream, (0, 120_000), 120_000, 15_000, 10., true).unwrap();
        assert_eq!(plot.line.matches('M').count(), 1);
        assert!(plot.dots.is_empty() && plot.gaps.is_empty());
        assert_eq!(nearest(&stream.points, 50_000, 15_000), Some(0));
        assert_eq!(nearest(&stream.points, 70_000, 15_000), Some(1));
        assert_eq!(nearest(&stream.points, 200_000, 15_000), None);
    }

    #[test]
    fn time_ticks_follow_the_zone_across_a_clock_change() {
        // Central Europe leaves daylight saving on 2026-10-25 at 01:00 UTC.
        let change = parse_wall("2026-10-25T01:00").unwrap();
        let offset = |t: i64| if t < change { 7_200_000 } else { 3_600_000 };
        let start = wall_to_utc(parse_wall("2026-10-24T00:00").unwrap(), offset);
        let end = wall_to_utc(parse_wall("2026-10-27T00:00").unwrap(), offset);
        assert_eq!(end - start, 73 * 3_600_000);
        let labels: Vec<_> = time_ticks((start, end), offset, 4)
            .into_iter()
            .map(|(_, label)| label)
            .collect();
        assert_eq!(labels, ["Oct 24", "Oct 25", "Oct 26", "Oct 27"]);
        assert_eq!(zone_label(-12_600_000), "UTC-3:30");
    }

    #[test]
    fn every_range_gets_a_readable_number_of_ticks() {
        for minutes in [
            1, 15, 60, 360, 720, 1440, 4320, 10_080, 43_200, 129_600, 525_600, 5_184_000,
        ] {
            let n = time_ticks((7, 7 + minutes * MINUTE), |_| 0, 6).len();
            assert!((2..=7).contains(&n), "{minutes} minutes gave {n}");
        }
    }
}
