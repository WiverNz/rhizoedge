//! Read-only soil series and CSV export for long dashboard ranges.
//!
//! `measurements/history` keeps its raw rows and 24 hour limit. This route
//! reduces up to the 90 day retention period to a bounded number of points and
//! reports every interruption, so a reduced line never hides a missing sample.
#![allow(missing_docs)]
use super::ApiState;
use super::devices::{error, timestamp};
use axum::{
    Json,
    body::Body,
    extract::{Path, Query, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use sqlx::Row as _;
use std::collections::BTreeMap;

const SOIL: [&str; 3] = ["soil_moisture", "soil_temperature", "soil_ec"];
/// Measurement retention. Nothing older can be returned.
const MAX_WINDOW_MS: i64 = 90 * 86_400_000;
const TARGET_POINTS: i64 = 720;
/// Round widths aligned to the epoch, so a refresh does not move old buckets.
const BUCKET_SECONDS: [i64; 15] = [
    1, 2, 5, 10, 15, 30, 60, 120, 300, 600, 900, 1800, 3600, 7200, 14_400,
];
const PAGE: i64 = 10_000;
/// Work limit per request, over all streams.
const MAX_ROWS: usize = 3_000_000;
const MAX_FAULTS: usize = 200;
const MAX_EVENTS: i64 = 200;
/// Newest event rows examined. A flapping device can write several per second.
const EVENT_SCAN: i64 = 2_000_000;

#[derive(Deserialize)]
pub struct Window {
    minutes: Option<i64>,
    start: Option<String>,
    end: Option<String>,
}

impl Window {
    fn resolve(&self, now: i64) -> Option<(i64, i64)> {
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

fn invalid_range() -> Response {
    error(
        StatusCode::BAD_REQUEST,
        "invalid_range",
        "expected minutes, or RFC 3339 start and end, spanning at most 90 days",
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
        .unwrap_or(14_400_000)
}

struct Reading {
    at: i64,
    value: Option<f64>,
    unit: String,
    quality: String,
    calibration: Option<String>,
    origin: String,
}

impl Reading {
    /// The plotted value, or why this row is left out.
    fn plotted(&self, kind: &str) -> Result<f64, &'static str> {
        if self.origin != "live" {
            return Err("replay");
        }
        match self.quality.as_str() {
            "fault" => return Err("fault"),
            "suspect" => return Err("suspect"),
            "ok" | "uncalibrated" => {}
            _ => return Err("invalid"),
        }
        let (unit, range) = match kind {
            "soil_moisture" => ("vwc_percent", 0.0..=100.0),
            "soil_temperature" => ("celsius", -20.0..=80.0),
            _ => ("us_cm", 0.0..=20_000.0),
        };
        self.value
            .filter(|v| self.unit == unit && range.contains(v))
            .ok_or("invalid")
    }
}

struct Point {
    first: i64,
    last: i64,
    n: u32,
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

#[derive(Default)]
struct Stream {
    /// Receipt time, origin and calibration of the last row, plotted or not.
    newest: Option<(i64, String, Option<String>)>,
    points: Vec<Point>,
    /// Distinct quality and calibration pairs. Values are comparable only
    /// within one of these.
    scales: Vec<(String, Option<String>)>,
    excluded: BTreeMap<&'static str, u64>,
    faults: Vec<(i64, i64, u32)>,
    in_fault: bool,
    interrupted: bool,
    count: u64,
    sum: f64,
    min: f64,
    max: f64,
}

impl Stream {
    fn push(&mut self, kind: &str, row: Reading, bucket: i64, join_ms: i64) {
        self.newest = Some((row.at, row.origin.clone(), row.calibration.clone()));
        let value = match row.plotted(kind) {
            Ok(value) => value,
            Err(reason) => return self.exclude(reason, row.at),
        };
        self.in_fault = false;
        let key = (row.quality, row.calibration);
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
            } else if row.at - p.last > join_ms {
                Some("silence")
            } else if p.scale != scale {
                Some("scale")
            } else {
                None
            }
        });
        (self.min, self.max) = if self.count == 0 {
            (value, value)
        } else {
            (self.min.min(value), self.max.max(value))
        };
        self.count += 1;
        self.sum += value;
        // Never average across a calibration change.
        if let Some(p) = previous
            && p.scale == scale
            && p.first.div_euclid(bucket) == row.at.div_euclid(bucket)
        {
            p.last = row.at;
            p.n += 1;
            p.sum += value;
            p.min = p.min.min(value);
            p.max = p.max.max(value);
            p.breaks += u32::from(gap.is_some());
            return;
        }
        self.points.push(Point {
            first: row.at,
            last: row.at,
            n: 1,
            sum: value,
            min: value,
            max: value,
            scale,
            gap,
            breaks: 0,
        });
    }

    fn exclude(&mut self, reason: &'static str, at: i64) {
        *self.excluded.entry(reason).or_default() += 1;
        self.interrupted = true;
        let continues = std::mem::replace(&mut self.in_fault, reason == "fault");
        if reason != "fault" {
            return;
        }
        if continues && let Some(run) = self.faults.last_mut() {
            run.1 = at;
            run.2 += 1;
        } else if self.faults.len() < MAX_FAULTS {
            self.faults.push((at, at, 1));
        }
    }

    fn json(&self, sensor: Option<&str>, point: &str, kind: &str) -> serde_json::Value {
        let points: Vec<_> = self
            .points
            .iter()
            .map(|p| {
                let mut v = serde_json::json!({"t":p.first,"v":p.sum / f64::from(p.n),"s":p.scale});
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
            "sensor_id":sensor, "point":point, "kind":kind, "stats":stats,
            "scales":self.scales.iter().map(|(quality, calibration)| serde_json::json!({
                "quality":quality, "calibration_ref":calibration})).collect::<Vec<_>>(),
            "excluded":self.excluded,
            "faults":self.faults.iter().map(|(start, end, n)| serde_json::json!({
                "start":start, "end":end, "n":n})).collect::<Vec<_>>(),
            "newest":self.newest.as_ref().map(|(at, origin, calibration)| serde_json::json!({
                "t":at, "origin":origin, "calibration_ref":calibration})),
            "points":points,
        })
    }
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

struct Scan<'a> {
    db: &'a sqlx::SqlitePool,
    device: &'a str,
    start: i64,
    end: i64,
    bucket: i64,
    join_ms: i64,
}

impl Scan<'_> {
    /// Pages through `idx_meas_lookup`, so memory stays bounded and no read
    /// transaction outlives a page.
    async fn stream(
        &self,
        point: &str,
        kind: &str,
        rows_left: &mut usize,
    ) -> Result<BTreeMap<Option<String>, Stream>, Failure> {
        let mut streams = BTreeMap::<Option<String>, Stream>::new();
        let mut after = (self.start, 0_i64);
        loop {
            let rows = sqlx::query(
                "SELECT id,sensor_id,value_num,unit,quality,received_at,calibration_ref,origin
                 FROM measurements INDEXED BY idx_meas_lookup
                 WHERE device_id=?1 AND point=?2 AND kind=?3 AND received_at BETWEEN ?4 AND ?5
                 AND (received_at>?4 OR id>?6) ORDER BY received_at,id LIMIT ?7",
            )
            .bind(self.device)
            .bind(point)
            .bind(kind)
            .bind(after.0)
            .bind(self.end)
            .bind(after.1)
            .bind(PAGE)
            .fetch_all(self.db)
            .await?;
            *rows_left = rows_left.checked_sub(rows.len()).ok_or(Failure::TooDense)?;
            for row in &rows {
                after = (row.get("received_at"), row.get("id"));
                let reading = Reading {
                    at: after.0,
                    value: row.get("value_num"),
                    unit: row.get("unit"),
                    quality: row.get("quality"),
                    calibration: row.get("calibration_ref"),
                    origin: row.get("origin"),
                };
                streams.entry(row.get("sensor_id")).or_default().push(
                    kind,
                    reading,
                    self.bucket,
                    self.join_ms,
                );
            }
            if (rows.len() as i64) < PAGE {
                return Ok(streams);
            }
        }
    }

    async fn all(&self) -> Result<Vec<serde_json::Value>, Failure> {
        // Step from one point to the next in the index, without reading rows.
        let points: Vec<String> = sqlx::query_scalar(
            "WITH RECURSIVE p(point) AS (
               SELECT min(point) FROM measurements WHERE device_id=?1
               UNION ALL
               SELECT (SELECT min(m.point) FROM measurements m WHERE m.device_id=?1 AND m.point>p.point)
               FROM p WHERE p.point IS NOT NULL)
             SELECT point FROM p WHERE point IS NOT NULL",
        )
        .bind(self.device)
        .fetch_all(self.db)
        .await?;
        let mut rows_left = MAX_ROWS;
        let mut out = Vec::new();
        for kind in SOIL {
            for point in &points {
                for (sensor, stream) in self.stream(point, kind, &mut rows_left).await? {
                    out.push(stream.json(sensor.as_deref(), point, kind));
                }
            }
        }
        Ok(out)
    }

    /// Recorded connection, restart and sensor events. `reconciling` and
    /// configuration events are not shown on charts.
    async fn events(&self) -> Result<serde_json::Value, sqlx::Error> {
        let floor: Option<i64> = sqlx::query_scalar(
            "SELECT occurred_at FROM device_events WHERE device_id=? AND occurred_at BETWEEN ? AND ?
             ORDER BY occurred_at DESC LIMIT 1 OFFSET ?",
        )
        .bind(self.device)
        .bind(self.start)
        .bind(self.end)
        .bind(EVENT_SCAN)
        .fetch_optional(self.db)
        .await?;
        let mut rows = sqlx::query(
            "SELECT kind,severity,detail_json,occurred_at FROM device_events
             WHERE device_id=? AND occurred_at BETWEEN ? AND ?
             AND kind IN ('online','offline','stale','boot','device_restart','device_slept',
               'device_woke','device_wake_missed','device.isolated','device.reconciled','sensor_invalid')
             ORDER BY occurred_at DESC LIMIT ?",
        )
        .bind(self.device)
        .bind(floor.unwrap_or(self.start))
        .bind(self.end)
        .bind(MAX_EVENTS + 1)
        .fetch_all(self.db)
        .await?;
        let more = rows.len() as i64 > MAX_EVENTS;
        rows.truncate(MAX_EVENTS as usize);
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
                serde_json::json!({
                    "t":row.get::<i64,_>("occurred_at"), "kind":row.get::<String,_>("kind"),
                    "severity":row.get::<String,_>("severity"), "detail":detail,
                })
            })
            .collect();
        Ok(serde_json::json!({"items":events,"complete_from":complete_from}))
    }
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
            Ok(None) => return error(StatusCode::NOT_FOUND, "device_not_found", "unknown device"),
            Err(_) => return failed(),
        };
    let bucket = bucket_ms(end - start);
    let scan = Scan {
        db: state.db.pool(),
        device: &id,
        start,
        end,
        bucket,
        join_ms: interval.saturating_mul(1500),
    };
    let streams = match scan.all().await {
        Ok(streams) => streams,
        Err(Failure::Storage) => return failed(),
        Err(Failure::TooDense) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "range_too_dense",
                "too many samples in this range, choose a shorter one",
            );
        }
    };
    let Ok(events) = scan.events().await else {
        return failed();
    };
    Json(serde_json::json!({
        "as_of":timestamp(Some(now)), "start":timestamp(Some(start)), "end":timestamp(Some(end)),
        "bucket_seconds":bucket / 1000, "interval_seconds":interval,
        "stale_after_seconds":crate::device::health::max_sample_age_seconds(interval),
        "streams":streams, "events":events,
    }))
    .into_response()
}

const CSV_HEADER: &str = "received_at,device_id,sensor_id,point,kind,value,unit,quality,\
calibration_ref,origin,device_time_ms,boot_id,sequence\r\n";

/// Quotes a text field, and stops a spreadsheet from running it as a formula.
fn csv_text(text: &str) -> String {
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
    device: &str,
    after: (i64, i64),
    end: i64,
) -> Result<(String, Option<(i64, i64)>), sqlx::Error> {
    let rows = sqlx::query(
        "SELECT id,sensor_id,point,kind,value_num,unit,quality,received_at,calibration_ref,origin,
           device_time_ms,boot_id,sequence
         FROM measurements INDEXED BY idx_meas_time
         WHERE received_at BETWEEN ?1 AND ?2 AND (received_at>?1 OR id>?3) AND device_id=?4
         AND kind IN ('soil_moisture','soil_temperature','soil_ec')
         ORDER BY received_at,id LIMIT ?5",
    )
    .bind(after.0)
    .bind(end)
    .bind(after.1)
    .bind(device)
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
            csv_text(device),
            text(row, "sensor_id"),
            text(row, "point"),
            text(row, "kind"),
            value.map(|v| v.to_string()).unwrap_or_default(),
            text(row, "unit"),
            text(row, "quality"),
            text(row, "calibration_ref"),
            text(row, "origin"),
            number(row.get("device_time_ms")),
            text(row, "boot_id"),
            number(row.get("sequence")),
        ];
        out.push_str(&fields.join(","));
        out.push_str("\r\n");
    }
    let next = rows
        .last()
        .filter(|_| rows.len() as i64 == PAGE)
        .map(|row| (row.get("received_at"), row.get("id")));
    Ok((out, next))
}

/// Every stored soil row in the window, unreduced, including faults, suspect
/// samples and replay. Streamed a page at a time.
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
        Ok(None) => return error(StatusCode::NOT_FOUND, "device_not_found", "unknown device"),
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
    let body = futures_util::stream::try_unfold(
        (Some((start, 0)), CSV_HEADER.to_owned()),
        move |(after, prefix)| {
            let (db, id) = (db.clone(), id.clone());
            async move {
                let Some(after) = after else {
                    return Ok::<_, sqlx::Error>(None);
                };
                let (rows, next) = csv_page(db.pool(), &id, after, end).await?;
                Ok(Some((prefix + &rows, (next, String::new()))))
            }
        },
    );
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

    const PATH: &str = "/api/v1/devices/plant-node-01/measurements";
    const OK: [&str; 3] = ["ok", "live", ""];

    async fn insert(api: &TestApi, at: i64, kind: &str, value: Option<f64>, extra: [&str; 3]) {
        let unit = match kind {
            "soil_moisture" => "vwc_percent",
            "soil_temperature" => "celsius",
            _ => "us_cm",
        };
        let [quality, origin, calibration] = extra;
        sqlx::query("INSERT INTO measurements(device_id,sensor_id,point,kind,value_num,unit,quality,origin,calibration_ref,received_at,batch_id) VALUES('plant-node-01','soil-1','soil-1',?,?,?,?,?,nullif(?,''),?,?)")
            .bind(kind).bind(value).bind(unit).bind(quality).bind(origin).bind(calibration)
            .bind(at).bind(uuid::Uuid::new_v4().to_string())
            .execute(api.db.pool()).await.unwrap();
    }

    async fn device() -> (TestApi, i64) {
        let api = TestApi::start().await;
        api.with_device().await;
        sqlx::query("UPDATE devices SET telemetry_interval_seconds=10")
            .execute(api.db.pool())
            .await
            .unwrap();
        (api, base().timestamp_millis())
    }

    #[test]
    fn buckets_bound_every_supported_window() {
        for minutes in [1, 15, 60, 360, 720, 1440, 4320, 10_080, 43_200, 129_600] {
            let window = minutes * 60_000;
            assert!(window / bucket_ms(window) <= TARGET_POINTS, "{minutes}");
        }
        assert_eq!(bucket_ms(3_600_000), 5000, "one hour stays unreduced");
    }

    #[tokio::test]
    async fn interruptions_survive_reduction_and_are_never_filled() {
        let (api, now) = device().await;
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

    #[tokio::test]
    async fn ranges_are_validated_and_inclusive() {
        let (api, now) = device().await;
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
            "minutes=129601".into(),
            "minutes=9223372036854775807".into(),
        ] {
            for route in ["series", "export"] {
                let status = api.get(&format!("{PATH}/{route}?{query}")).await.0;
                assert_eq!(status, 400, "{route} {query}");
            }
        }
        for route in ["series", "export"] {
            let path = format!("/api/v1/devices/nobody/measurements/{route}?minutes=5");
            assert_eq!(api.get(&path).await.0, 404);
        }
    }

    #[tokio::test]
    async fn only_recorded_chart_events_are_returned() {
        let (api, now) = device().await;
        for (n, kind) in ["reconciling", "offline", "reconciling", "device_restart"]
            .into_iter()
            .enumerate()
        {
            sqlx::query("INSERT INTO device_events(event_id,device_id,kind,severity,detail_json,occurred_at) VALUES(?,'plant-node-01',?,'info','{\"reason\":\"connection_lost\"}',?)")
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
        assert_eq!(kinds, ["offline", "device_restart"]);
        assert_eq!(events["items"][0]["detail"]["reason"], "connection_lost");
        assert!(events["complete_from"].is_null());
    }

    #[tokio::test]
    async fn export_keeps_every_row_and_its_quality_across_pages() {
        use tower::ServiceExt as _;
        let (api, now) = device().await;
        let raw = ["uncalibrated", "live", "=a,\"b"];
        insert(&api, now - 2000, "soil_moisture", Some(19.5), raw).await;
        insert(&api, now - 1000, "soil_ec", None, ["fault", "live", ""]).await;
        // Equal receipt times on both sides of a page boundary.
        sqlx::query("WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i<?) INSERT INTO measurements(device_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) SELECT 'plant-node-01','soil-1','soil-1','soil_ec',i,'us_cm','ok',?,'b' FROM n")
            .bind(PAGE + 5).bind(now).execute(api.db.pool()).await.unwrap();
        let request = axum::http::Request::get(format!("{PATH}/export?minutes=1"))
            .body(Body::empty())
            .unwrap();
        let response = api.router.clone().oneshot(request).await.unwrap();
        assert!(
            response.headers()[header::CONTENT_DISPOSITION]
                .to_str()
                .unwrap()
                .starts_with("attachment; filename=\"rhizo-plant-node-01-20260829T115900Z-")
        );
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(bytes.to_vec()).unwrap();
        let lines: Vec<_> = text.lines().collect();
        assert_eq!(lines.len() as i64, 1 + 2 + PAGE + 5);
        assert_eq!(
            lines[1],
            "2026-08-29T11:59:58.000Z,plant-node-01,soil-1,soil-1,soil_moisture,19.5,vwc_percent,uncalibrated,\"'=a,\"\"b\",live,,,"
        );
        assert_eq!(
            lines[2],
            "2026-08-29T11:59:59.000Z,plant-node-01,soil-1,soil-1,soil_ec,,us_cm,fault,,live,,,"
        );
    }
}
