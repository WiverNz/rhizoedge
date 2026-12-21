//! A restart records why the new boot started, when the device says so.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use rhizo_mqtt_contract::Envelope;
use rhizo_mqtt_contract::payload::DeviceStatus;
use rhizo_storage::{EdgeDb, repo::ingest};
use serde_json::{Value, json};

const FIXTURE: &[u8] =
    include_bytes!("../../../test/fixtures/protocol/valid/status-with-capabilities.json");

fn status(boot: &str, generation: u64, power: Option<Value>) -> Envelope<DeviceStatus> {
    let mut v: Value = serde_json::from_slice(FIXTURE).unwrap();
    v["message_id"] = json!(uuid::Uuid::new_v4());
    v["boot_id"] = json!(boot);
    v["data"]["boot_generation"] = json!(generation);
    if let Some(power) = power {
        v["data"]["power"] = power;
    }
    Envelope::from_json(&serde_json::to_vec(&v).unwrap()).unwrap()
}

async fn restarts(db: &EdgeDb) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT detail_json FROM device_events WHERE kind='device_restart' ORDER BY occurred_at",
    )
    .fetch_all(db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_restart_keeps_the_wake_reason_the_device_reported() {
    let db = EdgeDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let a = "018fd6b0-1122-4000-8000-aaaaaaaaaaaa";
    let b = "018fd6b0-1122-4000-8000-bbbbbbbbbbbb";
    let c = "018fd6b0-1122-4000-8000-cccccccccccc";
    let d = "018fd6b0-1122-4000-8000-dddddddddddd";
    ingest::persist_status(&db, &status(a, 1, None), 1_000)
        .await
        .unwrap();
    let watchdog = json!({"mode":"always_on","wake_reason":"watchdog"});
    ingest::persist_status(&db, &status(b, 2, Some(watchdog)), 2_000)
        .await
        .unwrap();
    // A device that does not say why: no reason is invented.
    ingest::persist_status(&db, &status(c, 3, None), 3_000)
        .await
        .unwrap();
    // A reason this version does not know reads as unknown, and is left out.
    let odd = json!({"mode":"always_on","wake_reason":"brownout"});
    ingest::persist_status(&db, &status(d, 4, Some(odd)), 4_000)
        .await
        .unwrap();
    assert_eq!(
        restarts(&db).await,
        vec![Some(r#"{"reason":"watchdog"}"#.to_owned()), None, None]
    );
}
