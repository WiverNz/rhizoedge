//! Recording the two readings behind a plant's relative moisture index
//! (M10-006).
//!
//! The caller says *which* point the pot is at now and never supplies a value:
//! the reference is the probe's own current reading, or nothing.
#![allow(missing_docs)]
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_domain::moisture_index::{MoistureReference, MoistureReferenceError};
use rhizo_mqtt_contract::payload::MeasurementKind;
use rhizo_storage::repo::{plant as plant_repo, query};
use serde::Deserialize;

use super::ApiState;
use super::support::{error, storage_error, timestamp};
use crate::plant::{self, Loaded};

/// A reading older than this is not "now", unless the device reports less often.
const CURRENT_MS: i64 = 120_000;

#[derive(Clone, Copy, Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReferencePoint {
    /// The plant needs water now.
    NeedsWater,
    /// Watered, drained and settled.
    Watered,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReferenceBody {
    pub point: ReferencePoint,
}

/// The index as the plant API shows it, or null when nothing was recorded for
/// the probe that is bound now. `raw` is the unchanged sensor reading.
pub async fn view(
    db: &rhizo_storage::EdgeDb,
    loaded: &Loaded,
) -> Result<serde_json::Value, rhizo_storage::StorageError> {
    let Some((row, bound)) = plant::stored_reference(db, loaded).await? else {
        return Ok(serde_json::Value::Null);
    };
    let latest = query::latest_measurement(
        db,
        bound.device_id.as_ref(),
        bound.sensor_id.as_str(),
        bound.point.as_str(),
        bound.kind.as_str(),
    )
    .await?;
    Ok(serde_json::json!({
        "basis": "relative",
        "ready": loaded.moisture.is_some(),
        "index": latest.as_ref().and_then(|r| loaded.moisture.and_then(|_| loaded.control_value(r))),
        "raw": latest.as_ref().and_then(|r| r.value_num),
        "water_below": rhizo_domain::moisture_index::WATER_BELOW,
        "needs_water_raw": row.dry_raw,
        "needs_water_at": row.dry_at.and_then(timestamp),
        "watered_raw": row.wet_raw,
        "watered_at": row.wet_at.and_then(timestamp),
    }))
}

fn refuse(code: &str, message: &str) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

/// Loads a plant whose references may change. Not while automation is on: a new
/// reference can turn a content plant into a dry one between two ticks.
async fn editable(state: &ApiState, id: &str) -> Result<Loaded, Box<Response>> {
    let loaded = match plant::load(&state.db, id).await {
        Ok(Some(loaded)) => loaded,
        Ok(None) => {
            return Err(Box::new(error(
                StatusCode::NOT_FOUND,
                "plant_not_found",
                "unknown plant",
            )));
        }
        Err(_) => return Err(Box::new(storage_error())),
    };
    if loaded.plant.auto_watering_enabled {
        return Err(Box::new(error(
            StatusCode::CONFLICT,
            "automation_enabled",
            "turn automatic watering off before changing the moisture references",
        )));
    }
    Ok(loaded)
}

/// `POST /plants/{id}/moisture-reference`.
pub async fn record(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<ReferenceBody>,
) -> Response {
    let loaded = match editable(&state, &id).await {
        Ok(loaded) => loaded,
        Err(response) => return *response,
    };
    let Some(bound) = loaded
        .control()
        .map(|b| &b.binding)
        .filter(|b| b.kind == MeasurementKind::SoilMoisture)
    else {
        return refuse(
            "no_moisture_control",
            "bind a soil moisture sensor with the control role first",
        );
    };
    let now_ms = state.clock.now().timestamp_millis();
    let (Ok(latest), Ok(cadence), Ok(stored)) = (
        query::latest_measurement(
            &state.db,
            bound.device_id.as_ref(),
            bound.sensor_id.as_str(),
            bound.point.as_str(),
            bound.kind.as_str(),
        )
        .await,
        query::telemetry_interval_seconds(&state.db, bound.device_id.as_ref()).await,
        plant::stored_reference(&state.db, &loaded).await,
    ) else {
        return storage_error();
    };
    let max_age = CURRENT_MS.max(cadence.unwrap_or(300).saturating_mul(2_000));
    let Some((raw, at)) = latest
        .filter(|row| now_ms.saturating_sub(row.received_at) < max_age)
        .filter(|row| row.quality == "uncalibrated")
        .and_then(|row| Some((row.value_num.filter(|v| v.is_finite())?, row.received_at)))
    else {
        return refuse(
            "no_current_reading",
            "the sensor has no current raw reading to record",
        );
    };
    let mut row = stored.map_or_else(
        || plant_repo::MoistureReferenceRow {
            device_id: bound.device_id.to_string(),
            sensor_id: bound.sensor_id.as_str().to_owned(),
            point: bound.point.as_str().to_owned(),
            ..plant_repo::MoistureReferenceRow::default()
        },
        |(row, _)| row,
    );
    match body.point {
        ReferencePoint::NeedsWater => (row.dry_raw, row.dry_at) = (Some(raw), Some(at)),
        ReferencePoint::Watered => (row.wet_raw, row.wet_at) = (Some(raw), Some(at)),
    }
    // A single reading is checked as far as it can be, so the mistake shows up
    // now and not days later with the second one.
    let checked = match (row.dry_raw, row.wet_raw) {
        (Some(dry), Some(wet)) => MoistureReference::new(dry, wet),
        (Some(dry), None) => MoistureReference::new(dry, f64::MAX),
        (None, _) => Ok(MoistureReference::new(50.0, 100.0)
            .unwrap_or_else(|_| unreachable!("constant references are valid"))),
    };
    match checked {
        Ok(_) => {}
        Err(MoistureReferenceError::DryTooLow) => {
            return refuse(
                "probe_not_in_soil",
                "this reading is too low to be soil; check that the probe is fully in the pot",
            );
        }
        Err(MoistureReferenceError::SpanTooSmall) => {
            return refuse(
                "references_too_close",
                "the watered reading must be clearly above the dry one; clear both and record them again",
            );
        }
    }
    if plant_repo::put_moisture_reference(&state.db, &id, Some(&row), now_ms)
        .await
        .is_err()
    {
        return storage_error();
    }
    tracing::info!(plant_id = %id, point = ?body.point, raw, "moisture reference recorded");
    respond(&state, &id, StatusCode::CREATED).await
}

/// `DELETE /plants/{id}/moisture-reference`.
pub async fn clear(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    if let Err(response) = editable(&state, &id).await {
        return *response;
    }
    let now_ms = state.clock.now().timestamp_millis();
    match plant_repo::put_moisture_reference(&state.db, &id, None, now_ms).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

async fn respond(state: &ApiState, id: &str, status: StatusCode) -> Response {
    let Ok(Some(loaded)) = plant::load(&state.db, id).await else {
        return storage_error();
    };
    match view(&state.db, &loaded).await {
        Ok(value) => (status, Json(serde_json::json!({ "moisture_index": value }))).into_response(),
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::{TestApi, base};
    use axum::http::StatusCode;
    use chrono::{DateTime, Duration, Utc};

    const PLANT: &str = "monstera-01";
    const URI: &str = "/api/v1/plants/monstera-01/moisture-reference";

    /// What the real node sends: a raw value marked `uncalibrated`, or a fault.
    async fn raw(api: &TestApi, at: DateTime<Utc>, value: Option<f64>) {
        sqlx::query(
            "INSERT INTO measurements(device_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) \
             VALUES('plant-node-01','soil-0','default','soil_moisture',?,'vwc_percent',?,?,?,'live')",
        )
        .bind(value)
        .bind(if value.is_some() { "uncalibrated" } else { "fault" })
        .bind(at.timestamp_millis())
        .bind(uuid::Uuid::new_v4().to_string())
        .execute(api.db.pool())
        .await
        .unwrap();
    }

    async fn reference(api: &TestApi, value: f64, point: &str) -> (StatusCode, serde_json::Value) {
        api.clock.advance(Duration::seconds(10));
        raw(api, api.clock.now(), Some(value)).await;
        api.json("POST", URI, serde_json::json!({ "point": point }))
            .await
    }

    async fn vetoes_clear(api: &TestApi) {
        let now = api.clock.now();
        api.sample_bool(now, "leak-0", "tray", "leak_state", false)
            .await;
        api.sample_from(now, "tank-0", "reservoir", "tank_level", "percent", 70.0)
            .await;
    }

    /// An hour of raw readings at `value`, every other input in order, and
    /// automation on.
    async fn automatic(api: &TestApi, references: bool, value: f64) {
        api.waterable(PLANT).await;
        api.device_connected().await;
        if references {
            assert_eq!(reference(api, 32.0, "watered").await.0, StatusCode::CREATED);
            let (status, body) = reference(api, 12.0, "needs_water").await;
            assert_eq!(status, StatusCode::CREATED, "{body}");
            assert_eq!(body["moisture_index"]["ready"], true);
        }
        for _ in 0..12 {
            api.clock.advance(Duration::minutes(5));
            raw(api, api.clock.now(), Some(value)).await;
        }
        vetoes_clear(api).await;
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/plants/monstera-01/auto-watering/enable",
                serde_json::json!({}),
            )
            .await;
        assert_eq!(status, StatusCode::OK);
    }

    async fn doses(api: &TestApi) -> usize {
        for _ in 0..4 {
            api.irrigate(PLANT).await;
        }
        api.transport.commands().len()
    }

    #[tokio::test]
    async fn a_dry_index_waters_and_a_moist_one_does_not() {
        let dry = TestApi::start().await;
        automatic(&dry, true, 12.5).await;
        assert_eq!(doses(&dry).await, 1);

        let moist = TestApi::start().await;
        automatic(&moist, true, 20.0).await;
        assert_eq!(doses(&moist).await, 0);
    }

    /// The M10 exit check: each case starts from a plant that would be watered.
    #[tokio::test]
    async fn missing_invalid_or_stale_moisture_never_waters_automatically() {
        let failed = TestApi::start().await;
        automatic(&failed, true, 12.5).await;
        failed.clock.advance(Duration::seconds(10));
        raw(&failed, failed.clock.now(), None).await;
        assert_eq!(doses(&failed).await, 0, "a failed read");

        let pulled = TestApi::start().await;
        automatic(&pulled, true, 12.5).await;
        pulled.clock.advance(Duration::seconds(10));
        raw(&pulled, pulled.clock.now(), Some(0.0)).await;
        assert_eq!(doses(&pulled).await, 0, "a probe out of the soil");

        let stale = TestApi::start().await;
        automatic(&stale, true, 12.5).await;
        stale.clock.advance(Duration::minutes(16));
        vetoes_clear(&stale).await;
        assert_eq!(doses(&stale).await, 0, "a 16-minute-old reading");

        let missing = TestApi::start().await;
        automatic(&missing, true, 12.5).await;
        sqlx::query("DELETE FROM measurements WHERE kind='soil_moisture'")
            .execute(missing.db.pool())
            .await
            .unwrap();
        assert_eq!(doses(&missing).await, 0, "no reading at all");

        let raw_only = TestApi::start().await;
        automatic(&raw_only, false, 12.5).await;
        assert_eq!(doses(&raw_only).await, 0, "no references recorded");
    }

    #[tokio::test]
    async fn the_raw_reading_is_kept_and_shown_beside_the_index() {
        let api = TestApi::start().await;
        api.waterable(PLANT).await;
        let (_, before) = api.get("/api/v1/plants/monstera-01").await;
        assert!(before["moisture_index"].is_null());
        let (status, body) = reference(&api, 32.0, "watered").await;
        assert_eq!(status, StatusCode::CREATED, "{body}");
        assert_eq!(body["moisture_index"]["ready"], false);
        assert!(body["moisture_index"]["index"].is_null());
        reference(&api, 12.0, "needs_water").await;
        api.clock.advance(Duration::seconds(10));
        raw(&api, api.clock.now(), Some(22.0)).await;
        let (_, plant) = api.get("/api/v1/plants/monstera-01").await;
        assert_eq!(plant["moisture_index"]["index"], 50.0);
        assert_eq!(plant["moisture_index"]["basis"], "relative");
        assert_eq!(plant["latest"]["soil_moisture"]["value"], 22.0);
        assert_eq!(plant["latest"]["soil_moisture"]["quality"], "uncalibrated");

        let (status, _) = api.delete(URI).await;
        assert_eq!(status, StatusCode::NO_CONTENT);
        let (_, after) = api.get("/api/v1/plants/monstera-01").await;
        assert!(after["moisture_index"].is_null());
    }

    #[tokio::test]
    async fn unusable_references_are_refused() {
        let api = TestApi::start().await;
        api.waterable(PLANT).await;
        // The fixture's readings are `ok`, so there is nothing raw to record.
        let body = serde_json::json!({ "point": "watered" });
        let (_, answer) = api.json("POST", URI, body.clone()).await;
        assert_eq!(answer["error"]["code"], "no_current_reading");
        raw(&api, base(), Some(30.0)).await;
        api.clock.advance(Duration::hours(1));
        let (_, answer) = api.json("POST", URI, body.clone()).await;
        assert_eq!(answer["error"]["code"], "no_current_reading", "stale");

        let (_, answer) = reference(&api, 0.0, "needs_water").await;
        assert_eq!(answer["error"]["code"], "probe_not_in_soil");
        reference(&api, 20.0, "needs_water").await;
        let (_, answer) = reference(&api, 21.0, "watered").await;
        assert_eq!(answer["error"]["code"], "references_too_close");

        api.json(
            "POST",
            "/api/v1/plants/monstera-01/auto-watering/enable",
            serde_json::json!({}),
        )
        .await;
        let (status, _) = reference(&api, 40.0, "watered").await;
        assert_eq!(status, StatusCode::CONFLICT);
    }
}
