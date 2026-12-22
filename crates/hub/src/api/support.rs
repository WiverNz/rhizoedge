//! Shared REST helpers.
//!
//! One error shape and one timestamp format across every endpoint, so a client
//! written against the Node endpoints parses the plant ones unchanged
//! (`http-api-boundaries.md` §1).
use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use chrono::{SecondsFormat, TimeZone, Utc};

/// What this program was built from, for the page about the system.
#[must_use]
pub fn build() -> serde_json::Value {
    serde_json::json!({
        "version": env!("RHIZO_BUILD_VERSION"),
        "debug": cfg!(debug_assertions),
        "protocol_version": rhizo_mqtt_contract::PROTOCOL_VERSION,
        "platform": format!("{}/{}", std::env::consts::OS, std::env::consts::ARCH),
    })
}

/// The documented error envelope.
#[must_use]
pub fn error(status: StatusCode, code: &str, message: &str) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"code":code,"message":message,"details":{}}})),
    )
        .into_response()
}

/// The documented error envelope with structured detail.
#[must_use]
pub fn error_with(
    status: StatusCode,
    code: &str,
    message: &str,
    details: serde_json::Value,
) -> Response {
    (
        status,
        Json(serde_json::json!({"error":{"code":code,"message":message,"details":details}})),
    )
        .into_response()
}

/// Runs a storage operation, waiting out a transient SQLite busy.
///
/// SQLite serialises writers even under WAL, and the Hub has three of them: the
/// control loop, the ingestion pipeline, and this API. A request that arrives
/// while one of the others holds the write lock is *queued*, not failed - the
/// ingestion pipeline has taken that view since M3, and an operator's dose
/// request deserves the same.
///
/// Only [`StorageError::Busy`] is retried, which `classify` already names
/// transient. A constraint violation or an I/O error returns on the first
/// attempt, unchanged: this makes a caller wait, it does not make a failure
/// disappear.
///
/// # Errors
///
/// Returns the last failure when every attempt was busy, or the first failure
/// of any other kind.
pub async fn with_busy_retry<T, F, Fut>(mut operation: F) -> Result<T, rhizo_storage::StorageError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, rhizo_storage::StorageError>>,
{
    let mut delay = std::time::Duration::from_millis(25);
    for attempt in 0..4 {
        match operation().await {
            Ok(value) => return Ok(value),
            Err(rhizo_storage::StorageError::Busy(reason)) if attempt < 3 => {
                tracing::warn!(attempt = attempt + 1, %reason, "retrying a busy SQLite read");
                tokio::time::sleep(delay).await;
                delay *= 2;
            }
            Err(error) => return Err(error),
        }
    }
    unreachable!("the bounded retry loop always returns")
}

/// Refuses unattended watering of a plant whose pump is not released. A plant
/// without a pump passes: it has nothing to run.
pub async fn require_pump(state: &super::ApiState, plant: &str) -> Result<(), Box<Response>> {
    let node: Option<String> =
        sqlx::query_scalar("SELECT node_id FROM actuator_bindings WHERE plant_id=?")
            .bind(plant)
            .fetch_optional(state.db.pool())
            .await
            .map_err(|_| Box::new(storage_error()))?;
    match node {
        Some(node) if !state.commander.pump_released(&node) => {
            Err(Box::new(pump_not_released(&node)))
        }
        _ => Ok(()),
    }
}

/// The answer while a pump is not released on this Hub (`control.pump_nodes`).
pub fn pump_not_released(node: &str) -> Response {
    error_with(
        StatusCode::CONFLICT,
        "pump_not_released",
        "this pump is blocked on the Hub until a person has checked its driver and wiring and \
         added the Node to control.pump_nodes",
        serde_json::json!({ "node_id": node }),
    )
}

/// A storage failure, reported without leaking the query.
#[must_use]
pub fn storage_error() -> Response {
    error(
        StatusCode::INTERNAL_SERVER_ERROR,
        "storage_error",
        "the request could not be served from storage",
    )
}

/// RFC 3339 in UTC, milliseconds, as every other endpoint renders time.
#[must_use]
pub fn timestamp(value: i64) -> Option<serde_json::Value> {
    Utc.timestamp_millis_opt(value)
        .single()
        .map(|v| serde_json::Value::String(v.to_rfc3339_opts(SecondsFormat::Millis, true)))
}

/// Every recorded lockout of a plant, as the API renders it.
///
/// **Display order, not write order**: best-ranked reason first
/// (`display_rank` - latches, then holds), then the stored name, so the same
/// records always read the same way. Each entry names its `kind`; a hold
/// carries `hold_until` and is never `operator_clearable`; a latch is cleared by
/// naming its `reason` exactly. `recognised: false` marks a stored name this
/// Hub does not know, for example one written by a newer version, which
/// still refuses watering until an operator clears it by that name. Callers
/// pass `repo::lockout::active`, so an expired hold never appears here.
#[must_use]
pub fn lockouts_json(records: &[rhizo_storage::repo::lockout::LockoutRecord]) -> serde_json::Value {
    let mut ordered: Vec<&rhizo_storage::repo::lockout::LockoutRecord> = records.iter().collect();
    ordered.sort_by(|a, b| {
        let rank = |record: &rhizo_storage::repo::lockout::LockoutRecord| {
            rhizo_domain::irrigation::display_rank(
                crate::plant::lockout_from_str(&record.reason)
                    .unwrap_or(rhizo_domain::LockoutReason::Unknown),
            )
        };
        rank(a).cmp(&rank(b)).then_with(|| a.reason.cmp(&b.reason))
    });
    serde_json::Value::Array(
        ordered
            .into_iter()
            .map(|record| {
                let latch = record.kind == rhizo_storage::repo::lockout::LockoutKind::Latch;
                let recognised = crate::plant::lockout_from_str(&record.reason)
                    .is_some_and(|reason| reason != rhizo_domain::LockoutReason::Unknown)
                    || record.reason == "unknown";
                serde_json::json!({
                    "reason": record.reason,
                    "kind": record.kind.as_str(),
                    "since": timestamp(record.since),
                    "hold_until": record.hold_until.and_then(timestamp),
                    "operator_clearable": latch,
                    "recognised": recognised,
                })
            })
            .collect(),
    )
}

/// RFC 3339 in, Hub milliseconds out.
#[must_use]
pub fn parse_timestamp(value: &str) -> Option<i64> {
    chrono::DateTime::parse_from_rfc3339(value)
        .ok()
        .map(|v| v.timestamp_millis())
}
