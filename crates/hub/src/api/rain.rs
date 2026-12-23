//! Rain gauges and plant locations (PRD 190).
//!
//! - `GET /rain/gauges`: every gauge with its state and the plants it serves.
//! - `GET /rain/gauges/{node}/{sensor}`: state, rainfall per bucket and rain
//!   periods for the chart.
//! - `GET|PUT /plants/{id}/rain`: where the plant stands, whether rain reaches
//!   it, its gauge and bounds, and why watering waits or does not.

use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_domain::rain::{self as r, PlantLocation, RainSettings};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ApiState;
use super::support::{error, storage_error, timestamp};
use crate::rain::{self as rain, Gauge};

fn status_json(st: &r::RainStatus) -> Value {
    json!({
        "state": st.state,
        "mm_last_hour": st.mm_last_hour,
        "mm_last_24h": st.mm_last_24h,
        "intensity_mm_h": st.intensity_mm_h,
        "episode": st.episode.map(|e| json!({
            "start": timestamp(e.start_ms), "last_tip": timestamp(e.last_tip_ms),
            "ends": timestamp(e.ends_ms), "mm": e.mm,
        })),
        "last_tip": st.last_tip_ms.map(timestamp),
        "last_reading": st.last_reading_ms.map(timestamp),
        "restarts": st.restarts,
        "implausible": st.implausible,
        "postponement_start": st.episode.map(|e| timestamp(e.postponement_start_ms)),
        "source": r::RainSource::Measured,
    })
}

/// `GET /rain/gauges`.
pub async fn list(State(state): State<ApiState>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let Ok(gauges) = rain::gauges(&state.db, now).await else {
        return storage_error();
    };
    let plants: Vec<(String, String, String, Option<String>)> = match sqlx::query_as(
        "SELECT pr.plant_id, pr.gauge_node_id, pr.gauge_sensor_id, p.name FROM plant_rain pr
         JOIN plants p ON p.plant_id=pr.plant_id
         WHERE pr.gauge_node_id IS NOT NULL AND p.deleted_at IS NULL",
    )
    .fetch_all(state.db.pool())
    .await
    {
        Ok(p) => p,
        Err(_) => return storage_error(),
    };
    let mut out = Vec::new();
    for g in gauges {
        let Ok(st) = rain::status(&state.db, &g, &RainSettings::default(), now).await else {
            return storage_error();
        };
        let served: Vec<Value> = plants
            .iter()
            .filter(|(_, n, s, _)| *n == g.node_id && *s == g.sensor_id)
            .map(|(id, _, _, name)| json!({"plant_id": id, "name": name}))
            .collect();
        out.push(json!({
            "node_id": g.node_id, "sensor_id": g.sensor_id, "point": g.point,
            "status": status_json(&st), "plants": served,
        }));
    }
    Json(json!({"gauges": out})).into_response()
}

/// Query of `GET /rain/gauges/{node}/{sensor}`.
#[derive(Deserialize)]
pub struct HistoryQuery {
    hours: Option<i64>,
    bucket_minutes: Option<i64>,
    point: Option<String>,
}

/// `GET /rain/gauges/{node}/{sensor}`.
pub async fn history(
    State(state): State<ApiState>,
    Path((node, sensor)): Path<(String, String)>,
    Query(q): Query<HistoryQuery>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let hours = q.hours.unwrap_or(48).clamp(1, 24 * 31);
    let bucket = q.bucket_minutes.unwrap_or(60).clamp(5, 1440) * 60_000;
    let gauge = Gauge {
        node_id: node,
        sensor_id: sensor,
        point: q.point.unwrap_or_else(|| "rain".into()),
    };
    let from = now - hours * 3_600_000;
    let Ok(readings) = rain::readings(&state.db, &gauge, from - 3_600_000).await else {
        return storage_error();
    };
    if readings.is_empty() {
        return error(
            StatusCode::NOT_FOUND,
            "gauge_not_found",
            "no readings from this gauge",
        );
    }
    let settings = RainSettings::default();
    let st = r::status(&readings, now, &settings);
    let start = from - from.rem_euclid(bucket);
    let buckets = r::buckets(&readings, start, now, bucket);
    let hours_per_bucket = bucket as f64 / 3_600_000.0;
    Json(json!({
        "node_id": gauge.node_id, "sensor_id": gauge.sensor_id, "point": gauge.point,
        "status": status_json(&st),
        "bucket_minutes": bucket / 60_000,
        "buckets": buckets.iter().enumerate().map(|(i, mm)| json!({
            "start": timestamp(start + i as i64 * bucket), "mm": mm,
            "intensity_mm_h": mm / hours_per_bucket,
        })).collect::<Vec<_>>(),
        "periods": r::periods(&readings, &settings).into_iter()
            .filter(|(_, end, _)| *end >= from)
            .map(|(s, e, mm)| json!({"start": timestamp(s), "end": timestamp(e), "mm": mm}))
            .collect::<Vec<_>>(),
        "note": "A tipping bucket counts whole tips: light rain shows late, and no tip is not proof of no rain.",
    }))
    .into_response()
}

async fn plant_known(state: &ApiState, id: &str) -> Result<(), Response> {
    match sqlx::query_scalar::<_, i64>(
        "SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(state.db.pool())
    .await
    {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(error(
            StatusCode::NOT_FOUND,
            "plant_not_found",
            "unknown plant",
        )),
        Err(_) => Err(storage_error()),
    }
}

/// `GET /plants/{id}/rain`.
pub async fn plant_get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    if let Err(response) = plant_known(&state, &id).await {
        return response;
    }
    let now = state.clock.now().timestamp_millis();
    let Ok(plant) = rain::plant(&state.db, &id).await else {
        return storage_error();
    };
    let Ok((deferral, status)) = rain::plant_deferral(&state.db, &plant, now).await else {
        return storage_error();
    };
    Json(json!({
        "plant_id": id,
        "settings": plant.json(),
        "suggested_receives_rain": plant.location.rain_by_default(),
        "status": status.as_ref().map(status_json),
        "deferral": deferral,
        "deferred_until": deferral.until_ms().map(timestamp),
        "explanation": rain::explain(&deferral),
        "postponed_at": plant.postponed_at.map(timestamp),
        "notes": "Rain only postpones automatic watering, never a manual dose, and never past max_defer_minutes. Rain in the gauge does not prove water reached the pot: the soil reading decides afterwards.",
    }))
    .into_response()
}

/// Body of `PUT /plants/{id}/rain`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantRainBody {
    location: String,
    #[serde(default)]
    location_note: Option<String>,
    receives_rain: bool,
    #[serde(default)]
    gauge: Option<GaugeBody>,
    #[serde(default)]
    rain_gap_minutes: Option<i64>,
    #[serde(default)]
    pause_after_minutes: Option<i64>,
    #[serde(default)]
    max_defer_minutes: Option<i64>,
    #[serde(default)]
    min_tips: Option<i64>,
    #[serde(default)]
    stale_minutes: Option<i64>,
    #[serde(default)]
    max_rate_mm_h: Option<i64>,
}

/// The gauge a plant follows.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaugeBody {
    node_id: String,
    sensor_id: String,
    #[serde(default)]
    point: Option<String>,
}

/// `PUT /plants/{id}/rain`.
pub async fn plant_put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<PlantRainBody>,
) -> Response {
    if let Err(response) = plant_known(&state, &id).await {
        return response;
    }
    let Some(location) = PlantLocation::parse(&body.location) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_location",
            "location is indoor, outdoor, balcony_exposed, balcony_protected, greenhouse or custom",
        );
    };
    let d = RainSettings::default();
    let m = |v: Option<i64>, ms: i64| v.unwrap_or(ms / 60_000);
    let rate = body.max_rate_mm_h.unwrap_or(i64::from(d.max_rate_mm_h));
    let (gap, pause, max_defer, tips, stale) = (
        m(body.rain_gap_minutes, d.rain_gap_ms),
        m(body.pause_after_minutes, d.pause_after_ms),
        m(body.max_defer_minutes, d.max_defer_ms),
        body.min_tips.unwrap_or(i64::from(d.min_tips)),
        m(body.stale_minutes, d.stale_ms),
    );
    let settings = r::settings_from_minutes(gap, pause, max_defer, tips, stale, rate);
    if let Err(message) = settings.validate() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_rain_settings",
            message,
        );
    }
    let note = body
        .location_note
        .map(|n| n.trim().to_owned())
        .filter(|n| !n.is_empty());
    if note.as_ref().is_some_and(|n| n.chars().count() > 200) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_location",
            "location_note is at most 200 characters",
        );
    }
    let now = state.clock.now().timestamp_millis();
    if let Some(g) = &body.gauge {
        let point = g.point.clone().unwrap_or_else(|| "rain".into());
        let gauge = Gauge {
            node_id: g.node_id.clone(),
            sensor_id: g.sensor_id.clone(),
            point,
        };
        match rain::readings(&state.db, &gauge, now - 7 * 86_400_000).await {
            Ok(r) if !r.is_empty() => {}
            Ok(_) => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "gauge_not_found",
                    "no readings from this gauge in the last week",
                );
            }
            Err(_) => return storage_error(),
        }
    }
    let done = sqlx::query(
        "INSERT INTO plant_rain(plant_id,location,location_note,receives_rain,gauge_node_id,gauge_sensor_id,gauge_point,
            rain_gap_minutes,pause_after_minutes,max_defer_minutes,min_tips,stale_minutes,max_rate_mm_h,updated_at)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14)
         ON CONFLICT(plant_id) DO UPDATE SET location=excluded.location, location_note=excluded.location_note,
            receives_rain=excluded.receives_rain, gauge_node_id=excluded.gauge_node_id, gauge_sensor_id=excluded.gauge_sensor_id,
            gauge_point=excluded.gauge_point, rain_gap_minutes=excluded.rain_gap_minutes,
            pause_after_minutes=excluded.pause_after_minutes, max_defer_minutes=excluded.max_defer_minutes,
            min_tips=excluded.min_tips, stale_minutes=excluded.stale_minutes, max_rate_mm_h=excluded.max_rate_mm_h,
            updated_at=excluded.updated_at",
    )
    .bind(&id)
    .bind(location.as_str())
    .bind(note)
    .bind(i64::from(body.receives_rain))
    .bind(body.gauge.as_ref().map(|g| g.node_id.clone()))
    .bind(body.gauge.as_ref().map(|g| g.sensor_id.clone()))
    .bind(body.gauge.as_ref().map(|g| g.point.clone().unwrap_or_else(|| "rain".into())))
    .bind(gap)
    .bind(pause)
    .bind(max_defer)
    .bind(tips)
    .bind(stale)
    .bind(rate)
    .bind(now)
    .execute(state.db.pool())
    .await;
    if done.is_err() {
        return storage_error();
    }
    plant_get(State(state), Path(id)).await
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::{TestApi, base};
    use axum::http::StatusCode;
    use serde_json::json;

    const MIN: i64 = 60_000;

    async fn gauge_reading(api: &TestApi, at: i64, tips: Option<u32>) {
        let batch = uuid::Uuid::now_v7().to_string();
        for (kind, value) in [
            ("rainfall_total", tips.map(|t| f64::from(t) * 0.2794)),
            ("rain_tips", tips.map(f64::from)),
        ] {
            sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01','rain-0','rain',?,?,'millimetre',?,?,?,'live')")
                .bind(kind)
                .bind(value)
                .bind(if value.is_some() { "ok" } else { "fault" })
                .bind(at)
                .bind(&batch)
                .execute(api.db.pool())
                .await
                .unwrap();
        }
    }

    /// No rain for an hour, then an hour of 10 mm/h, ending now.
    async fn rain_for_an_hour(api: &TestApi) {
        let t0 = base().timestamp_millis() - 120 * MIN;
        for k in 0..=120 {
            let tips = if k < 60 { 0 } else { (k - 60) as u32 };
            gauge_reading(api, t0 + k * MIN, Some(tips)).await;
        }
    }

    fn gauge() -> serde_json::Value {
        json!({"node_id": "node-01", "sensor_id": "rain-0"})
    }

    async fn put(
        api: &TestApi,
        plant: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        api.json("PUT", &format!("/api/v1/plants/{plant}/rain"), body)
            .await
    }

    #[tokio::test]
    async fn rain_postpones_only_plants_that_receive_it() {
        let api = TestApi::start().await;
        api.with_node().await;
        rain_for_an_hour(&api).await;
        api.plant("balcony").await;
        api.plant("kitchen").await;
        let (status, body) = put(
            &api,
            "balcony",
            json!({"location": "balcony_exposed", "receives_rain": true, "gauge": gauge()}),
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(body["status"]["state"], "raining");
        assert_eq!(body["deferral"]["reason"], "raining");
        assert!(body["deferred_until"].is_string());
        // The same gauge for a plant indoors: never postponed.
        let (_, body) = put(
            &api,
            "kitchen",
            json!({"location": "indoor", "receives_rain": false, "gauge": gauge()}),
        )
        .await;
        assert_eq!(body["deferral"]["reason"], "not_applicable");
        let now = base().timestamp_millis();
        assert!(
            crate::rain::defer_until(&api.db, "balcony", now)
                .await
                .is_some()
        );
        assert!(
            crate::rain::defer_until(&api.db, "kitchen", now)
                .await
                .is_none()
        );
        // One gauge, both plants.
        let (_, list) = api.get("/api/v1/rain/gauges").await;
        assert_eq!(
            list["gauges"][0]["plants"].as_array().map(Vec::len),
            Some(2)
        );
        let (_, history) = api.get("/api/v1/rain/gauges/node-01/rain-0?hours=3").await;
        let total: f64 = history["buckets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["mm"].as_f64().unwrap())
            .sum();
        assert!((total - 60.0 * 0.2794).abs() < 1e-6, "{total}");
        assert_eq!(history["periods"].as_array().map(Vec::len), Some(1));
    }

    #[tokio::test]
    async fn a_failing_gauge_postpones_nothing_and_bad_settings_are_refused() {
        let api = TestApi::start().await;
        api.with_node().await;
        rain_for_an_hour(&api).await;
        gauge_reading(&api, base().timestamp_millis() + 1, None).await;
        api.plant("balcony").await;
        let (_, body) = put(
            &api,
            "balcony",
            json!({"location": "outdoor", "receives_rain": true, "gauge": gauge()}),
        )
        .await;
        assert_eq!(body["status"]["state"], "sensor_fault");
        assert_eq!(body["deferral"]["reason"], "gauge_unavailable");
        for bad in [
            json!({"location": "roof", "receives_rain": true}),
            json!({"location": "outdoor", "receives_rain": true, "max_defer_minutes": 10_000}),
            json!({"location": "outdoor", "receives_rain": true, "gauge": {"node_id": "node-01", "sensor_id": "nope"}}),
        ] {
            let (status, _) = put(&api, "balcony", bad).await;
            assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
        }
    }

    #[tokio::test]
    async fn rain_holds_the_automatic_dose_and_a_roof_does_not() {
        let api = TestApi::start().await;
        api.waterable("monstera-01").await;
        api.node_connected().await;
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/plants/monstera-01/auto-watering/enable",
                json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
        rain_for_an_hour(&api).await;
        put(
            &api,
            "monstera-01",
            json!({"location": "outdoor", "receives_rain": true, "gauge": gauge()}),
        )
        .await;
        for _ in 0..4 {
            api.irrigate("monstera-01").await;
        }
        assert_eq!(api.transport.commands().len(), 0, "rain postpones the dose");
        put(
            &api,
            "monstera-01",
            json!({"location": "balcony_protected", "receives_rain": false, "gauge": gauge()}),
        )
        .await;
        for _ in 0..4 {
            api.irrigate("monstera-01").await;
        }
        assert_eq!(api.transport.commands().len(), 1, "under a roof it waters");
    }

    /// 30 hours of rain, with the Node and its gauge restarting halfway
    /// (the counter drops), and the Hub restarting at the end: the longest
    /// postponement still counts from the first tip.
    #[tokio::test]
    async fn no_restart_starts_the_longest_postponement_again() {
        let api = TestApi::start().await;
        api.with_node().await;
        api.plant("balcony").await;
        let now = base().timestamp_millis();
        let start = now - 30 * 60 * MIN;
        for k in 0..=(30 * 60 / 5) {
            let t = k * 5;
            // The gauge restarts at hour 15: its counter starts again from 0.
            let tips = if t < 15 * 60 {
                t / 5
            } else {
                (t - 15 * 60) / 5
            };
            gauge_reading(&api, start + t * MIN, Some(tips as u32)).await;
        }
        let (_, body) = put(&api, "balcony", json!({"location": "outdoor", "receives_rain": true, "gauge": gauge(), "max_defer_minutes": 1440})).await;
        assert_eq!(body["status"]["state"], "raining");
        assert_eq!(body["status"]["restarts"], 1);
        assert_eq!(body["deferral"]["reason"], "limit_reached", "{body}");
        let restarted = TestApi::start_on(api.db.clone()).await;
        let (_, body) = restarted.get("/api/v1/plants/balcony/rain").await;
        assert_eq!(body["deferral"]["reason"], "limit_reached");
        assert!(
            crate::rain::defer_until(&restarted.db, "balcony", now)
                .await
                .is_none()
        );
    }

    #[tokio::test]
    async fn events_follow_the_rain_and_the_postponed_dose() {
        let api = TestApi::start().await;
        api.with_node().await;
        rain_for_an_hour(&api).await;
        api.plant("balcony").await;
        sqlx::query("UPDATE plants SET auto_watering_enabled=1 WHERE plant_id='balcony'")
            .execute(api.db.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO irrigation_state(plant_id,state,state_since,updated_at) VALUES('balcony','dry_confirmed',0,0)")
            .execute(api.db.pool())
            .await
            .unwrap();
        put(&api, "balcony", json!({"location": "outdoor", "receives_rain": true, "gauge": gauge(), "pause_after_minutes": 0})).await;
        let now = base().timestamp_millis();
        crate::rain::pass(&api.db, now).await.unwrap();
        // The rain stops; after the 60-minute gap it has ended.
        for k in 1..=70 {
            gauge_reading(&api, now + k * MIN, Some(60)).await;
        }
        // The soil got wet meanwhile.
        sqlx::query("UPDATE irrigation_state SET state='normal'")
            .execute(api.db.pool())
            .await
            .unwrap();
        crate::rain::pass(&api.db, now + 70 * MIN).await.unwrap();
        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM node_events WHERE kind LIKE 'rain%' OR kind LIKE 'watering_%' ORDER BY rowid",
        )
        .fetch_all(api.db.pool())
        .await
        .unwrap();
        assert_eq!(
            kinds,
            [
                "rain_started",
                "watering_postponed_rain",
                "rain_ended",
                "watering_skipped_rain"
            ]
        );
    }
}
