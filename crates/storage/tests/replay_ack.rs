//! Which `event.ack` a replay earns (protocol §5.13), above all for a device
//! whose buffer starts above anything this edge holds.
//!
//! The M10 bench node replayed sequences 1 to 4 about three times a second
//! for hours: sequence 0 had been acknowledged to an earlier database, so the
//! edge never held a prefix from 0 and never answered.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use rhizo_mqtt_contract::Envelope;
use rhizo_mqtt_contract::payload::DeviceEventBatch;
use rhizo_storage::{EdgeDb, repo::ingest};
use serde_json::{Value, json};

const FIXTURE: &[u8] =
    include_bytes!("../../../test/fixtures/protocol/valid/events-replay-gap.json");
const BOOT_A: &str = "018fd6b0-1122-4000-8000-aabbccddeeff";
const BOOT_B: &str = "018fd6b0-1122-4000-8000-bbbbbbbbbbbb";

async fn fresh() -> EdgeDb {
    let db = EdgeDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    db
}

/// A replay batch of `policy.activated` events with these sequences.
fn batch(
    boot: &str,
    seqs: &[u64],
    prefix: Option<Value>,
    complete: bool,
) -> Envelope<DeviceEventBatch> {
    let mut value: Value = serde_json::from_slice(FIXTURE).unwrap();
    value["message_id"] = json!(uuid::Uuid::new_v4());
    value["boot_id"] = json!(boot);
    let template = value["data"]["events"][1].clone();
    value["data"]["events"] = seqs
        .iter()
        .map(|seq| {
            let mut event = template.clone();
            event["device_seq"] = json!(seq);
            // Stable per sequence, as a device keeps its event ids.
            event["event_id"] = json!(format!("018fd7c0-0000-7000-8000-{seq:012}"));
            event
        })
        .collect();
    value["data"]["complete"] = json!(complete);
    if let Some(prefix) = prefix {
        value["data"]["prefix"] = prefix;
    }
    Envelope::from_json(&serde_json::to_vec(&value).unwrap()).unwrap()
}

fn prefix(acked: Option<u64>, after: Option<u64>) -> Option<Value> {
    Some(json!({"acked_through_device_seq":acked,"after_device_seq":after}))
}

async fn ack(db: &EdgeDb, e: &Envelope<DeviceEventBatch>) -> Option<u64> {
    ingest::persist_replay(db, e, 1_000)
        .await
        .unwrap()
        .through_device_seq
}

async fn rows(db: &EdgeDb, sql: &'static str) -> i64 {
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

#[tokio::test]
async fn the_bench_case_a_buffer_above_the_edges_history_is_acknowledged() {
    let db = fresh().await;
    // As the firmware sent it before: no prefix, so nothing to acknowledge.
    let old = batch(BOOT_A, &[1, 2, 3], None, true);
    assert_eq!(ack(&db, &old).await, None);
    // With the prefix the device knows: 0 was acknowledged, 1 to 3 follow it.
    let new = batch(BOOT_A, &[1, 2, 3], prefix(Some(0), Some(0)), true);
    assert_eq!(ack(&db, &new).await, Some(3));
    // The missing sequence 0 is recorded once, not silently assumed.
    assert_eq!(
        rows(
            &db,
            "SELECT count(*) FROM device_events WHERE kind='history_unavailable'"
        )
        .await,
        1
    );
    // A lost acknowledgement costs one more replay and the same answer.
    assert_eq!(
        ack(
            &db,
            &batch(BOOT_A, &[1, 2, 3], prefix(Some(0), Some(0)), true)
        )
        .await,
        Some(3)
    );
    assert_eq!(
        rows(
            &db,
            "SELECT count(*) FROM device_events WHERE origin='offline_replay'"
        )
        .await,
        3
    );
    assert_eq!(
        rows(
            &db,
            "SELECT count(*) FROM device_events WHERE kind='history_unavailable'"
        )
        .await,
        1
    );
    // The plant hold is released: a prefix is committed for this boot.
    assert_eq!(
        rows(&db, "SELECT through_device_seq FROM replay_progress").await,
        3
    );
}

#[tokio::test]
async fn events_carried_over_a_reboot_are_acknowledged_to_the_new_boot() {
    let db = fresh().await;
    // Committed under boot A, never acknowledged, then the device rebooted.
    assert_eq!(ack(&db, &batch(BOOT_A, &[4, 5], None, true)).await, None);
    let again = batch(BOOT_B, &[4, 5], prefix(Some(3), Some(3)), true);
    assert_eq!(ack(&db, &again).await, Some(5));
    assert_eq!(
        rows(
            &db,
            "SELECT count(*) FROM device_events WHERE origin='offline_replay'"
        )
        .await,
        2
    );
}

#[tokio::test]
async fn batches_out_of_order_are_acknowledged_only_as_a_prefix() {
    let db = fresh().await;
    let first = batch(BOOT_A, &[3, 4], prefix(Some(2), Some(2)), false);
    let second = batch(BOOT_A, &[5, 7], prefix(Some(2), Some(4)), true);
    // QoS 1 may deliver the second first. It follows nothing the edge holds,
    // so it earns nothing, and the plant stays held although it says complete.
    assert_eq!(ack(&db, &second).await, None);
    assert_eq!(ack(&db, &first).await, Some(4));
    // Repeated by the next replay, it now joins. Sequence 6 was evicted on the
    // device and is reported there by a gap marker, so it is no hole here.
    assert_eq!(
        ack(&db, &batch(BOOT_A, &[5, 7], prefix(Some(2), Some(4)), true)).await,
        Some(7)
    );
}

#[tokio::test]
async fn duplicates_and_restored_databases_give_the_same_answer() {
    let db = fresh().await;
    let e = batch(BOOT_A, &[10, 11], prefix(Some(9), Some(9)), true);
    assert_eq!(ack(&db, &e).await, Some(11));
    // The same message again (QoS 1 redelivery): same answer, no new rows.
    assert_eq!(ack(&db, &e).await, Some(11));
    assert_eq!(
        rows(
            &db,
            "SELECT count(*) FROM device_events WHERE origin='offline_replay'"
        )
        .await,
        2
    );
    // A database restored without its progress row rebuilds it from the replay.
    sqlx::query("DELETE FROM replay_progress")
        .execute(db.pool())
        .await
        .unwrap();
    assert_eq!(
        ack(
            &db,
            &batch(BOOT_A, &[10, 11], prefix(Some(9), Some(9)), true)
        )
        .await,
        Some(11)
    );
    // Progress never moves backwards, whatever a later batch claims.
    assert_eq!(
        ack(&db, &batch(BOOT_A, &[], prefix(Some(9), Some(9)), true)).await,
        Some(11)
    );
}

#[tokio::test]
async fn an_empty_or_inconsistent_replay_claims_nothing_new() {
    let db = fresh().await;
    // Nothing buffered: the floor is all there is, and the hold is released.
    assert_eq!(
        ack(&db, &batch(BOOT_A, &[], prefix(Some(4), Some(4)), true)).await,
        Some(4)
    );
    // A prefix that contradicts its own events falls back to the strict rule.
    let db = fresh().await;
    let bad = batch(BOOT_A, &[3], prefix(Some(5), Some(5)), true);
    assert_eq!(ack(&db, &bad).await, None);
    // A device that never had anything acknowledged starts at its first event.
    let fresh = batch(BOOT_A, &[0, 1], prefix(None, None), true);
    assert_eq!(ack(&db, &fresh).await, Some(1));
}
