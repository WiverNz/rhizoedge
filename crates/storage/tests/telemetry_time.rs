//! Where buffered readings land on the timeline (protocol §5.2, `age_ms`).
//!
//! On the M10 bench a node offline for 91 s at boot sent its buffered readings
//! on reconnect, before its clock was synchronised, and the edge stored all of
//! them at the reconnect instant: several readings within 40 ms, none where it
//! was taken.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use rhizo_mqtt_contract::Envelope;
use rhizo_mqtt_contract::payload::TelemetryBatch;
use rhizo_storage::{EdgeDb, repo::ingest};
use serde_json::{Value, json};

const FIXTURE: &[u8] = include_bytes!("../../../test/fixtures/protocol/valid/telemetry-batch.json");
const ARRIVED: i64 = 1_797_806_565_742;

async fn fresh() -> EdgeDb {
    let db = EdgeDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    db
}

/// A batch sent with this age, by a device whose clock read `sent` or was unsynchronised.
fn batch(n: u128, age: Option<u64>, sent: Option<i64>) -> Envelope<TelemetryBatch> {
    let mut v: Value = serde_json::from_slice(FIXTURE).unwrap();
    v["message_id"] = json!(uuid::Uuid::new_v4());
    v["data"]["batch_id"] = json!(uuid::Uuid::from_u128(n));
    v["device_time_ms"] = json!(sent);
    v["clock_synced"] = json!(sent.is_some());
    if let Some(age) = age {
        v["data"]["age_ms"] = json!(age);
    }
    Envelope::from_json(&serde_json::to_vec(&v).unwrap()).unwrap()
}

async fn times(db: &EdgeDb) -> Vec<(i64, String)> {
    sqlx::query_as(
        "SELECT received_at, time_basis FROM measurements WHERE kind='soil_moisture' ORDER BY id",
    )
    .fetch_all(db.pool())
    .await
    .unwrap()
}

#[test]
fn the_acquisition_time_is_reconstructed_only_from_what_the_device_reports() {
    // Old firmware: nothing to reconstruct from, so arrival it is, and says so.
    assert_eq!(
        ingest::acquisition_time(&batch(1, None, None), ARRIVED),
        (ARRIVED, "arrival")
    );
    // Unsynchronised at publish: arrival minus the exact monotonic age.
    assert_eq!(
        ingest::acquisition_time(&batch(1, Some(80_000), None), ARRIVED),
        (ARRIVED - 80_000, "arrival_offset")
    );
    // Synchronised: the device clock at publish minus the age, so a delivery
    // the broker held back does not move the reading.
    assert_eq!(
        ingest::acquisition_time(&batch(1, Some(30_000), Some(ARRIVED - 600_000)), ARRIVED),
        (ARRIVED - 630_000, "device_clock")
    );
    // A device clock ahead of the edge never places a reading in the future.
    assert_eq!(
        ingest::acquisition_time(&batch(1, Some(0), Some(ARRIVED + 5_000)), ARRIVED),
        (ARRIVED, "device_clock")
    );
}

#[tokio::test]
async fn readings_buffered_offline_are_stored_where_they_were_taken() {
    let db = fresh().await;
    // The bench flush: four isolated cycles 18 s apart and the live reading,
    // all sent within a few milliseconds of each other on reconnect.
    let ages = [72_000, 54_000, 36_000, 18_000, 0];
    for (n, age) in ages.iter().enumerate() {
        let e = batch(n as u128 + 1, Some(*age), None);
        ingest::persist_telemetry(&db, &e, ARRIVED + n as i64 * 8)
            .await
            .unwrap();
    }
    let stored = times(&db).await;
    let at: Vec<i64> = stored.iter().map(|(t, _)| *t).collect();
    assert!(stored.iter().all(|(_, b)| b == "arrival_offset"));
    // In the order taken, 18 s apart, not five readings within 32 ms.
    assert!(
        at.windows(2).all(|w| (w[1] - w[0] - 18_000).abs() <= 8),
        "{at:?}"
    );
    assert_eq!(at[0], ARRIVED - 72_000);
    // A redelivery of any of them adds nothing.
    let again = batch(3, Some(36_000), None);
    ingest::persist_telemetry(&db, &again, ARRIVED + 900)
        .await
        .unwrap();
    assert_eq!(times(&db).await.len(), 5);
}

#[tokio::test]
async fn live_readings_and_old_firmware_are_unchanged() {
    let db = fresh().await;
    ingest::persist_telemetry(&db, &batch(1, None, Some(ARRIVED - 20)), ARRIVED)
        .await
        .unwrap();
    ingest::persist_telemetry(
        &db,
        &batch(2, Some(0), Some(ARRIVED + 10_000 - 20)),
        ARRIVED + 10_000,
    )
    .await
    .unwrap();
    assert_eq!(
        times(&db).await,
        vec![
            (ARRIVED, "arrival".to_owned()),
            (ARRIVED + 10_000 - 20, "device_clock".to_owned())
        ]
    );
}
