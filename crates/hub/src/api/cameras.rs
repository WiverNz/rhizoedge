//! Plant cameras, photo settings and the plant diary (PRD 180, ADR-029).
//!
//! - `GET`/`POST /cameras`, `GET`/`PUT`/`DELETE /cameras/{id}`: a camera, its
//!   provider, the plants it sees with each plant's region, and its daily
//!   picture time.
//! - `POST /cameras/{id}/capture`: a picture now, one photo per plant.
//! - `POST /cameras/{id}/check`: whether the camera answers, nothing stored.
//! - `GET`/`PUT /photo-settings`: retention, storage limit, backup and the
//!   owner's consent for outside analysis, with the space in use.
//! - `GET /plants/{id}/diary?days=`: the plant's photos with its watering,
//!   light runs, notes and setting changes, newest first.
//!
//! Camera pictures stay on the Hub: none is queued for the Cloud.
#![allow(missing_docs)]
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_storage::BeginWrite as _;
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;

use super::ApiState;
use super::support::{error, storage_error, timestamp};
use crate::camera::{self, Camera, CameraError};

fn invalid(message: &str) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_camera", message)
}

fn hhmm(minute: u16) -> String {
    format!("{:02}:{:02}", minute / 60, minute % 60)
}

async fn camera_json(
    state: &ApiState,
    c: &Camera,
    row: &sqlx::sqlite::SqliteRow,
) -> Result<Value, sqlx::Error> {
    let plants = sqlx::query(
        "SELECT plant_id,x,y,w,h FROM camera_plants WHERE camera_id=? ORDER BY plant_id",
    )
    .bind(&c.camera_id)
    .fetch_all(state.db.pool())
    .await?;
    let mut seen = Vec::new();
    for p in &plants {
        let plant: String = p.get("plant_id");
        let latest: Option<String> = sqlx::query_scalar(
            "SELECT photo_id FROM photos WHERE subject_kind='plant' AND subject_id=? AND camera_id=? ORDER BY taken_at DESC LIMIT 1",
        )
        .bind(&plant)
        .bind(&c.camera_id)
        .fetch_optional(state.db.pool())
        .await?;
        seen.push(json!({
            "plant_id": plant,
            "region": {"x": p.get::<f64, _>("x"), "y": p.get::<f64, _>("y"), "w": p.get::<f64, _>("w"), "h": p.get::<f64, _>("h")},
            "latest_thumb": latest.as_ref().map(|id| format!("/api/v1/photos/{id}/thumb")),
            "latest_full": latest.as_ref().map(|id| format!("/api/v1/photos/{id}/full")),
        }));
    }
    Ok(json!({
        "camera_id": c.camera_id, "name": c.name, "provider": c.provider,
        "endpoint": c.endpoint, "secret_ref": c.secret_ref,
        "equipment_id": row.get::<Option<String>, _>("equipment_id"),
        "node_id": row.get::<Option<String>, _>("node_id"),
        "enabled": c.enabled,
        "capture_time": c.capture_minute.map(hhmm),
        "utc_offset_minutes": c.utc_offset_minutes,
        "plants": seen,
        "last_check_at": row.get::<Option<i64>, _>("last_check_at").map(timestamp),
        "last_check_ok": row.get::<Option<i64>, _>("last_check_ok").map(|v| v != 0),
        "last_error": row.get::<Option<String>, _>("last_error"),
        "last_capture_at": c.last_capture_at.map(timestamp),
        "supported": c.provider != "usb",
        "stores": "hub_only",
        // Node cameras (PRD 200).
        "component_id": row.get::<Option<String>, _>("component_id"),
        "capture_times": row
            .get::<Option<String>, _>("capture_minutes")
            .and_then(|j| serde_json::from_str::<Vec<u16>>(&j).ok())
            .map(|v| v.into_iter().map(hhmm).collect::<Vec<_>>()),
        "timezone": row.get::<Option<String>, _>("timezone"),
        "frame_size": row.get::<Option<String>, _>("frame_size"),
        "quality": row.get::<Option<i64>, _>("quality"),
        "vflip": row.get::<i64, _>("vflip") == 1,
        "hmirror": row.get::<i64, _>("hmirror") == 1,
        "light_for_picture": row.get::<i64, _>("light_for_picture") == 1,
        "config_version": row.get::<i64, _>("config_version"),
        "applied_config_version": row.get::<Option<i64>, _>("applied_config_version"),
        "settings_applied": row.get::<Option<i64>, _>("applied_config_version") == Some(row.get::<i64, _>("config_version")),
        "settings_refused": row.get::<Option<String>, _>("settings_refused"),
    }))
}

async fn one(state: &ApiState, id: &str) -> Response {
    match sqlx::query("SELECT * FROM cameras WHERE camera_id=?")
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
    {
        Ok(Some(row)) => match camera_json(state, &Camera::from_row(&row), &row).await {
            Ok(v) => Json(v).into_response(),
            Err(_) => storage_error(),
        },
        Ok(None) => error(StatusCode::NOT_FOUND, "camera_not_found", "unknown camera"),
        Err(_) => storage_error(),
    }
}

/// `GET /cameras`.
pub async fn list(State(state): State<ApiState>) -> Response {
    let rows = match sqlx::query("SELECT * FROM cameras ORDER BY name")
        .fetch_all(state.db.pool())
        .await
    {
        Ok(r) => r,
        Err(_) => return storage_error(),
    };
    let mut out = Vec::new();
    for row in &rows {
        match camera_json(&state, &Camera::from_row(row), row).await {
            Ok(v) => out.push(v),
            Err(_) => return storage_error(),
        }
    }
    Json(json!({"cameras": out, "providers": camera::PROVIDERS})).into_response()
}

/// `GET /cameras/{id}`.
pub async fn get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    one(&state, &id).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PlantRegion {
    plant_id: String,
    #[serde(default)]
    x: f64,
    #[serde(default)]
    y: f64,
    #[serde(default = "one_f")]
    w: f64,
    #[serde(default = "one_f")]
    h: f64,
}

const fn one_f() -> f64 {
    1.0
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CameraBody {
    #[serde(default)]
    camera_id: Option<String>,
    name: String,
    provider: String,
    #[serde(default)]
    endpoint: Option<String>,
    #[serde(default)]
    secret_ref: Option<String>,
    #[serde(default)]
    equipment_id: Option<String>,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default = "yes")]
    enabled: bool,
    /// `HH:MM` local time of the daily picture; absent: no daily picture.
    #[serde(default)]
    capture_time: Option<String>,
    #[serde(default)]
    utc_offset_minutes: i16,
    #[serde(default)]
    plants: Vec<PlantRegion>,
    /// A Node camera: its Component on `node_id`.
    #[serde(default)]
    component_id: Option<String>,
    /// Several local `HH:MM` picture times, at least 10 minutes apart; when
    /// given it replaces `capture_time`.
    #[serde(default)]
    capture_times: Option<Vec<String>>,
    /// IANA zone; decides the offset through daylight-saving changes.
    #[serde(default)]
    timezone: Option<String>,
    #[serde(default)]
    frame_size: Option<String>,
    #[serde(default)]
    quality: Option<u8>,
    #[serde(default)]
    vflip: bool,
    #[serde(default)]
    hmirror: bool,
    /// Ask for a grow light during a picture, within the Node's light limits.
    #[serde(default)]
    light_for_picture: bool,
}

fn parse_hhmm(t: &str) -> Option<u16> {
    let (h, m) = t.split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

const fn yes() -> bool {
    true
}

async fn store(state: &ApiState, id: &str, body: CameraBody, create: bool) -> Response {
    let name = body.name.trim().to_owned();
    if name.is_empty() || name.chars().count() > 80 {
        return invalid("a name has 1-80 characters");
    }
    if !camera::PROVIDERS.contains(&body.provider.as_str()) {
        return invalid("unknown provider");
    }
    let endpoint = body
        .endpoint
        .map(|e| e.trim().to_owned())
        .filter(|e| !e.is_empty());
    match (body.provider.as_str(), &endpoint) {
        ("http_snapshot" | "esp32_s3", None) => {
            return invalid("this provider needs the camera's local snapshot address");
        }
        ("http_snapshot" | "esp32_s3", Some(e)) if camera::check_endpoint(e).is_err() => {
            return invalid(
                "a camera address is http or https on the local network, without a password in it",
            );
        }
        _ => {}
    }
    if body.secret_ref.as_deref().is_some_and(|s| {
        s.is_empty() || s.len() > 32 || !s.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    }) {
        return invalid("secret_ref names a secret: letters, digits and _ only");
    }
    let minute = match body.capture_time.as_deref() {
        None | Some("") => None,
        Some(t) => match t
            .split_once(':')
            .and_then(|(h, m)| Some((h.parse::<u16>().ok()?, m.parse::<u16>().ok()?)))
        {
            Some((h, m)) if h < 24 && m < 60 => Some(h * 60 + m),
            _ => return invalid("capture_time is HH:MM"),
        },
    };
    if !(-720..=840).contains(&body.utc_offset_minutes) {
        return invalid("utc_offset_minutes must be -720..=840");
    }
    let times: Option<Vec<u16>> = match &body.capture_times {
        None => None,
        Some(list) => {
            let mut v = Vec::new();
            for t in list {
                match parse_hhmm(t) {
                    Some(m) => v.push(m),
                    None => return invalid("capture_times are HH:MM"),
                }
            }
            v.sort_unstable();
            v.dedup();
            let s = rhizo_mqtt_contract::payload::CameraSettings {
                enabled: true,
                schedule_utc_minutes: match rhizo_mqtt_contract::payload::Slots::from_slice(&v) {
                    Some(s) => s,
                    None => return invalid("at most 48 picture times a day"),
                },
                ..Default::default()
            };
            if s.validate().is_err() {
                return invalid("picture times must be at least 10 minutes apart");
            }
            Some(v)
        }
    };
    if body
        .timezone
        .as_deref()
        .is_some_and(|z| z.parse::<chrono_tz::Tz>().is_err())
    {
        return invalid("timezone is an IANA name such as Europe/Berlin");
    }
    if body.frame_size.as_deref().is_some_and(|f| {
        serde_json::from_value::<rhizo_mqtt_contract::payload::FrameSize>(Value::String(f.into()))
            .is_err()
    }) {
        return invalid("frame_size is qvga, vga, svga, hd, uxga, fhd, qxga or qsxga");
    }
    if body.quality.is_some_and(|q| !(4..=63).contains(&q)) {
        return invalid("quality is 4 (best) to 63");
    }
    if body.provider == "camera_node" && (body.node_id.is_none() || body.component_id.is_none()) {
        return invalid("a Node camera names its Node and its Component");
    }
    if body.plants.len() > 20 {
        return invalid("at most 20 plants per camera");
    }
    for p in &body.plants {
        let ok = [p.x, p.y, p.w, p.h].iter().all(|v| v.is_finite())
            && (0.0..1.0).contains(&p.x)
            && (0.0..1.0).contains(&p.y)
            && p.w > 0.02
            && p.h > 0.02
            && p.x + p.w <= 1.000_001
            && p.y + p.h <= 1.000_001;
        if !ok {
            return invalid("a region is x, y, w, h as fractions inside the picture");
        }
        let known: Option<i64> = match sqlx::query_scalar(
            "SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL",
        )
        .bind(&p.plant_id)
        .fetch_optional(state.db.pool())
        .await
        {
            Ok(k) => k,
            Err(_) => return storage_error(),
        };
        if known.is_none() {
            return invalid("unknown plant");
        }
    }
    let now = state.clock.now().timestamp_millis();
    let done = async {
        let mut tx = state.db.pool().begin_write().await?;
        let changed = if create {
            sqlx::query("INSERT INTO cameras(camera_id,equipment_id,name,provider,endpoint,secret_ref,node_id,enabled,capture_minute,utc_offset_minutes,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")
                .bind(id).bind(&body.equipment_id).bind(&name).bind(&body.provider).bind(&endpoint).bind(&body.secret_ref)
                .bind(&body.node_id).bind(i64::from(body.enabled)).bind(minute.map(i64::from)).bind(i64::from(body.utc_offset_minutes)).bind(now).bind(now)
                .execute(&mut *tx).await?.rows_affected()
        } else {
            sqlx::query("UPDATE cameras SET equipment_id=?,name=?,provider=?,endpoint=?,secret_ref=?,node_id=?,enabled=?,capture_minute=?,utc_offset_minutes=?,updated_at=? WHERE camera_id=?")
                .bind(&body.equipment_id).bind(&name).bind(&body.provider).bind(&endpoint).bind(&body.secret_ref)
                .bind(&body.node_id).bind(i64::from(body.enabled)).bind(minute.map(i64::from)).bind(i64::from(body.utc_offset_minutes)).bind(now).bind(id)
                .execute(&mut *tx).await?.rows_affected()
        };
        if changed == 0 {
            return Ok::<_, sqlx::Error>(false);
        }
        sqlx::query("DELETE FROM camera_plants WHERE camera_id=?")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        for p in &body.plants {
            sqlx::query("INSERT OR REPLACE INTO camera_plants(camera_id,plant_id,x,y,w,h) VALUES(?,?,?,?,?,?)")
                .bind(id).bind(&p.plant_id).bind(p.x).bind(p.y).bind(p.w.min(1.0 - p.x)).bind(p.h.min(1.0 - p.y))
                .execute(&mut *tx).await?;
        }
        sqlx::query("UPDATE cameras SET component_id=?,capture_minutes=?,timezone=?,frame_size=?,quality=?,vflip=?,hmirror=?,light_for_picture=? WHERE camera_id=?")
            .bind(&body.component_id)
            .bind(times.as_ref().map(|t| serde_json::to_string(t).unwrap_or_default()))
            .bind(&body.timezone)
            .bind(&body.frame_size)
            .bind(body.quality.map(i64::from))
            .bind(i64::from(body.vflip))
            .bind(i64::from(body.hmirror))
            .bind(i64::from(body.light_for_picture))
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    };
    match done.await {
        Ok(true) => {
            if body.provider == "camera_node"
                && let Err(e) = crate::ingest::sync_camera(
                    &state.db,
                    state.commander.transport().as_ref(),
                    id,
                    state.clock.now(),
                    false,
                )
                .await
            {
                tracing::warn!(camera = id, error = %e, "camera settings not sent");
            }
            let response = one(state, id).await;
            if create {
                (StatusCode::CREATED, response).into_response()
            } else {
                response
            }
        }
        Ok(false) => error(StatusCode::NOT_FOUND, "camera_not_found", "unknown camera"),
        Err(e) if e.to_string().contains("UNIQUE") => error(
            StatusCode::CONFLICT,
            "camera_exists",
            "a camera with this id exists",
        ),
        Err(_) => storage_error(),
    }
}

/// `POST /cameras`.
pub async fn create(State(state): State<ApiState>, Json(body): Json<CameraBody>) -> Response {
    let id = match body.camera_id.as_deref() {
        Some(id)
            if id.len() <= 64
                && !id.is_empty()
                && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-') =>
        {
            id.to_owned()
        }
        Some(_) => return invalid("camera_id has letters, digits and - only"),
        None => format!("cam-{}", &uuid::Uuid::now_v7().simple().to_string()[16..]),
    };
    store(&state, &id, body, true).await
}

/// `PUT /cameras/{id}`.
pub async fn put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<CameraBody>,
) -> Response {
    store(&state, &id, body, false).await
}

/// `DELETE /cameras/{id}`. Its pictures stay with their plants.
pub async fn delete(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match sqlx::query("DELETE FROM cameras WHERE camera_id=?")
        .bind(&id)
        .execute(state.db.pool())
        .await
    {
        Ok(r) if r.rows_affected() == 0 => {
            error(StatusCode::NOT_FOUND, "camera_not_found", "unknown camera")
        }
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

async fn load(state: &ApiState, id: &str) -> Result<Camera, Response> {
    match sqlx::query("SELECT * FROM cameras WHERE camera_id=?")
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
    {
        Ok(Some(row)) => Ok(Camera::from_row(&row)),
        Ok(None) => Err(error(
            StatusCode::NOT_FOUND,
            "camera_not_found",
            "unknown camera",
        )),
        Err(_) => Err(storage_error()),
    }
}

fn refused(e: &CameraError) -> Response {
    let (status, code) = match e {
        CameraError::Unsupported(_) => (StatusCode::NOT_IMPLEMENTED, "provider_unsupported"),
        CameraError::NotLocal => (StatusCode::UNPROCESSABLE_ENTITY, "invalid_camera"),
        CameraError::SecretMissing(_) => (StatusCode::CONFLICT, "camera_secret_missing"),
        CameraError::Unreachable(_) | CameraError::NotAPicture => {
            (StatusCode::BAD_GATEWAY, "camera_unreachable")
        }
    };
    error(status, code, &e.to_string())
}

/// Sends a Node camera a command. The picture arrives through the grant and
/// upload path; the answer says only that the request went out.
async fn node_command(
    state: &ApiState,
    c: &Camera,
    action: rhizo_mqtt_contract::payload::CameraAction,
) -> Response {
    let row = sqlx::query("SELECT node_id, component_id FROM cameras WHERE camera_id=?")
        .bind(&c.camera_id)
        .fetch_one(state.db.pool())
        .await;
    let Ok(row) = row else {
        return storage_error();
    };
    let Some(node) = row.get::<Option<String>, _>("node_id") else {
        return invalid("this camera names no Node");
    };
    let node = node.as_str();
    let Some(component) = row.get::<Option<String>, _>("component_id") else {
        return invalid("this camera names no Component");
    };
    if !c.enabled
        || !crate::ingest::cameras_enabled(&state.db)
            .await
            .unwrap_or(false)
    {
        return error(
            StatusCode::CONFLICT,
            "cameras_off",
            "cameras are switched off",
        );
    }
    let (Ok(node_id), Ok(camera_id)) = (
        rhizo_mqtt_contract::NodeId::parse(node),
        rhizo_mqtt_contract::payload::SensorId::parse(&component),
    ) else {
        return invalid("the Node or Component id is malformed");
    };
    let now = state.clock.now().timestamp_millis();
    let command = rhizo_mqtt_contract::payload::CameraCommand {
        command_id: rhizo_mqtt_contract::CommandId::from_uuid(uuid::Uuid::now_v7()),
        camera_id,
        action,
        issued_at_ms: rhizo_mqtt_contract::UtcMillis(now),
        expires_at_ms: rhizo_mqtt_contract::UtcMillis(now + 60_000),
    };
    let envelope = rhizo_mqtt_contract::Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: rhizo_mqtt_contract::MessageKind::CommandCamera,
        message_id: rhizo_mqtt_contract::MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node_id.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: &command,
    };
    let Ok(payload) = envelope.to_json() else {
        return storage_error();
    };
    match state
        .commander
        .transport()
        .publish(
            rhizo_mqtt_contract::Topic::CommandCamera(node_id).as_string(),
            payload.into_bytes(),
            false,
        )
        .await
    {
        Ok(()) => (
            StatusCode::ACCEPTED,
            Json(json!({"camera_id": c.camera_id, "requested": true, "command_id": command.command_id.to_string()})),
        )
            .into_response(),
        Err(_) => error(StatusCode::BAD_GATEWAY, "broker_unavailable", "the broker did not take the command"),
    }
}

/// `POST /cameras/{id}/capture`.
pub async fn capture(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let c = match load(&state, &id).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if c.provider == "camera_node" {
        return node_command(
            &state,
            &c,
            rhizo_mqtt_contract::payload::CameraAction::Capture,
        )
        .await;
    }
    let now = state.clock.now().timestamp_millis();
    match camera::capture_and_store(&state.db, &c, now).await {
        Ok(Ok(ids)) => {
            let mut photos = Vec::new();
            for photo in &ids {
                let row = sqlx::query(concat!(
                    "SELECT ",
                    super::photos::columns!(),
                    " FROM photos WHERE photo_id=?"
                ))
                .bind(photo)
                .fetch_optional(state.db.pool())
                .await;
                if let Ok(Some(row)) = row {
                    photos.push(super::photos::photo_json(&row));
                }
            }
            (
                StatusCode::CREATED,
                Json(json!({"camera_id": id, "photos": photos})),
            )
                .into_response()
        }
        Ok(Err(e)) => refused(&e),
        Err(_) => storage_error(),
    }
}

/// `POST /cameras/{id}/check`.
pub async fn check(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let c = match load(&state, &id).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    if c.provider == "camera_node" {
        return node_command(
            &state,
            &c,
            rhizo_mqtt_contract::payload::CameraAction::Check,
        )
        .await;
    }
    let now = state.clock.now().timestamp_millis();
    let outcome = camera::capture(&c, now).await;
    let problem = outcome.as_ref().err().map(ToString::to_string);
    if camera::record_check(&state.db, &id, now, problem.as_deref())
        .await
        .is_err()
    {
        return storage_error();
    }
    match outcome {
        Ok(bytes) => {
            Json(json!({"camera_id": id, "ok": true, "bytes": bytes.len()})).into_response()
        }
        Err(e) => refused(&e),
    }
}

async fn settings_json(state: &ApiState) -> Response {
    let s = match camera::settings(&state.db).await {
        Ok(s) => s,
        Err(_) => return storage_error(),
    };
    let usage = sqlx::query(
        "SELECT p.source, count(DISTINCT p.photo_id) AS n, coalesce(sum(length(d.bytes)),0) AS bytes
         FROM photos p JOIN photo_data d ON d.photo_id=p.photo_id GROUP BY p.source",
    )
    .fetch_all(state.db.pool())
    .await
    .unwrap_or_default();
    let by: Vec<Value> = usage
        .iter()
        .map(|r| json!({"source": r.get::<String, _>("source"), "photos": r.get::<i64, _>("n"), "bytes": r.get::<i64, _>("bytes")}))
        .collect();
    let total: i64 = by.iter().filter_map(|v| v["bytes"].as_i64()).sum();
    Json(json!({
        "camera_retention_days": s.camera_retention_days,
        "retain_manual": s.retain_manual,
        "max_storage_mb": s.max_storage_mb,
        "in_backup": s.in_backup,
        "external_ai_allowed": s.external_ai_allowed,
        "cameras_enabled": crate::ingest::cameras_enabled(&state.db).await.unwrap_or(true),
        "usage": {"by_source": by, "bytes": total, "percent_of_limit": total as f64 / (s.max_storage_mb as f64 * 1024.0 * 1024.0) * 100.0},
        "privacy": "pictures stay on the Hub; camera pictures are never sent anywhere; no video or sound is recorded",
    }))
    .into_response()
}

/// `GET /photo-settings`.
pub async fn settings_get(State(state): State<ApiState>) -> Response {
    settings_json(&state).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsBody {
    camera_retention_days: i64,
    retain_manual: bool,
    max_storage_mb: i64,
    in_backup: bool,
    /// The owner's explicit consent for sending pictures to an outside
    /// analysis service. Nothing uses it yet; it stays off until they agree.
    #[serde(default)]
    external_ai_allowed: bool,
    /// The master switch for every camera; absent keeps the current one.
    #[serde(default)]
    cameras_enabled: Option<bool>,
}

/// `PUT /photo-settings`.
pub async fn settings_put(State(state): State<ApiState>, Json(b): Json<SettingsBody>) -> Response {
    if !(1..=3650).contains(&b.camera_retention_days)
        || !(16..=1_048_576).contains(&b.max_storage_mb)
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_settings",
            "retention is 1-3650 days, the limit 16 MB-1 TB",
        );
    }
    let now = state.clock.now().timestamp_millis();
    if sqlx::query("INSERT INTO photo_settings(singleton,camera_retention_days,retain_manual,max_storage_mb,in_backup,external_ai_allowed,updated_at) VALUES(1,?,?,?,?,?,?)
        ON CONFLICT(singleton) DO UPDATE SET camera_retention_days=excluded.camera_retention_days,retain_manual=excluded.retain_manual,max_storage_mb=excluded.max_storage_mb,in_backup=excluded.in_backup,external_ai_allowed=excluded.external_ai_allowed,updated_at=excluded.updated_at")
        .bind(b.camera_retention_days).bind(i64::from(b.retain_manual)).bind(b.max_storage_mb)
        .bind(i64::from(b.in_backup)).bind(i64::from(b.external_ai_allowed)).bind(now)
        .execute(state.db.pool()).await.is_err()
    {
        return storage_error();
    }
    if let Some(on) = b.cameras_enabled {
        if sqlx::query("UPDATE photo_settings SET cameras_enabled=? WHERE singleton=1")
            .bind(i64::from(on))
            .execute(state.db.pool())
            .await
            .is_err()
        {
            return storage_error();
        }
        // Retained, so a Node that is away gets it when it returns.
        if let Err(e) = crate::ingest::sync_all(
            &state.db,
            state.commander.transport().as_ref(),
            state.clock.now(),
        )
        .await
        {
            tracing::warn!(error = %e, "camera master switch not sent to every Node");
        }
    }
    if camera::enforce_retention(&state.db, now).await.is_err() {
        return storage_error();
    }
    settings_json(&state).await
}

#[derive(Deserialize)]
pub struct DiaryQuery {
    #[serde(default)]
    days: Option<i64>,
}

/// `GET /plants/{id}/diary`.
pub async fn diary(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<DiaryQuery>,
) -> Response {
    let days = q.days.unwrap_or(30).clamp(1, 3660);
    let now = state.clock.now().timestamp_millis();
    let from = now - days * 86_400_000;
    let known: Option<i64> =
        match sqlx::query_scalar("SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
        {
            Ok(k) => k,
            Err(_) => return storage_error(),
        };
    if known.is_none() {
        return error(StatusCode::NOT_FOUND, "plant_not_found", "unknown plant");
    }
    let pool = state.db.pool();
    let photos: Vec<Value> = match sqlx::query(concat!(
        "SELECT ",
        super::photos::columns!(),
        " FROM photos WHERE subject_kind='plant' AND subject_id=? AND taken_at>=? ORDER BY taken_at DESC LIMIT 1000"
    ))
    .bind(&id).bind(from).fetch_all(pool).await
    {
        Ok(rows) => rows.iter().map(super::photos::photo_json).collect(),
        Err(_) => return storage_error(),
    };
    let mut events: Vec<Value> = Vec::new();
    for r in sqlx::query("SELECT started_at, delivered_ml, requested_ml, mode, status FROM watering_events WHERE plant_id=? AND started_at>=? ORDER BY started_at DESC LIMIT 500")
        .bind(&id).bind(from).fetch_all(pool).await.unwrap_or_default()
    {
        events.push(json!({
            "kind": "watering", "at": timestamp(r.get("started_at")),
            "volume_ml": r.get::<Option<f64>, _>("delivered_ml").or(r.get::<Option<f64>, _>("requested_ml")),
            "mode": r.get::<String, _>("mode"), "status": r.get::<String, _>("status"),
        }));
    }
    // Light runs of the lamps that light this plant.
    for r in sqlx::query(
        "SELECT l.at, l.level, l.source, e.name FROM light_switch_log l
         JOIN grow_lights g ON g.node_id=l.node_id AND g.actuator_id=l.actuator_id
         JOIN equipment e ON e.equipment_id=g.equipment_id
         JOIN equipment_plants p ON p.equipment_id=g.equipment_id
         WHERE p.plant_id=? AND l.at>=? ORDER BY l.at DESC LIMIT 1000",
    )
    .bind(&id)
    .bind(from)
    .fetch_all(pool)
    .await
    .unwrap_or_default()
    {
        events.push(json!({
            "kind": if r.get::<i64, _>("level") > 0 { "light_on" } else { "light_off" },
            "at": timestamp(r.get("at")), "level": r.get::<i64, _>("level"),
            "source": r.get::<String, _>("source"), "lamp": r.get::<String, _>("name"),
        }));
    }
    for r in sqlx::query("SELECT started_at, event_type, note FROM annotations WHERE plant_id=? AND deleted_at IS NULL AND started_at>=? ORDER BY started_at DESC LIMIT 500")
        .bind(&id).bind(from).fetch_all(pool).await.unwrap_or_default()
    {
        events.push(json!({
            "kind": "annotation", "at": timestamp(r.get("started_at")),
            "type": r.get::<String, _>("event_type"), "note": r.get::<Option<String>, _>("note"),
        }));
    }
    // Settings changed through the API: the request path names the plant.
    for r in sqlx::query(
        "SELECT at, method, path FROM audit_log WHERE at>=? AND status BETWEEN 200 AND 299 AND method IN ('PUT','PATCH','POST')
         AND (path LIKE '/api/v1/plants/' || ?2 || '/%' OR path = '/api/v1/plants/' || ?2)
         AND path NOT LIKE '%/vision-report' ORDER BY at DESC LIMIT 500",
    )
    .bind(from).bind(&id).fetch_all(pool).await.unwrap_or_default()
    {
        let path: String = r.get("path");
        let what = path.trim_start_matches(&format!("/api/v1/plants/{id}")).trim_start_matches('/');
        events.push(json!({
            "kind": "setting_changed", "at": timestamp(r.get("at")),
            "setting": if what.is_empty() { "plant" } else { what.split('/').next().unwrap_or("plant") },
        }));
    }
    events.sort_by(|a, b| b["at"].as_str().cmp(&a["at"].as_str()));
    Json(json!({"plant_id": id, "days": days, "photos": photos, "events": events})).into_response()
}

/// `POST /plants/{id}/vision-report`: advice from the last 14 days of
/// pictures, made now by the local provider and kept for the day.
pub async fn vision_report(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    match crate::vision::report_for(&state.db, &id, now, 14).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "no_pictures",
            "no pictures of this plant in 14 days",
        ),
        Err(_) => storage_error(),
    }
}

/// `GET /plants/{id}/vision-report`: the latest stored report.
pub async fn vision_report_get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match sqlx::query_scalar::<_, String>(
        "SELECT report FROM vision_reports WHERE plant_id=? ORDER BY day DESC, created_at DESC LIMIT 1",
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await
    {
        Ok(Some(r)) => Json(serde_json::from_str::<Value>(&r).unwrap_or(Value::Null)).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "no_report", "no report yet"),
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::TestApi;
    use serde_json::json;

    #[tokio::test]
    async fn a_simulated_camera_takes_one_cropped_local_photo_per_plant() {
        let api = TestApi::start().await;
        api.plant("p1").await;
        api.plant("p2").await;
        let (code, cam) = api
            .json("POST", "/api/v1/cameras", json!({
                "camera_id": "shelf", "name": "Shelf camera", "provider": "simulated", "capture_time": "10:00",
                "plants": [{"plant_id": "p1", "x": 0.0, "y": 0.0, "w": 0.5, "h": 1.0},
                           {"plant_id": "p2", "x": 0.5, "y": 0.0, "w": 0.5, "h": 1.0}]}))
            .await;
        assert_eq!(code, 201, "{cam}");
        let (code, shot) = api
            .json("POST", "/api/v1/cameras/shelf/capture", json!({}))
            .await;
        assert_eq!(code, 201, "{shot}");
        let photos = shot["photos"].as_array().unwrap();
        assert_eq!(photos.len(), 2);
        assert_eq!(photos[0]["source"], "camera");
        assert_eq!(photos[0]["width"], 320);
        assert!(
            photos[0]["cloud"].is_null(),
            "camera pictures are never queued for the Cloud"
        );
        let queued: i64 = sqlx::query_scalar("SELECT count(*) FROM photo_sync")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert_eq!(queued, 0);
        let (_, list) = api.get("/api/v1/cameras").await;
        assert!(list["cameras"][0]["plants"][0]["latest_thumb"].is_string());
        let (_, diary) = api.get("/api/v1/plants/p1/diary?days=7").await;
        assert_eq!(diary["photos"].as_array().unwrap().len(), 1);

        // Retention: a year-old camera picture goes, a manual one stays.
        sqlx::query("UPDATE photos SET taken_at=taken_at-400*86400000 WHERE subject_id='p2'")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (code, s) = api.json("PUT", "/api/v1/photo-settings", json!({
            "camera_retention_days": 365, "retain_manual": true, "max_storage_mb": 64, "in_backup": false})).await;
        assert_eq!(code, 200, "{s}");
        assert_eq!(s["external_ai_allowed"], false);
        let left: i64 = sqlx::query_scalar("SELECT count(*) FROM photos")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert_eq!(left, 1);
    }

    #[tokio::test]
    async fn network_cameras_must_be_local_and_unbuilt_providers_say_so() {
        let api = TestApi::start().await;
        for (body, why) in [
            (
                json!({"name": "x", "provider": "http_snapshot", "endpoint": "http://example.com/snap.jpg"}),
                "internet",
            ),
            (
                json!({"name": "x", "provider": "http_snapshot", "endpoint": "http://u:p@192.168.1.9/snap"}),
                "password in the URL",
            ),
            (json!({"name": "x", "provider": "esp32_s3"}), "no address"),
            (json!({"name": "x", "provider": "webcam"}), "unknown"),
        ] {
            let (code, b) = api.json("POST", "/api/v1/cameras", body).await;
            assert_eq!(code, 422, "{why}: {b}");
        }
        let (code, _) = api
            .json(
                "POST",
                "/api/v1/cameras",
                json!({"camera_id": "usb", "name": "USB", "provider": "usb"}),
            )
            .await;
        assert_eq!(code, 201);
        let (code, b) = api
            .json("POST", "/api/v1/cameras/usb/check", json!({}))
            .await;
        assert_eq!(
            (code.as_u16(), b["error"]["code"].as_str()),
            (501, Some("provider_unsupported"))
        );
        let (_, cam) = api.get("/api/v1/cameras/usb").await;
        assert_eq!(cam["last_check_ok"], false);
    }
}
