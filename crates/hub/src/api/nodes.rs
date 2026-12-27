//! Node registry endpoints.
#![allow(missing_docs)]
use super::ApiState;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, TimeZone, Utc};
use serde::Deserialize;
use sqlx::Row as _;

pub(super) fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"code":code,"message":message,"details":{}}})),
    )
        .into_response()
}
pub(super) fn timestamp(value: Option<i64>) -> Option<String> {
    value
        .and_then(|ms| Utc.timestamp_millis_opt(ms).single())
        .map(|v| v.to_rfc3339_opts(SecondsFormat::Millis, true))
}

async fn one(
    db: &rhizo_storage::HubDb,
    id: &str,
) -> Result<Option<serde_json::Value>, sqlx::Error> {
    let Some(row) = sqlx::query("SELECT * FROM nodes WHERE node_id=?")
        .bind(id)
        .fetch_optional(db.pool())
        .await?
    else {
        return Ok(None);
    };
    #[allow(
        clippy::disallowed_methods,
        reason = "HTTP serialization is a host-clock adapter, not domain decision logic"
    )]
    let now = Utc::now().timestamp_millis();
    let last_seen: Option<i64> = row.get("last_seen_at");
    let interval: i64 = row.get("telemetry_interval_seconds");
    let power_mode: String = row.get("power_mode");
    let wake_interval: Option<i64> = row.get("wake_interval_seconds");
    let liveness_interval =
        crate::node::health::liveness_interval_seconds(&power_mode, interval, wake_interval);
    let desired: i64 = row.get("desired_config_version");
    let applied: Option<i64> = row.get("applied_config_version");
    let drift_since: Option<i64> = row.get("drift_since");
    let sensors: serde_json::Value = serde_json::from_str(row.get::<&str, _>("sensors_json"))
        .unwrap_or_else(|_| serde_json::json!([]));
    let status_snapshot: serde_json::Value = row
        .get::<Option<String>, _>("status_json")
        .and_then(|value| serde_json::from_str(&value).ok())
        .unwrap_or(serde_json::Value::Null);
    let mut names = super::names::components(db, id).await?;
    let capabilities = sqlx::query("SELECT capability_id,class,kinds_json,point FROM node_capabilities WHERE node_id=? ORDER BY class,capability_id").bind(id).fetch_all(db.pool()).await?
        .into_iter().map(|r| serde_json::json!({"id":r.get::<String,_>("capability_id"),"name":names.remove(r.get::<&str,_>("capability_id")),"class":r.get::<String,_>("class"),"kinds":serde_json::from_str::<serde_json::Value>(r.get::<&str,_>("kinds_json")).unwrap_or_else(|_|serde_json::json!([])),"point":r.get::<Option<String>,_>("point")})).collect::<Vec<_>>();
    // Derived at read time against the Hub's own clock, so an overdue sleeper
    // reports `isolated` even if the liveness timer has not run (SAFETY-021).
    let mode: String = row.get("connectivity_mode");
    let connectivity = crate::node::connectivity::from_projection(
        &mode,
        row.get("expected_wake_at"),
        row.get("overdue_at"),
        now,
    );
    Ok(Some(serde_json::json!({
        "node_id": row.get::<String,_>("node_id"), "name": row.get::<Option<String>,_>("name"),
        "status": row.get::<String,_>("status"), "firmware_version": row.get::<Option<String>,_>("firmware_version"),
        "protocol_version": row.get::<Option<i64>,_>("protocol_version"), "clock_synced": row.get::<i64,_>("clock_synced") != 0,
        "last_seen_at": timestamp(last_seen), "sample_age_seconds": last_seen.map(|seen| crate::node::health::sample_age_seconds(now, seen)),
        "stale": last_seen.is_some_and(|seen| crate::node::health::sample_age_seconds(now, seen) >= crate::node::health::max_sample_age_seconds(liveness_interval)),
        "config":{"desired_version":desired,"applied_version":applied,"drift":applied != Some(desired) && drift_since.is_some_and(|since| now.saturating_sub(since) >= interval.saturating_mul(2000))},
        "sensors": sensors, "capabilities": capabilities,
        "power": status_snapshot.get("power").cloned().unwrap_or(serde_json::Value::Null),
        "limits": status_snapshot.get("limits").cloned().unwrap_or(serde_json::Value::Null),
        "connectivity": connectivity.api_name(),
        "expected_wake_at": timestamp(connectivity.expected_wake_at()),
        "power_mode": power_mode,
        "telemetry_interval_seconds": interval,
        "wake_interval_seconds": wake_interval,
        "missed_wake_count": row.get::<i64,_>("missed_wake_count"),
        "plant_id": serde_json::Value::Null
    })))
}

pub async fn list(State(state): State<ApiState>) -> Response {
    let ids = sqlx::query_scalar::<_, String>("SELECT node_id FROM nodes ORDER BY node_id")
        .fetch_all(state.db.pool())
        .await;
    let Ok(ids) = ids else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "registry query failed",
        );
    };
    let mut nodes = Vec::new();
    for id in ids {
        match one(&state.db, &id).await {
            Ok(Some(v)) => nodes.push(v),
            Ok(None) => {}
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "registry query failed",
                );
            }
        }
    }
    let Ok(hub) = super::names::hub(&state).await else {
        return super::support::storage_error();
    };
    Json(serde_json::json!({"nodes":nodes,"hub_version":env!("RHIZO_BUILD_VERSION"),"hub":hub,"measurement_kinds":measurement_kinds()}))
        .into_response()
}

/// The kinds this Hub's contract recognises, with their canonical unit, value
/// class and control role (MOD-05): what the UI needs to tell a supported kind
/// from an unknown one without a list of its own. Display only; the UI grants
/// nothing from it.
pub(super) fn measurement_kinds() -> Vec<serde_json::Value> {
    use rhizo_mqtt_contract::payload::{ControlRole, KNOWN_KINDS, MeasurementClass};
    KNOWN_KINDS
        .iter()
        .filter_map(|k| {
            let spec = k.spec()?;
            Some(serde_json::json!({
                "kind": k.as_str(),
                "unit": spec.unit,
                "class": match spec.class {
                    MeasurementClass::Scalar => "scalar",
                    MeasurementClass::Boolean => "boolean",
                },
                "role": match k.control_role() {
                    ControlRole::Control => "control",
                    ControlRole::SafetyInput => "safety_input",
                    ControlRole::Advisory => "advisory",
                },
            }))
        })
        .collect()
}
pub async fn get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match one(&state.db, &id).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "registry query failed",
        ),
    }
}

#[derive(Deserialize)]
pub struct SoilWindow {
    minutes: i64,
}

/// Unbound probes have no plant history. Keep receipt time, nulls and stream
/// identity intact, and explicitly flag a partial window for fast publishers.
pub async fn soil_history(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(window): Query<SoilWindow>,
) -> Response {
    if !(1..=1440).contains(&window.minutes) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_range",
            "expected 1 to 1440 minutes",
        );
    }
    let db = state.db.pool();
    let interval =
        match rhizo_storage::repo::query::telemetry_interval_seconds(&state.db, &id).await {
            Ok(Some(seconds)) => seconds,
            Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
            Err(_) => {
                return error(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "storage_error",
                    "registry query failed",
                );
            }
        };
    let now = state.clock.now().timestamp_millis();
    // Rows, not sample sets: one sensor writes three per reading. 24 hours at the
    // shortest interval of 10 seconds are 25,920.
    const LIMIT: usize = 30_000;
    let Ok(mut rows) = sqlx::query(
        "SELECT sensor_id,point,kind,value_num,unit,quality,received_at,calibration_ref,origin
         FROM measurements WHERE node_id=? AND received_at BETWEEN ? AND ?
         AND kind IN ('soil_moisture','soil_temperature','soil_ec')
         ORDER BY received_at DESC,id DESC LIMIT ?",
    )
    .bind(id)
    .bind(now - window.minutes * 60_000)
    .bind(now)
    .bind((LIMIT + 1) as i64)
    .fetch_all(db)
    .await
    else {
        return error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "storage_error",
            "history query failed",
        );
    };
    let truncated = rows.len() > LIMIT;
    if truncated {
        // End on a whole reading, so every quantity covers the same time.
        let cut: i64 = rows[LIMIT].get("received_at");
        rows.retain(|row| row.get::<i64, _>("received_at") > cut);
    }
    let complete_from = rows
        .last()
        .filter(|_| truncated)
        .and_then(|row| timestamp(Some(row.get("received_at"))));
    let measurements = rows
        .into_iter()
        .rev()
        .map(|row| {
            serde_json::json!({
                "sensor_id":row.get::<Option<String>,_>("sensor_id"),
                "point":row.get::<String,_>("point"),
                "kind":row.get::<String,_>("kind"),
                "unit":row.get::<String,_>("unit"),
                "quality":row.get::<String,_>("quality"),
                "value":row.get::<Option<f64>,_>("value_num"),
                "received_at":timestamp(Some(row.get("received_at"))),
                "calibration_ref":row.get::<Option<String>,_>("calibration_ref"),
                "origin":row.get::<String,_>("origin"),
            })
        })
        .collect::<Vec<_>>();
    Json(serde_json::json!({
        "as_of":timestamp(Some(now)), "interval_seconds":interval,
        "stale_after_seconds":crate::node::health::max_sample_age_seconds(interval),
        "truncated":truncated, "complete_from":complete_from, "measurements":measurements
    }))
    .into_response()
}

pub async fn latest_measurements(
    State(state): State<ApiState>,
    Path(id): Path<String>,
) -> Response {
    let exists =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM nodes WHERE node_id=?)")
            .bind(&id)
            .fetch_one(state.db.pool())
            .await;
    match exists {
        Ok(false) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                "measurement query failed",
            );
        }
        Ok(true) => {}
    }
    let rows = match rhizo_storage::repo::query::latest_measurements_for_node(&state.db, &id).await
    {
        Ok(rows) => rows,
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "storage_error",
                "measurement query failed",
            );
        }
    };
    let now = state.clock.now().timestamp_millis();
    let measurements = rows
        .into_iter()
        .map(|row| {
            let value = match (row.value_num, row.value_bool) {
                (Some(value), None) => serde_json::json!(value),
                (None, Some(value)) => serde_json::json!(value != 0),
                _ => serde_json::Value::Null,
            };
            serde_json::json!({
                "node_id": row.node_id,
                "sensor_id": row.sensor_id,
                "point": row.point,
                "kind": row.kind,
                "value": value,
                "unit": row.unit,
                "quality": row.quality,
                "received_at": timestamp(Some(row.received_at)),
                "age_seconds": now.saturating_sub(row.received_at).max(0) as f64 / 1000.0,
            })
        })
        .collect::<Vec<_>>();
    Json(serde_json::json!({"node_id":id,"measurements":measurements})).into_response()
}
#[derive(Deserialize)]
pub struct EventQuery {
    since: Option<String>,
    limit: Option<u32>,
}
pub async fn events(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<EventQuery>,
) -> Response {
    let exists = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM nodes WHERE node_id=?")
        .bind(&id)
        .fetch_one(state.db.pool())
        .await
        .unwrap_or(0);
    if exists == 0 {
        return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node");
    }
    let since = q
        .since
        .as_deref()
        .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
        .map(|v| v.timestamp_millis())
        .unwrap_or(i64::MIN);
    let limit = i64::from(q.limit.unwrap_or(100).min(500));
    match sqlx::query("SELECT event_id,kind,severity,detail_json,occurred_at FROM node_events WHERE node_id=? AND occurred_at>=? ORDER BY occurred_at DESC LIMIT ?").bind(id).bind(since).bind(limit).fetch_all(state.db.pool()).await {
        Ok(rows) => Json(serde_json::json!({"events":rows.into_iter().map(|r|serde_json::json!({"event_id":r.get::<String,_>("event_id"),"kind":r.get::<String,_>("kind"),"severity":r.get::<String,_>("severity"),"detail":r.get::<Option<String>,_>("detail_json").and_then(|s|serde_json::from_str::<serde_json::Value>(&s).ok()),"occurred_at":timestamp(Some(r.get::<i64,_>("occurred_at")))})).collect::<Vec<_>>() })).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR,"storage_error","event query failed")
    }
}
pub async fn quarantined(State(state): State<ApiState>) -> Response {
    match sqlx::query("SELECT id,node_id,topic,error,received_at FROM quarantined_messages ORDER BY received_at DESC LIMIT 500").fetch_all(state.db.pool()).await {
        Ok(rows) => Json(serde_json::json!({"messages":rows.into_iter().map(|r|serde_json::json!({"id":r.get::<i64,_>("id"),"node_id":r.get::<Option<String>,_>("node_id"),"topic":r.get::<String,_>("topic"),"error":r.get::<String,_>("error"),"received_at":timestamp(Some(r.get::<i64,_>("received_at")))})).collect::<Vec<_>>() })).into_response(),
        Err(_) => error(StatusCode::INTERNAL_SERVER_ERROR,"storage_error","quarantine query failed")
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn vendor_sensor_round_trips_without_granting_control() {
        use rhizo_mqtt_contract::{
            Envelope,
            payload::{NodeStatus, TelemetryBatch},
        };
        use rhizo_storage::repo::ingest;
        use serde_json::json;

        let api = crate::api::testsupport::TestApi::start().await;
        let at = crate::api::testsupport::base().timestamp_millis();
        let mut status: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        status["data"]["capabilities"] = json!({
            "sensors": [{
                "sensor_id": "leaf-1", "point": "canopy", "kinds": ["vendor_leaf_wetness"],
                "present": true, "healthy": true, "errors": 0
            }],
            "actuators": []
        });
        let status = Envelope::<NodeStatus>::from_json(status.to_string().as_bytes()).unwrap();
        ingest::persist_status(&api.db, &status, at).await.unwrap();

        let mut batch: serde_json::Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/telemetry-partial.json"
        ))
        .unwrap();
        batch["sequence"] = json!(13);
        batch["data"]["samples"] = json!([{
            "sensor_id": "leaf-1", "point": "canopy", "kind": "vendor_leaf_wetness",
            "value": 37.5, "unit": "percent", "quality": "ok"
        }]);
        let telemetry =
            Envelope::<TelemetryBatch>::from_json(batch.to_string().as_bytes()).unwrap();
        assert!(!telemetry.data.samples[0].kind.control_eligible());
        ingest::persist_telemetry(&api.db, &telemetry, at + 1)
            .await
            .unwrap();

        let path = "/api/v1/nodes/node-01";
        let (code, node) = api.get(path).await;
        assert_eq!(code, 200);
        assert_eq!(
            node["capabilities"],
            json!([{
                "id": "leaf-1", "name": null, "class": "sensor", "point": "canopy",
                "kinds": ["vendor_leaf_wetness"]
            }])
        );
        let (code, body) = api.get(&format!("{path}/measurements/latest")).await;
        assert_eq!(code, 200);
        let sample = &body["measurements"][0];
        assert_eq!(sample["sensor_id"], "leaf-1");
        assert_eq!(sample["point"], "canopy");
        assert_eq!(sample["kind"], "vendor_leaf_wetness");
        assert_eq!(sample["value"], 37.5);
        assert_eq!(sample["unit"], "percent");
        assert_eq!(sample["quality"], "ok");

        api.plant("monstera-01").await;
        let (code, refused) = api
            .json(
                "PUT",
                "/api/v1/plants/monstera-01/bindings/sensors",
                json!({
                    "node_id": "node-01", "sensor_id": "leaf-1", "point": "canopy",
                    "kind": "vendor_leaf_wetness", "role": "control"
                }),
            )
            .await;
        assert_eq!(code, 422, "{refused}");
        assert_eq!(refused["error"]["code"], "control_kind_not_eligible");
    }

    #[tokio::test]
    async fn soil_history_preserves_gaps_without_a_plant_binding() {
        let api = crate::api::testsupport::TestApi::start().await;
        api.with_node().await;
        let path = "/api/v1/nodes/node-01/measurements/history?minutes=";
        for (age, value) in [(61000, Some(3.0)), (60000, Some(0.0)), (0, None)] {
            sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) VALUES('node-01','soil-1','soil-1','soil_ec',?,'us_cm',?,?,?)")
            .bind(value).bind(if value.is_some() {"ok"} else {"fault"})
            .bind(crate::api::testsupport::base().timestamp_millis()-age)
            .bind(uuid::Uuid::new_v4().to_string()).execute(api.db.pool()).await.unwrap();
        }
        let (status, body) = api.get(&format!("{path}1")).await;
        assert_eq!(status, 200);
        let rows = body["measurements"].as_array().unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["value"], 0.0);
        assert!(rows[1]["value"].is_null());
        assert_eq!(rows[1]["quality"], "fault");
        assert_eq!(api.get(&format!("{path}1441")).await.0, 400);
    }

    #[tokio::test]
    async fn a_day_of_one_three_quantity_sensor_is_not_truncated() {
        let api = crate::api::testsupport::TestApi::start().await;
        api.with_node().await;
        let now = crate::api::testsupport::base().timestamp_millis();
        let fill = async |from: i64, to: i64| {
            sqlx::query("WITH RECURSIVE n(i) AS (SELECT ?1 UNION ALL SELECT i+1 FROM n WHERE i+1<?2), k(kind,unit) AS (VALUES('soil_moisture','vwc_percent'),('soil_temperature','celsius'),('soil_ec','us_cm'))
                INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id)
                SELECT 'node-01','soil-1','soil-1',kind,1,unit,'ok',?3-i*10000,'b' FROM n,k")
                .bind(from).bind(to).bind(now).execute(api.db.pool()).await.unwrap();
        };
        let path = "/api/v1/nodes/node-01/measurements/history?minutes=1440";
        fill(0, 8640).await;
        let (_, body) = api.get(path).await;
        assert_eq!(body["measurements"].as_array().unwrap().len(), 25_920);
        assert_eq!(body["truncated"], false);
        assert!(body["complete_from"].is_null());
        // Two more sensors exceed the cap. Whole readings remain.
        fill(0, 8640).await;
        let (_, body) = api.get(path).await;
        let rows = body["measurements"].as_array().unwrap();
        assert_eq!(body["truncated"], true);
        assert_eq!(body["complete_from"], rows[0]["received_at"]);
        assert_eq!(rows.len() % 6, 0);
        for kind in ["soil_moisture", "soil_temperature", "soil_ec"] {
            assert_eq!(
                rows.iter().filter(|r| r["kind"] == kind).count(),
                rows.len() / 3
            );
        }
    }

    #[test]
    fn rfc3339_is_utc() {
        assert!(super::timestamp(Some(0)).unwrap().ends_with('Z'));
    }

    #[tokio::test]
    async fn latest_measurements_preserve_typed_stream_identity_and_order() {
        let api = crate::api::testsupport::TestApi::start().await;
        api.with_node().await;
        for (sensor, point, kind, number, boolean, unit) in [
            ("z-leak", "reservoir", "leak_state", None, Some(1_i64), ""),
            (
                "a-soil",
                "pot",
                "soil_moisture",
                Some(20.0),
                None,
                "vwc_percent",
            ),
            (
                "a-soil",
                "pot",
                "soil_moisture",
                Some(21.0),
                None,
                "vwc_percent",
            ),
        ] {
            sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,value_bool,unit,quality,received_at,batch_id,origin) VALUES('node-01',?,?,?,?,?,?,'good',?,?, 'live')")
                .bind(sensor).bind(point).bind(kind).bind(number).bind(boolean).bind(unit)
                .bind(crate::api::testsupport::base().timestamp_millis()).bind(uuid::Uuid::new_v4().to_string())
                .execute(api.db.pool()).await.unwrap();
        }
        let (status, body) = api.get("/api/v1/nodes/node-01/measurements/latest").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        let rows = body["measurements"].as_array().unwrap();
        assert_eq!(rows.len(), 2, "only the latest row of each exact stream");
        assert_eq!(rows[0]["sensor_id"], "a-soil");
        assert_eq!(rows[0]["point"], "pot");
        assert_eq!(rows[0]["kind"], "soil_moisture");
        assert_eq!(rows[0]["value"], 21.0);
        assert_eq!(rows[1]["sensor_id"], "z-leak");
        assert_eq!(rows[1]["value"], true);
    }

    #[tokio::test]
    async fn latest_measurements_distinguish_empty_from_unknown_node() {
        let api = crate::api::testsupport::TestApi::start().await;
        api.with_node().await;
        let (status, body) = api.get("/api/v1/nodes/node-01/measurements/latest").await;
        assert_eq!(status, axum::http::StatusCode::OK);
        assert!(body["measurements"].as_array().unwrap().is_empty());
        let (status, body) = api.get("/api/v1/nodes/unknown/measurements/latest").await;
        assert_eq!(status, axum::http::StatusCode::NOT_FOUND);
        assert_eq!(body["error"]["code"], "node_not_found");
    }
    /// Builds a Node whose sleep announcement was received `age_ms` ago on the
    /// Hub clock, so the derived window is open or closed on purpose.
    async fn sleeping_node(age_ms: i64, wake_interval_seconds: u32) -> rhizo_storage::HubDb {
        use rhizo_mqtt_contract::payload::{NodeStatus, NodeStatusValue, PowerMode, PowerStatus};
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let mut status: rhizo_mqtt_contract::Envelope<NodeStatus> =
            rhizo_mqtt_contract::Envelope::from_json(include_bytes!(
                "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
            ))
            .unwrap();
        status.sequence = Some(status.sequence.unwrap() + 1);
        status.message_id = rhizo_mqtt_contract::MessageId::from_uuid(uuid::Uuid::new_v4());
        status.data.status = NodeStatusValue::Offline;
        status.data.reason = Some("sleeping".into());
        status.data.power = Some(Box::new(PowerStatus {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(wake_interval_seconds),
            // Advisory only, and deliberately absurd: it must extend nothing.
            expected_wake_ms: Some(u64::MAX),
            wake_reason: None,
            battery_mv: None,
            awake_ms: None,
            cycle: None,
        }));
        #[allow(
            clippy::disallowed_methods,
            reason = "test fixture anchored to the host clock the endpoint reads"
        )]
        let received_at = chrono::Utc::now().timestamp_millis() - age_ms;
        rhizo_storage::repo::ingest::persist_status(&db, &status, received_at)
            .await
            .unwrap();
        db
    }

    #[tokio::test]
    async fn battery_state_exposes_expected_wake_without_node_time() {
        let db = sleeping_node(1_000, 900).await;
        let value = super::one(&db, "node-01").await.unwrap().unwrap();
        assert_eq!(value["connectivity"], "sleeping");
        assert_eq!(value["power_mode"], "battery");
        assert_eq!(value["wake_interval_seconds"], 900);
        assert!(
            value["expected_wake_at"].is_string(),
            "an open window must publish its Hub-computed wake instant"
        );
        assert_eq!(value["missed_wake_count"], 0);
    }

    /// SAFETY-021 read-side, and the negative control for the field above: the
    /// row still says `sleeping` and the liveness timer has never run, yet the
    /// endpoint must report `isolated` and must not advertise a wake instant.
    #[tokio::test]
    async fn safety_021_an_overdue_sleeper_reports_isolated_with_no_expected_wake() {
        // 900 s window, so `overdue_at` is 1800 s after receipt.
        let db = sleeping_node(1_801_000, 900).await;
        assert_eq!(
            sqlx::query_scalar::<_, String>("SELECT connectivity_mode FROM nodes")
                .fetch_one(db.pool())
                .await
                .unwrap(),
            "sleeping",
            "the stored projection is deliberately left untouched by this test"
        );
        let value = super::one(&db, "node-01").await.unwrap().unwrap();
        assert_eq!(value["connectivity"], "isolated");
        assert_eq!(
            value["expected_wake_at"],
            serde_json::Value::Null,
            "a missed wake is not an expected one"
        );
    }

    /// ADR-005 names the kind `node.capabilities`. The Hub emitted
    /// `node.capabilities_changed`, which the cloud does not recognise - every
    /// capability change would have been ledgered and then rejected for
    /// projection, silently, because a rejected event is quarantined at the Hub
    /// rather than raised. This asserts the wire name, not a Rust constant.
    #[tokio::test]
    async fn a_capability_change_emits_the_adr_005_kind() {
        use rhizo_mqtt_contract::payload::NodeStatus;
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        rhizo_storage::repo::outbox::configure(&db, true, 500_000)
            .await
            .unwrap();
        let first: rhizo_mqtt_contract::Envelope<NodeStatus> =
            rhizo_mqtt_contract::Envelope::from_json(include_bytes!(
                "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
            ))
            .unwrap();
        rhizo_storage::repo::ingest::persist_status(&db, &first, 1_000)
            .await
            .unwrap();

        // A reboot that comes back declaring fewer sensors. Only a reboot can
        // change capabilities, which is why the boot id has to move too.
        let mut second = first.clone();
        second.message_id = rhizo_mqtt_contract::MessageId::from_uuid(uuid::Uuid::new_v4());
        second.sequence = Some(second.sequence.unwrap() + 1);
        second.boot_id = Some(rhizo_mqtt_contract::BootId::from_uuid(uuid::Uuid::new_v4()));
        second.data.capabilities.sensors.pop();
        rhizo_storage::repo::ingest::persist_status(&db, &second, 2_000)
            .await
            .unwrap();

        let kinds: Vec<String> = sqlx::query_scalar(
            "SELECT kind FROM pending_cloud_events ORDER BY created_at,event_id",
        )
        .fetch_all(db.pool())
        .await
        .unwrap();
        assert!(
            kinds.iter().any(|k| k == "node.capabilities"),
            "kinds were {kinds:?}"
        );
        assert!(
            !kinds.iter().any(|k| k == "node.capabilities_changed"),
            "the pre-correction name must not survive; kinds were {kinds:?}"
        );
        // The Hub's own Node-event vocabulary is a different, local one and
        // is deliberately untouched by the rename.
        let local: Vec<String> =
            sqlx::query_scalar("SELECT kind FROM node_events ORDER BY occurred_at,kind")
                .fetch_all(db.pool())
                .await
                .unwrap();
        assert!(
            local.iter().any(|k| k == "capabilities_changed"),
            "node_events were {local:?}"
        );
    }

    /// An always-on Node never carries a wake instant, whatever else is in the
    /// row -- the second negative control for the same field.
    #[tokio::test]
    async fn an_always_on_node_publishes_no_expected_wake() {
        let db = rhizo_storage::HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let status: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeStatus> =
            rhizo_mqtt_contract::Envelope::from_json(include_bytes!(
                "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
            ))
            .unwrap();
        rhizo_storage::repo::ingest::persist_status(&db, &status, 1_000)
            .await
            .unwrap();
        let value = super::one(&db, "node-01").await.unwrap().unwrap();
        assert_eq!(value["connectivity"], "connected");
        assert_eq!(value["power_mode"], "always_on");
        assert_eq!(value["expected_wake_at"], serde_json::Value::Null);
        assert_eq!(value["wake_interval_seconds"], serde_json::Value::Null);
    }
}

#[cfg(test)]
mod kind_tests {
    /// MOD-05: the registry names every contract kind once, with its unit and
    /// role, so the UI needs no list of its own; scale diagnostics are advisory.
    #[tokio::test]
    async fn the_registry_lists_every_known_kind() {
        let api = crate::api::testsupport::TestApi::start().await;
        let (_, v) = api.get("/api/v1/nodes").await;
        let kinds = v["measurement_kinds"].as_array().unwrap();
        assert_eq!(kinds.len(), rhizo_mqtt_contract::payload::KNOWN_KINDS.len());
        let find = |k: &str| kinds.iter().find(|e| e["kind"] == k).unwrap().clone();
        assert_eq!(find("ppfd")["unit"], "umol_m2_s");
        assert_eq!(find("leak_state")["class"], "boolean");
        assert_eq!(find("leak_state")["role"], "safety_input");
        assert_eq!(find("soil_moisture")["role"], "control");
        assert_eq!(find("scale_raw")["role"], "advisory");
    }
}
