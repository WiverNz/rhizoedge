//! PostgreSQL-backed append-only Rhizo cloud history service.
#![forbid(unsafe_code)]
#![allow(missing_docs)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

use axum::{
    Json, Router,
    extract::{DefaultBodyLimit, Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use prometheus::{Histogram, HistogramOpts, IntCounterVec, Opts};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgPool, Postgres, Row, Transaction, postgres::PgPoolOptions};
use std::sync::Arc;
use uuid::Uuid;

static MIGRATOR: sqlx::migrate::Migrator = sqlx::migrate!("../../migrations/cloud");

/// Shared cloud application state.
#[derive(Clone)]
pub struct AppState {
    pub pool: PgPool,
    pub metrics: CloudMetrics,
    /// Bearer token for every `/api/v1` route; `None` asks for none, which only
    /// a Cloud reachable from one computer may run with.
    pub api_token: Option<String>,
}

/// Bounded cloud metrics catalogue.
#[derive(Clone)]
pub struct CloudMetrics {
    ingested: IntCounterVec,
    duration: Histogram,
}
impl CloudMetrics {
    /// The process's metrics. The registry is process-wide, so the catalogue
    /// is registered once and every later call shares the same handles, as
    /// the Hub's `Metrics::new` does. A second registration would fail with
    /// AlreadyReg, which made two Cloud states in one process (tests)
    /// impossible; production starts one and is unchanged.
    pub fn new() -> Result<Self, prometheus::Error> {
        static SHARED: std::sync::Mutex<Option<CloudMetrics>> = std::sync::Mutex::new(None);
        let mut shared = SHARED
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(metrics) = shared.as_ref() {
            return Ok(metrics.clone());
        }
        let metrics = Self::register()?;
        *shared = Some(metrics.clone());
        Ok(metrics)
    }

    fn register() -> Result<Self, prometheus::Error> {
        let ingested = IntCounterVec::new(
            Opts::new("cloud_events_ingested_total", "Cloud ingestion outcomes"),
            &["outcome"],
        )?;
        let duration = Histogram::with_opts(HistogramOpts::new(
            "cloud_ingest_duration_seconds",
            "Cloud batch duration",
        ))?;
        let registry = rhizo_telemetry::registry();
        rhizo_telemetry::metrics::register_build_info(
            env!("CARGO_PKG_NAME"),
            env!("RHIZO_BUILD_VERSION"),
        )?;
        registry.register(Box::new(ingested.clone()))?;
        registry.register(Box::new(duration.clone()))?;
        for outcome in ["accepted", "duplicate", "rejected"] {
            ingested.with_label_values(&[outcome]);
        }
        Ok(Self { ingested, duration })
    }
}

/// Connects and applies fatal-at-startup forward migrations.
pub async fn connect(database_url: &str) -> Result<PgPool, sqlx::Error> {
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .connect(database_url)
        .await?;
    MIGRATOR.run(&pool).await?;
    Ok(pool)
}

/// Builds the complete cloud route set. It contains one append-only write route.
pub fn router(state: AppState) -> Router {
    let state = Arc::new(state);
    // Everything under /api/v1 holds history or photos: one token for all of it.
    let api = Router::new()
        .route("/api/v1/hubs/{hub_id}/events", post(ingest))
        .route("/api/v1/hubs/{hub_id}/journal", get(journal))
        .route("/api/v1/hubs/{hub_id}/alerts", get(alerts))
        .route("/api/v1/hubs", get(hubs))
        .route("/api/v1/hubs/{hub_id}/nodes", get(nodes))
        .route("/api/v1/hubs/{hub_id}/plants", get(plants))
        .route(
            "/api/v1/hubs/{hub_id}/plants/{plant_id}/measurements",
            get(measurements),
        )
        .route(
            "/api/v1/hubs/{hub_id}/plants/{plant_id}/watering-events",
            get(watering_events),
        )
        .route(
            "/api/v1/hubs/{hub_id}/photos/{photo_id}",
            put(put_photo)
                .delete(delete_photo)
                .get(get_photo)
                .layer(DefaultBodyLimit::max(MAX_PHOTO)),
        )
        .route(
            "/api/v1/hubs/{hub_id}/plants/{plant_id}/photos",
            get(plant_photos),
        )
        .layer(axum::middleware::from_fn_with_state(
            state.clone(),
            require_token,
        ));
    Router::new()
        .route("/health/live", get(live))
        .route("/health/ready", get(ready))
        .route("/metrics", get(metrics))
        .merge(api)
        .layer(DefaultBodyLimit::max(5 * 1024 * 1024))
        .with_state(state)
}

/// Refuses every `/api/v1` request without the configured token (ADR-028).
async fn require_token(
    State(s): State<Arc<AppState>>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    if authorised(&s, request.headers()) {
        next.run(request).await
    } else {
        refuse(StatusCode::UNAUTHORIZED, "unauthorised")
    }
}

/// The largest photo accepted; the Hub sends at most 2048 px JPEGs.
const MAX_PHOTO: usize = 15 * 1024 * 1024;

fn refuse(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": {"code": code}}))).into_response()
}

/// Whether a request carries the token. Without a configured token every
/// request passes, which only a Cloud on one computer may do (`main` warns).
fn authorised(s: &AppState, headers: &axum::http::HeaderMap) -> bool {
    use subtle::ConstantTimeEq as _;
    let Some(token) = &s.api_token else {
        return true;
    };
    let given = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or_default();
    // A constant-time comparison from a vetted library, not our own.
    bool::from(given.as_bytes().ct_eq(token.as_bytes()))
}

fn valid_photo_id(v: &str) -> bool {
    v.strip_prefix("photo-")
        .is_some_and(|h| (1..=64).contains(&h.len()) && h.bytes().all(|c| c.is_ascii_hexdigit()))
}

fn valid_plant_id(v: &str) -> bool {
    (1..=64).contains(&v.len())
        && v.bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

/// A whole JPEG: its start and end markers.
fn looks_like_jpeg(bytes: &[u8]) -> bool {
    bytes.len() > 4 && bytes.starts_with(&[0xFF, 0xD8, 0xFF]) && bytes.ends_with(&[0xFF, 0xD9])
}

fn header<'a>(headers: &'a axum::http::HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// `PUT /hubs/{hub}/photos/{photo}`: one photo, idempotent by its checksum.
async fn put_photo(
    State(s): State<Arc<AppState>>,
    Path((hub_id, photo_id)): Path<(String, String)>,
    headers: axum::http::HeaderMap,
    body: axum::body::Bytes,
) -> Response {
    use sha2::Digest as _;
    let plant = header(&headers, "x-rhizo-plant-id").unwrap_or_default();
    let sha = header(&headers, "x-rhizo-sha256")
        .unwrap_or_default()
        .to_ascii_lowercase();
    let taken_at =
        header(&headers, "x-rhizo-taken-at").and_then(|t| DateTime::parse_from_rfc3339(t).ok());
    let size = header(&headers, "x-rhizo-size")
        .and_then(|v| v.split_once('x'))
        .and_then(|(w, h)| Some((w.parse::<i32>().ok()?, h.parse::<i32>().ok()?)));
    if !valid_hub_id(&hub_id)
        || !valid_photo_id(&photo_id)
        || !valid_plant_id(plant)
        || taken_at.is_none()
    {
        return refuse(StatusCode::BAD_REQUEST, "invalid_photo_envelope");
    }
    if !looks_like_jpeg(&body) {
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_a_jpeg");
    }
    let actual: String = sha2::Sha256::digest(&body)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    if actual != sha {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, "checksum_mismatch");
    }
    let stored = async {
        let mut tx = s.pool.begin().await?;
        sqlx::query("INSERT INTO hub_instances(hub_id) VALUES($1) ON CONFLICT(hub_id) DO UPDATE SET last_seen_at=now()")
            .bind(&hub_id)
            .execute(&mut *tx)
            .await?;
        let before: Option<(Option<String>, Option<DateTime<Utc>>)> = sqlx::query_as(
            "SELECT sha256, deleted_at FROM plant_photos WHERE hub_id=$1 AND photo_id=$2 FOR UPDATE",
        )
        .bind(&hub_id)
        .bind(&photo_id)
        .fetch_optional(&mut *tx)
        .await?;
        let outcome = match before {
            Some((_, Some(_))) => "deleted",
            Some((Some(old), None)) if old == sha => "duplicate",
            _ => {
                sqlx::query(
                    "INSERT INTO plant_photos(hub_id,photo_id,plant_id,sha256,taken_at,width,height,size_bytes,bytes)
                     VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9)
                     ON CONFLICT(hub_id,photo_id) DO UPDATE SET plant_id=excluded.plant_id, sha256=excluded.sha256,
                        taken_at=excluded.taken_at, width=excluded.width, height=excluded.height,
                        size_bytes=excluded.size_bytes, bytes=excluded.bytes, uploaded_at=now()",
                )
                .bind(&hub_id)
                .bind(&photo_id)
                .bind(plant)
                .bind(&sha)
                .bind(taken_at.map(|t| t.with_timezone(&Utc)))
                .bind(size.map(|s| s.0))
                .bind(size.map(|s| s.1))
                .bind(i32::try_from(body.len()).unwrap_or(i32::MAX))
                .bind(body.as_ref())
                .execute(&mut *tx)
                .await?;
                "stored"
            }
        };
        tx.commit().await?;
        Ok::<_, sqlx::Error>(outcome)
    };
    match stored.await {
        // A deleted photo stays deleted, whatever arrives late.
        Ok("deleted") => refuse(StatusCode::GONE, "photo_deleted"),
        Ok(outcome) => (StatusCode::OK, Json(json!({"status": outcome}))).into_response(),
        Err(error) => {
            tracing::error!(%error, "photo not stored");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `DELETE /hubs/{hub}/photos/{photo}`: the bytes go, a tombstone stays.
async fn delete_photo(
    State(s): State<Arc<AppState>>,
    Path((hub_id, photo_id)): Path<(String, String)>,
) -> Response {
    if !valid_hub_id(&hub_id) || !valid_photo_id(&photo_id) {
        return refuse(StatusCode::BAD_REQUEST, "invalid_photo_envelope");
    }
    let done = async {
        let mut tx = s.pool.begin().await?;
        sqlx::query("INSERT INTO hub_instances(hub_id) VALUES($1) ON CONFLICT(hub_id) DO UPDATE SET last_seen_at=now()")
            .bind(&hub_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO plant_photos(hub_id,photo_id,deleted_at,bytes) VALUES($1,$2,now(),NULL)
             ON CONFLICT(hub_id,photo_id) DO UPDATE SET bytes=NULL,
                deleted_at=coalesce(plant_photos.deleted_at, now())",
        )
        .bind(&hub_id)
        .bind(&photo_id)
        .execute(&mut *tx)
        .await?;
        tx.commit().await
    };
    match done.await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(error) => {
            tracing::error!(%error, "photo not deleted");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// `GET /hubs/{hub}/photos/{photo}`: the JPEG.
async fn get_photo(
    State(s): State<Arc<AppState>>,
    Path((hub_id, photo_id)): Path<(String, String)>,
) -> Response {
    let row: Result<Option<(Option<Vec<u8>>,)>, _> =
        sqlx::query_as("SELECT bytes FROM plant_photos WHERE hub_id=$1 AND photo_id=$2")
            .bind(&hub_id)
            .bind(&photo_id)
            .fetch_optional(&s.pool)
            .await;
    match row {
        Ok(Some((Some(bytes),))) => {
            ([(axum::http::header::CONTENT_TYPE, "image/jpeg")], bytes).into_response()
        }
        Ok(_) => StatusCode::NOT_FOUND.into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

/// One listed photo: id, checksum, when taken, size.
type PhotoRow = (String, Option<String>, Option<DateTime<Utc>>, Option<i32>);

/// `GET /hubs/{hub}/plants/{plant}/photos`: photos that are not deleted.
async fn plant_photos(
    State(s): State<Arc<AppState>>,
    Path((hub_id, plant_id)): Path<(String, String)>,
) -> Response {
    let rows: Result<Vec<PhotoRow>, _> = sqlx::query_as(
        "SELECT photo_id, sha256, taken_at, size_bytes FROM plant_photos
         WHERE hub_id=$1 AND plant_id=$2 AND deleted_at IS NULL ORDER BY taken_at DESC",
    )
    .bind(&hub_id)
    .bind(&plant_id)
    .fetch_all(&s.pool)
    .await;
    match rows {
        Ok(rows) => Json(
            json!({"photos": rows.iter().map(|(id, sha, at, size)| json!({
            "photo_id": id, "sha256": sha, "taken_at": at, "size_bytes": size,
        })).collect::<Vec<_>>()}),
        )
        .into_response(),
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}

async fn live() -> Json<Value> {
    Json(json!({"status":"live","version":env!("RHIZO_BUILD_VERSION")}))
}
async fn ready(State(s): State<Arc<AppState>>) -> Response {
    match sqlx::query_scalar::<_, i32>("SELECT 1")
        .fetch_one(&s.pool)
        .await
    {
        Ok(_) => (
            StatusCode::OK,
            Json(json!({"status":"ready","version":env!("RHIZO_BUILD_VERSION"),"checks":{"postgres":"ok"}})),
        )
            .into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"status":"not_ready","version":env!("RHIZO_BUILD_VERSION"),"checks":{"postgres":"unreachable"}})),
        )
            .into_response(),
    }
}
async fn metrics() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/plain; version=0.0.4",
        )],
        rhizo_telemetry::render_prometheus(),
    )
}

/// Wire event accepted from a Hub instance.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct CloudEvent {
    pub event_id: Uuid,
    pub kind: String,
    pub occurred_at: DateTime<Utc>,
    #[serde(default)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub plant_id: Option<String>,
    pub payload: Value,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Batch {
    events: Vec<CloudEvent>,
}
#[derive(Serialize, Debug, PartialEq)]
struct BatchResponse {
    results: Vec<EventResult>,
}
#[derive(Serialize, Debug, PartialEq)]
#[serde(tag = "status", rename_all = "snake_case")]
enum EventResult {
    Accepted { event_id: Uuid },
    Duplicate { event_id: Uuid },
    Rejected { event_id: Uuid, error: String },
}

async fn ingest(
    State(s): State<Arc<AppState>>,
    Path(hub_id): Path<String>,
    Json(batch): Json<Batch>,
) -> Response {
    if batch.events.len() > 500 || !valid_hub_id(&hub_id) {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({"error":{"code":"invalid_envelope"}})),
        )
            .into_response();
    }
    let timer = s.metrics.duration.start_timer();
    match ingest_batch(&s.pool, &hub_id, &batch.events, &s.metrics).await {
        Ok(results) => {
            timer.observe_duration();
            (StatusCode::OK, Json(BatchResponse { results })).into_response()
        }
        Err(error) => {
            tracing::error!(%error, "cloud ingestion transaction failed");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

async fn ingest_batch(
    pool: &PgPool,
    hub_id: &str,
    events: &[CloudEvent],
    metrics: &CloudMetrics,
) -> Result<Vec<EventResult>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query("INSERT INTO hub_instances(hub_id) VALUES($1) ON CONFLICT(hub_id) DO UPDATE SET last_seen_at=now()")
        .bind(hub_id).execute(&mut *tx).await?;
    let mut results = Vec::with_capacity(events.len());
    for event in events {
        let inserted = sqlx::query("INSERT INTO synced_events(hub_id,event_id,kind,occurred_at,node_id,plant_id,payload) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(hub_id,event_id) DO NOTHING")
            .bind(hub_id).bind(event.event_id).bind(&event.kind).bind(event.occurred_at)
            .bind(&event.node_id).bind(&event.plant_id).bind(&event.payload).execute(&mut *tx).await?.rows_affected() == 1;
        let result = if !inserted {
            EventResult::Duplicate {
                event_id: event.event_id,
            }
        } else if !known_kind(&event.kind) {
            EventResult::Rejected {
                event_id: event.event_id,
                error: "unknown kind; preserved in ledger".into(),
            }
        } else {
            match project(&mut tx, hub_id, event).await {
                Ok(()) => EventResult::Accepted {
                    event_id: event.event_id,
                },
                Err(error) => EventResult::Rejected {
                    event_id: event.event_id,
                    error,
                },
            }
        };
        let label = match result {
            EventResult::Accepted { .. } => "accepted",
            EventResult::Duplicate { .. } => "duplicate",
            EventResult::Rejected { .. } => "rejected",
        };
        metrics.ingested.with_label_values(&[label]).inc();
        results.push(result);
    }
    tx.commit().await?;
    Ok(results)
}

/// The ADR-005 V1 event catalogue, in the ADR's order.
///
/// The cloud cannot share the Hub's `EventKind` constants - `cloud-api` does
/// not depend on `rhizo-storage`, and making it do so would point the dependency
/// arrow the wrong way. What keeps the two lists identical is that each is
/// checked against ADR-005 itself: `known_kinds_match_adr_005` here and
/// `catalogue_matches_adr_005` in the storage crate read the same fenced block
/// out of the same document. The ADR is the canonical catalogue; these arrays
/// are two views of it that cannot drift without a test failing.
const KNOWN_EVENT_KINDS: &[&str] = &[
    "measurement.sample",
    "node.status",
    "node.event",
    "node.config_applied",
    "node.capabilities",
    "node.policy_applied",
    "node.isolated",
    "node.reconciled",
    "history.gap",
    "plant.created",
    "plant.updated",
    "plant.state_changed",
    "plant.binding_changed",
    "plant.policy_changed",
    "watering.started",
    "watering.completed",
    "watering.detected",
    "watering.offline_autonomous",
    "command.issued",
    "command.settled",
    "lockout.set",
    "lockout.cleared",
    "threshold.warning",
    "threshold.critical",
    "fertilisation.applied",
    "observer.event",
];

fn known_kind(kind: &str) -> bool {
    KNOWN_EVENT_KINDS.contains(&kind)
}

async fn project(
    tx: &mut Transaction<'_, Postgres>,
    hub: &str,
    e: &CloudEvent,
) -> Result<(), String> {
    match e.kind.as_str() {
        "observer.event" => (), // Read directly from the immutable ledger.
        "measurement.sample" => {
            let node = e.node_id.as_deref().ok_or("node_id is required")?;
            let point = text(&e.payload, "point").unwrap_or("default");
            let kind = text(&e.payload, "kind").ok_or("payload.kind is required")?;
            let unit = text(&e.payload, "unit").ok_or("payload.unit is required")?;
            let quality = text(&e.payload, "quality").ok_or("payload.quality is required")?;
            let value_num = e.payload.get("value").and_then(Value::as_f64);
            let value_bool = e.payload.get("value").and_then(Value::as_bool);
            let batch = text(&e.payload, "batch_id").and_then(|v| Uuid::parse_str(v).ok());
            sqlx::query("INSERT INTO measurements(hub_id,node_id,point,kind,occurred_at,value_num,value_bool,unit,quality,sensor_id,calibration_ref,batch_id,origin,plant_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14) ON CONFLICT(hub_id,node_id,point,kind,occurred_at) DO UPDATE SET value_num=excluded.value_num,value_bool=excluded.value_bool,unit=excluded.unit,quality=excluded.quality,sensor_id=excluded.sensor_id,calibration_ref=excluded.calibration_ref,batch_id=excluded.batch_id,origin=excluded.origin,plant_id=excluded.plant_id")
                .bind(hub).bind(node).bind(point).bind(kind).bind(e.occurred_at).bind(value_num).bind(value_bool).bind(unit).bind(quality)
                .bind(text(&e.payload,"sensor_id")).bind(text(&e.payload,"calibration_ref")).bind(batch).bind(text(&e.payload,"origin").unwrap_or("live")).bind(&e.plant_id)
                .execute(&mut **tx).await.map_err(|x|x.to_string())?;
        }
        "node.status" => {
            let node = e.node_id.as_deref().ok_or("node_id is required")?;
            sqlx::query("INSERT INTO nodes(hub_id,node_id,name,firmware_version,status,last_seen_at,payload) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(hub_id,node_id) DO UPDATE SET name=excluded.name,firmware_version=excluded.firmware_version,status=excluded.status,last_seen_at=excluded.last_seen_at,payload=excluded.payload WHERE excluded.last_seen_at > nodes.last_seen_at OR nodes.last_seen_at IS NULL")
                .bind(hub).bind(node).bind(text(&e.payload,"name")).bind(text(&e.payload,"firmware_version")).bind(text(&e.payload,"status")).bind(e.occurred_at).bind(&e.payload).execute(&mut **tx).await.map_err(|x|x.to_string())?;
        }
        "plant.created"
        | "plant.updated"
        | "plant.state_changed"
        | "plant.binding_changed"
        | "plant.policy_changed" => {
            let plant = e.plant_id.as_deref().ok_or("plant_id is required")?;
            sqlx::query("INSERT INTO plants(hub_id,plant_id,name,species,bindings_json,policies_json,payload,updated_at) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(hub_id,plant_id) DO UPDATE SET name=COALESCE(excluded.name,plants.name),species=COALESCE(excluded.species,plants.species),bindings_json=COALESCE(excluded.bindings_json,plants.bindings_json),policies_json=COALESCE(excluded.policies_json,plants.policies_json),payload=excluded.payload,updated_at=excluded.updated_at WHERE excluded.updated_at >= plants.updated_at OR plants.updated_at IS NULL")
                .bind(hub).bind(plant).bind(text(&e.payload,"name")).bind(text(&e.payload,"species")).bind(e.payload.get("bindings")).bind(e.payload.get("policies")).bind(&e.payload).bind(e.occurred_at).execute(&mut **tx).await.map_err(|x|x.to_string())?;
        }
        "watering.started"
        | "watering.completed"
        | "watering.detected"
        | "watering.offline_autonomous" => project_watering(tx, hub, e).await?,
        _ => {
            let node = e.node_id.as_deref().unwrap_or("hub");
            sqlx::query("INSERT INTO node_events(hub_id,event_id,node_id,kind,severity,detail,occurred_at) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(hub_id,event_id) DO UPDATE SET detail=excluded.detail")
                .bind(hub).bind(e.event_id).bind(node).bind(&e.kind).bind(text(&e.payload,"severity").unwrap_or("info")).bind(&e.payload).bind(e.occurred_at).execute(&mut **tx).await.map_err(|x|x.to_string())?;
        }
    }
    Ok(())
}

async fn project_watering(
    tx: &mut Transaction<'_, Postgres>,
    hub: &str,
    e: &CloudEvent,
) -> Result<(), String> {
    let id = text(&e.payload, "watering_event_id")
        .and_then(|v| Uuid::parse_str(v).ok())
        .unwrap_or(e.event_id);
    let plant = e
        .plant_id
        .as_deref()
        .or_else(|| text(&e.payload, "plant_id"))
        .ok_or("plant_id is required")?;
    // `watering.started` is the only one of these four that describes water
    // still in flight. A detected dose and a replayed autonomous dose are both
    // reports of water already in the pot, so projecting them as perpetually
    // "started" would leave cloud history unable to say anything was delivered.
    let completed = matches!(
        e.kind.as_str(),
        "watering.completed" | "watering.detected" | "watering.offline_autonomous"
    )
    .then_some(e.occurred_at);
    sqlx::query("INSERT INTO watering_events(hub_id,watering_event_id,plant_id,mode,origin,started_at,completed_at,requested_ml,delivered_ml,status,payload) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11) ON CONFLICT(hub_id,watering_event_id) DO UPDATE SET completed_at=COALESCE(watering_events.completed_at,excluded.completed_at),delivered_ml=COALESCE(excluded.delivered_ml,watering_events.delivered_ml),status=CASE WHEN excluded.completed_at IS NOT NULL THEN excluded.status ELSE watering_events.status END,payload=watering_events.payload||excluded.payload")
        .bind(hub).bind(id).bind(plant).bind(text(&e.payload,"mode").unwrap_or("automatic")).bind(text(&e.payload,"origin").unwrap_or("hub_command"))
        .bind(e.payload.get("started_at").and_then(Value::as_str).and_then(|v|DateTime::parse_from_rfc3339(v).ok()).map(|v|v.with_timezone(&Utc)).unwrap_or(e.occurred_at))
        .bind(completed).bind(e.payload.get("requested_ml").and_then(Value::as_f64)).bind(e.payload.get("delivered_ml").and_then(Value::as_f64)).bind(text(&e.payload,"status").unwrap_or(if completed.is_some(){"completed"}else{"started"})).bind(&e.payload)
        .execute(&mut **tx).await.map_err(|x|x.to_string())?;
    Ok(())
}
fn text<'a>(v: &'a Value, key: &str) -> Option<&'a str> {
    v.get(key).and_then(Value::as_str)
}
fn valid_hub_id(v: &str) -> bool {
    (3..=32).contains(&v.len())
        && v.bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
}

#[derive(Deserialize)]
struct Page {
    limit: Option<i64>,
    cursor: Option<String>,
    from: Option<DateTime<Utc>>,
    to: Option<DateTime<Utc>>,
    resolution: Option<String>,
}
fn limit(q: &Page) -> i64 {
    q.limit.unwrap_or(500).clamp(1, 5000)
}
async fn hubs(
    State(s): State<Arc<AppState>>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    let max = limit(&q);
    let cursor = q.cursor.unwrap_or_default();
    let rows=sqlx::query("SELECT hub_id,display_name,first_seen_at,last_seen_at FROM hub_instances WHERE hub_id>$1 ORDER BY hub_id LIMIT $2").bind(cursor).bind(max).fetch_all(&s.pool).await.map_err(|_|StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(
        json!({"items":rows.iter().map(|r|json!({"hub_id":r.get::<String,_>("hub_id"),"display_name":r.get::<Option<String>,_>("display_name"),"first_seen_at":r.get::<DateTime<Utc>,_>("first_seen_at"),"last_seen_at":r.get::<DateTime<Utc>,_>("last_seen_at")})).collect::<Vec<_>>(),"next_cursor":rows.last().map(|r|r.get::<String,_>("hub_id"))}),
    ))
}
// Only the Hub advances an episode. Arrival order and Node wall time cannot
// supersede a later source revision. Retain every transition in the ledger.
async fn alerts(
    State(s): State<Arc<AppState>>,
    Path(hub): Path<String>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_hub(&s.pool, &hub).await?;
    list_json(&s.pool,"SELECT row_to_json(t) AS item FROM (
 SELECT DISTINCT ON (payload->>'episode') payload->>'episode' AS episode,payload
 FROM synced_events WHERE hub_id=$1 AND kind='observer.event' AND payload->>'episode'>$2
 AND payload->>'stage' IN ('active','resolved','acknowledged','escalated')
 ORDER BY payload->>'episode',length(payload->>'revision') DESC,payload->>'revision' DESC,event_id DESC LIMIT $3)t",&hub,q).await
}
async fn journal(
    State(s): State<Arc<AppState>>,
    Path(hub): Path<String>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_hub(&s.pool, &hub).await?;
    list_json(&s.pool,"SELECT row_to_json(t) AS item FROM (SELECT event_id::text AS id,payload FROM synced_events WHERE hub_id=$1 AND kind='observer.event' AND event_id::text>$2 ORDER BY event_id::text LIMIT $3)t",&hub,q).await
}
async fn nodes(
    State(s): State<Arc<AppState>>,
    Path(hub): Path<String>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_hub(&s.pool, &hub).await?;
    list_json(&s.pool,"SELECT row_to_json(t) AS item FROM (SELECT * FROM nodes WHERE hub_id=$1 AND node_id>$2 ORDER BY node_id LIMIT $3)t",&hub,q).await
}
async fn plants(
    State(s): State<Arc<AppState>>,
    Path(hub): Path<String>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_hub(&s.pool, &hub).await?;
    list_json(&s.pool,"SELECT row_to_json(t) AS item FROM (SELECT * FROM plants WHERE hub_id=$1 AND plant_id>$2 ORDER BY plant_id LIMIT $3)t",&hub,q).await
}
async fn list_json(
    pool: &PgPool,
    sql: &'static str,
    hub: &str,
    q: Page,
) -> Result<Json<Value>, StatusCode> {
    let max = limit(&q);
    let cursor = q.cursor.unwrap_or_default();
    let rows = sqlx::query(sql)
        .bind(hub)
        .bind(cursor)
        .bind(max)
        .fetch_all(pool)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let items = rows
        .iter()
        .map(|r| r.get::<Value, _>("item"))
        .collect::<Vec<_>>();
    let next_cursor = items
        .last()
        .and_then(|v| {
            v.get("node_id")
                .or_else(|| v.get("plant_id"))
                .or_else(|| v.get("episode"))
                .or_else(|| v.get("id"))
        })
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Json(json!({"items":items,"next_cursor":next_cursor})))
}
async fn measurements(
    State(s): State<Arc<AppState>>,
    Path((hub, plant)): Path<(String, String)>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_plant(&s.pool, &hub, &plant).await?;
    if q.resolution
        .as_deref()
        .is_some_and(|v| !matches!(v, "raw" | "minute" | "hour" | "day"))
    {
        return Err(StatusCode::BAD_REQUEST);
    }
    let cursor = q
        .cursor
        .as_deref()
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|v| v.with_timezone(&Utc));
    let from = cursor.or(q.from).unwrap_or(DateTime::<Utc>::MIN_UTC);
    let to = q.to.unwrap_or(DateTime::<Utc>::MAX_UTC);
    if to < from {
        return Err(StatusCode::BAD_REQUEST);
    }
    let statement = match q.resolution.as_deref().unwrap_or("raw") {
        "raw" => {
            "SELECT row_to_json(t) item FROM (SELECT * FROM measurements WHERE hub_id=$1 AND plant_id=$2 AND occurred_at>$3 AND occurred_at<=$4 ORDER BY occurred_at LIMIT $5)t"
        }
        "minute" => {
            "SELECT row_to_json(t) item FROM (SELECT date_trunc('minute',occurred_at) occurred_at,kind,point,avg(value_num) value_num,bool_or(value_bool) value_bool,min(unit) unit,min(quality) quality,count(*) samples FROM measurements WHERE hub_id=$1 AND plant_id=$2 AND occurred_at>$3 AND occurred_at<=$4 GROUP BY 1,kind,point ORDER BY 1 LIMIT $5)t"
        }
        "hour" => {
            "SELECT row_to_json(t) item FROM (SELECT date_trunc('hour',occurred_at) occurred_at,kind,point,avg(value_num) value_num,bool_or(value_bool) value_bool,min(unit) unit,min(quality) quality,count(*) samples FROM measurements WHERE hub_id=$1 AND plant_id=$2 AND occurred_at>$3 AND occurred_at<=$4 GROUP BY 1,kind,point ORDER BY 1 LIMIT $5)t"
        }
        "day" => {
            "SELECT row_to_json(t) item FROM (SELECT date_trunc('day',occurred_at) occurred_at,kind,point,avg(value_num) value_num,bool_or(value_bool) value_bool,min(unit) unit,min(quality) quality,count(*) samples FROM measurements WHERE hub_id=$1 AND plant_id=$2 AND occurred_at>$3 AND occurred_at<=$4 GROUP BY 1,kind,point ORDER BY 1 LIMIT $5)t"
        }
        _ => return Err(StatusCode::BAD_REQUEST),
    };
    let max = limit(&q);
    let rows = sqlx::query(statement)
        .bind(hub)
        .bind(plant)
        .bind(from)
        .bind(to)
        .bind(max)
        .fetch_all(&s.pool)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let items = rows
        .iter()
        .map(|r| r.get::<Value, _>("item"))
        .collect::<Vec<_>>();
    let next_cursor = items
        .last()
        .and_then(|v| v.get("occurred_at"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Json(json!({"items":items,"next_cursor":next_cursor})))
}
async fn watering_events(
    State(s): State<Arc<AppState>>,
    Path((hub, plant)): Path<(String, String)>,
    Query(q): Query<Page>,
) -> Result<Json<Value>, StatusCode> {
    require_plant(&s.pool, &hub, &plant).await?;
    let cursor = q
        .cursor
        .as_deref()
        .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|v| v.with_timezone(&Utc))
        .unwrap_or(DateTime::<Utc>::MIN_UTC);
    let max = limit(&q);
    let rows=sqlx::query("SELECT row_to_json(t) item FROM (SELECT * FROM watering_events WHERE hub_id=$1 AND plant_id=$2 AND started_at>$3 ORDER BY started_at LIMIT $4)t").bind(hub).bind(plant).bind(cursor).bind(max).fetch_all(&s.pool).await.map_err(|_|StatusCode::INTERNAL_SERVER_ERROR)?;
    let items = rows
        .iter()
        .map(|r| r.get::<Value, _>("item"))
        .collect::<Vec<_>>();
    let next_cursor = items
        .last()
        .and_then(|v| v.get("started_at"))
        .cloned()
        .unwrap_or(Value::Null);
    Ok(Json(json!({"items":items,"next_cursor":next_cursor})))
}
async fn require_hub(pool: &PgPool, hub: &str) -> Result<(), StatusCode> {
    let found =
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM hub_instances WHERE hub_id=$1)")
            .bind(hub)
            .fetch_one(pool)
            .await
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if found {
        Ok(())
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}
async fn require_plant(pool: &PgPool, hub: &str, plant: &str) -> Result<(), StatusCode> {
    require_hub(pool, hub).await?;
    let found = sqlx::query_scalar::<_, bool>(
        "SELECT EXISTS(SELECT 1 FROM plants WHERE hub_id=$1 AND plant_id=$2)",
    )
    .bind(hub)
    .bind(plant)
    .fetch_one(pool)
    .await
    .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    if found {
        Ok(())
    } else {
        Err(StatusCode::NOT_FOUND)
    }
}

/// Atomically rebuilds all projections for one Hub from its immutable ledger.
pub async fn reproject(pool: &PgPool, hub: &str) -> Result<u64, String> {
    let mut tx = pool.begin().await.map_err(|e| e.to_string())?;
    for statement in [
        "DELETE FROM measurements WHERE hub_id=$1",
        "DELETE FROM watering_events WHERE hub_id=$1",
        "DELETE FROM node_events WHERE hub_id=$1",
        "DELETE FROM nodes WHERE hub_id=$1",
        "DELETE FROM plants WHERE hub_id=$1",
    ] {
        sqlx::query(statement)
            .bind(hub)
            .execute(&mut *tx)
            .await
            .map_err(|e| e.to_string())?;
    }
    let rows=sqlx::query("SELECT event_id,kind,occurred_at,node_id,plant_id,payload FROM synced_events WHERE hub_id=$1 ORDER BY occurred_at,id").bind(hub).fetch_all(&mut *tx).await.map_err(|e|e.to_string())?;
    let count = rows.len() as u64;
    let mut processed = 0u64;
    for row in rows {
        let e = CloudEvent {
            event_id: row.get("event_id"),
            kind: row.get("kind"),
            occurred_at: row.get("occurred_at"),
            node_id: row.get("node_id"),
            plant_id: row.get("plant_id"),
            payload: row.get("payload"),
        };
        if known_kind(&e.kind) {
            project(&mut tx, hub, &e).await?;
        }
        processed = processed.saturating_add(1);
        if processed.is_multiple_of(1_000) {
            tracing::info!(
                hub_id = hub,
                processed,
                total = count,
                "reprojection progress"
            );
        }
    }
    tx.commit().await.map_err(|e| e.to_string())?;
    Ok(count)
}

/// Checks cardinalities whose ledger facts map onto one natural projection key.
pub async fn projections_consistent(pool: &PgPool, hub: &str) -> Result<bool, sqlx::Error> {
    let (expected_nodes,actual_nodes):(i64,i64)=sqlx::query_as("SELECT (SELECT count(DISTINCT node_id) FROM synced_events WHERE hub_id=$1 AND kind='node.status' AND node_id IS NOT NULL),(SELECT count(*) FROM nodes WHERE hub_id=$1)").bind(hub).fetch_one(pool).await?;
    let (expected_measurements,actual_measurements):(i64,i64)=sqlx::query_as("SELECT (SELECT count(DISTINCT (node_id,payload->>'point',payload->>'kind',occurred_at)) FROM synced_events WHERE hub_id=$1 AND kind='measurement.sample' AND node_id IS NOT NULL),(SELECT count(*) FROM measurements WHERE hub_id=$1)").bind(hub).fetch_one(pool).await?;
    let (expected_watering,actual_watering):(i64,i64)=sqlx::query_as("SELECT (SELECT count(DISTINCT coalesce(payload->>'watering_event_id',event_id::text)) FROM synced_events WHERE hub_id=$1 AND kind IN('watering.started','watering.completed','watering.detected','watering.offline_autonomous')),(SELECT count(*) FROM watering_events WHERE hub_id=$1)").bind(hub).fetch_one(pool).await?;
    Ok(expected_nodes == actual_nodes
        && expected_measurements == actual_measurements
        && expected_watering == actual_watering)
}

/// Static route inventory used to pin the cloud's negative controls.
pub const ROUTES: &[(&str, &str)] = &[
    ("POST", "/api/v1/hubs/{hub_id}/events"),
    ("PUT", "/api/v1/hubs/{hub_id}/photos/{photo_id}"),
    ("DELETE", "/api/v1/hubs/{hub_id}/photos/{photo_id}"),
    ("GET", "/api/v1/hubs/{hub_id}/photos/{photo_id}"),
    ("GET", "/api/v1/hubs/{hub_id}/plants/{plant_id}/photos"),
    ("GET", "/api/v1/hubs"),
    ("GET", "/api/v1/hubs/{hub_id}/nodes"),
    ("GET", "/api/v1/hubs/{hub_id}/plants"),
    (
        "GET",
        "/api/v1/hubs/{hub_id}/plants/{plant_id}/measurements",
    ),
    (
        "GET",
        "/api/v1/hubs/{hub_id}/plants/{plant_id}/watering-events",
    ),
];

#[cfg(test)]
mod tests {
    static PG: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    use super::*;
    #[test]
    fn no_cloud_command_config_or_poll_route() {
        for (method, path) in ROUTES {
            let lower = path.to_ascii_lowercase();
            assert!(!lower.contains("command"));
            assert!(!(method == &"POST" && (lower.contains("config") || lower.contains("policy"))));
            assert!(!lower.contains("instruction"));
        }
    }
    #[test]
    fn all_v1_kinds_are_known() {
        assert!(known_kind("measurement.sample"));
        assert!(known_kind("watering.offline_autonomous"));
        assert!(!known_kind("future.event"));
    }

    /// ADR-005 is canonical; this array is a view of it, not a second opinion.
    ///
    /// The Hub's catalogue is checked against the same fenced block, so the two
    /// programs cannot drift apart without one of the two tests failing. The
    /// concrete drift this guards against was real: the Hub emitted
    /// `node.capabilities_changed` for the ADR's `node.capabilities`, and
    /// nothing on either side said so.
    #[test]
    fn known_kinds_match_adr_005() {
        let adr = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/adr/005-cloud-event-model-and-idempotency.md"),
        )
        .expect("ADR-005 is readable from the cloud-api crate");
        let block = adr
            .split("Event kinds in V1:")
            .nth(1)
            .and_then(|rest| rest.split("```").nth(1))
            .expect("ADR-005 still carries a fenced V1 event-kind block");
        let documented: Vec<&str> = block
            .split_whitespace()
            .filter(|token| {
                token.contains('.')
                    && token
                        .bytes()
                        .all(|c| c.is_ascii_lowercase() || c == b'.' || c == b'_')
            })
            .collect();
        assert_eq!(documented, KNOWN_EVENT_KINDS.to_vec());
    }

    /// A near miss is not a kind. Recognising one would silently reinstate the
    /// mismatch by making both spellings work.
    #[test]
    fn near_miss_kinds_are_not_known() {
        for kind in [
            "node.capabilities_changed",
            "node.capability",
            "plant.binding_removed",
            "plant.deleted",
            "watering.autonomous",
            "Node.Capabilities",
        ] {
            assert!(!known_kind(kind), "{kind} must not be a known kind");
        }
    }
    #[tokio::test]
    async fn every_api_route_needs_the_token_and_health_does_not() {
        use tower::ServiceExt as _;
        // A pool that never connects: the token is checked before any query.
        let pool = sqlx::postgres::PgPoolOptions::new()
            .connect_lazy("postgres://nobody:none@127.0.0.1:1/none")
            .unwrap();
        let app = router(AppState {
            pool,
            metrics: CloudMetrics::new().unwrap(),
            api_token: Some("right-token".into()),
        });
        let call = |method: &str, path: &str, token: Option<&str>| {
            let mut b = axum::http::Request::builder().method(method).uri(path);
            if let Some(t) = token {
                b = b.header("authorization", format!("Bearer {t}"));
            }
            app.clone()
                .oneshot(b.body(axum::body::Body::empty()).unwrap())
        };
        for (method, path) in ROUTES {
            let path = path
                .replace("{hub_id}", "hub-01")
                .replace("{plant_id}", "basil-01")
                .replace("{photo_id}", "photo-0a");
            for token in [None, Some("wrong-token"), Some("right-toke")] {
                let status = call(method, &path, token).await.unwrap().status();
                assert_eq!(
                    status,
                    StatusCode::UNAUTHORIZED,
                    "{method} {path} {token:?}"
                );
            }
        }
        assert_eq!(
            call("GET", "/health/live", None).await.unwrap().status(),
            StatusCode::OK
        );
    }

    #[test]
    fn photo_envelopes_are_checked() {
        assert!(valid_photo_id("photo-01a2b3"));
        assert!(!valid_photo_id("photo-"));
        assert!(!valid_photo_id("../photo-1"));
        assert!(looks_like_jpeg(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0xFF, 0xD9]));
        assert!(!looks_like_jpeg(b"<svg/>"));
    }

    #[tokio::test]
    async fn postgres_photos_are_checked_idempotent_and_deletions_stick() {
        use sha2::Digest as _;
        use tower::ServiceExt as _;
        let Ok(url) = std::env::var("RHIZO_TEST_POSTGRES_URL") else {
            assert!(
                std::env::var_os("RHIZO_REQUIRE_POSTGRES").is_none(),
                "RHIZO_REQUIRE_POSTGRES=1 but RHIZO_TEST_POSTGRES_URL is absent"
            );
            eprintln!(
                "SKIPPING real PostgreSQL test; set RHIZO_REQUIRE_POSTGRES=1 to make this fatal"
            );
            return;
        };
        // One database for every PostgreSQL test, and some clear whole tables.
        let _serial = PG.lock().await;
        let pool = connect(&url).await.unwrap();
        sqlx::query("DELETE FROM plant_photos WHERE hub_id='photo-hub'")
            .execute(&pool)
            .await
            .unwrap();
        let app = router(AppState {
            pool,
            metrics: CloudMetrics::new().unwrap(),
            api_token: Some("s3cret-token".into()),
        });
        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 1, 2, 3, 0xFF, 0xD9];
        let sha: String = sha2::Sha256::digest(&jpeg)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let send = |method: &str, path: &str, body: Vec<u8>, sha: &str, token: &str| {
            axum::http::Request::builder()
                .method(method)
                .uri(path)
                .header("authorization", format!("Bearer {token}"))
                .header("x-rhizo-sha256", sha)
                .header("x-rhizo-plant-id", "basil-01")
                .header("x-rhizo-taken-at", "2026-12-01T10:00:00.000Z")
                .header("x-rhizo-size", "8x8")
                .body(axum::body::Body::from(body))
                .unwrap()
        };
        let path = "/api/v1/hubs/photo-hub/photos/photo-0a1b";
        let status = |r: Response| r.status().as_u16();
        let call = |request| app.clone().oneshot(request);
        assert_eq!(
            status(
                call(send("PUT", path, jpeg.clone(), &sha, "wrong"))
                    .await
                    .unwrap()
            ),
            401
        );
        assert_eq!(
            status(
                call(send("PUT", path, b"<svg/>".to_vec(), &sha, "s3cret-token"))
                    .await
                    .unwrap()
            ),
            415
        );
        assert_eq!(
            status(
                call(send(
                    "PUT",
                    path,
                    jpeg.clone(),
                    &"0".repeat(64),
                    "s3cret-token"
                ))
                .await
                .unwrap()
            ),
            422
        );
        let first = call(send("PUT", path, jpeg.clone(), &sha, "s3cret-token"))
            .await
            .unwrap();
        assert_eq!(first.status().as_u16(), 200);
        let again = call(send("PUT", path, jpeg.clone(), &sha, "s3cret-token"))
            .await
            .unwrap();
        let body = axum::body::to_bytes(again.into_body(), 1024).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["status"],
            "duplicate"
        );
        let list = call(send(
            "GET",
            "/api/v1/hubs/photo-hub/plants/basil-01/photos",
            vec![],
            "",
            "s3cret-token",
        ))
        .await
        .unwrap();
        let body = axum::body::to_bytes(list.into_body(), 4096).await.unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&body).unwrap()["photos"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            status(
                call(send("DELETE", path, vec![], "", "s3cret-token"))
                    .await
                    .unwrap()
            ),
            204
        );
        assert_eq!(
            status(
                call(send("DELETE", path, vec![], "", "s3cret-token"))
                    .await
                    .unwrap()
            ),
            204
        );
        assert_eq!(
            status(
                call(send("GET", path, vec![], "", "s3cret-token"))
                    .await
                    .unwrap()
            ),
            404
        );
        // A late upload of a deleted photo does not bring it back.
        assert_eq!(
            status(
                call(send("PUT", path, jpeg, &sha, "s3cret-token"))
                    .await
                    .unwrap()
            ),
            410
        );
    }

    #[tokio::test]
    async fn postgres_ingest_idempotency_ordering_unknown_and_reprojection() {
        let url = match std::env::var("RHIZO_TEST_POSTGRES_URL") {
            Ok(v) => v,
            Err(_) => {
                assert!(
                    std::env::var_os("RHIZO_REQUIRE_POSTGRES").is_none(),
                    "RHIZO_REQUIRE_POSTGRES=1 but RHIZO_TEST_POSTGRES_URL is absent"
                );
                eprintln!(
                    "SKIPPING real PostgreSQL test; set RHIZO_REQUIRE_POSTGRES=1 to make this fatal"
                );
                return;
            }
        };
        // One database for every PostgreSQL test, and some clear whole tables.
        let _serial = PG.lock().await;
        let pool = connect(&url).await.unwrap();
        for table in [
            "plant_photos",
            "synced_events",
            "measurements",
            "watering_events",
            "node_events",
            "nodes",
            "plants",
            "hub_instances",
        ] {
            sqlx::query(sqlx::AssertSqlSafe(format!("DELETE FROM {table}")))
                .execute(&pool)
                .await
                .unwrap();
        }
        let metrics = CloudMetrics::new().unwrap();
        let old = CloudEvent {
            event_id: Uuid::new_v4(),
            kind: "node.status".into(),
            occurred_at: DateTime::parse_from_rfc3339("2026-08-31T10:00:00.123Z")
                .unwrap()
                .with_timezone(&Utc),
            node_id: Some("node-01".into()),
            plant_id: None,
            payload: json!({"status":"offline"}),
        };
        let newer = CloudEvent {
            event_id: Uuid::new_v4(),
            occurred_at: DateTime::parse_from_rfc3339("2026-08-31T11:00:00.987Z")
                .unwrap()
                .with_timezone(&Utc),
            payload: json!({"status":"online"}),
            ..old.clone()
        };
        let unknown = CloudEvent {
            event_id: Uuid::new_v4(),
            kind: "future.kind".into(),
            occurred_at: newer.occurred_at,
            node_id: None,
            plant_id: None,
            payload: json!({"kept":true}),
        };
        let first = ingest_batch(
            &pool,
            "home-01",
            &[newer.clone(), old.clone(), unknown.clone()],
            &metrics,
        )
        .await
        .unwrap();
        assert!(matches!(first[2], EventResult::Rejected { .. }));
        let replay = ingest_batch(
            &pool,
            "home-01",
            &[newer.clone(), old.clone(), unknown],
            &metrics,
        )
        .await
        .unwrap();
        assert!(
            replay
                .iter()
                .all(|v| matches!(v, EventResult::Duplicate { .. }))
        );
        let ledger: i64 =
            sqlx::query_scalar("SELECT count(*) FROM synced_events WHERE hub_id='home-01'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(ledger, 3);
        let (status, at): (Option<String>, Option<DateTime<Utc>>) = sqlx::query_as(
            "SELECT status,last_seen_at FROM nodes WHERE hub_id='home-01' AND node_id='node-01'",
        )
        .fetch_one(&pool)
        .await
        .unwrap();
        assert_eq!(status.as_deref(), Some("online"));
        assert_eq!(at, Some(newer.occurred_at));
        assert!(projections_consistent(&pool, "home-01").await.unwrap());
        sqlx::query("DELETE FROM nodes WHERE hub_id='home-01' AND node_id='node-01'")
            .execute(&pool)
            .await
            .unwrap();
        assert!(
            !projections_consistent(&pool, "home-01").await.unwrap(),
            "deliberate projection corruption is detected"
        );
        assert_eq!(reproject(&pool, "home-01").await.unwrap(), 3);
        assert!(projections_consistent(&pool, "home-01").await.unwrap());
        let before:Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(row_to_json(t)::jsonb ORDER BY node_id),'[]'::jsonb) FROM (SELECT * FROM nodes WHERE hub_id='home-01')t").fetch_one(&pool).await.unwrap();
        assert_eq!(reproject(&pool, "home-01").await.unwrap(), 3);
        let after:Value=sqlx::query_scalar("SELECT coalesce(jsonb_agg(row_to_json(t)::jsonb ORDER BY node_id),'[]'::jsonb) FROM (SELECT * FROM nodes WHERE hub_id='home-01')t").fetch_one(&pool).await.unwrap();
        assert_eq!(before, after);
        assert_eq!(reproject(&pool, "home-01").await.unwrap(), 3);
        let mut large = Vec::with_capacity(500);
        for index in 0..499 {
            large.push(CloudEvent {
                event_id: Uuid::new_v4(),
                kind: "node.event".into(),
                occurred_at: newer.occurred_at,
                node_id: Some("node-01".into()),
                plant_id: None,
                payload: json!({"severity":"info","index":index}),
            });
        }
        large.push(CloudEvent {
            event_id: Uuid::new_v4(), kind: "measurement.sample".into(), occurred_at: newer.occurred_at,
            node_id: None, plant_id: None,
            payload: json!({"point":"default","kind":"soil_moisture","unit":"vwc_percent","quality":"ok","value":31.5}),
        });
        let partial = ingest_batch(&pool, "partial-01", &large, &metrics)
            .await
            .unwrap();
        assert_eq!(
            partial
                .iter()
                .filter(|v| matches!(v, EventResult::Accepted { .. }))
                .count(),
            499
        );
        assert_eq!(
            partial
                .iter()
                .filter(|v| matches!(v, EventResult::Rejected { .. }))
                .count(),
            1
        );
        let partial_ledger: i64 =
            sqlx::query_scalar("SELECT count(*) FROM synced_events WHERE hub_id='partial-01'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(
            partial_ledger, 500,
            "projection rejection preserves the ledger fact"
        );
        pool.close().await;
    }

    /// Hub observer facts: replayed and out-of-order delivery keeps one row
    /// per event, and the alert view shows the latest Hub revision of each
    /// episode, never the one that arrived last.
    #[tokio::test]
    async fn postgres_observer_events_replay_and_latest_revision() {
        use tower::ServiceExt as _;
        let Ok(url) = std::env::var("RHIZO_TEST_POSTGRES_URL") else {
            assert!(
                std::env::var_os("RHIZO_REQUIRE_POSTGRES").is_none(),
                "RHIZO_REQUIRE_POSTGRES=1 but RHIZO_TEST_POSTGRES_URL is absent"
            );
            eprintln!(
                "SKIPPING real PostgreSQL test; set RHIZO_REQUIRE_POSTGRES=1 to make this fatal"
            );
            return;
        };
        // One database for every PostgreSQL test, and some clear whole tables.
        let _serial = PG.lock().await;
        let pool = connect(&url).await.unwrap();
        for table in ["synced_events", "hub_instances"] {
            sqlx::query(sqlx::AssertSqlSafe(format!(
                "DELETE FROM {table} WHERE hub_id='observer-hub'"
            )))
            .execute(&pool)
            .await
            .unwrap();
        }
        let metrics = CloudMetrics::new().unwrap();
        let at = DateTime::parse_from_rfc3339("2026-12-26T10:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let fact = |revision: i64, stage: &str| CloudEvent {
            event_id: Uuid::new_v4(),
            kind: "observer.event".into(),
            occurred_at: at,
            node_id: Some("node-01".into()),
            plant_id: None,
            payload: json!({"schema_version":1,"revision":revision,"kind":format!("node.offline.{stage}"),"stage":stage,"episode":"ep-1","severity":"warning"}),
        };
        let (active, resolved) = (fact(9, "active"), fact(10, "resolved"));
        // The resolution arrives first, then both again after a reconnect.
        for batch in [
            vec![resolved.clone()],
            vec![active.clone(), resolved.clone()],
            vec![active.clone()],
        ] {
            ingest_batch(&pool, "observer-hub", &batch, &metrics)
                .await
                .unwrap();
        }
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM synced_events WHERE hub_id='observer-hub'")
                .fetch_one(&pool)
                .await
                .unwrap();
        assert_eq!(rows, 2);
        let app = router(AppState {
            pool,
            metrics,
            api_token: Some("s3cret-token".into()),
        });
        let get = |path: &'static str| {
            axum::http::Request::get(path)
                .header("authorization", "Bearer s3cret-token")
                .body(axum::body::Body::empty())
                .unwrap()
        };
        let body = |r: Response| async move {
            serde_json::from_slice::<Value>(
                &axum::body::to_bytes(r.into_body(), 1 << 20).await.unwrap(),
            )
            .unwrap()
        };
        let alerts = body(
            app.clone()
                .oneshot(get("/api/v1/hubs/observer-hub/alerts"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(alerts["items"].as_array().unwrap().len(), 1);
        assert_eq!(alerts["items"][0]["payload"]["stage"], "resolved");
        let journal = body(
            app.oneshot(get("/api/v1/hubs/observer-hub/journal"))
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(journal["items"].as_array().unwrap().len(), 2);
    }
}
