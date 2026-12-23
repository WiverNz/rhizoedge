//! Rain gauges, plant locations and rain-aware watering (PRD 190).
//!
//! The arithmetic lives in [`rhizo_domain::rain`]; this module reads the
//! stored counters, keeps per-gauge and per-plant state for events, and hands
//! the control loop one deadline: [`defer_until`].
//!
//! Everything here can only **postpone** an automatic dose. A storage error,
//! a missing gauge, a stale or failing gauge all answer "no postponement":
//! a broken rain gauge must never keep a plant dry (PRD 190 F-190-12).

use rhizo_domain::rain::{
    self as r, Deferral, GaugeReading, PlantLocation, RainSettings, RainState, RainStatus,
};
use serde_json::{Value, json};
use sqlx::Row as _;

/// Readings older than this are not read: a day for the totals plus the
/// longest postponement allowed.
pub const LOOKBACK_MS: i64 = 50 * 3_600_000;

/// One gauge stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Gauge {
    /// Its Node.
    pub node_id: String,
    /// Its sensor.
    pub sensor_id: String,
    /// Its measurement point.
    pub point: String,
}

/// A plant's rain settings.
#[derive(Clone, Debug)]
pub struct PlantRain {
    /// The plant.
    pub plant_id: String,
    /// Where it stands.
    pub location: PlantLocation,
    /// The owner's free-text note for a custom location.
    pub location_note: Option<String>,
    /// Whether rain reaches it, as the owner said.
    pub receives_rain: bool,
    /// The gauge it follows.
    pub gauge: Option<Gauge>,
    /// The bounds.
    pub settings: RainSettings,
    /// When rain first postponed a pending dose.
    pub postponed_at: Option<i64>,
}

impl PlantRain {
    /// The defaults for a plant with no row: indoors, no rain, no gauge.
    #[must_use]
    pub fn indoor(plant_id: &str) -> Self {
        Self {
            plant_id: plant_id.to_owned(),
            location: PlantLocation::Indoor,
            location_note: None,
            receives_rain: false,
            gauge: None,
            settings: RainSettings::default(),
            postponed_at: None,
        }
    }

    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Self {
        let node: Option<String> = row.get("gauge_node_id");
        let sensor: Option<String> = row.get("gauge_sensor_id");
        let point: Option<String> = row.get("gauge_point");
        Self {
            plant_id: row.get("plant_id"),
            location: PlantLocation::parse(row.get::<String, _>("location").as_str())
                .unwrap_or_default(),
            location_note: row.get("location_note"),
            receives_rain: row.get::<i64, _>("receives_rain") == 1,
            gauge: node.zip(sensor).map(|(node_id, sensor_id)| Gauge {
                node_id,
                sensor_id,
                point: point.unwrap_or_else(|| "rain".into()),
            }),
            settings: r::settings_from_minutes(
                row.get("rain_gap_minutes"),
                row.get("pause_after_minutes"),
                row.get("max_defer_minutes"),
                row.get("min_tips"),
                row.get("stale_minutes"),
                row.get("max_rate_mm_h"),
            ),
            postponed_at: row.get("postponed_at"),
        }
    }

    /// The settings as the API shows them.
    #[must_use]
    pub fn json(&self) -> Value {
        let m = |ms: i64| ms / 60_000;
        json!({
            "location": self.location.as_str(),
            "location_note": self.location_note,
            "receives_rain": self.receives_rain,
            "gauge": self.gauge.as_ref().map(|g| json!({"node_id": g.node_id, "sensor_id": g.sensor_id, "point": g.point})),
            "rain_gap_minutes": m(self.settings.rain_gap_ms),
            "pause_after_minutes": m(self.settings.pause_after_ms),
            "max_defer_minutes": m(self.settings.max_defer_ms),
            "min_tips": self.settings.min_tips,
            "stale_minutes": m(self.settings.stale_ms),
            "max_rate_mm_h": self.settings.max_rate_mm_h,
        })
    }
}

/// A plant's rain settings, or the indoor defaults.
///
/// # Errors
/// On a storage failure.
pub async fn plant(db: &rhizo_storage::HubDb, plant_id: &str) -> Result<PlantRain, sqlx::Error> {
    let row = sqlx::query("SELECT * FROM plant_rain WHERE plant_id=?")
        .bind(plant_id)
        .fetch_optional(db.pool())
        .await?;
    Ok(row.map_or_else(|| PlantRain::indoor(plant_id), |r| PlantRain::from_row(&r)))
}

/// Every gauge that reported in the last week.
///
/// # Errors
/// On a storage failure.
pub async fn gauges(db: &rhizo_storage::HubDb, now: i64) -> Result<Vec<Gauge>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT DISTINCT node_id, sensor_id, point FROM measurements
         WHERE kind='rainfall_total' AND sensor_id IS NOT NULL AND received_at>=?
         ORDER BY node_id, sensor_id",
    )
    .bind(now - 7 * 86_400_000)
    .fetch_all(db.pool())
    .await?;
    Ok(rows
        .iter()
        .map(|row| Gauge {
            node_id: row.get("node_id"),
            sensor_id: row.get("sensor_id"),
            point: row.get("point"),
        })
        .collect())
}

/// The gauge's readings since `since`, oldest first: one per batch, with
/// both counters, or `None`s for a failed read.
///
/// # Errors
/// On a storage failure.
pub async fn readings(
    db: &rhizo_storage::HubDb,
    gauge: &Gauge,
    since: i64,
) -> Result<Vec<GaugeReading>, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT received_at, batch_id, kind, value_num, quality FROM measurements
         WHERE node_id=?1 AND point=?2 AND kind IN ('rainfall_total','rain_tips','rain_gauge_uptime') AND sensor_id=?3
           AND received_at>=?4
         ORDER BY received_at, id",
    )
    .bind(&gauge.node_id)
    .bind(&gauge.point)
    .bind(&gauge.sensor_id)
    .bind(since)
    .fetch_all(db.pool())
    .await?;
    let mut out: Vec<(String, GaugeReading)> = Vec::new();
    for row in &rows {
        let batch: String = row.get("batch_id");
        let quality: String = row.get("quality");
        let value: Option<f64> = row.get("value_num");
        let value = value.filter(|_| quality != "fault");
        let at: i64 = row.get("received_at");
        if out.last().is_none_or(|(b, _)| *b != batch) {
            out.push((
                batch,
                GaugeReading {
                    at_ms: at,
                    total_mm: None,
                    tips: None,
                    uptime_min: None,
                },
            ));
        }
        let Some((_, reading)) = out.last_mut() else {
            continue;
        };
        match row.get::<String, _>("kind").as_str() {
            "rainfall_total" => reading.total_mm = value,
            "rain_gauge_uptime" => reading.uptime_min = value,
            _ => reading.tips = value,
        }
    }
    Ok(out.into_iter().map(|(_, r)| r).collect())
}

/// What a gauge says now.
///
/// # Errors
/// On a storage failure.
pub async fn status(
    db: &rhizo_storage::HubDb,
    gauge: &Gauge,
    settings: &RainSettings,
    now: i64,
) -> Result<RainStatus, sqlx::Error> {
    let readings = readings(db, gauge, now - LOOKBACK_MS).await?;
    Ok(r::status(&readings, now, settings))
}

/// The plant's deferral and the gauge status it rests on.
///
/// # Errors
/// On a storage failure.
pub async fn plant_deferral(
    db: &rhizo_storage::HubDb,
    plant: &PlantRain,
    now: i64,
) -> Result<(Deferral, Option<RainStatus>), sqlx::Error> {
    let Some(gauge) = plant.gauge.as_ref() else {
        return Ok((Deferral::NotApplicable, None));
    };
    let status = status(db, gauge, &plant.settings, now).await?;
    let deferral = r::deferral(&status, plant.receives_rain, now, &plant.settings);
    Ok((deferral, Some(status)))
}

/// Until when rain postpones this plant's next automatic dose. Fails open:
/// any error is "no postponement".
pub async fn defer_until(
    db: &rhizo_storage::HubDb,
    plant_id: &str,
    now: i64,
) -> Option<chrono::DateTime<chrono::Utc>> {
    let found = async {
        let plant = plant(db, plant_id).await?;
        plant_deferral(db, &plant, now).await
    }
    .await;
    match found {
        Ok((deferral, _)) => deferral.until(),
        Err(error) => {
            tracing::warn!(%error, plant_id, "rain state unreadable; watering is not postponed");
            None
        }
    }
}

/// Why watering waits or does not, for the owner.
#[must_use]
pub fn explain(deferral: &Deferral) -> &'static str {
    match deferral {
        Deferral::NotApplicable => "rain does not reach this plant, or no gauge is assigned",
        Deferral::GaugeUnavailable => {
            "the rain gauge is not reporting usable readings; watering is not postponed"
        }
        Deferral::None => "no recent rain",
        Deferral::Raining { .. } => "it is raining: automatic watering is postponed",
        Deferral::AfterRain { .. } => "rain ended recently: automatic watering waits out the pause",
        Deferral::LimitReached => {
            "rain has lasted past the longest postponement: watering decides on the soil again"
        }
    }
}

async fn event(
    db: &rhizo_storage::HubDb,
    node: &str,
    kind: &str,
    severity: &str,
    detail: &Value,
    at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,?,?,?,?,?,'hub')")
        .bind(uuid::Uuid::now_v7().to_string())
        .bind(node)
        .bind(kind)
        .bind(severity)
        .bind(detail.to_string())
        .bind(at)
        .bind(at)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// One pass: events for gauge state changes and for postponed watering.
///
/// # Errors
/// On a storage failure.
pub async fn pass(db: &rhizo_storage::HubDb, now: i64) -> Result<(), sqlx::Error> {
    let defaults = RainSettings::default();
    for gauge in gauges(db, now).await? {
        let st = status(db, &gauge, &defaults, now).await?;
        let previous: Option<(String, Option<i64>)> = sqlx::query_as(
            "SELECT state, episode_start FROM rain_gauge_state WHERE node_id=? AND sensor_id=?",
        )
        .bind(&gauge.node_id)
        .bind(&gauge.sensor_id)
        .fetch_optional(db.pool())
        .await?;
        let state = serde_json::to_value(st.state)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_default();
        let start = st.episode.map(|e| e.start_ms);
        let was = previous.as_ref().map(|(s, _)| s.as_str());
        let detail = json!({
            "sensor_id": gauge.sensor_id, "point": gauge.point,
            "mm_last_hour": st.mm_last_hour, "mm_last_24h": st.mm_last_24h,
            "intensity_mm_h": st.intensity_mm_h,
            "episode_mm": st.episode.map(|e| e.mm),
        });
        match (was, st.state) {
            (w, RainState::Raining) if w != Some("raining") => {
                event(
                    db,
                    &gauge.node_id,
                    "rain_started",
                    "info",
                    &detail,
                    start.unwrap_or(now),
                )
                .await?;
            }
            (Some("raining"), RainState::RecentlyEnded | RainState::NoRecentRain) => {
                let at = st.episode.map_or(now, |e| e.last_tip_ms);
                event(db, &gauge.node_id, "rain_ended", "info", &detail, at).await?;
            }
            (w, RainState::SensorFault | RainState::Unknown)
                if w.is_some_and(|w| w != "sensor_fault" && w != "unknown") =>
            {
                event(
                    db,
                    &gauge.node_id,
                    "rain_sensor_fault",
                    "warning",
                    &detail,
                    now,
                )
                .await?;
            }
            _ => {}
        }
        sqlx::query(
            "INSERT INTO rain_gauge_state(node_id,sensor_id,state,episode_start,updated_at) VALUES(?,?,?,?,?)
             ON CONFLICT(node_id,sensor_id) DO UPDATE SET state=excluded.state, episode_start=excluded.episode_start, updated_at=excluded.updated_at",
        )
        .bind(&gauge.node_id)
        .bind(&gauge.sensor_id)
        .bind(&state)
        .bind(start)
        .bind(now)
        .execute(db.pool())
        .await?;
    }

    // Plants: postponed while a dose was pending, then resumed or skipped.
    let rows = sqlx::query(
        "SELECT pr.*, p.auto_watering_enabled AS auto, s.state AS irrigation,
                (SELECT node_id FROM actuator_bindings a WHERE a.plant_id=pr.plant_id) AS actuator_node
         FROM plant_rain pr JOIN plants p ON p.plant_id=pr.plant_id
         LEFT JOIN irrigation_state s ON s.plant_id=pr.plant_id
         WHERE pr.receives_rain=1 AND pr.gauge_node_id IS NOT NULL",
    )
    .fetch_all(db.pool())
    .await?;
    for row in &rows {
        let plant = PlantRain::from_row(row);
        let auto = row.get::<Option<i64>, _>("auto") == Some(1);
        let irrigation: Option<String> = row.get("irrigation");
        let node: Option<String> = row.get("actuator_node");
        let Some(node) = node.or_else(|| plant.gauge.as_ref().map(|g| g.node_id.clone())) else {
            continue;
        };
        let (deferral, _) = plant_deferral(db, &plant, now).await?;
        let pending = auto && irrigation.as_deref() == Some("dry_confirmed");
        let detail = |extra: Value| {
            let mut d = json!({"plant_id": plant.plant_id, "reason": explain(&deferral)});
            if let (Some(d), Some(e)) = (d.as_object_mut(), extra.as_object()) {
                d.extend(e.clone());
            }
            d
        };
        match (plant.postponed_at, deferral.until_ms()) {
            (None, Some(until)) if pending => {
                event(
                    db,
                    &node,
                    "watering_postponed_rain",
                    "info",
                    &detail(json!({"until": until})),
                    now,
                )
                .await?;
                set_postponed(db, &plant.plant_id, Some(now)).await?;
            }
            (Some(since), None) => {
                // Still dry after the rain: watering goes on. Otherwise the
                // rain did the job, or the plant is no longer waiting.
                let kind = if pending {
                    "watering_resumed"
                } else {
                    "watering_skipped_rain"
                };
                event(
                    db,
                    &node,
                    kind,
                    "info",
                    &detail(json!({"postponed_at": since})),
                    now,
                )
                .await?;
                set_postponed(db, &plant.plant_id, None).await?;
            }
            _ => {}
        }
    }
    Ok(())
}

async fn set_postponed(
    db: &rhizo_storage::HubDb,
    plant_id: &str,
    at: Option<i64>,
) -> Result<(), sqlx::Error> {
    sqlx::query("UPDATE plant_rain SET postponed_at=? WHERE plant_id=?")
        .bind(at)
        .bind(plant_id)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// The background task: one pass a minute.
///
/// # Errors
/// Never; the signature matches the other supervised tasks.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { return Ok(()); },
            _ = ticker.tick() => {
                if let Err(error) = pass(&db, clock.now().timestamp_millis()).await {
                    tracing::warn!(%error, "rain pass failed");
                }
            }
        }
    }
}

/// A source of weather data beyond this installation's gauges (PRD 190
/// §Weather Provider). None is built in yet; the Hub works offline without
/// one. A provider's figures are kept as [`r::RainSource::Station`] or
/// [`r::RainSource::Forecast`] and never shown as a measurement.
pub trait WeatherProvider: Send + Sync {
    /// The provider's stable name, for example `open-meteo`.
    fn name(&self) -> &'static str;
    /// Whether its figures are observations or forecasts.
    fn source(&self) -> r::RainSource;
}
