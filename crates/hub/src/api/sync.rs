//! Operator visibility into the optional cloud outbox.
#![allow(missing_docs)]
use super::ApiState;
use axum::{
    Json,
    extract::{Query, State},
    http::StatusCode,
};
use serde::Deserialize;
use serde_json::{Value, json};
#[derive(Deserialize)]
pub struct Limit {
    limit: Option<u32>,
}
pub async fn status(State(s): State<ApiState>) -> Result<Json<Value>, StatusCode> {
    let (enabled, outbox_max_rows) = rhizo_storage::repo::outbox::settings(&s.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let (pending, quarantined) = rhizo_storage::repo::outbox::counts(&s.db)
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    let fail = |_| StatusCode::INTERNAL_SERVER_ERROR;
    // The newest failure of a row still waiting: the Cloud did not take it.
    let outbox_error: Option<String> = sqlx::query_scalar(
        "SELECT last_error FROM pending_cloud_events WHERE status='pending' AND attempts>0 AND last_error IS NOT NULL ORDER BY next_attempt_at DESC LIMIT 1",
    )
    .fetch_optional(s.db.pool())
    .await
    .map_err(fail)?;
    let photos: (i64, i64, i64, Option<i64>) = sqlx::query_as(
        "SELECT coalesce(sum(state='pending'),0), coalesce(sum(state='synced'),0),
                coalesce(sum(state='rejected'),0), max(synced_at) FROM photo_sync",
    )
    .fetch_one(s.db.pool())
    .await
    .map_err(fail)?;
    let photo_error: Option<String> = sqlx::query_scalar(
        "SELECT last_error FROM photo_sync WHERE state='pending' AND attempts>0 AND last_error IS NOT NULL ORDER BY next_attempt_at DESC LIMIT 1",
    )
    .fetch_optional(s.db.pool())
    .await
    .map_err(fail)?;
    let rejected_error: Option<String> = sqlx::query_scalar(
        "SELECT last_error FROM photo_sync WHERE state='rejected' ORDER BY queued_at DESC LIMIT 1",
    )
    .fetch_optional(s.db.pool())
    .await
    .map_err(fail)?;
    let events_at = s.metrics.cloud_last_success.get().saturating_mul(1000);
    let last_contact = photos.3.unwrap_or(0).max(events_at);
    // Rows waiting out their back-off keep their last error; a delivery in the
    // last 30 s shows the Cloud is back, so that is catching up, not away.
    let recent = s
        .clock
        .now()
        .timestamp_millis()
        .saturating_sub(last_contact)
        < 30_000;
    let failing = (outbox_error.is_some() || photo_error.is_some()) && !recent;
    let state = if !enabled {
        "off"
    } else if failing {
        "unreachable"
    } else if pending > 0 || photos.0 > 0 {
        "syncing"
    } else {
        "ok"
    };
    Ok(Json(json!({
        "enabled": enabled, "state": state,
        "outbox_max_rows": outbox_max_rows, "pending": pending, "quarantined": quarantined,
        "last_success_timestamp_seconds": s.metrics.cloud_last_success.get(),
        "last_contact_at": (last_contact > 0).then(|| super::support::timestamp(last_contact)).flatten(),
        "last_error": outbox_error.or(photo_error),
        "batch_size": s.metrics.cloud_batch_size.get(),
        "photos": {"pending": photos.0, "synced": photos.1, "rejected": photos.2, "last_rejection": rejected_error},
    })))
}
pub async fn quarantined(
    State(s): State<ApiState>,
    Query(q): Query<Limit>,
) -> Result<Json<Value>, StatusCode> {
    let rows = rhizo_storage::repo::outbox::quarantined(&s.db, q.limit.unwrap_or(100))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    Ok(Json(json!({"items":rows})))
}
