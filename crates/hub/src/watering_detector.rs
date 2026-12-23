//! Looks for a sudden, lasting rise in soil moisture and notes it as a
//! *suspected* watering.
//!
//! This only writes annotations. It holds no commander or transport, nothing in
//! the control path reads what it writes, and a user decides what each finding
//! was. It prefers missing a small watering to inventing one.
#![allow(missing_docs)]
use rhizo_storage::{HubDb, StorageError, repo::annotation};
use sqlx::Row as _;
use std::{sync::Arc, time::Duration};
use tokio::sync::watch;

const MINUTE: i64 = 60_000;
const EVERY: Duration = Duration::from_secs(300);
/// Reads this far back, so a Hub restart misses nothing it has data for.
const LOOK_BACK: i64 = 14 * 60 * MINUTE;
const MAX_ROWS: i64 = 60_000;

/// Stable readings needed before a rise.
const BEFORE: i64 = 20;
/// The new level is judged this many minutes after the rise.
const SETTLE: i64 = 10;
const AFTER: i64 = 15;
/// No data for longer than this and the two sides are not compared. The probe
/// may have been moved meanwhile.
const MAX_GAP: i64 = 5;
/// Smallest rise considered, in points of the reported moisture value.
const MIN_RISE: f64 = 1.5;
/// Added for each degree the soil temperature changed.
const PER_DEGREE: f64 = 1.0;
/// One continuous change is one event.
const APART: i64 = 60;
/// How long a sudden fall, as when a probe is pulled out, casts doubt on a rise.
const FALL_MEMORY: i64 = 12 * 60;
const UNCERTAINTY_MS: i64 = 2 * MINUTE;

/// Medians of one minute of readings.
#[derive(Clone, Debug, PartialEq)]
pub struct Minute {
    pub minute: i64,
    pub moisture: f64,
    pub temperature: Option<f64>,
    /// Quality and calibration. Levels compare only within one scale.
    pub scale: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Finding {
    pub onset_ms: i64,
    pub before: f64,
    pub after: f64,
    pub threshold: f64,
    pub noise: f64,
    pub temperature_change: Option<f64>,
    pub scale: String,
}

fn median(values: impl IntoIterator<Item = f64>) -> Option<f64> {
    let mut v: Vec<f64> = values.into_iter().collect();
    v.sort_by(f64::total_cmp);
    let mid = v.len() / 2;
    Some(if v.len() % 2 == 1 {
        v[mid]
    } else {
        (v.get(mid.checked_sub(1)?)? + v[mid]) / 2.
    })
}

/// Finds rises in minute medians, which must be in time order.
pub fn detect(all: &[Minute]) -> Vec<Finding> {
    let mut found: Vec<Finding> = Vec::new();
    for run in all.chunk_by(|a, b| b.minute - a.minute <= MAX_GAP && a.scale == b.scale) {
        let between = |from: i64, to: i64| {
            let a = run.partition_point(|m| m.minute < from);
            let b = run.partition_point(|m| m.minute < to);
            &run[a..b]
        };
        for at in run {
            let t = at.minute;
            if found
                .last()
                .is_some_and(|f| t < f.onset_ms / MINUTE + APART)
            {
                continue;
            }
            let (before, after) = (
                between(t - BEFORE, t),
                between(t + SETTLE, t + SETTLE + AFTER),
            );
            if before.len() < 15 || after.len() < 11 {
                continue;
            }
            // The window after the rise must be over, not still filling up.
            if run.last().is_none_or(|m| m.minute < t + SETTLE + AFTER - 1) {
                break;
            }
            if let Some(finding) = judge(before, after, between(t, t + SETTLE + AFTER))
                && !fell_before(all, finding.onset_ms / MINUTE, found.last())
            {
                found.push(finding);
            }
        }
    }
    found
}

fn judge(before: &[Minute], after: &[Minute], rise: &[Minute]) -> Option<Finding> {
    let moisture = |part: &[Minute]| median(part.iter().map(|m| m.moisture));
    let temperature = |part: &[Minute]| median(part.iter().filter_map(|m| m.temperature));
    let (low, high) = (moisture(before)?, moisture(after)?);
    if high - low < MIN_RISE {
        return None;
    }
    let (early, late) = before.split_at(before.len() / 2);
    let slope = (moisture(late)? - moisture(early)?) / (BEFORE / 2) as f64;
    let center = early.last()?.minute;
    let noise = 1.4826
        * median(
            before
                .iter()
                .map(|m| (m.moisture - low - slope * (m.minute - center) as f64).abs()),
        )?;
    let (least, most) = before.iter().fold((f64::MAX, f64::MIN), |(a, b), m| {
        (a.min(m.moisture), b.max(m.moisture))
    });
    if most - least > (6. * noise).max(1.) {
        return None; // Already moving, or too erratic to judge.
    }
    // What the earlier drift alone would have added.
    let drift = slope.max(0.) * (BEFORE / 2 + SETTLE + AFTER / 2) as f64;
    let temperature_change = temperature(before)
        .zip(temperature(after))
        .map(|(a, b)| b - a);
    let threshold =
        MIN_RISE.max(6. * noise) + PER_DEGREE * temperature_change.map_or(1., f64::abs) + drift;
    if high - low < threshold {
        return None;
    }
    // Nearly all of the new level has to last. A spike does not.
    let held = after
        .iter()
        .filter(|m| m.moisture >= low + 0.6 * (high - low))
        .count();
    if held * 10 < after.len() * 9 {
        return None;
    }
    let onset = rise
        .iter()
        .find(|m| m.moisture >= low + 0.25 * (high - low))?;
    Some(Finding {
        onset_ms: onset.minute * MINUTE,
        before: low,
        after: high,
        threshold,
        noise,
        temperature_change,
        scale: onset.scale.clone(),
    })
}

/// Soil never dries in minutes. After a sudden fall, a rise is more likely a
/// probe going back in.
fn fell_before(all: &[Minute], onset: i64, last: Option<&Finding>) -> bool {
    let from = (onset - FALL_MEMORY).max(last.map_or(i64::MIN, |f| f.onset_ms / MINUTE));
    let part = all
        .iter()
        .filter(|m| (from..onset).contains(&m.minute))
        .collect::<Vec<_>>();
    part.iter().enumerate().any(|(i, high)| {
        part[i + 1..]
            .iter()
            .take_while(|m| m.minute - high.minute <= MAX_GAP)
            .any(|m| high.moisture - m.moisture >= MIN_RISE)
    })
}

/// Groups valid live readings into minutes.
fn minutes(moisture: &[(i64, f64, String)], temperature: &[(i64, f64, String)]) -> Vec<Minute> {
    let by_minute = |a: &(i64, f64, String), b: &(i64, f64, String)| a.0 / MINUTE == b.0 / MINUTE;
    let warm: std::collections::HashMap<i64, f64> = temperature
        .chunk_by(by_minute)
        .filter_map(|c| Some((c[0].0 / MINUTE, median(c.iter().map(|r| r.1))?)))
        .collect();
    moisture
        .chunk_by(|a, b| by_minute(a, b) && a.2 == b.2)
        .filter_map(|c| {
            let minute = c[0].0 / MINUTE;
            Some(Minute {
                minute,
                moisture: median(c.iter().map(|r| r.1))?,
                temperature: warm.get(&minute).copied(),
                scale: c[0].2.clone(),
            })
        })
        .collect()
}

async fn readings(
    db: &HubDb,
    (node, sensor, point): (&str, &str, &str),
    (kind, unit, low, high): (&str, &str, f64, f64),
    now: i64,
) -> Result<Vec<(i64, f64, String)>, StorageError> {
    let mut rows: Vec<_> = sqlx::query(
        "SELECT received_at,value_num,quality||' '||coalesce(calibration_ref,'') AS scale FROM measurements
         WHERE node_id=? AND point=? AND kind=? AND received_at BETWEEN ? AND ? AND sensor_id=?
         AND origin='live' AND quality IN ('ok','uncalibrated') AND unit=? AND value_num BETWEEN ? AND ?
         ORDER BY received_at DESC LIMIT ?",
    )
    .bind(node)
    .bind(point)
    .bind(kind)
    .bind(now - LOOK_BACK)
    .bind(now)
    .bind(sensor)
    .bind(unit)
    .bind(low)
    .bind(high)
    .bind(MAX_ROWS)
    .fetch_all(db.pool())
    .await
    .map_err(|e| StorageError::Database(e.to_string()))?
    .iter()
    .map(|r| (r.get("received_at"), r.get("value_num"), r.get("scale")))
    .collect();
    rows.reverse();
    Ok(rows)
}

/// Whether something already accounts for a rise: a recorded pump run, an event
/// the user entered, a restart, or an earlier finding, dismissed or not.
async fn explained(db: &HubDb, node: &str, sensor: &str, onset: i64) -> Result<bool, StorageError> {
    let near = |before: i64, after: i64| (onset - before * MINUTE, onset + after * MINUTE);
    if !annotation::pump_runs(db, node, near(45, 15), 1)
        .await?
        .is_empty()
    {
        return Ok(true);
    }
    let notes = annotation::in_window(db, node, near(APART, APART), 100).await?;
    if notes.iter().any(|a| {
        a.content.event_type != "note" && a.content.sensor.as_ref().is_none_or(|s| s.0 == sensor)
    }) {
        return Ok(true);
    }
    if measured_rain(db, node, sensor, onset).await? {
        return Ok(true);
    }
    let (from, to) = near(BEFORE, 5);
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM node_events WHERE node_id=? AND occurred_at BETWEEN ? AND ?
         AND kind IN ('node_restart','boot'))",
    )
    .bind(node)
    .bind(from)
    .bind(to)
    .fetch_one(db.pool())
    .await
    .map_err(|e| StorageError::Database(e.to_string()))
}

/// Whether the gauge of the sensor's plant measured rain around the onset, for
/// a plant that the owner said rain reaches (PRD 190). Only measured rain
/// counts: the rise is then not flagged, and is not claimed as rain either.
async fn measured_rain(
    db: &HubDb,
    node: &str,
    sensor: &str,
    onset: i64,
) -> Result<bool, StorageError> {
    let storage = |e: sqlx::Error| StorageError::Database(e.to_string());
    let Some(plant) = annotation::bound_plant(db, node, Some(sensor)).await? else {
        return Ok(false);
    };
    let rain = crate::rain::plant(db, &plant).await.map_err(storage)?;
    let (true, Some(gauge)) = (rain.receives_rain, rain.gauge.as_ref()) else {
        return Ok(false);
    };
    // Soil takes a while to answer rain, and the bucket tips late in light rain.
    let (before, after) = (BEFORE * MINUTE, 60 * MINUTE);
    let since = onset - after - 2 * rain.settings.rain_gap_ms;
    let readings = crate::rain::readings(db, gauge, since)
        .await
        .map_err(storage)?;
    Ok(rhizo_domain::rain::periods(&readings, &rain.settings)
        .iter()
        .any(|&(from, to, _)| from - before <= onset && onset <= to + after))
}

/// One pass over every declared moisture sensor. Returns the events added.
pub async fn scan(db: &HubDb, now: i64) -> Result<usize, StorageError> {
    let sensors: Vec<(String, String, String)> = sqlx::query(
        "SELECT node_id,capability_id,point FROM node_capabilities
         WHERE class='sensor' AND point IS NOT NULL AND kinds_json LIKE '%\"soil_moisture\"%'",
    )
    .fetch_all(db.pool())
    .await
    .map_err(|e| StorageError::Database(e.to_string()))?
    .iter()
    .map(|r| (r.get("node_id"), r.get("capability_id"), r.get("point")))
    .collect();
    let mut added = 0;
    for (node, sensor, point) in &sensors {
        let stream = (node.as_str(), sensor.as_str(), point.as_str());
        let moisture =
            readings(db, stream, ("soil_moisture", "vwc_percent", 0., 100.), now).await?;
        let warm = readings(db, stream, ("soil_temperature", "celsius", -20., 80.), now).await?;
        for f in detect(&minutes(&moisture, &warm)) {
            if explained(db, node, sensor, f.onset_ms).await? {
                continue;
            }
            let evidence = serde_json::json!({
                "detector":"moisture_step_v1", "sensor_id":sensor, "point":point,
                "onset_ms":f.onset_ms, "uncertainty_ms":UNCERTAINTY_MS,
                "moisture_before":f.before, "moisture_after":f.after, "rise":f.after - f.before,
                "threshold":f.threshold, "noise":f.noise,
                "temperature_change":f.temperature_change, "scale":f.scale.trim(),
            });
            let content = annotation::Content {
                event_type: "suspected_watering".into(),
                verification: "suspected".into(),
                plant_id: annotation::bound_plant(db, node, Some(sensor)).await?,
                sensor: Some((sensor.clone(), point.clone())),
                started_at: f.onset_ms,
                ended_at: None,
                uncertainty_ms: Some(UNCERTAINTY_MS),
                volume_ml: None,
                note: None,
                details_json: None,
            };
            let id = uuid::Uuid::now_v7().to_string();
            let evidence = evidence.to_string();
            annotation::create(db, &id, node, &content, Some(&evidence), now).await?;
            tracing::info!(node_id = %node, sensor_id = %sensor, rise = f.after - f.before, "suspected watering noted");
            added += 1;
        }
    }
    Ok(added)
}

/// Scans until shutdown. A failed or panicking pass is logged and tried again:
/// this is a convenience, and must not stop the Hub.
pub async fn run(
    db: HubDb,
    clock: Arc<dyn rhizo_domain::Clock>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let mut tick = tokio::time::interval(EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = shutdown.changed() => {
                if changed.is_err() || *shutdown.borrow() {
                    return Ok(());
                }
            }
            _ = tick.tick() => {
                let (db, now) = (db.clone(), clock.now().timestamp_millis());
                match tokio::spawn(async move { scan(&db, now).await }).await {
                    Ok(Ok(_)) => {}
                    Ok(Err(error)) => tracing::warn!(%error, "watering detection failed"),
                    Err(error) => tracing::error!(%error, "watering detection panicked"),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;

    /// Six hours of minutes, each shaped by `value` and `warm`.
    fn series(value: impl Fn(i64) -> f64, warm: impl Fn(i64) -> f64) -> Vec<Minute> {
        (0..360)
            .map(|m| Minute {
                minute: 1000 + m,
                // Repeatable jitter of 0.1, as the probe shows.
                moisture: value(m) + ((m * 7919) % 3) as f64 * 0.05,
                temperature: Some(warm(m)),
                scale: "uncalibrated".into(),
            })
            .collect()
    }
    fn onsets(all: &[Minute]) -> Vec<i64> {
        detect(all)
            .iter()
            .map(|f| f.onset_ms / MINUTE - 1000)
            .collect()
    }
    fn steady(_: i64) -> f64 {
        22.
    }

    #[test]
    fn a_lasting_step_is_found_once_at_its_start() {
        let soak = |m: i64| 17. + 4. * ((m - 120).clamp(0, 12) as f64 / 12.);
        let found = detect(&series(soak, steady));
        assert_eq!(found.len(), 1);
        let onset = found[0].onset_ms / MINUTE - 1000;
        assert!((121..=125).contains(&onset), "{onset}");
        assert!((found[0].after - 21.).abs() < 0.2);
        // A long soak that keeps creeping up is still one event.
        let creep = |m: i64| soak(m) + (m - 132).max(0) as f64 * 0.01;
        assert_eq!(onsets(&series(creep, steady)).len(), 1);
        // Two waterings hours apart are two.
        let twice = |m: i64| soak(m) + if m >= 280 { 3. } else { 0. };
        assert_eq!(onsets(&series(twice, steady)).len(), 2);
    }

    #[test]
    fn ordinary_changes_are_not_waterings() {
        let cases: [(&str, Vec<Minute>); 8] = [
            ("flat", series(|_| 17., steady)),
            ("drying", series(|m| 30. - m as f64 * 0.02, steady)),
            (
                "slow settling",
                series(|m| 16. + m as f64 * 0.01, |m| 20. + m as f64 * 0.01),
            ),
            (
                "small rise",
                series(|m| if m < 100 { 17. } else { 18.2 }, steady),
            ),
            (
                "spike",
                series(|m| if (100..108).contains(&m) { 30. } else { 17. }, steady),
            ),
            (
                "warming with the temperature",
                series(
                    |m| 17. + (m - 100).clamp(0, 20) as f64 * 0.12,
                    |m| 20. + (m - 100).clamp(0, 20) as f64 * 0.1,
                ),
            ),
            (
                "erratic",
                series(|m| 17. + ((m * 31) % 11) as f64 * 0.6, steady),
            ),
            (
                "probe out and back in",
                series(|m| if (100..160).contains(&m) { 0.2 } else { 17. }, steady),
            ),
        ];
        for (name, all) in cases {
            assert!(onsets(&all).is_empty(), "{name}: {:?}", detect(&all));
        }
    }

    #[test]
    fn levels_are_not_compared_across_missing_data_or_a_calibration() {
        let step = |m: i64| if m < 120 { 17. } else { 21. };
        let mut gap = series(step, steady);
        gap.retain(|m| !(1110..1125).contains(&m.minute));
        assert!(onsets(&gap).is_empty());
        let mut recalibrated = series(step, steady);
        for m in recalibrated.iter_mut().filter(|m| m.minute >= 1120) {
            m.scale = "ok cal-1".into();
        }
        assert!(onsets(&recalibrated).is_empty());
        // A short dropout does not hide a clear step.
        let mut short = series(step, steady);
        short.retain(|m| !(1112..1115).contains(&m.minute));
        assert_eq!(onsets(&short), [120]);
        // Without a temperature more is asked of the rise.
        let mut cold = series(|m| if m < 120 { 17. } else { 19.2 }, steady);
        assert_eq!(onsets(&cold).len(), 1);
        for m in &mut cold {
            m.temperature = None;
        }
        assert!(onsets(&cold).is_empty());
        // An unfinished rise is not judged yet.
        let all = series(step, steady);
        assert!(onsets(&all[..130]).is_empty());
    }

    async fn watered(step_at: i64) -> (TestApi, i64) {
        let api = TestApi::start().await;
        api.with_node().await;
        let now = crate::api::testsupport::base().timestamp_millis();
        let (sensor, point): (String, String) = sqlx::query_as(
            "SELECT capability_id,point FROM node_capabilities WHERE kinds_json LIKE '%\"soil_moisture\"%'",
        )
        .fetch_one(api.db.pool())
        .await
        .unwrap();
        let mut tx = api.db.begin().await.unwrap();
        for ago in 0..180 {
            let value = if ago > step_at { 17. } else { 21. };
            for (kind, unit, v) in [
                ("soil_moisture", "vwc_percent", value),
                ("soil_temperature", "celsius", 22.),
            ] {
                sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) VALUES('node-01',?,?,?,?,?,'uncalibrated',?,'b')")
                    .bind(&sensor).bind(&point).bind(kind).bind(v).bind(unit).bind(now - ago * MINUTE)
                    .execute(&mut *tx).await.unwrap();
            }
        }
        tx.commit().await.unwrap();
        // Registration happened hours ago, not next to the rise.
        sqlx::query("UPDATE node_events SET occurred_at=0")
            .execute(api.db.pool())
            .await
            .unwrap();
        (api, now)
    }

    #[tokio::test]
    async fn a_finding_is_stored_once_and_a_dismissal_lasts() {
        let (api, now) = watered(60).await;
        assert_eq!(scan(&api.db, now).await.unwrap(), 1);
        assert_eq!(scan(&api.db, now + 5 * MINUTE).await.unwrap(), 0);
        let path = "/api/v1/nodes/node-01";
        let (_, body) = api.get(&format!("{path}/timeline?minutes=180")).await;
        let item = &body["items"][0];
        assert_eq!(item["category"], "suspected_watering");
        assert_eq!(item["verification"], "suspected");
        assert_eq!(item["evidence"]["moisture_before"], 17.0);
        let verdict = serde_json::json!({"type":"suspected_watering","start":item["start"],"revision":1,"dismissed":true});
        let url = format!("{path}/annotations/{}", item["id"].as_str().unwrap());
        assert_eq!(api.json("PUT", &url, verdict).await.0, 200);
        assert_eq!(scan(&api.db, now + 10 * MINUTE).await.unwrap(), 0);
        assert!(
            api.transport.published().is_empty(),
            "detection never waters anything"
        );
        let commands: i64 = sqlx::query_scalar("SELECT count(*) FROM commands")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert_eq!(commands, 0);
    }

    #[tokio::test]
    async fn a_rise_with_a_known_cause_is_not_suspicious() {
        let (api, now) = watered(60).await;
        let draft = serde_json::json!({"type":"external_watering","start":chrono::DateTime::from_timestamp_millis(now - 65 * MINUTE).unwrap().to_rfc3339()});
        let url = "/api/v1/nodes/node-01/annotations";
        assert_eq!(api.json("POST", url, draft).await.0, 201);
        assert_eq!(scan(&api.db, now).await.unwrap(), 0);

        let (api, now) = watered(60).await;
        sqlx::query("INSERT INTO watering_events(watering_event_id,node_id,mode,started_at,completed_at,status) VALUES('w','node-01','automatic',?1,?1,'completed')")
            .bind(now - 62 * MINUTE).execute(api.db.pool()).await.unwrap();
        assert_eq!(scan(&api.db, now).await.unwrap(), 0);

        let (api, now) = watered(60).await;
        sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at) VALUES('r','node-01','node_restart','info',?)")
            .bind(now - 61 * MINUTE).execute(api.db.pool()).await.unwrap();
        assert_eq!(scan(&api.db, now).await.unwrap(), 0);

        // An entered rain, for a plant with no gauge.
        let (api, now) = watered(60).await;
        let draft = serde_json::json!({"type":"rain","start":chrono::DateTime::from_timestamp_millis(now - 70 * MINUTE).unwrap().to_rfc3339()});
        assert_eq!(api.json("POST", url, draft).await.0, 201);
        assert_eq!(scan(&api.db, now).await.unwrap(), 0);
    }

    /// The sensor's plant, set as rain reaches it or not, following a gauge
    /// that tipped every minute from 80 to 50 minutes ago.
    async fn rained_on(receives_rain: bool) -> (TestApi, i64) {
        let (api, now) = watered(60).await;
        api.plant("balcony").await;
        api.bind_control("balcony").await;
        for ago in 0..=120_i64 {
            let tips = (80 - ago.clamp(50, 80)) as f64 + 1.;
            let batch = format!("g{ago}");
            for (kind, value) in [("rainfall_total", tips * 0.2794), ("rain_tips", tips)] {
                sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01','rain-0','rain',?,?,'millimetre','ok',?,?,'live')")
                    .bind(kind).bind(value).bind(now - ago * MINUTE).bind(&batch)
                    .execute(api.db.pool()).await.unwrap();
            }
        }
        let body = serde_json::json!({"location": if receives_rain { "balcony_exposed" } else { "balcony_protected" },
            "receives_rain": receives_rain, "gauge": {"node_id":"node-01","sensor_id":"rain-0"}});
        let (status, body) = api.json("PUT", "/api/v1/plants/balcony/rain", body).await;
        assert_eq!(status, axum::http::StatusCode::OK, "{body}");
        (api, now)
    }

    #[tokio::test]
    async fn measured_rain_explains_a_rise_only_where_rain_reaches() {
        let (api, now) = rained_on(true).await;
        assert_eq!(
            scan(&api.db, now).await.unwrap(),
            0,
            "the gauge measured rain over this plant"
        );
        let (api, now) = rained_on(false).await;
        assert_eq!(
            scan(&api.db, now).await.unwrap(),
            1,
            "a sheltered plant's rise stays suspicious"
        );
    }
}
