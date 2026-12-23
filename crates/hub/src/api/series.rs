//! Read-only measurement series and CSV export for long dashboard ranges.
//!
//! Every numeric quantity a Node has sent is included, also one this version does
//! not know, so a new sensor needs no change here.
//!
//! `measurements/history` keeps its raw rows and 24 hour limit. This route
//! reduces any range to a bounded number of points and reports every
//! interruption, so a reduced line never hides a missing sample.
//!
//! It reads the coarsest stored tier that still gives the wanted resolution, and
//! raw samples at the ends and wherever summaries are not ready. Where finer data
//! has expired it reads what is left and says so. Nothing is cut off silently.
#![allow(missing_docs)]
use super::ApiState;
use super::nodes::{error, timestamp};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use rhizo_mqtt_contract::payload::{MeasurementClass, MeasurementKind};
use rhizo_storage::{HubDb, StorageError, repo::rollup};
use serde::Deserialize;
use sqlx::Row as _;
use std::collections::{BTreeMap, VecDeque};

const DAY_MS: i64 = 86_400_000;
/// Almost ten years, in the widest bucket.
const MAX_WINDOW_MS: i64 = 3600 * DAY_MS;
const TARGET_POINTS: i64 = 720;
/// Round widths aligned to the epoch, so a refresh does not move old buckets.
/// From 1 and 15 minutes up, every width is a multiple of a stored summary.
const BUCKET_SECONDS: [i64; 20] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400, 28_800, 43_200, 86_400,
    172_800, 432_000,
];
const PAGE: i64 = 10_000;
/// Work limit per request, over all streams.
const MAX_ROWS: usize = 3_000_000;
const MAX_FAULTS: usize = 200;
const MAX_EVENTS: i64 = 200;
/// Newest event rows examined. A flapping Node can write several per second.
const EVENT_SCAN: i64 = 2_000_000;
/// The same for a chart, which asks about each sleep and wake it leaves out.
const CHART_EVENT_SCAN: i64 = 200_000;
/// A wake this long after the announced time is still the announced one: joining
/// Wi-Fi alone can take 30 s.
const WAKE_GRACE_MS: i64 = 60_000;

#[derive(Deserialize)]
pub struct Window {
    minutes: Option<i64>,
    start: Option<String>,
    end: Option<String>,
}

impl Window {
    pub(super) fn resolve(&self, now: i64) -> Option<(i64, i64)> {
        let parse = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .ok()
                .map(|t| t.timestamp_millis())
        };
        let (start, end) = match (self.minutes, &self.start, &self.end) {
            (Some(minutes), None, None) => (now.checked_sub(minutes.checked_mul(60_000)?)?, now),
            (None, Some(start), Some(end)) => (parse(start)?, parse(end)?),
            _ => return None,
        };
        (start >= 0 && start < end && end - start <= MAX_WINDOW_MS).then_some((start, end))
    }
}

pub(super) fn invalid_range() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_range",
        "expected minutes, or RFC 3339 start and end, spanning at most 3600 days",
    )
}

fn failed() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "series query failed",
    )
}

fn bucket_ms(window_ms: i64) -> i64 {
    BUCKET_SECONDS
        .into_iter()
        .map(|s| s * 1000)
        .find(|width| width * TARGET_POINTS >= window_ms)
        .unwrap_or(432_000_000)
}

/// One raw sample, or one stored summary of samples with the same identity.
struct Piece {
    first: i64,
    last: i64,
    rows: u64,
    valid: u64,
    sum: f64,
    min: f64,
    max: f64,
    /// Silences inside a summary.
    breaks: u32,
    unit: String,
    quality: String,
    calibration: Option<String>,
    origin: String,
}

impl Piece {
    fn raw(row: &sqlx::sqlite::SqliteRow, quantity: &Quantity) -> Self {
        let at = row.get("received_at");
        let value = row
            .get::<Option<f64>, _>("value_num")
            .filter(|v| quantity.holds(*v));
        let v = value.unwrap_or_default();
        Self {
            first: at,
            last: at,
            rows: 1,
            valid: u64::from(value.is_some()),
            sum: v,
            min: v,
            max: v,
            breaks: 0,
            unit: row.get("unit"),
            quality: row.get("quality"),
            calibration: row.get("calibration_ref"),
            origin: row.get("origin"),
        }
    }

    fn summary(cell: rollup::Cell) -> (Option<String>, Self) {
        let count = |n: i64| u64::try_from(n).unwrap_or(0);
        let piece = Self {
            first: cell.first_at,
            last: cell.last_at,
            rows: count(cell.rows),
            valid: count(cell.valid),
            sum: cell.sum,
            min: cell.min,
            max: cell.max,
            breaks: u32::try_from(cell.breaks).unwrap_or(u32::MAX),
            unit: cell.unit,
            quality: cell.quality,
            calibration: cell.calibration_ref,
            origin: cell.origin,
        };
        (cell.sensor_id, piece)
    }

    /// Why this is left out of the line, if it is.
    fn excluded(&self, quantity: &Quantity) -> Option<&'static str> {
        if self.origin != "live" {
            return Some("replay");
        }
        match self.quality.as_str() {
            "fault" => Some("fault"),
            "suspect" => Some("suspect"),
            "ok" | "uncalibrated" if self.valid > 0 && quantity.has_unit(&self.unit) => None,
            _ => Some("invalid"),
        }
    }
}

/// A numeric quantity, with the unit and range of the contract. Neither is known
/// for a kind this version does not know, which is then shown as it was sent.
struct Quantity {
    kind: String,
    spec: Option<(String, std::ops::RangeInclusive<f64>)>,
}

impl Quantity {
    /// `None` for yes-or-no kinds, which have no line to draw.
    fn new(kind: String) -> Option<Self> {
        let known: MeasurementKind = serde_json::from_value(kind.clone().into()).ok()?;
        let spec = match known.spec() {
            Some(spec) if spec.class == MeasurementClass::Boolean => return None,
            Some(spec) => {
                let unit = serde_json::to_value(spec.unit).ok()?.as_str()?.to_owned();
                Some((unit, spec.min..=spec.max))
            }
            None => None,
        };
        Some(Self { kind, spec })
    }

    fn holds(&self, v: f64) -> bool {
        self.spec
            .as_ref()
            .map_or(v.is_finite(), |(_, r)| r.contains(&v))
    }

    fn has_unit(&self, unit: &str) -> bool {
        self.spec.as_ref().is_none_or(|(known, _)| known == unit)
    }
}

/// The quantities of a Node as (point, quantity), soil first.
async fn quantities(db: &HubDb, node: &str) -> Result<Vec<(String, Quantity)>, StorageError> {
    let mut all: Vec<_> = rollup::quantities(db, node)
        .await?
        .into_iter()
        .filter_map(|(point, kind)| Some((point, Quantity::new(kind)?)))
        .collect();
    let soil = ["soil_moisture", "soil_temperature", "soil_ec"];
    let rank = |kind: &str| soil.iter().position(|k| *k == kind).unwrap_or(soil.len());
    all.sort_by_cached_key(|(point, q)| (rank(&q.kind), q.kind.clone(), point.clone()));
    Ok(all)
}

struct Point {
    first: i64,
    last: i64,
    n: u64,
    sum: f64,
    min: f64,
    max: f64,
    /// Index into `scales`.
    scale: usize,
    /// Why the line must not join this point to the previous one.
    gap: Option<&'static str>,
    /// Further interruptions inside the bucket.
    breaks: u32,
}

/// Consecutive samples left out for one reason: start, end and how many.
type Run = (i64, i64, u64);

#[derive(Default)]
struct Stream {
    /// Of the newest row.
    unit: String,
    /// Receipt time, origin and calibration of the last row, plotted or not.
    newest: Option<(i64, String, Option<String>)>,
    points: Vec<Point>,
    /// Distinct quality and calibration pairs. Values are comparable only
    /// within one of these.
    scales: Vec<(String, Option<String>)>,
    excluded: BTreeMap<&'static str, u64>,
    faults: Vec<Run>,
    suspects: Vec<Run>,
    /// The reason of the run that may still continue.
    running: Option<&'static str>,
    interrupted: bool,
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
}

impl Stream {
    fn push(&mut self, quantity: &Quantity, piece: Piece, bucket: i64, join_ms: i64) {
        self.unit.clone_from(&piece.unit);
        self.newest = Some((piece.last, piece.origin.clone(), piece.calibration.clone()));
        if let Some(reason) = piece.excluded(quantity) {
            return self.exclude(reason, &piece);
        }
        self.running = None;
        let missing = piece.rows.saturating_sub(piece.valid);
        if missing > 0 {
            *self.excluded.entry("invalid").or_default() += missing;
        }
        let breaks = piece.breaks + u32::from(missing > 0);
        let key = (piece.quality, piece.calibration);
        let scale = match self.scales.iter().position(|known| *known == key) {
            Some(index) => index,
            None => {
                self.scales.push(key);
                self.scales.len() - 1
            }
        };
        let interrupted = std::mem::take(&mut self.interrupted);
        let previous = self.points.last_mut();
        let gap = previous.as_ref().and_then(|p| {
            if interrupted {
                Some("excluded")
            } else if piece.first - p.last > join_ms {
                Some("silence")
            } else if p.scale != scale {
                Some("scale")
            } else {
                None
            }
        });
        (self.min, self.max) = if self.count == 0 {
            (piece.min, piece.max)
        } else {
            (self.min.min(piece.min), self.max.max(piece.max))
        };
        self.count += piece.valid;
        self.sum += piece.sum;
        // Never average across a calibration change.
        if let Some(p) = previous
            && p.scale == scale
            && p.first.div_euclid(bucket) == piece.first.div_euclid(bucket)
        {
            p.last = p.last.max(piece.last);
            p.n += piece.valid;
            p.sum += piece.sum;
            p.min = p.min.min(piece.min);
            p.max = p.max.max(piece.max);
            p.breaks += breaks + u32::from(gap.is_some());
            return;
        }
        self.points.push(Point {
            first: piece.first,
            last: piece.last,
            n: piece.valid,
            sum: piece.sum,
            min: piece.min,
            max: piece.max,
            scale,
            gap,
            breaks,
        });
    }

    fn exclude(&mut self, reason: &'static str, piece: &Piece) {
        *self.excluded.entry(reason).or_default() += piece.rows;
        self.interrupted = true;
        let continues = self.running.replace(reason) == Some(reason);
        let runs = match reason {
            "fault" => &mut self.faults,
            "suspect" => &mut self.suspects,
            _ => return,
        };
        if continues && let Some(run) = runs.last_mut() {
            run.1 = run.1.max(piece.last);
            run.2 += piece.rows;
        } else if runs.len() < MAX_FAULTS {
            runs.push((piece.first, piece.last, piece.rows));
        }
    }

    fn json(&self, sensor: Option<&str>, point: &str, kind: &str) -> serde_json::Value {
        let points: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                let mut v = serde_json::json!({"t":p.first,"v":p.sum / p.n as f64,"s":p.scale});
                if p.n > 1 {
                    v["last"] = p.last.into();
                    v["min"] = p.min.into();
                    v["max"] = p.max.into();
                    v["n"] = p.n.into();
                }
                if let Some(gap) = p.gap {
                    v["gap"] = gap.into();
                }
                if p.breaks > 0 {
                    v["breaks"] = p.breaks.into();
                }
                v
            })
            .collect();
        let stats = (self.count > 0).then(|| {
            serde_json::json!({"count":self.count,"min":self.min,"max":self.max,
                "avg":self.sum / self.count as f64})
        });
        serde_json::json!({
            "sensor_id":sensor, "point":point, "kind":kind, "unit":self.unit, "stats":stats,
            "scales":self.scales.iter().map(|(quality, calibration)| serde_json::json!({
                "quality":quality, "calibration_ref":calibration})).collect::<Vec<_>>(),
            "excluded":self.excluded,
            "faults":runs(&self.faults), "suspects":runs(&self.suspects),
            "newest":self.newest.as_ref().map(|(at, origin, calibration)| serde_json::json!({
                "t":at, "origin":origin, "calibration_ref":calibration})),
            "points":points,
        })
    }
}

fn runs(runs: &[Run]) -> Vec<serde_json::Value> {
    runs.iter()
        .map(|(start, end, n)| serde_json::json!({"start":start, "end":end, "n":n}))
        .collect()
}

/// A part of a window and the tier to read it from. 0 seconds is raw samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Part {
    from: i64,
    /// Exclusive.
    to: i64,
    seconds: i64,
}

/// Splits a window over the tiers, in time order.
///
/// `pending` is the oldest sample that no summary contains yet. Summaries are
/// used only for whole buckets before it, so no sample is missed or read twice.
fn plan(
    (start, end): (i64, i64),
    bucket: i64,
    tiers: &rollup::State,
    pending: Option<i64>,
) -> Vec<Part> {
    let end = end + 1;
    let wanted = [rollup::QUARTER_HOUR, rollup::MINUTE]
        .into_iter()
        .find(|s| bucket % (s * 1000) == 0)
        .unwrap_or(0);
    let minute_from = tiers.minute_from.min(tiers.raw_from);
    let mut parts = Vec::new();
    let mut add = |from: i64, to: i64, seconds: i64| {
        if from < to {
            parts.push(Part { from, to, seconds });
        }
    };
    let floor = |t: i64, s: i64| t.div_euclid(s * 1000) * s * 1000;
    // Expired raw samples: whole summary buckets, the first may begin earlier.
    let coarse = rollup::QUARTER_HOUR;
    add(
        floor(start.max(tiers.quarter_from), coarse),
        end.min(minute_from),
        coarse,
    );
    let fine = wanted.max(rollup::MINUTE);
    add(
        floor(start.max(minute_from), fine),
        end.min(tiers.raw_from),
        fine,
    );
    let from = start.max(tiers.raw_from);
    if wanted > 0 {
        let a = -floor(-from, wanted);
        let b = floor(end.min(pending.unwrap_or(end)), wanted);
        if a < b {
            add(from, a, 0);
            add(a, b, wanted);
            add(b, end, 0);
            return parts;
        }
    }
    add(from, end, 0);
    parts
}

enum Failure {
    Storage,
    TooDense,
}
impl From<sqlx::Error> for Failure {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}
impl From<StorageError> for Failure {
    fn from(_: StorageError) -> Self {
        Self::Storage
    }
}

struct Scan<'a> {
    db: &'a HubDb,
    node: &'a str,
    parts: Vec<Part>,
    bucket: i64,
    join_ms: i64,
}

type Streams = BTreeMap<Option<String>, Stream>;

impl Scan<'_> {
    /// Pages through `idx_meas_lookup`, so memory stays bounded and no read
    /// transaction outlives a page.
    async fn raw(
        &self,
        (point, quantity): (&str, &Quantity),
        part: Part,
        streams: &mut Streams,
        rows_left: &mut usize,
    ) -> Result<(), Failure> {
        let mut after = (part.from, 0_i64);
        loop {
            let rows = sqlx::query(
                "SELECT id,sensor_id,value_num,unit,quality,received_at,calibration_ref,origin
                 FROM measurements INDEXED BY idx_meas_lookup
                 WHERE node_id=?1 AND point=?2 AND kind=?3 AND received_at>=?4 AND received_at<?5
                 AND (received_at>?4 OR id>?6) ORDER BY received_at,id LIMIT ?7",
            )
            .bind(self.node)
            .bind(point)
            .bind(&quantity.kind)
            .bind(after.0)
            .bind(part.to)
            .bind(after.1)
            .bind(PAGE)
            .fetch_all(self.db.pool())
            .await?;
            *rows_left = rows_left.checked_sub(rows.len()).ok_or(Failure::TooDense)?;
            for row in &rows {
                after = (row.get("received_at"), row.get("id"));
                let stream = streams.entry(row.get("sensor_id")).or_default();
                stream.push(
                    quantity,
                    Piece::raw(row, quantity),
                    self.bucket,
                    self.join_ms,
                );
            }
            if (rows.len() as i64) < PAGE {
                return Ok(());
            }
        }
    }

    async fn summaries(
        &self,
        (point, quantity): (&str, &Quantity),
        part: Part,
        streams: &mut Streams,
        rows_left: &mut usize,
    ) -> Result<(), Failure> {
        let step = part.seconds * 1000 * PAGE;
        let mut from = part.from;
        while from < part.to {
            let to = part.to.min(from + step);
            let key = (self.node, point, quantity.kind.as_str());
            let cells = rollup::cells(self.db, part.seconds, key, (from, to)).await?;
            *rows_left = rows_left
                .checked_sub(cells.len())
                .ok_or(Failure::TooDense)?;
            for cell in cells {
                let (sensor, piece) = Piece::summary(cell);
                let stream = streams.entry(sensor).or_default();
                stream.push(quantity, piece, self.bucket, self.join_ms);
            }
            from = to;
        }
        Ok(())
    }

    /// Tells a silence the Node announced as sleep from a real one. `known`
    /// keeps the answers: the readings of one wake share their receipt time.
    async fn mark_sleep(
        &self,
        stream: &mut Stream,
        known: &mut BTreeMap<(i64, i64), bool>,
    ) -> Result<(), Failure> {
        let mut last = None;
        for p in &mut stream.points {
            let before = last.replace(p.last);
            let Some(from) = before.filter(|_| p.gap == Some("silence")) else {
                continue;
            };
            let asleep = match known.get(&(from, p.first)) {
                Some(asleep) => *asleep,
                None => {
                    let slept: Option<(i64, Option<i64>)> = sqlx::query_as(
                        "SELECT occurred_at,json_extract(detail_json,'$.power.wake_interval_seconds')
                         FROM node_events WHERE node_id=? AND kind='node_slept'
                         AND occurred_at BETWEEN ? AND ? ORDER BY occurred_at LIMIT 1",
                    )
                    .bind(self.node)
                    .bind(from)
                    .bind(p.first)
                    .fetch_optional(self.db.pool())
                    .await?;
                    let asleep = slept.is_some_and(|(at, seconds)| {
                        seconds.is_some_and(|s| p.first - at <= s * 1000 + WAKE_GRACE_MS)
                    });
                    known.insert((from, p.first), asleep);
                    asleep
                }
            };
            if asleep {
                p.gap = Some("sleep");
            }
        }
        Ok(())
    }

    /// Every stream, and when the oldest stored sample of any was received.
    async fn all(&self) -> Result<(Vec<serde_json::Value>, Option<i64>), Failure> {
        let mut rows_left = MAX_ROWS;
        let mut out = Vec::new();
        let mut first: Option<i64> = None;
        let mut sleeps = BTreeMap::new();
        for (point, quantity) in quantities(self.db, self.node).await? {
            let kind = quantity.kind.as_str();
            let mut streams = Streams::new();
            for part in &self.parts {
                let of = (point.as_str(), &quantity);
                if part.seconds == 0 {
                    self.raw(of, *part, &mut streams, &mut rows_left).await?;
                } else {
                    self.summaries(of, *part, &mut streams, &mut rows_left)
                        .await?;
                }
            }
            for (sensor, mut stream) in streams {
                self.mark_sleep(&mut stream, &mut sleeps).await?;
                out.push(stream.json(sensor.as_deref(), &point, kind));
            }
            let at = rollup::first_sample(self.db, (self.node, &point, kind)).await?;
            first = first.into_iter().chain(at).min();
        }
        Ok((out, first))
    }
}

/// Recorded connection, restart and sensor events. `reconciling` and
/// configuration events are not shown on charts.
///
/// With `chart_at`, the present time, sleeps that ended or can still end as
/// announced are left out, with their wakes and the empty reconciliation after
/// one. A node that sleeps for 30 s has thousands a day, which hid all else.
pub(super) async fn recorded_events(
    db: &sqlx::SqlitePool,
    node: &str,
    (start, end): (i64, i64),
    limit: i64,
    chart_at: Option<i64>,
) -> Result<serde_json::Value, sqlx::Error> {
    let floor: Option<i64> = sqlx::query_scalar(
        "SELECT occurred_at FROM node_events WHERE node_id=? AND occurred_at BETWEEN ? AND ?
         ORDER BY occurred_at DESC LIMIT 1 OFFSET ?",
    )
    .bind(node)
    .bind(start)
    .bind(end)
    .bind(if chart_at.is_some() {
        CHART_EVENT_SCAN
    } else {
        EVENT_SCAN
    })
    .fetch_optional(db)
    .await?;
    let mut rows = sqlx::query(
        "SELECT kind,severity,detail_json,occurred_at FROM node_events e
         WHERE node_id=?1 AND occurred_at BETWEEN ?2 AND ?3
         AND kind IN ('online','offline','stale','boot','node_restart','node_slept',
           'node_woke','node_wake_missed','node.isolated','node.reconciled',
           'history_unavailable','sensor_invalid','power_save_on','power_save_off',
           'light_not_confirmed','light_verified','light_limit',
           'rain_started','rain_ended','rain_sensor_fault','watering_postponed_rain',
           'watering_skipped_rain','watering_resumed')
         AND (?5 IS NULL OR NOT CASE kind
           WHEN 'node_slept' THEN
             coalesce(json_extract(detail_json,'$.power.wake_interval_seconds'),0)*1000+?6 >=
             coalesce((SELECT min(w.occurred_at) FROM node_events w WHERE w.node_id=?1
               AND w.kind='node_woke' AND w.occurred_at>=e.occurred_at),?5)-occurred_at
           WHEN 'node_woke' THEN
             coalesce(json_extract(detail_json,'$.power.wake_interval_seconds'),0)*1000+?6 >=
             occurred_at-coalesce((SELECT max(s.occurred_at) FROM node_events s WHERE s.node_id=?1
               AND s.kind='node_slept' AND s.occurred_at<=e.occurred_at),0)
           WHEN 'node.reconciled' THEN
             coalesce(json_extract(detail_json,'$.events'),2)<=1
             AND coalesce(json_extract(detail_json,'$.gaps'),1)=0
             AND coalesce(json_extract(detail_json,'$.autonomous_doses'),1)=0
             AND EXISTS (SELECT 1 FROM node_events w WHERE w.node_id=?1 AND w.kind='node_woke'
               AND w.occurred_at BETWEEN e.occurred_at-5000 AND e.occurred_at)
           ELSE 0 END)
         ORDER BY occurred_at DESC LIMIT ?4",
    )
    .bind(node)
    .bind(floor.unwrap_or(start))
    .bind(end)
    .bind(limit + 1)
    .bind(chart_at)
    .bind(WAKE_GRACE_MS)
    .fetch_all(db)
    .await?;
    let more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    // Everything after this instant is listed. Null means the whole window.
    let complete_from = if more {
        rows.last().map(|row| row.get::<i64, _>("occurred_at"))
    } else {
        floor
    };
    let events: Vec<_> = rows
        .iter()
        .rev()
        .map(|row| {
            let detail = row
                .get::<Option<String>, _>("detail_json")
                .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok());
            let kind: String = row.get("kind");
            // Type and category from the registry; `kind` stays as stored.
            let typed = crate::event_types::for_node_event(&kind, detail.as_ref());
            serde_json::json!({
                "t":row.get::<i64,_>("occurred_at"), "kind":kind,
                "severity":row.get::<String,_>("severity"), "detail":detail,
                "type":typed.map(|t| t.id), "category":typed.map_or("other", |t| t.category),
                "icon":typed.map(|t| t.icon),
            })
        })
        .collect();
    Ok(serde_json::json!({"items":events,"complete_from":complete_from}))
}

/// Times inside `streams`, `faults` and `events` are UTC epoch milliseconds.
pub async fn series(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let Some((start, end)) = window.resolve(now) else {
        return invalid_range();
    };
    let interval =
        match rhizo_storage::repo::query::telemetry_interval_seconds(&state.db, &id).await {
            Ok(Some(seconds)) => seconds,
            Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
            Err(_) => return failed(),
        };
    let bucket = bucket_ms(end - start);
    let Ok(tiers) = rollup::state(&state.db).await else {
        return failed();
    };
    let Ok(pending) = rollup::pending_from(&state.db, &tiers).await else {
        return failed();
    };
    let parts = plan((start, end), bucket, &tiers, pending);
    // Where less detail is left than this range asks for.
    let coarser: Vec<_> = parts
        .iter()
        .filter(|p| p.seconds * 1000 > bucket)
        .map(|p| serde_json::json!({"from":p.from.max(start), "to":p.to, "seconds":p.seconds}))
        .collect();
    let scan = Scan {
        db: &state.db,
        node: &id,
        parts,
        bucket,
        join_ms: interval.saturating_mul(1500),
    };
    let (streams, first_sample) = match scan.all().await {
        Ok(found) => found,
        Err(Failure::Storage) => return failed(),
        Err(Failure::TooDense) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "range_too_dense",
                "too many samples in this range, choose a shorter one",
            );
        }
    };
    let events = recorded_events(state.db.pool(), &id, (start, end), MAX_EVENTS, Some(now));
    let Ok(events) = events.await else {
        return failed();
    };
    Json(serde_json::json!({
        "as_of":timestamp(Some(now)), "start":timestamp(Some(start)), "end":timestamp(Some(end)),
        "bucket_seconds":bucket / 1000, "interval_seconds":interval,
        "stale_after_seconds":crate::node::health::max_sample_age_seconds(interval),
        "streams":streams, "events":events,
        // Null unless history in this window was deleted by retention.
        "complete_from":timestamp(Some(tiers.quarter_from).filter(|from| *from > start)),
        "coarser":coarser, "first_sample_at":timestamp(first_sample),
    }))
    .into_response()
}

const CSV_HEADER: &str = "received_at,node_id,sensor_id,point,kind,value,unit,quality,\
calibration_ref,origin,node_time_ms,boot_id,sequence,resolution_seconds,samples,min,max,time_basis\r\n";

/// Quotes a text field, and stops a spreadsheet from running it as a formula.
pub(super) fn csv_text(text: &str) -> String {
    let guard = if text.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        "'"
    } else {
        ""
    };
    if text.contains([',', '"', '\n', '\r']) {
        format!("\"{guard}{}\"", text.replace('"', "\"\""))
    } else {
        format!("{guard}{text}")
    }
}

async fn csv_page(
    db: &sqlx::SqlitePool,
    node: &str,
    after: (i64, i64),
    end: i64,
) -> Result<(String, Option<(i64, i64)>), sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id,sensor_id,point,kind,value_num,unit,quality,received_at,calibration_ref,origin,
           node_time_ms,boot_id,sequence,time_basis
         FROM measurements INDEXED BY idx_meas_time
         WHERE received_at BETWEEN ?1 AND ?2 AND (received_at>?1 OR id>?3) AND node_id=?4
         AND value_bool IS NULL AND kind NOT IN ('leak_state','tank_high')
         ORDER BY received_at,id LIMIT ?5",
    )
    .bind(after.0)
    .bind(end)
    .bind(after.1)
    .bind(node)
    .bind(PAGE)
    .fetch_all(db)
    .await?;
    let text = |row: &sqlx::sqlite::SqliteRow, column: &str| {
        csv_text(
            row.get::<Option<String>, _>(column)
                .as_deref()
                .unwrap_or(""),
        )
    };
    let number = |value: Option<i64>| value.map(|v| v.to_string()).unwrap_or_default();
    let mut out = String::new();
    for row in &rows {
        let value = row.get::<Option<f64>, _>("value_num");
        let fields = [
            timestamp(row.get("received_at")).unwrap_or_default(),
            csv_text(node),
            text(row, "sensor_id"),
            text(row, "point"),
            text(row, "kind"),
            value.map(|v| v.to_string()).unwrap_or_default(),
            text(row, "unit"),
            text(row, "quality"),
            text(row, "calibration_ref"),
            text(row, "origin"),
            number(row.get("node_time_ms")),
            text(row, "boot_id"),
            number(row.get("sequence")),
        ];
        out.push_str(&fields.join(","));
        // One sample, not a summary; then how its time is known.
        out.push_str(",,,,");
        out.push_str(&text(row, "time_basis"));
        out.push_str("\r\n");
    }
    let next = rows
        .last()
        .filter(|_| rows.len() as i64 == PAGE)
        .map(|row| (row.get("received_at"), row.get("id")));
    Ok((out, next))
}

/// Summaries as rows, where the samples themselves have expired: the mean, with
/// the number of samples and their spread in the last columns.
async fn csv_summaries(db: &HubDb, node: &str, part: Part) -> Result<String, StorageError> {
    let mut rows = Vec::new();
    for (point, quantity) in quantities(db, node).await? {
        let kind = quantity.kind.as_str();
        let key = (node, point.as_str(), kind);
        for c in rollup::cells(db, part.seconds, key, (part.from, part.to)).await? {
            let some = |v: f64| {
                if c.valid > 0 {
                    v.to_string()
                } else {
                    String::new()
                }
            };
            let line = [
                timestamp(Some(c.first_at)).unwrap_or_default(),
                csv_text(node),
                csv_text(c.sensor_id.as_deref().unwrap_or("")),
                csv_text(&point),
                csv_text(kind),
                some(c.sum / c.valid as f64),
                csv_text(&c.unit),
                csv_text(&c.quality),
                csv_text(c.calibration_ref.as_deref().unwrap_or("")),
                csv_text(&c.origin),
                String::new(),
                String::new(),
                String::new(),
                part.seconds.to_string(),
                c.rows.to_string(),
                some(c.min),
                some(c.max),
            ];
            // A summary spans many readings: no single time basis.
            rows.push((c.first_at, line.join(",") + ",\r\n"));
        }
    }
    rows.sort_by_key(|(at, _)| *at);
    Ok(rows.into_iter().map(|(_, line)| line).collect())
}

/// Every stored numeric row in the window, unreduced, including faults, suspect
/// samples and replay, and summaries for the time before the oldest raw sample.
/// Streamed a page at a time.
pub async fn export(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Response {
    let Some((start, end)) = window.resolve(state.clock.now().timestamp_millis()) else {
        return invalid_range();
    };
    match rhizo_storage::repo::query::telemetry_interval_seconds(&state.db, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return failed(),
    }
    let compact = |ms| {
        timestamp(Some(ms))
            .unwrap_or_default()
            .get(..19)
            .unwrap_or_default()
            .replace([':', '-'], "")
    };
    let safe_id: String = id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
        .collect();
    let name = format!("rhizo-{safe_id}-{}Z-{}Z.csv", compact(start), compact(end));
    let db = state.db.clone();
    let Ok(tiers) = rollup::state(&state.db).await else {
        return failed();
    };
    // A bucket of 1 asks for the finest tier everywhere.
    let mut parts = VecDeque::new();
    for part in plan((start, end), 1, &tiers, None) {
        let step = if part.seconds == 0 {
            part.to - part.from
        } else {
            part.seconds * 1000 * 1440
        };
        let mut from = part.from;
        while from < part.to {
            let to = part.to.min(from + step);
            parts.push_back(Part { from, to, ..part });
            from = to;
        }
    }
    let first = Some((CSV_HEADER.to_owned(), parts, None::<(i64, i64)>));
    let body = futures_util::stream::try_unfold(first, move |step| {
        let (db, id) = (db.clone(), id.clone());
        async move {
            let Some((mut text, mut parts, after)) = step else {
                return Ok::<_, StorageError>(None);
            };
            let Some(part) = parts.pop_front() else {
                return Ok(Some((text, None)));
            };
            let mut next = None;
            if part.seconds > 0 {
                text += &csv_summaries(&db, &id, part).await?;
            } else {
                let (rows, more) =
                    csv_page(db.pool(), &id, after.unwrap_or((part.from, 0)), part.to - 1)
                        .await
                        .map_err(|e| StorageError::Database(e.to_string()))?;
                text += &rows;
                next = more;
                if more.is_some() {
                    parts.push_front(part);
                }
            }
            Ok(Some((text, Some((String::new(), parts, next)))))
        }
    });
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename=\"{name}\""),
            ),
            (header::CACHE_CONTROL, "no-store".to_owned()),
        ],
        Body::from_stream(body),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::{TestApi, base};

    const PATH: &str = "/api/v1/nodes/node-01/measurements";
    const OK: [&str; 3] = ["ok", "live", ""];

    async fn insert(api: &TestApi, at: i64, kind: &str, value: Option<f64>, extra: [&str; 3]) {
        let unit = match kind {
            "soil_moisture" => "vwc_percent",
            "soil_temperature" => "celsius",
            _ => "us_cm",
        };
        let [quality, origin, calibration] = extra;
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,origin,calibration_ref,received_at,batch_id) VALUES('node-01','soil-1','soil-1',?,?,?,?,?,nullif(?,''),?,?)")
            .bind(kind).bind(value).bind(unit).bind(quality).bind(origin).bind(calibration)
            .bind(at).bind(uuid::Uuid::new_v4().to_string())
            .execute(api.db.pool()).await.unwrap();
    }

    async fn node() -> (TestApi, i64) {
        let api = TestApi::start().await;
        api.with_node().await;
        sqlx::query("UPDATE nodes SET telemetry_interval_seconds=10")
            .execute(api.db.pool())
            .await
            .unwrap();
        (api, base().timestamp_millis())
    }

    #[test]
    fn buckets_bound_every_supported_window() {
        for minutes in [
            1, 15, 60, 360, 720, 1440, 4320, 10_080, 43_200, 525_600, 5_184_000,
        ] {
            let window = minutes * 60_000;
            assert!(window / bucket_ms(window) <= TARGET_POINTS, "{minutes}");
        }
        assert_eq!(bucket_ms(3_600_000), 5000, "one hour stays unreduced");
    }

    #[tokio::test]
    async fn interruptions_survive_reduction_and_are_never_filled() {
        let (api, now) = node().await;
        let t = now - 600_000;
        for (offset, value, extra) in [
            (0, Some(0.), OK),
            (10, Some(10.), OK),
            (20, None, ["fault", "live", ""]),
            (30, Some(20.), OK),
            (90, Some(30.), OK),
            (100, Some(40.), ["ok", "live", "cal-2"]),
            (110, Some(999.), ["suspect", "live", ""]),
            (111, Some(999.), ["ok", "replay", ""]),
            (112, Some(99_999.), OK),
        ] {
            insert(&api, t + offset * 1000, "soil_ec", value, extra).await;
        }
        let (status, body) = api.get(&format!("{PATH}/series?minutes=15")).await;
        assert_eq!(status, 200);
        let stream = &body["streams"][0];
        let gaps: Vec<_> = stream["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["gap"].as_str())
            .collect();
        assert_eq!(
            gaps,
            [None, None, Some("excluded"), Some("silence"), Some("scale")]
        );
        assert_eq!(
            stream["stats"],
            serde_json::json!({"count":5,"min":0.0,"max":40.0,"avg":20.0})
        );
        assert_eq!(
            stream["excluded"],
            serde_json::json!({"fault":1,"suspect":1,"replay":1,"invalid":1})
        );
        assert_eq!(stream["faults"][0]["start"], t + 20_000);
        assert_eq!(stream["newest"]["t"], t + 112_000);

        // The same data in one hour buckets: one point per scale, with the
        // interruptions inside it counted.
        let (_, body) = api.get(&format!("{PATH}/series?minutes=43200")).await;
        let points = body["streams"][0]["points"].as_array().unwrap();
        assert_eq!(body["bucket_seconds"], 3600);
        assert_eq!(points.len(), 2);
        assert_eq!(points[0]["n"], 4);
        assert_eq!(points[0]["breaks"], 2);
        assert_eq!(points[1]["gap"], "scale");
    }

    /// Announced sleep joins the line and is no news. A wake that comes late or
    /// never is both a gap and an event.
    #[tokio::test]
    async fn announced_sleep_is_neither_a_gap_nor_an_event() {
        let (api, now) = node().await;
        let t = now - 900_000;
        let event = async |at: i64, kind: &str, detail: serde_json::Value| {
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at) VALUES(?,'node-01',?,'info',?,?)")
                .bind(uuid::Uuid::new_v4().to_string()).bind(kind).bind(detail.to_string()).bind(at)
                .execute(api.db.pool()).await.unwrap();
        };
        let power = serde_json::json!({"power":{"wake_interval_seconds":120}});
        let empty = serde_json::json!({"events":1,"gaps":0,"autonomous_doses":0});
        // Two cycles on time, then one that returns after five minutes.
        for woke in [0, 125, 250, 550] {
            let at = t + woke * 1000;
            event(at, "node_woke", power.clone()).await;
            insert(&api, at + 100, "soil_moisture", Some(18.4), OK).await;
            event(at + 200, "node.reconciled", empty.clone()).await;
            event(at + 2000, "node_slept", power.clone()).await;
        }
        // The next silence follows no announcement.
        event(t + 670_000, "node_woke", power.clone()).await;
        insert(&api, t + 670_000, "soil_moisture", Some(18.4), OK).await;
        insert(&api, t + 730_000, "soil_moisture", Some(18.4), OK).await;
        let (_, body) = api.get(&format!("{PATH}/series?minutes=15")).await;
        let gaps: Vec<_> = body["streams"][0]["points"]
            .as_array()
            .unwrap()
            .iter()
            .map(|p| p["gap"].as_str())
            .collect();
        assert_eq!(
            gaps,
            [
                None,
                Some("sleep"),
                Some("sleep"),
                Some("silence"),
                Some("sleep"),
                Some("silence")
            ]
        );
        let shown: Vec<_> = body["events"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                let at = e["t"].as_i64().unwrap() - t;
                (at / 1000, e["kind"].as_str().unwrap())
            })
            .collect();
        // The first wake has no known sleep before it. The fixture connects now.
        assert_eq!(
            shown,
            [
                (0, "node_woke"),
                (252, "node_slept"),
                (550, "node_woke"),
                (900, "online")
            ]
        );
        // The export keeps every one.
        let all = recorded_events(api.db.pool(), "node-01", (t, now), 100, None)
            .await
            .unwrap();
        assert_eq!(all["items"].as_array().unwrap().len(), 14);
    }

    #[tokio::test]
    async fn ranges_are_validated_and_inclusive() {
        let (api, now) = node().await;
        insert(&api, now - 5000, "soil_moisture", Some(5.), OK).await;
        let at = timestamp(Some(now - 5000)).unwrap();
        let to = timestamp(Some(now)).unwrap();
        let (_, body) = api.get(&format!("{PATH}/series?start={at}&end={to}")).await;
        assert_eq!(body["streams"][0]["stats"]["count"], 1);
        for query in [
            format!("start={to}&end=2099-01-01T00:00:00Z"),
            format!("start={to}&end={at}"),
            format!("minutes=5&start={at}&end={to}"),
            format!("start={at}"),
            "minutes=0".into(),
            "minutes=5184001".into(),
            "minutes=9223372036854775807".into(),
        ] {
            for route in ["series", "export"] {
                let status = api.get(&format!("{PATH}/{route}?{query}")).await.0;
                assert_eq!(status, 400, "{route} {query}");
            }
        }
        for route in ["series", "export"] {
            let path = format!("/api/v1/nodes/nobody/measurements/{route}?minutes=5");
            assert_eq!(api.get(&path).await.0, 404);
        }
    }

    #[tokio::test]
    async fn only_recorded_chart_events_are_returned() {
        let (api, now) = node().await;
        for (n, kind) in ["reconciling", "offline", "reconciling", "node_restart"]
            .into_iter()
            .enumerate()
        {
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at) VALUES(?,'node-01',?,'info','{\"reason\":\"connection_lost\"}',?)")
                .bind(n.to_string()).bind(kind).bind(now - 60_000 + n as i64)
                .execute(api.db.pool()).await.unwrap();
        }
        let start = timestamp(Some(now - 60_000)).unwrap();
        let end = timestamp(Some(now - 1)).unwrap();
        let (_, body) = api
            .get(&format!("{PATH}/series?start={start}&end={end}"))
            .await;
        let events = &body["events"];
        let kinds: Vec<_> = events["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["kind"].as_str().unwrap())
            .collect();
        assert_eq!(kinds, ["offline", "node_restart"]);
        assert_eq!(events["items"][0]["detail"]["reason"], "connection_lost");
        assert!(events["complete_from"].is_null());
        // Typed by the registry; the stored kind stays as it was.
        let typed: Vec<_> = events["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["type"].as_str(),
                    e["category"].as_str(),
                    e["icon"].as_str(),
                )
            })
            .collect();
        assert_eq!(
            typed,
            [
                (Some("offline"), Some("connectivity"), Some("disconnected")),
                (
                    Some("node_restart"),
                    Some("node_lifecycle"),
                    Some("restart")
                ),
            ]
        );
    }

    #[tokio::test]
    async fn a_shutdown_the_node_announced_is_not_a_lost_connection() {
        let (api, now) = node().await;
        for (n, (kind, detail)) in [
            ("offline", r#"{"reason":"shutdown"}"#),
            ("offline", r#"{"reason":"connection_lost"}"#),
            ("history_unavailable", r#"{"acked_through_node_seq":0}"#),
            ("sensor_invalid", r#"{"kind":"soil_moisture"}"#),
        ]
        .into_iter()
        .enumerate()
        {
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at) VALUES(?,'node-01',?,'info',?,?)")
                .bind(n.to_string()).bind(kind).bind(detail).bind(now - 60_000 + n as i64)
                .execute(api.db.pool()).await.unwrap();
        }
        let start = timestamp(Some(now - 60_000)).unwrap();
        let end = timestamp(Some(now - 1)).unwrap();
        let (_, body) = api
            .get(&format!("{PATH}/series?start={start}&end={end}"))
            .await;
        let typed: Vec<_> = body["events"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| {
                (
                    e["kind"].as_str().unwrap(),
                    e["type"].as_str(),
                    e["category"].as_str().unwrap(),
                )
            })
            .collect();
        assert_eq!(
            typed,
            [
                ("offline", Some("node_shutdown"), "node_lifecycle"),
                ("offline", Some("offline"), "connectivity"),
                (
                    "history_unavailable",
                    Some("history_unavailable"),
                    "recovery"
                ),
                ("sensor_invalid", Some("sensor_invalid"), "other"),
            ]
        );
    }

    #[tokio::test]
    async fn export_keeps_every_row_and_its_quality_across_pages() {
        use tower::ServiceExt as _;
        let (api, now) = node().await;
        let raw = ["uncalibrated", "live", "=a,\"b"];
        insert(&api, now - 2000, "soil_moisture", Some(19.5), raw).await;
        insert(&api, now - 1000, "soil_ec", None, ["fault", "live", ""]).await;
        // Equal receipt times on both sides of a page boundary.
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?) INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) SELECT 'node-01','soil-1','soil-1','soil_ec',i,'us_cm','ok',?,'b' FROM n")
            .bind(PAGE + 5).bind(now).execute(api.db.pool()).await.unwrap();
        let request = axum::http::Request::get(format!("{PATH}/export?minutes=1"))
            .body(Body::empty())
            .unwrap();
        let response = api.router.clone().oneshot(request).await.unwrap();
        assert!(
            response.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"rhizo-node-01-20260829T115900Z-")
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len() as i64, 1 + 2 + PAGE + 5);
        assert_eq!(
            lines[1],
            "2026-08-29T11:59:58.000Z,node-01,soil-1,soil-1,soil_moisture,19.5,vwc_percent,uncalibrated,\"'=a,\"\"b\",live,,,,,,,arrival"
        );
        assert_eq!(
            lines[2],
            "2026-08-29T11:59:59.000Z,node-01,soil-1,soil-1,soil_ec,,us_cm,fault,,live,,,,,,,arrival"
        );
    }

    #[tokio::test]
    async fn every_numeric_quantity_has_a_series_also_an_unknown_one() {
        let (api, now) = node().await;
        for (sensor, point, kind, unit, number, flag) in [
            (
                "lux-0",
                "canopy",
                "illuminance",
                "lux",
                Some(35_000.0),
                None,
            ),
            ("par-10", "canopy", "ppfd", "umol_m2_s", Some(410.0), None),
            ("uv-1", "canopy", "uv_index", "index", Some(5.5), None),
            ("leak-0", "tray", "leak_state", "boolean", None, Some(0)),
            (
                "soil-1",
                "soil-1",
                "soil_moisture",
                "vwc_percent",
                Some(20.0),
                None,
            ),
        ] {
            sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,value_bool,unit,quality,origin,received_at,batch_id) VALUES('node-01',?,?,?,?,?,?,'ok','live',?,'b')")
                .bind(sensor).bind(point).bind(kind).bind(number).bind(flag).bind(unit)
                .bind(now - 60_000)
                .execute(api.db.pool()).await.unwrap();
        }
        for summarized in [false, true] {
            if summarized {
                while rollup::roll_up(&api.db).await.unwrap() > 0 {}
            }
            let body = api.get(&format!("{PATH}/series?minutes=4320")).await.1;
            let found: Vec<_> = body["streams"]
                .as_array()
                .unwrap()
                .iter()
                .map(|s| {
                    let text = |name: &str| s[name].as_str().unwrap().to_owned();
                    (text("kind"), text("unit"), s["stats"]["max"].as_f64())
                })
                .collect();
            let row = |kind: &str, unit: &str, v| (kind.to_owned(), unit.to_owned(), Some(v));
            assert_eq!(
                found,
                [
                    row("soil_moisture", "vwc_percent", 20.0),
                    row("illuminance", "lux", 35_000.0),
                    row("ppfd", "umol_m2_s", 410.0),
                    row("uv_index", "index", 5.5),
                ]
            );
        }
    }

    #[test]
    fn a_window_is_covered_once_by_the_coarsest_tier_that_fits() {
        const H: i64 = 3_600_000;
        let day = 24 * H;
        let all = rollup::State::default();
        let part = |from, to, seconds| Part { from, to, seconds };
        let odd = 100 * day + 1234;
        // Fine buckets read samples, wider ones read summaries between them.
        assert_eq!(
            plan((odd, odd + H), 5000, &all, None),
            [part(odd, odd + H + 1, 0)]
        );
        let wide = plan((odd, odd + day), 120_000, &all, None);
        let (a, b) = (100 * day + 60_000, 101 * day);
        assert_eq!(
            wide,
            [part(odd, a, 0), part(a, b, 60), part(b, odd + day + 1, 0)]
        );
        // Samples that are not summarized yet come from the raw table.
        let late = plan((odd, odd + day), 120_000, &all, Some(a + 90_000));
        assert_eq!(late[1].to, a + 60_000);
        assert_eq!(late[2], part(a + 60_000, odd + day + 1, 0));
        // Expired tiers are replaced by what is left, without a hole.
        let old = rollup::State {
            raw_from: 100 * day,
            minute_from: 50 * day,
            quarter_from: 10 * day,
            ..all
        };
        for (bucket, seconds) in [(1000, 60), (60_000, 60), (900_000, 900)] {
            let parts = plan((0, 110 * day), bucket, &old, None);
            assert_eq!(parts[0], part(10 * day, 50 * day, 900), "{bucket}");
            assert_eq!(parts[1], part(50 * day, 100 * day, seconds), "{bucket}");
            assert!(parts.windows(2).all(|w| w[0].to == w[1].from));
            assert_eq!(parts.last().unwrap().to, 110 * day + 1);
        }
    }

    /// One sensor, three quantities, every 10 seconds. Raw rows, summaries and
    /// any mix of the two must tell the same story.
    #[tokio::test]
    async fn summaries_and_raw_samples_give_the_same_history() {
        let (api, now) = node().await;
        let start = now - 3 * DAY_MS;
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i+1 FROM n WHERE i<25919), k(kind,unit) AS (VALUES('soil_moisture','vwc_percent'),('soil_temperature','celsius'),('soil_ec','us_cm'))
            INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id)
            SELECT 'node-01','soil-1','soil-1',kind,
              CASE WHEN i BETWEEN 9000 AND 9099 THEN NULL WHEN i=5000 THEN 79 ELSE 20+(i%7) END,unit,
              CASE WHEN i BETWEEN 9000 AND 9099 THEN 'fault' WHEN i BETWEEN 12000 AND 12005 THEN 'suspect' ELSE 'ok' END,?+i*10000,'b'
            FROM n,k WHERE i NOT BETWEEN 15000 AND 15359")
            .bind(start).execute(api.db.pool()).await.unwrap();
        let mut seen = Vec::new();
        let path = format!("{PATH}/series?minutes=4320");
        seen.push(api.get(&path).await.1);
        rollup::roll_up(&api.db).await.unwrap(); // A part of it.
        seen.push(api.get(&path).await.1);
        while rollup::roll_up(&api.db).await.unwrap() > 0 {}
        seen.push(api.get(&path).await.1);
        let keep = rollup::Keep {
            raw_days: 1,
            minute_days: 2,
            quarter_hour_days: 0,
        };
        while rollup::prune(&api.db, keep, now).await.unwrap() != (0, 0) {}
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert!(left < 26_000, "two thirds expired: {left}");
        seen.push(api.get(&path).await.1);
        for (step, body) in seen.iter().enumerate() {
            assert_eq!(body["streams"].as_array().unwrap().len(), 3);
            assert!(body["complete_from"].is_null(), "nothing is missing");
            assert_eq!(body["first_sample_at"], timestamp(Some(start)).unwrap());
            for s in body["streams"].as_array().unwrap() {
                assert_eq!(s["stats"]["count"], 25_920 - 360 - 100 - 6, "step {step}");
                assert_eq!(s["stats"]["max"], 79.0, "the spike survives in step {step}");
                let avg = s["stats"]["avg"].as_f64().unwrap();
                let first = seen[0]["streams"][0]["stats"]["avg"].as_f64().unwrap();
                assert!((avg - first).abs() < 1e-9);
                assert_eq!(s["excluded"], serde_json::json!({"fault":100,"suspect":6}));
                assert_eq!(s["faults"][0]["n"], 100);
                assert_eq!(s["faults"][0]["start"], start + 90_000_000);
                assert_eq!(s["suspects"][0]["n"], 6);
                let points = s["points"].as_array().unwrap();
                assert!(points.len() <= 725, "{}", points.len());
                assert!(points.iter().any(|p| p["max"] == 79.0));
                let silent = points.iter().find(|p| p["gap"] == "silence").unwrap();
                assert_eq!(silent["t"], start + 153_600_000, "step {step}");
            }
        }
        // Zooming into the past shows what is left and says how coarse it is.
        let at = |ms: i64| timestamp(Some(ms)).unwrap();
        let zoom = |from: i64| {
            format!(
                "{PATH}/series?start={}&end={}",
                at(from),
                at(from + 3_600_000)
            )
        };
        let (_, recent) = api.get(&zoom(now - 7_200_000)).await;
        assert_eq!(recent["coarser"], serde_json::json!([]));
        assert_eq!(
            recent["streams"][0]["points"].as_array().unwrap().len(),
            361
        );
        for (from, seconds, points) in [(now - 36 * 3_600_000, 60, 61), (start + 7_200_000, 900, 5)]
        {
            let (_, old) = api.get(&zoom(from)).await;
            assert_eq!(old["coarser"][0]["seconds"], seconds);
            assert_eq!(
                old["streams"][0]["points"].as_array().unwrap().len(),
                points
            );
        }
        // The export has no hole either.
        use tower::ServiceExt as _;
        let request = axum::http::Request::get(format!("{PATH}/export?minutes=4320"));
        let response = api
            .router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let (mut samples, mut previous) = (0, "");
        for line in text.lines().skip(1) {
            let c: Vec<_> = line.split(',').collect();
            samples += c[14].parse::<i64>().unwrap_or(1);
            assert!(previous <= c[0], "{previous} then {}", c[0]);
            previous = c[0];
        }
        assert_eq!(samples, 3 * (25_920 - 360));
    }

    #[tokio::test]
    async fn only_deleted_history_is_called_partial() {
        let (api, now) = node().await;
        insert(&api, now - 5 * DAY_MS, "soil_ec", Some(1.), OK).await;
        insert(&api, now - 1000, "soil_ec", Some(2.), OK).await;
        rollup::roll_up(&api.db).await.unwrap();
        let path = format!("{PATH}/series?minutes=43200");
        let (_, body) = api.get(&path).await;
        assert!(
            body["complete_from"].is_null(),
            "never recorded is not partial"
        );
        let keep = rollup::Keep {
            raw_days: 1,
            minute_days: 2,
            quarter_hour_days: 3,
        };
        rollup::prune(&api.db, keep, now).await.unwrap();
        let (_, body) = api.get(&path).await;
        assert_eq!(
            body["complete_from"],
            timestamp(Some(now - 3 * DAY_MS)).unwrap()
        );
        assert_eq!(body["streams"][0]["stats"]["count"], 1);
        let (_, body) = api.get(&format!("{PATH}/series?minutes=1440")).await;
        assert!(body["complete_from"].is_null(), "this window is whole");
    }
}
