//! `GET /storage`: database size, retention and expected growth. Read only.
#![allow(missing_docs)]
use super::ApiState;
use super::support::{storage_error, timestamp};
use crate::retention::{database_bytes, free_disk_bytes, keep, pressure};
use axum::{
    Json,
    extract::State,
    response::{IntoResponse, Response},
};
use rhizo_storage::{StorageError, repo::query, repo::rollup};
use serde_json::{Value, json};

const DAY_MS: i64 = 86_400_000;
/// Average bytes per row with its indexes, measured with `dbstat`. Estimates.
const RAW: i64 = 530;
const SUMMARY: i64 = 75;
const EVENT: i64 = 280;
const MARKER: i64 = 155;

async fn report(state: &ApiState) -> Result<Value, StorageError> {
    let db = &state.db;
    let now = state.clock.now().timestamp_millis();
    let progress = rollup::state(db).await?;
    let pending = rollup::pending_from(db, &progress).await?;
    let (used, reusable) = database_bytes(db).await?;
    let free = db.file().and_then(free_disk_bytes);
    let config = &state.retention;
    let pressure = pressure(config, used, free);
    let keep = keep(config, pressure);
    let one = async |sql: &'static str, at: i64| -> Result<i64, StorageError> {
        sqlx::query_scalar(sql)
            .bind(at)
            .fetch_one(db.pool())
            .await
            .map_err(|e| StorageError::Database(e.to_string()))
    };
    let day = now - DAY_MS;
    let raw = one(
        "SELECT count(*) FROM measurements WHERE received_at>=?",
        day,
    )
    .await?;
    let markers = one(
        "SELECT count(*) FROM processed_messages WHERE received_at>=?",
        day,
    )
    .await?;
    // Per device, because the index starts with the device.
    let events = one(
        "SELECT coalesce(sum((SELECT count(*) FROM device_events e WHERE e.device_id=d.device_id AND e.occurred_at>=?)),0) FROM devices d",
        day,
    )
    .await?;
    let minutes = one(
        "SELECT count(*) FROM measurement_streams s JOIN measurement_rollups r ON r.resolution_s=60 AND r.stream_id=s.stream_id AND r.bucket_at>=?",
        day,
    )
    .await?;
    let quarters = one(
        "SELECT count(*) FROM measurement_streams s JOIN measurement_rollups r ON r.resolution_s=900 AND r.stream_id=s.stream_id AND r.bucket_at>=?",
        day,
    )
    .await?;
    let tier = |name: &str, seconds: i64, days: u32, from: i64| {
        json!({
            "name":name, "resolution_seconds":seconds,
            "keep_days":(days > 0).then_some(days),
            "complete_from":(from > 0).then(|| timestamp(from)).flatten(),
        })
    };
    // What each source adds in a day, and how many days of it are kept. `None`
    // is kept for ever.
    let forever = |days: u32| (days > 0).then_some(i64::from(days));
    let sources = [
        ("raw_samples", raw, RAW, forever(keep.raw_days)),
        (
            "minute_summaries",
            minutes,
            SUMMARY,
            forever(keep.minute_days),
        ),
        (
            "quarter_hour_summaries",
            quarters,
            SUMMARY,
            forever(keep.quarter_hour_days),
        ),
        ("device_events", events, EVENT, None),
        ("message_markers", markers, MARKER, Some(7)),
    ];
    let after = |days: i64| -> i64 {
        sources
            .iter()
            .map(|(_, rows, bytes, kept)| rows * bytes * kept.map_or(days, |k| k.min(days)))
            .sum()
    };
    Ok(json!({
        "as_of":timestamp(now),
        "database_bytes":query::storage_bytes(db).await?,
        "used_bytes":used, "reusable_bytes":reusable, "free_disk_bytes":free,
        "status":pressure.name(),
        "limits":{
            "low_disk_mb":config.low_disk_mb, "low_disk_raw_days":config.low_disk_raw_days,
            "max_database_mb":(config.max_database_mb > 0).then_some(config.max_database_mb),
        },
        "tiers":[
            tier("raw", 0, keep.raw_days, progress.raw_from),
            tier("minute", 60, keep.minute_days, progress.minute_from),
            tier("quarter_hour", 900, keep.quarter_hour_days, progress.quarter_from),
        ],
        "summarized_until":pending.and_then(timestamp).or_else(|| timestamp(now)),
        // From the last 24 hours, at the same rate and with the same retention.
        "growth":{
            "estimate":true,
            "per_day":sources.iter().map(|(name, rows, bytes, _)| json!({
                "source":name, "rows":rows, "bytes":rows * bytes})).collect::<Vec<_>>(),
            "total_bytes_after_30_days":after(30),
            "total_bytes_after_1_year":after(365),
            "total_bytes_after_5_years":after(5 * 365),
        },
    }))
}

pub async fn get(State(state): State<ApiState>) -> Response {
    match report(&state).await {
        Ok(report) => Json(report).into_response(),
        Err(error) => {
            tracing::warn!(%error, "could not report storage");
            storage_error()
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::{TestApi, base};

    #[tokio::test]
    async fn retention_progress_and_growth_are_reported() {
        let api = TestApi::start().await;
        api.with_device().await;
        let now = base().timestamp_millis();
        for n in 0..10 {
            sqlx::query("INSERT INTO measurements(device_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) VALUES('plant-node-01','s','p','soil_ec',1,'us_cm','ok',?,'b')")
                .bind(now - 1000 - n * 60_000).execute(api.db.pool()).await.unwrap();
        }
        let (status, before) = api.get("/api/v1/storage").await;
        assert_eq!(status, 200, "{before}");
        assert_ne!(before["summarized_until"], before["as_of"]);
        rhizo_storage::repo::rollup::roll_up(&api.db).await.unwrap();
        let (_, body) = api.get("/api/v1/storage").await;
        assert_eq!(body["summarized_until"], body["as_of"]);
        assert_eq!(body["status"], "ok");
        assert_eq!(body["tiers"][0]["keep_days"], 30);
        assert_eq!(body["tiers"][1]["keep_days"], 365);
        assert!(body["tiers"][2]["keep_days"].is_null(), "kept for ever");
        assert_eq!(body["growth"]["per_day"][0]["rows"], 10);
        assert_eq!(body["growth"]["per_day"][1]["rows"], 10);
        assert!(body["used_bytes"].as_i64().unwrap() > 0);
        let total = |k: &str| body["growth"][k].as_i64().unwrap();
        assert!(total("total_bytes_after_1_year") < 365 * total("total_bytes_after_30_days"));
    }
}
