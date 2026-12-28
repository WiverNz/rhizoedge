//! Firmware registry, updates, rollback and diagnostics of Nodes (M13-025,
//! M13-027, protocol §5.17). The logic is in [`crate::firmware`].
use super::{ApiState, support::error};
use crate::firmware::{self, Refusal, Request};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use rhizo_mqtt_contract::payload::{LogLevel, LogLevelRequest, MAX_LOG_LEVEL_MINUTES};
use serde::Deserialize;

fn refused(r: Refusal) -> Response {
    error(
        StatusCode::from_u16(r.status).unwrap_or(StatusCode::CONFLICT),
        r.code,
        &r.message,
    )
}

fn answer(result: Result<serde_json::Value, Refusal>, ok: StatusCode) -> Response {
    match result {
        Ok(v) => (ok, Json(v)).into_response(),
        Err(r) => refused(r),
    }
}

fn source(headers: &HeaderMap) -> String {
    ["x-rhizo-client", "origin"]
        .iter()
        .find_map(|h| headers.get(*h)?.to_str().ok())
        .unwrap_or("program")
        .chars()
        .take(100)
        .collect()
}

/// `GET /firmware`.
pub async fn list(State(state): State<ApiState>) -> Response {
    answer(firmware::list(&state.db).await, StatusCode::OK)
}

/// `POST /firmware`: a package from `scripts/firmware/firmware-release.py`.
pub async fn import(State(state): State<ApiState>, body: Bytes) -> Response {
    if body.len() > firmware::MAX_PACKAGE_BYTES {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "package_too_large",
            "a firmware package is at most 4 MiB",
        );
    }
    let now = state.clock.now().timestamp_millis();
    answer(
        firmware::import(&state.db, now, &body).await,
        StatusCode::CREATED,
    )
}

/// `DELETE /firmware/{id}`.
pub async fn delete(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match firmware::delete(&state.db, &id).await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(r) => refused(r),
    }
}

/// `GET /nodes/{id}/firmware`.
pub async fn node(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let mut result = firmware::node_view(&state.db, &id, now).await;
    if let Ok(v) = result.as_mut() {
        v["download_available"] = state.commander.ingest().is_some().into();
    }
    answer(result, StatusCode::OK)
}

async fn send(state: &ApiState, headers: &HeaderMap, id: &str, request: Request) -> Response {
    let sender = firmware::Sender {
        db: &state.db,
        transport: state.commander.transport(),
        ingest: state.commander.ingest(),
        now: state.clock.now(),
        source: source(headers),
    };
    answer(
        firmware::send(&sender, id, request).await,
        StatusCode::ACCEPTED,
    )
}

/// Body of `POST /nodes/{id}/firmware/update`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UpdateBody {
    /// The release to install.
    pub release_id: String,
}

/// `POST /nodes/{id}/firmware/update`.
pub async fn update(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<UpdateBody>,
) -> Response {
    send(&state, &headers, &id, Request::Update(body.release_id)).await
}

/// `POST /nodes/{id}/firmware/rollback`.
pub async fn rollback(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    send(&state, &headers, &id, Request::Rollback).await
}

/// `POST /nodes/{id}/firmware/cancel`.
pub async fn cancel(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    send(&state, &headers, &id, Request::Cancel).await
}

/// `POST /nodes/{id}/diagnostics`: ask once; the answer arrives on its own.
pub async fn request_diagnostics(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    send(&state, &headers, &id, Request::Diagnostics).await
}

/// `POST /nodes/{id}/identify`: flash the Node's status LED for 15 s.
pub async fn identify(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    send(&state, &headers, &id, Request::Identify).await
}

/// `POST /nodes/{id}/restart`: restart with the pump off. The Node refuses it
/// during a dose or an update and within two minutes of the last one, and
/// reports it done after the restart.
pub async fn restart(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Response {
    send(&state, &headers, &id, Request::Restart).await
}

/// `GET /nodes/{id}/diagnostics`.
pub async fn diagnostics(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    answer(firmware::diagnostics(&state.db, &id).await, StatusCode::OK)
}

/// Body of `POST /nodes/{id}/log-level`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LogLevelBody {
    /// `error` to `trace`.
    pub level: LogLevel,
    /// 1 to 120.
    pub minutes: u16,
}

/// `POST /nodes/{id}/log-level`: a temporary level; the default returns by itself.
pub async fn log_level(
    State(state): State<ApiState>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(body): Json<LogLevelBody>,
) -> Response {
    if body.minutes == 0 || body.minutes > MAX_LOG_LEVEL_MINUTES {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_minutes",
            "minutes must be 1 to 120",
        );
    }
    let request = Request::LogLevel(LogLevelRequest {
        level: body.level,
        minutes: body.minutes,
    });
    send(&state, &headers, &id, request).await
}

/// Body of `PUT /nodes/{id}/experimental`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExperimentalBody {
    /// Whether the Node takes experimental releases.
    pub experimental: bool,
}

/// `PUT /nodes/{id}/experimental`.
pub async fn experimental(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<ExperimentalBody>,
) -> Response {
    match firmware::set_experimental(&state.db, &id, body.experimental).await {
        Ok(()) => (
            StatusCode::OK,
            Json(serde_json::json!({"node_id": id, "experimental": body.experimental})),
        )
            .into_response(),
        Err(r) => refused(r),
    }
}
