//! The Node timeline, and the annotations a person can write on it.
//!
//! A timeline merges three records without mixing them up. Pump runs come from
//! the command ledger, Node events from the event log, and annotations from
//! their own table. Only annotations can be written here. No route in this file
//! reaches a command, a pump, a measurement or a Node.
#![allow(missing_docs)]
use super::ApiState;
use super::series::{Window, csv_text, invalid_range, recorded_events};
use super::support::{error, storage_error, timestamp};
use crate::event_types;
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use rhizo_storage::repo::annotation::{self, Annotation, Change, Content, PumpRun};
use serde::Deserialize;
use serde_json::{Value, json};
use std::sync::Arc;

/// Per source and request. The newest are kept.
const LIMIT: i64 = 500;
const EXPORT_LIMIT: i64 = 5000;
const DAY_MS: i64 = 86_400_000;
const MAX_NOTE_CHARS: usize = 1000;
/// 2020-01-01. Earlier times are typing errors, not history.
const EARLIEST: i64 = 1_577_836_800_000;

/// Boxed, because a response is large and refusals are rare.
type Refusal = Box<Response>;

fn text(at: i64) -> Value {
    timestamp(at).into()
}

/// One pump run as the hardware reported it.
///
/// The Node reports a run when it is over and sends no start time, so the
/// start is worked out from the run time and kept inside the period in which the
/// command was valid. `time_basis` and `uncertainty_ms` say so.
fn pump_item(run: &PumpRun) -> Value {
    if run.mode == "detected" {
        return detected_item(run);
    }
    let report: Value = run
        .report_json
        .as_deref()
        .and_then(|text| serde_json::from_str(text).ok())
        .unwrap_or_default();
    let status = report["status"].as_str().unwrap_or("completed");
    let completed = run.offline || status == "completed";
    let calibration = run.command_kind.as_deref() == Some("calibrate");
    let (category, origin) = match run.mode.as_str() {
        _ if calibration => ("other", "user"),
        _ if run.offline => ("automatic_watering", "offline_automation"),
        "automatic" => ("automatic_watering", "hub_automation"),
        "manual" | "recommended" => ("manual_watering", "user"),
        // A mode this version does not know is not guessed at.
        _ => ("other", "unknown"),
    };
    let duration = report["duration_ms"].as_i64().filter(|ms| *ms > 0);
    let sent = run.sent_at.unwrap_or(run.reported_at).min(run.reported_at);
    let latest = run.expires_at.unwrap_or(run.reported_at).max(sent);
    let (start, end, basis, uncertainty) = if run.offline {
        let start = run.reported_at - duration.unwrap_or(0);
        let basis = if run.replayed_at == Some(run.reported_at) {
            // The Node had no clock, so only the reconnect time is known.
            "reconnect_time"
        } else {
            "node_clock"
        };
        (start, duration.map(|_| run.reported_at), basis, 0)
    } else if completed {
        let start = (run.reported_at - duration.unwrap_or(0)).clamp(sent, latest);
        (
            start,
            duration.map(|ms| start + ms),
            "result_receipt",
            start - sent,
        )
    } else {
        let latest = latest.min(run.reported_at);
        (sent, None, "command_sent", latest - sent)
    };
    json!({
        "id":format!("pump:{}", run.id), "source":"pump_ledger", "category":category,
        "type":if calibration { "pump_calibration" } else { "pump_run" },
        "origin":origin,
        "verification":match (completed, report.is_null()) {
            (true, false) => "node_confirmed",
            // A ledger row without the Node's own report.
            (true, true) => "recorded",
            (false, _) => "interrupted",
        },
        "start":text(start), "end":end.map(text), "duration_ms":duration,
        "time_basis":basis, "uncertainty_ms":(uncertainty > 0).then_some(uncertainty),
        "volume_ml":run.delivered_ml.or(report["delivered_ml"].as_f64()),
        "requested_ml":run.requested_ml,
        "detail":match run.mode.as_str() {
            "recommended" => Some("User accepted a recommendation"),
            _ if !completed => Some("The run was cut short. The amount is unknown."),
            _ => None,
        },
        "command_id":run.command_id, "plant_id":run.plant_id, "sensor_id":null, "point":null,
        "note":null, "editable":false, "reviewable":false,
    })
}

/// A watering that the plant loop inferred from a sensor (M5-007). It sits in
/// the watering ledger because it starts a cooldown, but no pump ran, so it is a
/// suspicion like any other and never a confirmed run.
fn detected_item(run: &PumpRun) -> Value {
    json!({
        "id":format!("ledger:{}", run.id), "source":"watering_ledger",
        "category":"suspected_watering", "type":"suspected_watering",
        "origin":"detector", "verification":"suspected",
        "start":text(run.reported_at), "end":null, "duration_ms":null,
        "time_basis":"sensor_data", "uncertainty_ms":null,
        "volume_ml":run.delivered_ml, "requested_ml":null,
        "detail":if run.delivered_ml.is_some() {
            "Inferred by the plant loop. The amount is an estimate. Kept for the watering cooldown"
        } else {
            "Inferred by the plant loop. Kept for the watering cooldown"
        },
        "command_id":null, "plant_id":run.plant_id, "sensor_id":null, "point":null,
        "note":null, "editable":false, "reviewable":false,
    })
}

fn annotation_item(row: &Annotation) -> Value {
    let c = &row.content;
    let detector = row.origin == "detector";
    // An id from a newer version keeps its data and shows under its own name.
    let kind = event_types::find(&c.event_type);
    let details: Option<Value> = c
        .details_json
        .as_deref()
        .and_then(|d| serde_json::from_str(d).ok());
    json!({
        "id":row.annotation_id, "source":"annotation",
        "category":kind.map_or("other", |t| t.category),
        "label":kind.map_or(c.event_type.as_str(), |t| t.label), "icon":kind.map_or("marker", |t| t.icon),
        "details_text":details.as_ref().zip(kind).map(|(d, t)| t.describe(d)), "details":details,
        "type":c.event_type, "origin":row.origin, "verification":c.verification,
        "start":text(c.started_at), "end":c.ended_at.map(text),
        "duration_ms":c.ended_at.map(|end| end - c.started_at),
        "time_basis":if detector { "sensor_data" } else { "user" },
        "uncertainty_ms":c.uncertainty_ms, "volume_ml":c.volume_ml, "requested_ml":null,
        "detail":null, "command_id":null, "plant_id":c.plant_id,
        "sensor_id":c.sensor.as_ref().map(|s| &s.0), "point":c.sensor.as_ref().map(|s| &s.1),
        "note":c.note, "editable":row.origin == "user", "reviewable":detector,
        "evidence":row.evidence_json.as_deref().and_then(|e| serde_json::from_str::<Value>(e).ok()),
        "revision":row.revision, "created_at":text(row.created_at), "updated_at":text(row.updated_at),
    })
}

async fn known(state: &ApiState, id: &str) -> Result<(), Refusal> {
    match rhizo_storage::repo::query::telemetry_interval_seconds(&state.db, id).await {
        Ok(Some(_)) => Ok(()),
        Ok(None) => Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "node_not_found",
            "unknown Node",
        ))),
        Err(_) => Err(Box::new(storage_error())),
    }
}

/// Kinds a light run belongs on: light, lamp output and lamp power charts.
const LIGHT_QUANTITIES: [&str; 6] = [
    "ppfd",
    "illuminance",
    "light_output",
    "load_power",
    "load_current",
    "load_voltage",
];

/// The grow-light runs of a Node from the Hub's switch log, as timeline
/// items: one band per run at its commanded level.
async fn light_runs(
    state: &ApiState,
    node: &str,
    (start, end): (i64, i64),
    limit: i64,
) -> Result<Vec<Value>, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let channels: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT actuator_id FROM light_switch_log WHERE node_id=? AND at<=? ORDER BY actuator_id",
    )
    .bind(node)
    .bind(end)
    .fetch_all(state.db.pool())
    .await?;
    let mut items = Vec::new();
    for actuator in channels {
        let name: Option<String> = sqlx::query_scalar(
            "SELECT e.name FROM grow_lights g JOIN equipment e ON e.equipment_id=g.equipment_id WHERE g.node_id=? AND g.actuator_id=?",
        )
        .bind(node)
        .bind(&actuator)
        .fetch_optional(state.db.pool())
        .await?;
        let Ok(changes) = crate::grow_lights::changes(&state.db, node, &actuator, start).await
        else {
            continue;
        };
        let sources: Vec<(i64, String)> = sqlx::query_as(
            "SELECT at, source FROM light_switch_log WHERE node_id=? AND actuator_id=? AND at>=? AND at<=? ORDER BY at",
        )
        .bind(node)
        .bind(&actuator)
        .bind(start)
        .bind(end)
        .fetch_all(state.db.pool())
        .await?;
        for run in rhizo_domain::lighting::intervals(&changes, end.min(now)) {
            let source = sources
                .iter()
                .find(|(at, _)| *at == run.start_ms)
                .map_or("schedule", |(_, s)| s.as_str());
            let origin = if source == "manual" {
                "user"
            } else {
                "hub_automation"
            };
            let open = run.end_ms >= now;
            items.push(json!({
                "id": format!("light-{node}-{actuator}-{}", run.start_ms), "source": "light_run",
                "category": crate::event_types::LIGHTING, "type": "light_run",
                "label": "Grow light on", "icon": "light",
                "start": text(run.start_ms), "end": (!open).then(|| text(run.end_ms)),
                "duration_ms": run.end_ms - run.start_ms,
                "time_basis": "command_sent", "origin": origin, "verification": "recorded",
                "quantities": LIGHT_QUANTITIES,
                // Output and power charts are per lamp: only this lamp's runs.
                "point": actuator,
                "detail": format!("{} · {} %", name.as_deref().unwrap_or(&actuator), run.level),
                "details": {"actuator_id": actuator, "level": run.level, "source": source, "name": name},
                "editable": false, "reviewable": false,
            }));
            if items.len() as i64 >= limit {
                return Ok(items);
            }
        }
    }
    Ok(items)
}

/// Kinds a rain period belongs on: moisture charts and the gauge's own.
const RAIN_QUANTITIES: [&str; 3] = ["soil_moisture", "rainfall_total", "rain_tips"];

/// Rain periods for a Node's charts: from gauges on this Node and from the
/// gauges its plants follow (PRD 190). The gauge only knows its tips, so a
/// period runs from the first tip of a rain to its last.
async fn rain_periods(
    state: &ApiState,
    node: &str,
    (start, end): (i64, i64),
) -> Result<Vec<Value>, sqlx::Error> {
    let gauges: Vec<(String, String, String)> = sqlx::query_as(
        "SELECT DISTINCT node_id, sensor_id, point FROM measurements
           WHERE node_id=?1 AND kind='rainfall_total' AND sensor_id IS NOT NULL AND received_at BETWEEN ?2 AND ?3
         UNION
         SELECT DISTINCT pr.gauge_node_id, pr.gauge_sensor_id, coalesce(pr.gauge_point,'rain') FROM plant_rain pr
           JOIN sensor_bindings b ON b.plant_id=pr.plant_id
           WHERE b.node_id=?1 AND pr.gauge_node_id IS NOT NULL",
    )
    .bind(node)
    .bind(start - 86_400_000)
    .bind(end)
    .fetch_all(state.db.pool())
    .await?;
    let settings = rhizo_domain::rain::RainSettings::default();
    let mut items = Vec::new();
    for (gauge_node, sensor, point) in gauges {
        let gauge = crate::rain::Gauge {
            node_id: gauge_node,
            sensor_id: sensor,
            point,
        };
        let readings =
            crate::rain::readings(&state.db, &gauge, start - settings.rain_gap_ms).await?;
        let readings: Vec<_> = readings.into_iter().filter(|r| r.at_ms <= end).collect();
        for (from, to, mm) in rhizo_domain::rain::periods(&readings, &settings) {
            if to < start {
                continue;
            }
            items.push(json!({
                "id": format!("rain-{}-{}-{from}", gauge.node_id, gauge.sensor_id), "source": "rain_gauge",
                "category": "weather", "type": "rain_period", "label": "Rain", "icon": "rain",
                "start": text(from), "end": text(to.max(from + 60_000)), "duration_ms": to - from,
                "time_basis": "sensor_data", "origin": "node_event", "verification": "recorded",
                "quantities": RAIN_QUANTITIES,
                "detail": format!("{mm:.1} mm"),
                "details": {"node_id": gauge.node_id, "sensor_id": gauge.sensor_id, "mm": mm},
                "editable": false, "reviewable": false,
            }));
        }
    }
    Ok(items)
}

/// Annotations, pump runs and light runs, oldest first, and whether any were
/// left out.
async fn collect(
    state: &ApiState,
    id: &str,
    window: (i64, i64),
    limit: i64,
) -> Result<(Vec<Value>, bool), rhizo_storage::StorageError> {
    let notes = annotation::in_window(&state.db, id, window, limit + 1).await?;
    let runs = annotation::pump_runs(&state.db, id, window, limit + 1).await?;
    let lights = light_runs(state, id, window, limit + 1)
        .await
        .map_err(|e| rhizo_storage::StorageError::Database(e.to_string()))?;
    let rain = rain_periods(state, id, window)
        .await
        .map_err(|e| rhizo_storage::StorageError::Database(e.to_string()))?;
    let cut = notes
        .len()
        .max(runs.len())
        .max(lights.len())
        .max(rain.len()) as i64
        > limit;
    let keep = limit as usize;
    let mut items: Vec<_> = notes.iter().take(keep).map(annotation_item).collect();
    items.extend(runs.iter().take(keep).map(pump_item));
    items.extend(lights.into_iter().take(keep));
    items.extend(rain.into_iter().take(keep));
    // One timestamp format with a fixed width, so text order is time order.
    items.sort_by(|a, b| a["start"].as_str().cmp(&b["start"].as_str()));
    Ok((items, cut))
}

/// `GET /nodes/{id}/timeline`. Node events are in `measurements/series`.
pub async fn timeline(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let Some(range) = window.resolve(now) else {
        return invalid_range();
    };
    if let Err(response) = known(&state, &id).await {
        return *response;
    }
    match collect(&state, &id, range, LIMIT).await {
        Ok((items, truncated)) => Json(json!({
            "as_of":text(now), "start":text(range.0), "end":text(range.1),
            "watering_detector":if state.detect_watering { "on" } else { "off" },
            "truncated":truncated, "items":items,
        }))
        .into_response(),
        Err(_) => storage_error(),
    }
}

const COLUMNS: [&str; 17] = [
    "start",
    "end",
    "duration_ms",
    "uncertainty_ms",
    "time_basis",
    "category",
    "type",
    "origin",
    "verification",
    "volume_ml",
    "requested_ml",
    "plant_id",
    "sensor_id",
    "point",
    "note",
    "detail",
    "details",
];

/// `GET /nodes/{id}/timeline/export`: the timeline and the recorded Node
/// events as one CSV file.
pub async fn export(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(window): Query<Window>,
) -> Response {
    let Some(range) = window.resolve(state.clock.now().timestamp_millis()) else {
        return invalid_range();
    };
    if let Err(response) = known(&state, &id).await {
        return *response;
    }
    let Ok((mut items, cut)) = collect(&state, &id, range, EXPORT_LIMIT).await else {
        return storage_error();
    };
    let Ok(events) = recorded_events(state.db.pool(), &id, range, EXPORT_LIMIT, None).await else {
        return storage_error();
    };
    if cut || !events["complete_from"].is_null() {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "range_too_dense",
            "too many events in this range, choose a shorter one",
        );
    }
    for e in events["items"].as_array().into_iter().flatten() {
        items.push(json!({
            "id":null, "start":e["t"].as_i64().map(text), "category":e["category"],
            "type":if e["type"].is_null() { &e["kind"] } else { &e["type"] },
            "origin":"node_event", "verification":"recorded", "time_basis":"hub_clock",
            "detail":e["detail"].as_object().map(|_| e["detail"].to_string()),
        }));
    }
    items.sort_by(|a, b| a["start"].as_str().cmp(&b["start"].as_str()));
    let field = |v: &Value| match v {
        Value::Null => String::new(),
        Value::String(s) => csv_text(s),
        Value::Object(_) => csv_text(&v.to_string()),
        other => other.to_string(),
    };
    let mut csv = format!("node_id,{},id\r\n", COLUMNS.join(","));
    for item in &items {
        csv.push_str(&csv_text(&id));
        for column in COLUMNS.iter().chain(&["id"]) {
            csv.push(',');
            csv.push_str(&field(&item[*column]));
        }
        csv.push_str("\r\n");
    }
    (
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=\"rhizo-events.csv\"",
            ),
            (header::CACHE_CONTROL, "no-store"),
        ],
        csv,
    )
        .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Draft {
    /// Chosen by the client, so a repeated request stores one event.
    id: Option<String>,
    /// The revision being replaced. Only for `PUT`.
    revision: Option<i64>,
    /// Rejects a suspected event. Only for `PUT` on a detector event.
    #[serde(default)]
    dismissed: bool,
    #[serde(rename = "type")]
    kind: String,
    start: String,
    end: Option<String>,
    uncertainty_seconds: Option<i64>,
    volume_ml: Option<f64>,
    note: Option<String>,
    details: Option<serde_json::Map<String, Value>>,
    plant_id: Option<String>,
    sensor_id: Option<String>,
    point: Option<String>,
}

fn invalid(message: &str) -> Response {
    error(
        StatusCode::UNPROCESSABLE_ENTITY,
        "invalid_annotation",
        message,
    )
}

impl Draft {
    /// Checks everything a person can enter. `verification` comes from the
    /// caller, never from the request.
    async fn content(
        self,
        state: &ApiState,
        node: &str,
        verification: &str,
    ) -> Result<Content, Refusal> {
        let parse = |text: &str| {
            chrono::DateTime::parse_from_rfc3339(text)
                .map(|t| t.timestamp_millis())
                .map_err(|_| Box::new(invalid("times must be RFC 3339")))
        };
        let Some(kind) = event_types::find(&self.kind).filter(|t| t.recordable) else {
            return Err(Box::new(invalid(
                "this event type cannot be recorded by hand. Pump runs come from the Node",
            )));
        };
        let details = match self.details.map(|d| kind.check(d)).transpose() {
            Ok(details) => details.flatten(),
            Err(message) => return Err(Box::new(invalid(&message))),
        };
        let started_at = parse(&self.start)?;
        let ended_at = self.end.as_deref().map(parse).transpose()?;
        let now = state.clock.now().timestamp_millis();
        if started_at < EARLIEST || started_at > now + 60_000 {
            return Err(Box::new(invalid("the start must be between 2020 and now")));
        }
        if ended_at.is_some_and(|end| end <= started_at || end - started_at > 7 * DAY_MS) {
            return Err(Box::new(invalid(
                "the end must be after the start, by at most 7 days",
            )));
        }
        if ended_at.is_some_and(|end| end > now + 60_000) {
            return Err(Box::new(invalid("the end must not be in the future")));
        }
        let uncertainty_ms = match self.uncertainty_seconds {
            None | Some(0) => None,
            Some(s) if (1..=7 * 86_400).contains(&s) => Some(s * 1000),
            Some(_) => return Err(Box::new(invalid("a time can be off by at most 7 days"))),
        };
        if let Some(ml) = self.volume_ml {
            if !kind.volume {
                return Err(Box::new(invalid("only a watering has a water amount")));
            }
            if !(ml > 0. && ml <= 100_000.) {
                return Err(Box::new(invalid(
                    "the amount must be above 0 and at most 100000 mL",
                )));
            }
        }
        let note = self
            .note
            .map(|n| n.trim().to_owned())
            .filter(|n| !n.is_empty());
        if note
            .as_ref()
            .is_some_and(|n| n.chars().count() > MAX_NOTE_CHARS)
        {
            return Err(Box::new(invalid("a note can have at most 1000 characters")));
        }
        if kind.needs_note && note.is_none() {
            return Err(Box::new(invalid("a custom note needs text")));
        }
        let sensor = match (self.sensor_id, self.point) {
            (None, None) => None,
            (Some(sensor), Some(point)) => {
                match annotation::sensor_known(&state.db, node, &sensor, &point).await {
                    Ok(true) => Some((sensor, point)),
                    Ok(false) => return Err(Box::new(invalid("this Node has no such sensor"))),
                    Err(_) => return Err(Box::new(storage_error())),
                }
            }
            _ => return Err(Box::new(invalid("sensor_id and point belong together"))),
        };
        let plant_id = match self.plant_id {
            Some(id) => match rhizo_storage::repo::plant::get(&state.db, &id).await {
                Ok(Some(_)) => Some(id),
                Ok(None) => return Err(Box::new(invalid("unknown plant"))),
                Err(_) => return Err(Box::new(storage_error())),
            },
            // Optional: the M10 bench has a probe and no plant.
            None => annotation::bound_plant(&state.db, node, sensor.as_ref().map(|s| &*s.0))
                .await
                .map_err(|_| Box::new(storage_error()))?,
        };
        Ok(Content {
            event_type: self.kind,
            verification: verification.into(),
            plant_id,
            sensor,
            started_at,
            ended_at,
            uncertainty_ms,
            volume_ml: self.volume_ml,
            note,
            details_json: details.map(|d| d.to_string()),
        })
    }
}

/// `POST /nodes/{id}/annotations`.
pub async fn create(
    State(state): State<ApiState>,
    Path(node): Path<String>,
    Json(draft): Json<Draft>,
) -> Response {
    if let Err(response) = known(&state, &node).await {
        return *response;
    }
    if draft.revision.is_some() || draft.dismissed {
        return invalid("a new event has no revision and cannot be dismissed");
    }
    let id = match draft.id.as_deref().map(uuid::Uuid::parse_str) {
        None => uuid::Uuid::now_v7(),
        Some(Ok(id)) => id,
        Some(Err(_)) => return invalid("id must be a UUID"),
    }
    .to_string();
    let content = match draft.content(&state, &node, "user_reported").await {
        Ok(content) => content,
        Err(response) => return *response,
    };
    let now = state.clock.now().timestamp_millis();
    let Ok(new) = annotation::create(&state.db, &id, &node, &content, None, now).await else {
        return storage_error();
    };
    match annotation::get(&state.db, &node, &id).await {
        // The same request again. Anything else under this id is a clash.
        Ok(Some(row)) if new || row.content == content => {
            let status = if new {
                StatusCode::CREATED
            } else {
                StatusCode::OK
            };
            (status, Json(annotation_item(&row))).into_response()
        }
        Ok(_) => error(
            StatusCode::CONFLICT,
            "id_in_use",
            "another event has this id",
        ),
        Err(_) => storage_error(),
    }
}

async fn find(state: &ApiState, node: &str, id: &str) -> Result<Annotation, Refusal> {
    // Pump runs and Node events have ids in the timeline, but no editor.
    if id.contains(':') {
        return Err(Box::new(error(
            StatusCode::FORBIDDEN,
            "event_immutable",
            "recorded hardware events cannot be changed",
        )));
    }
    match annotation::get(&state.db, node, id).await {
        Ok(Some(row)) => Ok(row),
        Ok(None) => Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "annotation_not_found",
            "unknown event",
        ))),
        Err(_) => Err(Box::new(storage_error())),
    }
}

fn changed(result: Result<Change, rhizo_storage::StorageError>) -> Result<Annotation, Refusal> {
    match result {
        Ok(Change::Saved(row)) => Ok(row),
        Ok(Change::Conflict(_)) => Err(Box::new(error(
            StatusCode::CONFLICT,
            "revision_conflict",
            "this event was changed in the meantime",
        ))),
        Ok(Change::NotFound) => Err(Box::new(error(
            StatusCode::NOT_FOUND,
            "annotation_not_found",
            "unknown event",
        ))),
        Err(_) => Err(Box::new(storage_error())),
    }
}

/// `GET /nodes/{id}/annotations/{annotation_id}`, with its change history.
pub async fn get(
    State(state): State<ApiState>,
    Path((node, id)): Path<(String, String)>,
) -> Response {
    let row = match find(&state, &node, &id).await {
        Ok(row) => row,
        Err(response) => return *response,
    };
    let Ok(history) = annotation::revisions(&state.db, &id).await else {
        return storage_error();
    };
    let mut item = annotation_item(&row);
    item["history"] = history
        .iter()
        .map(|r| {
            json!({
                "revision":r.revision, "action":r.action, "at":text(r.at),
                "content":serde_json::from_str::<Value>(&r.snapshot_json).ok(),
            })
        })
        .collect();
    Json(item).into_response()
}

/// `PUT /nodes/{id}/annotations/{annotation_id}`: edits a user's own event,
/// or records the user's verdict on a suspected one.
pub async fn put(
    State(state): State<ApiState>,
    Path((node, id)): Path<(String, String)>,
    Json(draft): Json<Draft>,
) -> Response {
    let row = match find(&state, &node, &id).await {
        Ok(row) => row,
        Err(response) => return *response,
    };
    let Some(revision) = draft.revision else {
        return invalid("revision is required");
    };
    let detector = row.origin == "detector";
    let (content, action) = if detector && draft.kind == "suspected_watering" {
        // What was detected stays as it was. Only the verdict changes.
        let (verification, action) = if draft.dismissed {
            ("dismissed", "dismissed")
        } else {
            ("suspected", "reopened")
        };
        let content = match original(&row) {
            Some(content) => Content {
                verification: verification.into(),
                ..content
            },
            None => return storage_error(),
        };
        (content, action)
    } else if draft.dismissed {
        return invalid("only a suspected event can be dismissed");
    } else {
        let (verification, action) = match (detector, row.content.verification.as_str()) {
            (false, _) => ("user_reported", "updated"),
            (true, "user_confirmed") => ("user_confirmed", "updated"),
            (true, _) => ("user_confirmed", "confirmed"),
        };
        match draft.content(&state, &node, verification).await {
            Ok(content) => (content, action),
            Err(response) => return *response,
        }
    };
    let now = state.clock.now().timestamp_millis();
    let result =
        annotation::change(&state.db, &node, &id, revision, Some(&content), action, now).await;
    match changed(result) {
        Ok(row) => Json(annotation_item(&row)).into_response(),
        Err(response) => *response,
    }
}

/// A suspected event as the detector wrote it, whatever was entered since.
fn original(row: &Annotation) -> Option<Content> {
    let evidence: Value = serde_json::from_str(row.evidence_json.as_deref()?).ok()?;
    Some(Content {
        event_type: "suspected_watering".into(),
        verification: "suspected".into(),
        plant_id: row.content.plant_id.clone(),
        sensor: Some((
            evidence["sensor_id"].as_str()?.into(),
            evidence["point"].as_str()?.into(),
        )),
        started_at: evidence["onset_ms"].as_i64()?,
        ended_at: None,
        uncertainty_ms: evidence["uncertainty_ms"].as_i64(),
        volume_ml: None,
        note: None,
        details_json: None,
    })
}

#[derive(Deserialize)]
pub struct Expected {
    revision: i64,
}

/// `DELETE /nodes/{id}/annotations/{annotation_id}?revision=N`. Only for a
/// user's own event. The history keeps it.
pub async fn delete(
    State(state): State<ApiState>,
    Path((node, id)): Path<(String, String)>,
    Query(expected): Query<Expected>,
) -> Response {
    match find(&state, &node, &id).await {
        Ok(row) if row.origin == "detector" => {
            return error(
                StatusCode::FORBIDDEN,
                "event_immutable",
                "a suspected event can be dismissed, not deleted",
            );
        }
        Ok(_) => {}
        Err(response) => return *response,
    }
    let now = state.clock.now().timestamp_millis();
    let result = annotation::change(
        &state.db,
        &node,
        &id,
        expected.revision,
        None,
        "deleted",
        now,
    )
    .await;
    match changed(result) {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(response) => *response,
    }
}

/// `GET /event-types`: what can be recorded, with names, icons and details.
pub async fn types() -> Response {
    Json(event_types::to_json()).into_response()
}

/// Answers the browser's preflight. The CORS layer adds the allowed origin, so
/// an origin outside the allowlist still fails.
pub async fn preflight() -> Response {
    (
        StatusCode::NO_CONTENT,
        [
            (
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                "content-type, idempotency-key",
            ),
            (header::VARY, "origin"),
        ],
    )
        .into_response()
}

/// Whether a browser page from `origin` may write. A page served by this host
/// may, if the host is an address or localhost: a rebound DNS name is neither.
fn may_write(headers: &HeaderMap, allowed: &[String]) -> bool {
    let Some(origin) = headers.get(header::ORIGIN) else {
        return true;
    };
    let Ok(origin) = origin.to_str() else {
        return false;
    };
    if allowed.iter().any(|o| o == origin) {
        return true;
    }
    let host = headers.get(header::HOST).and_then(|h| h.to_str().ok());
    let Some(host) = host.filter(|h| origin == format!("http://{h}")) else {
        return false;
    };
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    name == "localhost"
        || name
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .is_ok()
}

/// Refuses writes from pages of other sites. This API has no login, so a page
/// the user merely visits must not be able to use it.
pub async fn guard_origin(
    State(allowed): State<Arc<Vec<String>>>,
    request: axum::extract::Request,
    next: Next,
) -> Response {
    // Stopping a pump is allowed from anywhere: it can only end a run.
    let free = super::audit::reads(request.method()) || super::audit::is_stop(request.uri().path());
    if free || may_write(request.headers(), &allowed) {
        next.run(request).await
    } else {
        error(
            StatusCode::FORBIDDEN,
            "origin_not_allowed",
            "this page may not change anything here",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::{TestApi, base};
    use axum::{body::Body, http::Request};

    const NODE: &str = "/api/v1/nodes/node-01";

    async fn api() -> TestApi {
        let api = TestApi::start().await;
        api.with_node().await;
        api
    }

    fn at(minutes_ago: i64) -> String {
        let at = base().timestamp_millis() - minutes_ago * 60_000;
        timestamp(at).unwrap().as_str().unwrap().to_owned()
    }

    fn watering(minutes_ago: i64) -> Value {
        json!({"type":"external_watering","start":at(minutes_ago),"volume_ml":250.0})
    }

    async fn items(api: &TestApi, minutes: i64) -> Vec<Value> {
        let (status, body) = api.get(&format!("{NODE}/timeline?minutes={minutes}")).await;
        assert_eq!(status, 200, "{body}");
        body["items"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn a_backdated_watering_can_be_recorded_edited_and_deleted() {
        let api = api().await;
        let url = format!("{NODE}/annotations");
        let mut draft = watering(3 * 1440);
        draft["uncertainty_seconds"] = 7200.into();
        draft["id"] = "018f0000-0000-7000-8000-000000000001".into();
        let (status, made) = api.json("POST", &url, draft.clone()).await;
        assert_eq!(status, 201, "{made}");
        assert_eq!(made["category"], "external_watering");
        assert_eq!(made["origin"], "user");
        assert_eq!(made["verification"], "user_reported");
        assert_eq!(made["uncertainty_ms"], 7_200_000);
        // A retry of the same request is the same event.
        assert_eq!(api.json("POST", &url, draft.clone()).await.0, 200);
        draft["volume_ml"] = 1.into();
        assert_eq!(api.json("POST", &url, draft).await.0, 409);
        assert!(items(&api, 1440).await.is_empty());
        assert_eq!(items(&api, 4 * 1440).await.len(), 1);

        let one = format!("{url}/{}", made["id"].as_str().unwrap());
        let mut edit = watering(2 * 1440);
        edit["note"] = "  balcony  ".into();
        edit["end"] = at(2 * 1440 - 5).into();
        assert_eq!(api.json("PUT", &one, edit.clone()).await.0, 422);
        edit["revision"] = 1.into();
        let (status, edited) = api.json("PUT", &one, edit.clone()).await;
        assert_eq!(status, 200, "{edited}");
        assert_eq!(edited["note"], "balcony");
        assert_eq!(edited["duration_ms"], 300_000);
        assert_eq!(edited["revision"], 2);
        assert_eq!(api.json("PUT", &one, edit).await.0, 409, "a stale edit");
        let (_, seen) = api.get(&one).await;
        assert_eq!(seen["history"][1]["action"], "created");
        assert_eq!(seen["history"][1]["content"]["volume_ml"], 250.0);

        let remove = |revision: i64| {
            Request::delete(format!("{one}?revision={revision}"))
                .body(Body::empty())
                .unwrap()
        };
        assert_eq!(api.send(remove(1)).await.0, 409);
        assert_eq!(api.send(remove(2)).await.0, 204);
        assert_eq!(api.get(&one).await.0, 404);
        assert!(items(&api, 4 * 1440).await.is_empty());
        assert_eq!(api.transport.published().len(), 0, "nothing reaches a Node");
    }

    #[tokio::test]
    async fn input_is_checked() {
        let api = api().await;
        for (field, value) in [
            ("type", json!("pump_run")),
            ("type", json!("suspected_watering")),
            ("type", json!("sensor_moved")), // Has a water amount.
            ("start", json!("yesterday")),
            ("start", json!(at(-60))),
            ("start", json!("1999-01-01T00:00:00Z")),
            ("end", json!(at(99))),
            ("end", json!(at(-60))),
            ("volume_ml", json!(0)),
            ("volume_ml", json!(1e9)),
            ("uncertainty_seconds", json!(-5)),
            ("note", json!("x".repeat(1001))),
            ("sensor_id", json!("soil-0")),
            ("plant_id", json!("nobody")),
            ("revision", json!(1)),
            ("dismissed", json!(true)),
            ("id", json!("pump:1")),
            ("type", json!("no_such_type")),
            ("details", json!({"wind_kmh":5})),
            ("details", json!("windy")),
            ("origin", json!("hub_automation")),
            ("verification", json!("node_confirmed")),
        ] {
            let mut draft = watering(30);
            draft[field] = value.clone();
            let (status, _) = api
                .json("POST", &format!("{NODE}/annotations"), draft)
                .await;
            assert_eq!(status, 422, "{field} = {value}");
        }
        let unknown = "/api/v1/nodes/nobody";
        let (status, _) = api
            .json("POST", &format!("{unknown}/annotations"), watering(1))
            .await;
        assert_eq!(status, 404);
        assert_eq!(
            api.get(&format!("{unknown}/timeline?minutes=5")).await.0,
            404
        );
        assert_eq!(api.get(&format!("{NODE}/timeline?minutes=0")).await.0, 400);
        assert!(items(&api, 60).await.is_empty());
    }

    #[tokio::test]
    async fn weather_and_moves_have_names_icons_and_checked_details() {
        let api = api().await;
        let (_, registry) = api.get("/api/v1/event-types").await;
        let types = registry["types"].as_array().unwrap();
        let url = format!("{NODE}/annotations");
        for (kind, category, icon, details, text) in [
            (
                "storm",
                "weather",
                "storm",
                json!({"wind_kmh":90}),
                "Wind: 90 km/h",
            ),
            (
                "rain",
                "weather",
                "rain",
                json!({"rain_mm":4}),
                "Rain: 4 mm",
            ),
            (
                "snow",
                "weather",
                "snow",
                json!({"snow_depth_cm":12.5}),
                "Snow depth: 12.5 cm",
            ),
            (
                "unusual_weather",
                "weather",
                "weather",
                json!({"condition":"frost"}),
                "Condition: Frost",
            ),
            (
                "plant_moved",
                "other",
                "plant_moved",
                json!({"to_location":"balcony"}),
                "To: balcony",
            ),
        ] {
            let listed = types.iter().find(|t| t["id"] == kind).unwrap();
            assert_eq!(listed["recordable"], true);
            let draft = json!({"type":kind,"start":at(30),"details":details});
            let (status, item) = api.json("POST", &url, draft.clone()).await;
            assert_eq!(status, 201, "{item}");
            assert_eq!(item["category"], category);
            assert_eq!(item["icon"], icon);
            assert_eq!(item["label"], listed["label"]);
            assert_eq!(item["details"], details);
            assert_eq!(item["details_text"], json!([text]));
            assert_eq!(item["verification"], "user_reported");
            let mut wet = draft;
            wet["volume_ml"] = 5.into();
            assert_eq!(api.json("POST", &url, wet).await.0, 422, "{kind}");
        }
        let cold = json!({"type":"snow","start":at(30),"details":{"temperature_c":-500}});
        let (status, body) = api.json("POST", &url, cold).await;
        assert_eq!(status, 422);
        assert!(
            body["error"]["message"]
                .as_str()
                .unwrap()
                .contains("between -90 and 60")
        );

        // Written by a later version: kept, listed and named by its id.
        sqlx::query("UPDATE annotations SET event_type='meteor' WHERE event_type='storm'")
            .execute(api.db.pool())
            .await
            .unwrap();
        let all = items(&api, 60).await;
        let newer = all.iter().find(|i| i["type"] == "meteor").unwrap();
        assert_eq!(
            (newer["label"].as_str(), newer["category"].as_str()),
            (Some("meteor"), Some("other"))
        );
        assert_eq!(newer["details"]["wind_kmh"], 90);
    }

    async fn pump(api: &TestApi, id: &str, mode: &str, kind: &str, result: Value) {
        let sent = base().timestamp_millis() - 600_000;
        let pool = api.db.pool();
        sqlx::query("INSERT INTO commands(command_id,node_id,kind,requested_ml,mode,issued_at,expires_at,status,published_at) VALUES(?,'node-01',?,40,?,?,?,'completed',?)")
            .bind(id).bind(kind).bind(mode).bind(sent - 50).bind(sent + 120_000).bind(sent)
            .execute(pool).await.unwrap();
        sqlx::query("INSERT INTO command_results(message_id,command_id,node_id,result_json,received_at) VALUES(?1,?1,'node-01',?2,?3)")
            .bind(id).bind(result.to_string()).bind(sent + 9000)
            .execute(pool).await.unwrap();
        if kind == "water" && result["status"] == "completed" {
            sqlx::query("INSERT INTO watering_events(watering_event_id,node_id,command_id,mode,started_at,completed_at,requested_ml,delivered_ml,status) VALUES('w-'||?1,'node-01',?1,?2,?3,?4,40,38,'completed')")
                .bind(id).bind(mode).bind(sent).bind(sent + 9001)
                .execute(pool).await.unwrap();
        }
    }

    /// The SQL view classifies every event as the timeline and the chart do,
    /// so a query by category or group finds what the dashboard shows.
    #[tokio::test]
    async fn the_category_view_agrees_with_the_timeline() {
        let api = api().await;
        crate::event_types::sync(api.db.pool()).await.unwrap();
        let done = json!({"status":"completed","duration_ms":8000,"delivered_ml":38.0});
        for (id, mode) in [
            ("auto", "automatic"),
            ("hand", "manual"),
            ("advice", "recommended"),
            ("odd", "from_the_future"),
        ] {
            pump(&api, id, mode, "water", done.clone()).await;
        }
        api.json("POST", &format!("{NODE}/annotations"), watering(30))
            .await;
        let storm = json!({"type":"storm","start":at(20),"details":{"wind_kmh":80}});
        api.json("POST", &format!("{NODE}/annotations"), storm)
            .await;
        let at_ms = base().timestamp_millis() - 300_000;
        for (n, kind, detail) in [
            (0, "offline", r#"{"reason":"shutdown"}"#),
            (1, "offline", r#"{"reason":"connection_lost"}"#),
            (2, "node_restart", r#"{"reason":"cold_boot"}"#),
            (3, "reconciling", "null"),
            (4, "sensor_invalid", r#"{"kind":"soil_ec"}"#),
        ] {
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at) VALUES(?,'node-01',?,'info',?,?)")
                .bind(format!("e{n}")).bind(kind).bind(detail).bind(at_ms + n)
                .execute(api.db.pool()).await.unwrap();
        }
        let view: Vec<(String, String, Option<String>, Option<String>)> = sqlx::query_as(
            "SELECT source,stored_kind,category,category_group FROM events_by_category ORDER BY source,started_at,id",
        )
        .fetch_all(api.db.pool())
        .await
        .unwrap();
        let category = |source: &str, kind: &str| {
            view.iter()
                .filter(|(s, k, _, _)| s == source && k == kind)
                .map(|(_, _, c, g)| (c.clone(), g.clone()))
                .collect::<Vec<_>>()
        };
        let some = |c: &str, g: &str| (Some(c.to_owned()), Some(g.to_owned()));
        // Pump runs as the timeline names them.
        let timeline = items(&api, 60).await;
        for (mode, run) in [
            ("automatic", "w-auto"),
            ("manual", "w-hand"),
            ("recommended", "w-advice"),
            ("from_the_future", "w-odd"),
        ] {
            let shown = timeline
                .iter()
                .find(|i| i["id"] == format!("pump:{run}"))
                .map(|i| i["category"].as_str().unwrap().to_owned());
            let stored = category("pump_run", mode);
            assert_eq!(stored.len(), 1, "{mode}");
            assert_eq!(stored[0].0, shown, "{mode}");
        }
        assert_eq!(
            category("pump_run", "automatic"),
            [some("automatic_watering", "watering")]
        );
        assert_eq!(
            category("pump_run", "from_the_future"),
            [some("other", "other")]
        );
        // Annotations by their registry type.
        assert_eq!(
            category("annotation", "external_watering"),
            [some("external_watering", "watering")]
        );
        assert_eq!(
            category("annotation", "storm"),
            [some("weather", "weather")]
        );
        // Node events as the chart types them; internal kinds have none.
        assert_eq!(
            category("node_event", "offline"),
            [some("node_lifecycle", "node"), some("connectivity", "node")],
            "a shutdown first, then a lost connection"
        );
        assert_eq!(
            category("node_event", "node_restart"),
            [some("node_lifecycle", "node")]
        );
        assert_eq!(
            category("node_event", "sensor_invalid"),
            [some("other", "other")]
        );
        assert_eq!(category("node_event", "reconciling"), [(None, None)]);
        // Rewriting the table is idempotent.
        crate::event_types::sync(api.db.pool()).await.unwrap();
        let types: i64 = sqlx::query_scalar("SELECT count(*) FROM event_types")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert_eq!(types as usize, crate::event_types::TYPES.len());
    }

    #[tokio::test]
    async fn pump_provenance_comes_from_the_ledger_and_is_read_only() {
        let api = api().await;
        let done = json!({"status":"completed","duration_ms":8000,"delivered_ml":38.0});
        for (id, mode) in [
            ("auto", "automatic"),
            ("hand", "manual"),
            ("advice", "recommended"),
            ("odd", "from_the_future"),
        ] {
            pump(&api, id, mode, "water", done.clone()).await;
        }
        pump(&api, "cal", "manual", "calibrate", done.clone()).await;
        pump(&api, "tare", "manual", "tare", done).await;
        let cut = json!({"status":"interrupted","duration_ms":null,"delivered_ml":null});
        pump(&api, "cut", "automatic", "water", cut).await;
        let no = json!({"status":"rejected","duration_ms":null,"reason":"tank_low"});
        pump(&api, "no", "automatic", "water", no).await;
        // A command without a result is a request, not a run.
        sqlx::query("INSERT INTO commands(command_id,node_id,kind,mode,issued_at,expires_at,status) VALUES('asked','node-01','water','automatic',?1,?1,'expired')")
            .bind(base().timestamp_millis() - 1000).execute(api.db.pool()).await.unwrap();
        let all = items(&api, 60).await;
        let seen = |id: &str| {
            let item = all.iter().find(|i| i["id"] == format!("pump:{id}"));
            let item = item.unwrap_or_else(|| panic!("{id} is missing"));
            ["category", "type", "origin", "verification"].map(|f| item[f].as_str().unwrap())
        };
        assert_eq!(
            seen("w-auto"),
            [
                "automatic_watering",
                "pump_run",
                "hub_automation",
                "node_confirmed"
            ]
        );
        let manual = ["manual_watering", "pump_run", "user", "node_confirmed"];
        assert_eq!(seen("w-hand"), manual);
        assert_eq!(seen("w-advice"), manual);
        assert_eq!(seen("w-odd")[0], "other");
        assert_eq!(seen("cal")[1], "pump_calibration");
        assert_eq!(seen("cut")[3], "interrupted");
        assert_eq!(
            all.len(),
            6,
            "no tare, refusal or unanswered command: {all:?}"
        );

        let auto = all.iter().find(|i| i["id"] == "pump:w-auto").unwrap();
        // Sent at 10 minutes, reported 9 s later after an 8 s run.
        assert_eq!(auto["duration_ms"], 8000);
        assert_eq!(
            auto["start"],
            timestamp(base().timestamp_millis() - 599_000).unwrap()
        );
        assert_eq!(auto["uncertainty_ms"], 1000);
        for method in ["PUT", "DELETE"] {
            let url = format!("{NODE}/annotations/pump:w-auto?revision=1");
            let (status, body) = api.json(method, &url, watering(1)).await;
            assert_eq!(status, 403, "{method}");
            assert_eq!(body["error"]["code"], "event_immutable");
        }
    }

    #[tokio::test]
    async fn a_watering_inferred_by_the_plant_loop_is_not_a_pump_run() {
        let api = api().await;
        sqlx::query("INSERT INTO plants(plant_id,name,created_at) VALUES('fern','fern',0)")
            .execute(api.db.pool())
            .await
            .unwrap();
        rhizo_storage::repo::plant::insert_detected_watering(
            &api.db,
            "fern",
            Some("node-01"),
            base().timestamp_millis() - 60_000,
            Some(120.0),
            &json!({"source":"moisture"}),
        )
        .await
        .unwrap();
        let all = items(&api, 60).await;
        assert_eq!(all.len(), 1);
        for (field, value) in [
            ("category", "suspected_watering"),
            ("origin", "detector"),
            ("verification", "suspected"),
            ("source", "watering_ledger"),
        ] {
            assert_eq!(all[0][field], value, "{field}");
        }
        assert_eq!(all[0]["reviewable"], false);
    }

    #[tokio::test]
    async fn an_offline_dose_is_one_run_however_many_plants_it_is_charged_to() {
        let api = api().await;
        let done = base().timestamp_millis() - 300_000;
        for plant in ["fern", "fig"] {
            sqlx::query("INSERT INTO plants(plant_id,name,created_at) VALUES(?1,?1,0)")
                .bind(plant)
                .execute(api.db.pool())
                .await
                .unwrap();
        }
        for (id, plant, status) in [
            ("dose", None, "attributed"),
            ("dose:fern", Some("fern"), "completed"),
            ("dose:fig", Some("fig"), "completed"),
        ] {
            sqlx::query("INSERT INTO watering_events(watering_event_id,plant_id,node_id,mode,origin,started_at,completed_at,delivered_ml,status) VALUES(?,?,'node-01','automatic','offline_autonomous',?3,?3,20,?4)")
                .bind(id).bind(plant).bind(done).bind(status)
                .execute(api.db.pool()).await.unwrap();
        }
        sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at) VALUES('dose','node-01','watering.offline_autonomous','warning','{\"duration_ms\":5000}',?,?)")
            .bind(done).bind(done + 60_000).execute(api.db.pool()).await.unwrap();
        let all = items(&api, 60).await;
        assert_eq!(all.len(), 1, "{all:?}");
        assert_eq!(all[0]["origin"], "offline_automation");
        assert_eq!(all[0]["time_basis"], "node_clock");
        assert_eq!(all[0]["duration_ms"], 5000);
        assert_eq!(all[0]["end"], timestamp(done).unwrap());
    }

    #[tokio::test]
    async fn a_suspicion_stays_one_until_the_user_decides() {
        let api = api().await;
        let onset = base().timestamp_millis() - 1_800_000;
        let content = Content {
            event_type: "suspected_watering".into(),
            verification: "suspected".into(),
            plant_id: None,
            sensor: Some(("soil-0".into(), "default".into())),
            started_at: onset,
            ended_at: None,
            uncertainty_ms: Some(120_000),
            volume_ml: None,
            note: None,
            details_json: None,
        };
        let evidence = json!({"onset_ms":onset,"uncertainty_ms":120_000,"sensor_id":"soil-0","point":"default","rise":3.2});
        annotation::create(
            &api.db,
            "018f0000-0000-7000-8000-000000000002",
            "node-01",
            &content,
            Some(&evidence.to_string()),
            1,
        )
        .await
        .unwrap();
        let url = format!("{NODE}/annotations/018f0000-0000-7000-8000-000000000002");
        let delete = Request::delete(format!("{url}?revision=1"));
        let (status, _) = api.send(delete.body(Body::empty()).unwrap()).await;
        assert_eq!(status, 403);

        let verdict = |revision: i64, dismissed: bool| json!({"type":"suspected_watering","start":at(1),"revision":revision,"dismissed":dismissed});
        let (_, item) = api.json("PUT", &url, verdict(1, true)).await;
        assert_eq!(item["verification"], "dismissed");
        let mut confirm = watering(29);
        confirm["revision"] = 2.into();
        let (status, item) = api.json("PUT", &url, confirm).await;
        assert_eq!(status, 200, "{item}");
        assert_eq!(item["category"], "external_watering");
        assert_eq!(item["origin"], "detector", "still says where it came from");
        assert_eq!(item["verification"], "user_confirmed");
        assert_eq!(item["evidence"]["rise"], 3.2);
        let (_, item) = api.json("PUT", &url, verdict(3, false)).await;
        assert_eq!(item["verification"], "suspected");
        assert_eq!(item["start"], timestamp(onset).unwrap(), "as detected");
        assert!(item["volume_ml"].is_null());
        let (_, seen) = api.get(&url).await;
        let actions: Vec<_> = seen["history"].as_array().unwrap().iter().collect();
        assert_eq!(actions[0]["action"], "reopened");
        assert_eq!(actions[1]["action"], "confirmed");
        assert_eq!(actions[2]["action"], "dismissed");
    }

    #[tokio::test]
    async fn the_export_holds_every_kind_of_event() {
        let api = api().await;
        let done = json!({"status":"completed","duration_ms":8000,"delivered_ml":38.0});
        pump(&api, "auto", "automatic", "water", done).await;
        let mut draft = watering(30);
        draft["note"] = "=cmd, \"quoted\"".into();
        api.json("POST", &format!("{NODE}/annotations"), draft)
            .await;
        sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at) VALUES('r','node-01','node_restart','info',?)")
            .bind(base().timestamp_millis() - 1000).execute(api.db.pool()).await.unwrap();
        use tower::ServiceExt as _;
        let request = Request::get(format!("{NODE}/timeline/export?minutes=60"));
        let response = api
            .router
            .clone()
            .oneshot(request.body(Body::empty()).unwrap())
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let csv = String::from_utf8(bytes.to_vec()).unwrap();
        let lines: Vec<_> = csv.lines().collect();
        assert!(lines[0].starts_with("node_id,start,end,duration_ms"));
        assert!(lines[1].contains("external_watering,external_watering,user,user_reported,250.0"));
        assert!(lines[1].contains("\"'=cmd, \"\"quoted\"\"\""));
        assert!(lines[2].contains("automatic_watering,pump_run,hub_automation,node_confirmed"));
        assert!(
            lines
                .iter()
                .any(|l| l.contains("node_restart,node_event,recorded"))
        );
    }

    #[tokio::test]
    async fn other_sites_cannot_write() {
        use tower::ServiceExt as _;
        let api = api().await;
        let router =
            crate::api::server::router(api.state.clone(), vec!["http://tauri.localhost".into()]);
        let url = format!("{NODE}/annotations");
        let send = |method: &str, origin: Option<&str>, host: &str, content_type: &str| {
            let mut request = Request::builder()
                .method(method)
                .uri(&url)
                .header("host", host)
                .header("content-type", content_type);
            if let Some(origin) = origin {
                request = request.header("origin", origin);
            }
            let body = Body::from(watering(5).to_string());
            router.clone().oneshot(request.body(body).unwrap())
        };
        let json = "application/json";
        for (origin, host, status) in [
            (None, "hub:8080", 201),
            (Some("http://tauri.localhost"), "127.0.0.1:8089", 201),
            (Some("http://127.0.0.1:8089"), "127.0.0.1:8089", 201),
            (Some("http://localhost:8089"), "localhost:8089", 201),
            (Some("http://127.0.0.1:8090"), "127.0.0.1:8089", 403),
            (Some("http://evil.example"), "127.0.0.1:8089", 403),
            (Some("http://evil.example"), "evil.example", 403),
            (Some("null"), "127.0.0.1:8089", 403),
        ] {
            let response = send("POST", origin, host, json).await.unwrap();
            assert_eq!(response.status(), status, "{origin:?} at {host}");
        }
        // What a plain HTML form can send.
        let form = send("POST", None, "hub:8080", "text/plain").await.unwrap();
        assert_eq!(form.status(), 415);
        for (origin, allowed) in [
            ("http://tauri.localhost", true),
            ("http://evil.example", false),
        ] {
            let response = send("OPTIONS", Some(origin), "127.0.0.1:8089", json)
                .await
                .unwrap();
            let headers = response.headers();
            assert_eq!(
                headers.contains_key("access-control-allow-origin"),
                allowed,
                "{origin}"
            );
        }
    }
}
