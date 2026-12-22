//! A restart records why the new boot started, when the Node says so.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use rhizo_mqtt_contract::Envelope;
use rhizo_mqtt_contract::payload::NodeStatus;
use rhizo_storage::{HubDb, repo::ingest};
use serde_json::{Value, json};

const FIXTURE: &[u8] =
    include_bytes!("../../../test/fixtures/protocol/valid/status-with-capabilities.json");

fn status(boot: &str, generation: u64, power: Option<Value>) -> Envelope<NodeStatus> {
    let mut v: Value = serde_json::from_slice(FIXTURE).unwrap();
    v["message_id"] = json!(uuid::Uuid::new_v4());
    v["boot_id"] = json!(boot);
    v["data"]["boot_generation"] = json!(generation);
    if let Some(power) = power {
        v["data"]["power"] = power;
    }
    Envelope::from_json(&serde_json::to_vec(&v).unwrap()).unwrap()
}

async fn restarts(db: &HubDb) -> Vec<Option<String>> {
    sqlx::query_scalar(
        "SELECT detail_json FROM node_events WHERE kind='node_restart' ORDER BY occurred_at",
    )
    .fetch_all(db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_restart_keeps_the_wake_reason_the_node_reported() {
    let db = HubDb::in_memory().await.unwrap();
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
    // A Node that does not say why: no reason is invented.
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

/// An expected sleep and its timer wake are not a failure and not a restart, and
/// the event history keeps the Node's own report of the cycle. A power loss
/// during that sleep still shows as a restart.
#[tokio::test]
async fn a_timer_wake_is_recorded_as_a_wake_and_a_power_loss_as_a_restart() {
    let db = HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let boots = [
        "018fd6b0-1122-4000-8000-aaaaaaaaaaaa",
        "018fd6b0-1122-4000-8000-bbbbbbbbbbbb",
        "018fd6b0-1122-4000-8000-cccccccccccc",
    ];
    let mut at = 0;
    for (n, reason) in ["cold_boot", "timer", "cold_boot"].into_iter().enumerate() {
        let generation = n as u64 + 1;
        let power = json!({"mode":"battery","wake_interval_seconds":30,"wake_reason":reason,
            "awake_ms":4200,"cycle":{"wake_count":n % 2,"slept_ms":30_100,"mqtt_ms":2_900,
            "sensor_errors":0,"telemetry_acked":true}});
        at += 1_000;
        let online = status(boots[n], generation, Some(power));
        ingest::persist_status(&db, &online, at).await.unwrap();
        let mut asleep = online.clone();
        asleep.message_id = rhizo_mqtt_contract::MessageId::from_uuid(uuid::Uuid::new_v4());
        asleep.sequence = Some(online.sequence.unwrap() + 1);
        asleep.data.status = rhizo_mqtt_contract::payload::NodeStatusValue::Offline;
        asleep.data.reason = Some("sleeping".into());
        at += 1_000;
        ingest::persist_status(&db, &asleep, at).await.unwrap();
    }
    let events: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT kind,detail_json FROM node_events
         WHERE kind NOT IN ('node_registered','capabilities_changed') ORDER BY occurred_at,rowid",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    let kinds: Vec<&str> = events.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        [
            "online",
            "node_slept",
            "node_woke",
            "node_slept",
            "node_woke",
            "node_restart",
            "node_slept",
        ]
    );
    let slept: Value = serde_json::from_str(events[3].1.as_deref().unwrap()).unwrap();
    assert_eq!(slept["boot_generation"], 2);
    assert_eq!(slept["power"]["wake_reason"], "timer");
    assert_eq!(slept["power"]["cycle"]["wake_count"], 1);
    assert_eq!(slept["power"]["cycle"]["telemetry_acked"], true);
}

/// A mode change is recorded once, when the Node reports it.
#[tokio::test]
async fn a_power_mode_change_is_recorded_when_the_node_reports_it() {
    let db = HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let boot = "018fd6b0-1122-4000-8000-aaaaaaaaaaaa";
    let modes = ["always_on", "battery", "battery", "always_on"];
    for (n, mode) in modes.into_iter().enumerate() {
        let power = json!({"mode":mode,"wake_interval_seconds":30});
        let mut s = status(boot, 1, Some(power));
        s.sequence = Some(10 + n as u64);
        ingest::persist_status(&db, &s, 1_000 * (n as i64 + 1))
            .await
            .unwrap();
    }
    let events: Vec<(String, i64)> = sqlx::query_as(
        "SELECT kind,occurred_at FROM node_events WHERE kind LIKE 'power_save%' ORDER BY occurred_at",
    )
    .fetch_all(db.pool())
    .await
    .unwrap();
    assert_eq!(
        events,
        [
            ("power_save_on".to_owned(), 2_000),
            ("power_save_off".to_owned(), 4_000)
        ]
    );
}

/// The broker can miss a sleeping node's disconnect and publish its Last Will.
/// That will carries no configuration, so it must not read as drift.
#[tokio::test]
async fn a_last_will_during_sleep_keeps_the_applied_config_and_the_sleep() {
    let db = HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let boot = "018fd6b0-1122-4000-8000-aaaaaaaaaaaa";
    let power = json!({"mode":"battery","wake_interval_seconds":30,"wake_reason":"timer"});
    let mut asleep = status(boot, 1, Some(power));
    asleep.data.status = rhizo_mqtt_contract::payload::NodeStatusValue::Offline;
    asleep.data.reason = Some("sleeping".into());
    asleep.data.applied_config_version = Some(23);
    ingest::persist_status(&db, &asleep, 1_000).await.unwrap();

    let mut v: Value = serde_json::from_slice(FIXTURE).unwrap();
    v["message_id"] = json!(uuid::Uuid::new_v4());
    v["boot_id"] = json!(boot);
    v["sequence"] = json!(0);
    v["data"] = json!({"boot_generation":1,"status":"offline","reason":"connection_lost",
        "protocol_version":1});
    let will: Envelope<NodeStatus> = Envelope::from_json(&serde_json::to_vec(&v).unwrap()).unwrap();
    ingest::persist_status(&db, &will, 20_000).await.unwrap();

    // `status_lwt_message_id` proves the will was applied, not dropped.
    let row: (Option<i64>, String, Option<String>) = sqlx::query_as(
        "SELECT applied_config_version,connectivity_mode,status_lwt_message_id FROM nodes",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(row.0, Some(23));
    assert_eq!(row.1, "sleeping");
    assert_eq!(row.2, Some(will.message_id.to_string()));
}

/// M13-031: the will keeps its id for the whole life of the MQTT client, so the
/// second loss in one boot looks like a repeat of the first.
#[tokio::test]
async fn every_loss_of_one_boot_is_noticed() {
    let db = HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let boot = "018fd6b0-1122-4000-8000-aaaaaaaaaaaa";
    let online = |generation: u64, sequence: u64| {
        let mut e = status(boot, generation, None);
        e.sequence = Some(sequence);
        e
    };
    let will = |generation: u64| {
        let mut v: Value = serde_json::from_slice(FIXTURE).unwrap();
        v["message_id"] = json!(format!("018fd6b0-1122-4000-8000-00000000000{generation}"));
        v["boot_id"] = json!(boot);
        v["sequence"] = json!(0);
        v["data"] = json!({"boot_generation": generation, "status": "offline", "reason": "connection_lost"});
        Envelope::<NodeStatus>::from_json(&serde_json::to_vec(&v).unwrap()).unwrap()
    };
    let state = async || -> (String, String) {
        sqlx::query_as("SELECT status,connectivity_mode FROM nodes")
            .fetch_one(db.pool())
            .await
            .unwrap()
    };
    let is = |a: &str, b: &str| (a.to_owned(), b.to_owned());
    for round in 1..=3 {
        let at = round * 10_000;
        ingest::persist_status(&db, &online(1, at as u64), at)
            .await
            .unwrap();
        assert_eq!(state().await, is("online", "connected"));
        assert_eq!(
            ingest::persist_status(&db, &will(1), at + 1).await.unwrap(),
            ingest::Dedup::New
        );
        assert_eq!(state().await, is("offline", "isolated"));
        // The broker or a Hub restart delivers the retained copy again.
        assert_eq!(
            ingest::persist_status(&db, &will(1), at + 2).await.unwrap(),
            ingest::Dedup::Duplicate
        );
    }
    let losses: i64 = sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='offline'")
        .fetch_one(db.pool())
        .await
        .unwrap();
    assert_eq!(losses, 3);

    // The next boot is not touched by the will of the one before.
    ingest::persist_status(&db, &online(2, 5), 50_000)
        .await
        .unwrap();
    assert_eq!(
        ingest::persist_status(&db, &will(1), 50_001).await.unwrap(),
        ingest::Dedup::Duplicate
    );
    assert_eq!(state().await, is("online", "connected"));
}
