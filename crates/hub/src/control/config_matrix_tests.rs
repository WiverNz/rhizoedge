//! MOD-04: how the Hub's partial configuration updates behave under the
//! interleavings and failures the audit names. A test whose name ends in
//! `_today` pinned a confirmed defect; MOD-11 fixed all of them, and each test
//! that replaced one names it. The others pin safe behaviour to keep.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use super::*;
use crate::api::testsupport::TestApi;
use rhizo_mqtt_contract::payload::{PeripheralConfig, PowerConfig, PowerMode};

fn last(api: &TestApi) -> NodeConfig {
    let published = api.transport.published();
    let p = published.last().expect("something was published");
    assert!(p.retain, "configuration is retained");
    Envelope::<NodeConfig>::from_json(&p.payload).unwrap().data
}

async fn desired(api: &TestApi) -> i64 {
    sqlx::query_scalar("SELECT desired_config_version FROM nodes WHERE node_id='node-01'")
        .fetch_one(api.db.pool())
        .await
        .unwrap()
}

/// Makes the fixture Node list the configuration features, as a current
/// firmware does: without them no peripherals block is sent at all.
async fn lists_features(api: &TestApi) {
    sqlx::query("UPDATE nodes SET status_json=json_set(coalesce(status_json,'{}'),'$.commands',json('[\"config.peripherals\",\"config.hardware\",\"config.gauge\"]')) WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
}

fn sht45() -> PeripheralConfig {
    PeripheralConfig {
        sht45: Some(true),
        ..PeripheralConfig::default()
    }
}

/// MOD-11 fixed `a_sleeping_node_misses_a_peripherals_change_superseded_today`:
/// a later partial change repeats the peripherals block while the Node has
/// not applied the version that carried it, so the final retained message a
/// sleeping Node wakes to still has it. Once the Node applied it, the block is
/// no longer repeated, so later USB provisioning on the Node stays its own.
#[tokio::test]
async fn a_peripherals_change_is_repeated_until_the_node_applied_it() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let v1 = set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let v2 = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v2, v1 + 1);
    let retained = last(&api);
    assert_eq!(retained.telemetry_interval_seconds, 60);
    assert_eq!(
        retained.peripherals,
        Some(sht45()),
        "still pending: repeated"
    );
    // The Node reports it applied the version that carried the block.
    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(i64::from(v1))
        .execute(api.db.pool())
        .await
        .unwrap();
    set_interval(&api.commander, "node-01", 90, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, None, "applied: not repeated");
    assert!(!last(&api).pump.enabled);
}

/// A block is sent only as far as the Node can take it now (review P1): a
/// Node that lists no configuration features gets none, and one without
/// `config.hardware` only the monitoring fields, also when an unrelated
/// change carries a pending block.
#[tokio::test]
async fn a_carried_block_fits_the_nodes_current_features() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let block = PeripheralConfig {
        sht45: Some(true),
        rain: Some(true),
        ..PeripheralConfig::default()
    };
    set_peripherals(&api.commander, "node-01", block, None, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, None, "no features listed");
    sqlx::query("UPDATE nodes SET status_json=json_set(coalesce(status_json,'{}'),'$.commands',json('[\"config.peripherals\"]')) WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    set_peripherals(&api.commander, "node-01", block, None, now)
        .await
        .unwrap()
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let p = last(&api).peripherals.unwrap();
    assert_eq!(
        (p.sht45, p.rain),
        (Some(true), None),
        "monitoring fields only"
    );
}

/// Two peripherals changes the Node has not applied yet reach a sleeping
/// Node as one block, the second's fields over the first's, as the Node would
/// hold them after both.
#[tokio::test]
async fn pending_peripherals_changes_are_merged() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let lux = PeripheralConfig {
        veml7700: Some(true),
        ..PeripheralConfig::default()
    };
    set_peripherals(&api.commander, "node-01", lux, None, now)
        .await
        .unwrap()
        .unwrap();
    let p = last(&api).peripherals.unwrap();
    assert_eq!((p.sht45, p.veml7700), (Some(true), Some(true)));
}

/// MOD-11 fixed what MOD-04 pinned as `two_interleaved_updates_share_one_version_today`:
/// concurrent changes to one Node, a stop among them, each get their own
/// version, and the broker's last retained message is the newest one.
#[tokio::test]
async fn concurrent_updates_to_one_node_get_distinct_versions() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let c = &api.commander;
    let (a, b, stop, d) = tokio::join!(
        set_interval(c, "node-01", 60, now),
        set_peripherals(c, "node-01", sht45(), None, now),
        stop_pump(c, "node-01", now),
        set_interval(c, "node-01", 90, now),
    );
    let mut versions = vec![
        a.unwrap().unwrap(),
        b.unwrap().unwrap(),
        stop.unwrap(),
        d.unwrap().unwrap(),
    ];
    versions.sort_unstable();
    versions.dedup();
    assert_eq!(versions, [8, 9, 10, 11]);
    let published: Vec<u32> = api
        .transport
        .published()
        .iter()
        .map(|p| {
            Envelope::<NodeConfig>::from_json(&p.payload)
                .unwrap()
                .data
                .config_version
        })
        .collect();
    assert_eq!(published, [8, 9, 10, 11], "published in version order");
    assert_eq!(desired(&api).await, 11);
}

/// Changes to different Nodes never share a version sequence.
#[tokio::test]
async fn updates_to_different_nodes_are_independent() {
    let api = TestApi::start().await;
    api.with_node().await;
    let mut conn = api.db.pool().acquire().await.unwrap();
    for sql in [
        "CREATE TEMP TABLE twin AS SELECT * FROM nodes WHERE node_id='node-01'",
        "UPDATE twin SET node_id='node-02',desired_config_version=3,applied_config_version=NULL",
        "INSERT INTO nodes SELECT * FROM twin",
    ] {
        // One connection: a temporary table belongs to its connection.
        sqlx::query(sql).execute(&mut *conn).await.unwrap();
    }
    drop(conn);
    let now = api.clock.now();
    let a = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let b = set_interval(&api.commander, "node-02", 90, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!((a, b), (8, 4));
}

/// A change the broker refused stays committed and `pending` (MOD-11): it
/// goes out word for word at the next connection, and the next change takes
/// the next version, so no version ever names two payloads.
#[tokio::test]
async fn a_refused_publish_stays_pending_and_goes_out_on_reconnect() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    api.transport.fail_next(1);
    assert!(
        set_interval(&api.commander, "node-01", 60, now)
            .await
            .is_err()
    );
    assert!(api.transport.published().is_empty());
    assert_eq!(desired(&api).await, 8);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM node_config_versions WHERE node_id='node-01' AND version=8",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(state, "pending");
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    let out = last(&api);
    assert_eq!(
        (out.config_version, out.telemetry_interval_seconds),
        (8, 60)
    );
    let v = set_interval(&api.commander, "node-01", 90, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 9);
}

/// A complete configuration that enables the pump and could not be
/// published is taken back, not delivered later.
#[tokio::test]
async fn a_refused_pump_permission_is_not_kept_for_later() {
    let api = TestApi::start().await;
    api.with_node().await;
    api.transport.fail_next(1);
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/config",
            serde_json::json!({
                "telemetry_interval_seconds": 300,
                "pump": { "ml_per_second": 8.2, "enabled": true },
                "tank": { "min_percent": 15.0 },
                "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
            }),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    let kept: i64 = sqlx::query_scalar("SELECT count(*) FROM node_config_versions")
        .fetch_one(api.db.pool())
        .await
        .unwrap();
    assert_eq!(kept, 0);
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert!(api.transport.published().is_empty());
}

/// MOD-11 fixed `a_database_failure_after_publication_reuses_a_sent_version_today`:
/// the version is stored before it is published, so a database that refuses
/// the write stops the change before anything reaches the broker, and no sent
/// version is ever offered twice.
#[tokio::test]
async fn a_database_failure_stops_the_change_before_publication() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    sqlx::query("CREATE TRIGGER fail_desired BEFORE UPDATE OF desired_config_version ON nodes BEGIN SELECT RAISE(ABORT, 'injected'); END")
        .execute(api.db.pool())
        .await
        .unwrap();
    assert!(
        set_interval(&api.commander, "node-01", 60, now)
            .await
            .is_err()
    );
    assert!(api.transport.published().is_empty(), "nothing sent");
    sqlx::query("DROP TRIGGER fail_desired")
        .execute(api.db.pool())
        .await
        .unwrap();
    let v = set_interval(&api.commander, "node-01", 90, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 8, "the unsent version is the next one");
    assert_eq!(last(&api).config_version, 8);
    assert_eq!(api.transport.published().len(), 1);
}

/// MOD-11 fixed `a_partial_update_drops_warmup_and_awake_budget_today`: a
/// partial change starts from the configuration the Hub committed, so the
/// whole power block the owner set survives an interval change, and the pump
/// is still sent disabled.
#[tokio::test]
async fn a_partial_update_keeps_the_committed_power_settings() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let power = PowerConfig {
        mode: PowerMode::Battery,
        wake_interval_seconds: Some(600),
        sensor_warmup_ms: Some(500),
        awake_budget_seconds: Some(30),
    };
    set_power(&api.commander, "node-01", power, now)
        .await
        .unwrap()
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let after = last(&api);
    assert_eq!(after.power, Some(power));
    assert_eq!(after.telemetry_interval_seconds, 60);
    assert!(!after.pump.enabled && after.peripherals.is_none());
}

/// A full `PUT` with the pump enabled is stored too, but no partial change
/// or stop ever sends that permission on: they keep its other settings and
/// disable the pump (SAFETY-007).
#[tokio::test]
async fn a_stored_pump_permission_is_never_carried_forward() {
    let api = TestApi::start().await;
    api.with_node().await;
    let row = stored(api.commander.db(), "node-01").await.unwrap();
    let mut full = base_config(&row, 8);
    full.pump.enabled = true;
    full.pump.ml_per_second = 8.2;
    full.sensors.leak = true;
    // Stored as `publish` stores it, without a pump release for the transport.
    sqlx::query(
        "UPDATE nodes SET desired_config_version=8,desired_config_json=? WHERE node_id='node-01'",
    )
    .bind(serde_json::to_string(&full).unwrap())
    .execute(api.db.pool())
    .await
    .unwrap();
    let now = api.clock.now();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let after = last(&api);
    assert!(!after.pump.enabled);
    assert!(after.sensors.leak, "the other settings are kept");
    stop_pump(&api.commander, "node-01", now).await.unwrap();
    assert!(!last(&api).pump.enabled);
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    assert!(!last(&api).pump.enabled, "the newest version is the stop");
}

/// Recovery after a lost retained state republishes the newest version word
/// for word: the same version, the same payload, peripherals included.
#[tokio::test]
async fn restoration_republishes_the_newest_version_word_for_word() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let first = last(&api);
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    let restored = last(&api);
    assert_eq!(restored, first);
    assert_eq!(restored.peripherals, Some(sht45()));
}

/// An applied version ahead of the Hub database (a Node configured by an
/// earlier database) is outranked, never offered a lower number.
#[tokio::test]
async fn an_applied_version_ahead_of_the_database_is_outranked() {
    let api = TestApi::start().await;
    api.with_node().await;
    sqlx::query("UPDATE nodes SET applied_config_version=40,desired_config_version=3 WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    let v = set_interval(&api.commander, "node-01", 60, api.clock.now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 41);
}

/// A configuration the contract refuses publishes nothing and reserves no
/// version.
#[tokio::test]
async fn a_refused_change_publishes_nothing() {
    let api = TestApi::start().await;
    api.with_node().await;
    let before = desired(&api).await;
    let refused = set_interval(&api.commander, "node-01", 0, api.clock.now())
        .await
        .unwrap();
    assert!(refused.is_err());
    assert!(api.transport.published().is_empty());
    assert_eq!(desired(&api).await, before);
}

/// MOD-11 fixed `an_unreported_power_change_is_undone_by_the_next_update_today`:
/// the power block comes from the committed configuration, not the mode the
/// Node last reported, so an interval change made before a sleeping Node
/// reports battery mode does not send it back to always-on.
#[tokio::test]
async fn an_unreported_power_change_survives_the_next_update() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let power = PowerConfig {
        mode: PowerMode::Battery,
        wake_interval_seconds: Some(600),
        sensor_warmup_ms: None,
        awake_budget_seconds: None,
    };
    set_power(&api.commander, "node-01", power, now)
        .await
        .unwrap()
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).power, Some(power));
}

/// Review P0: a stop never carries a pending hardware change or a power
/// block, so a Node with an open dose and a used-up settings budget still
/// takes it ("pump off and stay awake" is never refused). The intent stays:
/// the next change carries the battery mode and the block again.
#[tokio::test]
async fn a_stop_is_minimal_and_keeps_the_intent() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let power = PowerConfig {
        mode: PowerMode::Battery,
        wake_interval_seconds: Some(600),
        sensor_warmup_ms: None,
        awake_budget_seconds: None,
    };
    set_power(&api.commander, "node-01", power, now)
        .await
        .unwrap()
        .unwrap();
    set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let v = stop_pump(&api.commander, "node-01", now).await.unwrap();
    let stop = last(&api);
    assert_eq!(stop.config_version, v);
    assert!(!stop.pump.enabled);
    assert_eq!(stop.peripherals, None, "no hardware change in a stop");
    assert_eq!(stop.power, None, "a stop keeps the Node awake");
    let kind: String = sqlx::query_scalar(
        "SELECT kind FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(v))
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(kind, "stop");
    // The Node applied the stop only: the block has not reached it.
    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(i64::from(v))
        .execute(api.db.pool())
        .await
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let next = last(&api);
    assert_eq!(next.power, Some(power));
    assert_eq!(
        next.peripherals,
        Some(sht45()),
        "still pending after the stop"
    );
}

/// Review P1: a complete configuration keeps a hardware change still on its
/// way, so a sleeping Node that wakes to it alone gets both; and enabling the
/// pump in the same message as a pending hardware change is refused.
#[tokio::test]
async fn a_full_put_keeps_a_pending_hardware_change() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let body = |pump: bool| {
        serde_json::json!({
            "telemetry_interval_seconds": 120,
            "pump": { "ml_per_second": 8.2, "enabled": pump },
            "tank": { "min_percent": 15.0 },
            "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
        })
    };
    let (status, _) = api
        .json("PUT", "/api/v1/nodes/node-01/config", body(true))
        .await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT);
    let (status, response) = api
        .json("PUT", "/api/v1/nodes/node-01/config", body(false))
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{response}");
    let full = last(&api);
    assert_eq!(full.telemetry_interval_seconds, 120);
    assert_eq!(full.peripherals, Some(sht45()));
    // Once the Node applied it, the pump may be enabled.
    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(i64::from(full.config_version))
        .execute(api.db.pool())
        .await
        .unwrap();
    let (status, _) = api
        .json("PUT", "/api/v1/nodes/node-01/config", body(true))
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    assert_eq!(last(&api).peripherals, None, "applied: no longer carried");
}

/// Review P1: a refused block is not repeated, so an unrelated change after
/// the refusal is not refused with it.
#[tokio::test]
async fn a_refused_block_is_not_repeated() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let v = set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.config_rejected',json(?)) WHERE node_id='node-01'")
        .bind(format!(r#"{{"config_version":{v},"reason":"resources"}}"#))
        .execute(api.db.pool())
        .await
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, None);
}

/// Follow-up review P1: a pump permission committed but never handed to the
/// broker (the Hub stopped between the two) is not delivered by the next
/// connection; the newest version stays committed and visible as `pending`.
#[tokio::test]
async fn a_pending_pump_permission_is_not_restored_after_a_crash() {
    let api = TestApi::start().await;
    api.with_node().await;
    let row = stored(api.commander.db(), "node-01").await.unwrap();
    let mut full = base_config(&row, 8);
    full.pump.enabled = true;
    sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,created_at) VALUES('node-01',8,?,0,'full','pending',1)")
        .bind(serde_json::to_string(&full).unwrap())
        .execute(api.db.pool())
        .await
        .unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert!(api.transport.published().is_empty());
    // A version without a pump permission is restored in the same situation.
    full.pump.enabled = false;
    sqlx::query(
        "UPDATE node_config_versions SET payload_json=? WHERE node_id='node-01' AND version=8",
    )
    .bind(serde_json::to_string(&full).unwrap())
    .execute(api.db.pool())
    .await
    .unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    let state: String = sqlx::query_scalar(
        "SELECT state FROM node_config_versions WHERE node_id='node-01' AND version=8",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(
        state, "enqueued",
        "the client queue took it; no broker ack is claimed"
    );
}

/// Follow-up review P1: the Node's refusal is kept on the version, so it is
/// not lost when a later status no longer names it (a stop applied since);
/// a version refused for good is neither repeated by later changes nor
/// restored, a refusal for now is.
#[tokio::test]
async fn a_kept_refusal_outlives_the_status_that_reported_it() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let v = set_peripherals(&api.commander, "node-01", sht45(), None, now)
        .await
        .unwrap()
        .unwrap();
    let refuse = |reason: &'static str| {
        sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.config_rejected',json(?)) WHERE node_id='node-01'")
            .bind(format!(r#"{{"config_version":{v},"reason":"{reason}"}}"#))
    };
    // For now: refused while watering. Restored, and repeated by a change.
    refuse("watering").execute(api.db.pool()).await.unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    // For good: refused for its resources.
    refuse("resources").execute(api.db.pool()).await.unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    // A stop is applied and the Node's status no longer names the refusal.
    let stop = stop_pump(&api.commander, "node-01", now).await.unwrap();
    sqlx::query("UPDATE nodes SET applied_config_version=?,status_json=json_remove(status_json,'$.config_rejected') WHERE node_id='node-01'")
        .bind(i64::from(stop))
        .execute(api.db.pool())
        .await
        .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        last(&api).peripherals,
        None,
        "the refused block does not come back"
    );
}

/// Follow-up review P1: a block the Node can no longer take (it lists fewer
/// features now) is not restored word for word, since the Node would refuse it.
#[tokio::test]
async fn a_block_the_node_cannot_take_now_is_not_restored() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let block = PeripheralConfig {
        rain: Some(true),
        ..PeripheralConfig::default()
    };
    set_peripherals(&api.commander, "node-01", block, None, now)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.commands',json('[\"config.peripherals\"]')) WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
}

/// Follow-up review P1: a stop waits for at most the change already holding
/// the Node's lock, not for every change queued before it.
#[tokio::test]
async fn a_stop_goes_ahead_of_queued_changes() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let c = &api.commander;
    let holder = c.config_lock("node-01").await;
    let queued: Vec<_> = (0..3)
        .map(|i| {
            let c = c.clone();
            tokio::spawn(async move { set_interval(&c, "node-01", 60 + i, now).await })
        })
        .collect();
    tokio::task::yield_now().await;
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let stop = {
        let c = c.clone();
        tokio::spawn(async move { stop_pump(&c, "node-01", now).await })
    };
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    drop(holder);
    let stop_version = stop.await.unwrap().unwrap();
    for q in queued {
        q.await.unwrap().unwrap().unwrap();
    }
    let versions: Vec<u32> = api
        .transport
        .published()
        .iter()
        .map(|p| {
            Envelope::<NodeConfig>::from_json(&p.payload)
                .unwrap()
                .data
                .config_version
        })
        .collect();
    assert_eq!(
        versions.first(),
        Some(&stop_version),
        "the stop went first: {versions:?}"
    );
    assert_eq!(versions.len(), 4);
}

/// The newest version's state is visible in the Node's view.
#[tokio::test]
async fn the_newest_versions_state_is_visible() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    api.transport.fail_next(1);
    let _ = set_interval(&api.commander, "node-01", 60, now).await;
    let (_, v) = api.get("/api/v1/hardware/nodes/node-01").await;
    assert_eq!(v["config"]["newest"]["state"], "pending", "{v}");
    assert_eq!(v["config"]["newest"]["version"], 8);
}

fn full_body(pump: bool) -> serde_json::Value {
    serde_json::json!({
        "telemetry_interval_seconds": 120,
        "pump": { "ml_per_second": 8.2, "enabled": pump },
        "tank": { "min_percent": 15.0 },
        "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
    })
}

/// Review P0: a pump permission that waits for the lock while a stop is
/// requested is refused when it gets the lock, so the last retained message
/// is the stop and the pump stays disabled.
#[tokio::test]
async fn a_stop_invalidates_a_queued_pump_permission() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let holder = api.commander.config_lock("node-01").await;
    let router = api.router.clone();
    let enable = tokio::spawn(async move {
        use tower::ServiceExt as _;
        let request = axum::http::Request::builder()
            .method("PUT")
            .uri("/api/v1/nodes/node-01/config")
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(axum::body::Body::from(full_body(true).to_string()))
            .unwrap();
        router.oneshot(request).await.unwrap().status()
    });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    let c = api.commander.clone();
    let stop = tokio::spawn(async move { stop_pump(&c, "node-01", now).await });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    drop(holder);
    stop.await.unwrap().unwrap();
    assert_eq!(enable.await.unwrap(), axum::http::StatusCode::CONFLICT);
    let retained = last(&api);
    assert!(!retained.pump.enabled, "the stop is the last word");
    // A fresh request after the stop is the person's new decision.
    let (status, _) = api
        .json("PUT", "/api/v1/nodes/node-01/config", full_body(true))
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    assert!(last(&api).pump.enabled);
}

/// Review P1: a stop whose wait is cancelled (a request timeout) no longer
/// counts as waiting, so ordinary changes go on.
#[tokio::test]
async fn a_cancelled_stop_does_not_block_changes() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let holder = api.commander.config_lock("node-01").await;
    let c = api.commander.clone();
    let waiting = tokio::spawn(async move { stop_pump(&c, "node-01", now).await });
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    waiting.abort();
    let _ = waiting.await;
    drop(holder);
    let done = tokio::time::timeout(
        std::time::Duration::from_secs(2),
        set_interval(&api.commander, "node-01", 60, now),
    )
    .await
    .expect("a change goes on after the cancelled stop");
    assert!(done.unwrap().is_ok());
}

/// Review P1 and fourth review P1, over HTTP with a real stored plan: a plan
/// sent while the broker was away and then discarded is withdrawn in one
/// operation. Its sent metadata is cleared, so it never shows as applying
/// or fails later; its versions are superseded; the next connection restores
/// the safe version, and later changes do not carry the block.
#[tokio::test]
async fn a_discarded_plan_is_withdrawn_whole() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let mut components = plan["desired"]["components"].as_array().unwrap().clone();
    components.push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    let (status, _) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": components}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    api.transport.fail_next(1);
    let (status, _) = api.plan_action(plan_url, "apply").await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    let sent: Option<i64> =
        sqlx::query_scalar("SELECT sent_version FROM node_component_plans WHERE node_id='node-01'")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
    let sent = sent.expect("the plan was committed as sent");
    let (status, view) = api.plan_action(plan_url, "discard").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{view}");
    let row: (Option<i64>, Option<String>, Option<String>, Option<String>) = sqlx::query_as("SELECT sent_version,sent_json,sent_block_json,problem FROM node_component_plans WHERE node_id='node-01'")
        .fetch_one(api.db.pool())
        .await
        .unwrap();
    assert_eq!(row, (None, None, None, None), "the sent plan is cleared");
    assert!(view["sent"].is_null());
    assert!(!view["desired"].to_string().contains("air-0"));
    let old: String = sqlx::query_scalar(
        "SELECT state FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(sent)
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(old, "superseded");
    let history: i64 = sqlx::query_scalar("SELECT count(*) FROM node_config_history WHERE node_id='node-01' AND event='discarded' AND config_version=?")
        .bind(sent + 1)
        .fetch_one(api.db.pool())
        .await
        .unwrap();
    assert_eq!(
        history, 1,
        "the discard is recorded with its withdrawing version"
    );
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    let restored = last(&api);
    assert_eq!(i64::from(restored.config_version), sent + 1);
    assert_eq!(restored.peripherals, None);
    let now = api.clock.now();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, None);
    // Reconciliation finds nothing to apply or fail.
    let (_, view) = api.get(plan_url).await;
    assert!(view["sent"].is_null(), "{view}");
}

/// Fifth review P1-04: an offline Node was sent an SHT45 it never applied;
/// rolling back to the confirmed setup (what the Node reports) withdraws the
/// change like a discard: the plan wants the confirmed setup, the unapplied
/// version is superseded, the broker gets a newer version without the block,
/// and the reconnect restores that one, so the rolled-back change never
/// arrives. The history says `rollback`.
#[tokio::test]
async fn a_rollback_withdraws_a_change_the_offline_node_never_applied() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let confirmed = plan["desired"]["components"].as_array().unwrap().clone();
    let mut components = confirmed.clone();
    components.push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    api.json(
        "PUT",
        plan_url,
        serde_json::json!({"components": components}),
    )
    .await;
    let (status, view) = api.plan_action(plan_url, "apply").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{view}");
    let sent = i64::from(last(&api).config_version);
    assert_eq!(last(&api).peripherals.and_then(|p| p.sht45), Some(true));
    // The Node is offline: nothing applied. Roll back.
    api.transport.clear();
    let (status, view) = api.plan_action(plan_url, "rollback").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{view}");
    assert!(!view["desired"].to_string().contains("air-0"), "{view}");
    assert!(view["sent"].is_null(), "{view}");
    let withdrawn = last(&api);
    assert_eq!(i64::from(withdrawn.config_version), sent + 1);
    assert_eq!(withdrawn.peripherals, None, "the block is not sent again");
    assert_eq!(
        version_state(&api, u32::try_from(sent).unwrap()).await.0,
        "superseded"
    );
    let event: String = sqlx::query_scalar(
        "SELECT event FROM node_config_history WHERE node_id='node-01' AND config_version=?",
    )
    .bind(sent + 1)
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(event, "rollback");
    // The Node comes back: it gets the newer version, not the SHT45.
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    assert_eq!(i64::from(last(&api).config_version), sent + 1);
    assert_eq!(last(&api).peripherals, None);
}

/// Fifth review P2-03: apply, rollback and discard name the revision they
/// were made against; one saved since answers 409 and nothing is sent or
/// changed.
#[tokio::test]
async fn plan_actions_against_an_older_revision_change_nothing() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let mut components = plan["desired"]["components"].as_array().unwrap().clone();
    let (_, seen) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": components.clone()}),
        )
        .await;
    let old = seen["revision"].as_i64().unwrap();
    // Another operator saves a newer plan.
    components.push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    api.json(
        "PUT",
        plan_url,
        serde_json::json!({"components": components}),
    )
    .await;
    api.transport.clear();
    for action in ["apply", "rollback", "discard"] {
        let (status, body) = api
            .json(
                "POST",
                &format!("{plan_url}/{action}"),
                serde_json::json!({"revision": old}),
            )
            .await;
        assert_eq!(status, axum::http::StatusCode::CONFLICT, "{action}: {body}");
        assert_eq!(body["error"]["code"], "plan_changed", "{action}");
        assert_eq!(
            body["error"]["details"]["revision"],
            old + 1,
            "{action}: {body}"
        );
    }
    assert!(api.transport.published().is_empty());
    let (_, view) = api.get(plan_url).await;
    assert_eq!(view["revision"], old + 1);
    assert!(view["desired"].to_string().contains("air-0"));
    // A request without the revision is refused before anything is read.
    let (status, _) = api
        .json("POST", &format!("{plan_url}/apply"), serde_json::json!({}))
        .await;
    assert!(status.is_client_error(), "{status}");
    assert!(api.transport.published().is_empty());
}

/// Fifth review P2-04: a saved plan and its history entry are one write.
#[tokio::test]
async fn a_plan_save_and_its_history_entry_are_one_write() {
    let api = TestApi::start().await;
    api.with_node().await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    // History refuses new rows: the save must not stand without its entry.
    sqlx::query("CREATE TRIGGER no_history BEFORE INSERT ON node_config_history BEGIN SELECT RAISE(ABORT,'refused'); END")
        .execute(api.db.pool())
        .await
        .unwrap();
    let (status, _) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": [{"id": "air-0", "model": "sht45"}]}),
        )
        .await;
    assert!(status.is_server_error(), "{status}");
    let plans: i64 =
        sqlx::query_scalar("SELECT count(*) FROM node_component_plans WHERE node_id='node-01'")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
    assert_eq!(plans, 0, "no plan without its history");
}

/// Fourth review P1: a discard that read an older revision does not withdraw
/// a plan saved after that read; it answers 409 and the newer plan stays.
#[tokio::test]
async fn an_older_discard_does_not_withdraw_a_newer_plan() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let mut components = plan["desired"]["components"].as_array().unwrap().clone();
    let (status, _) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": components.clone()}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let read: i64 =
        sqlx::query_scalar("SELECT revision FROM node_component_plans WHERE node_id='node-01'")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
    // A newer plan is saved and sent after the discard read the revision.
    components.push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    api.json(
        "PUT",
        plan_url,
        serde_json::json!({"components": components}),
    )
    .await;
    let (status, _) = api.plan_action(plan_url, "apply").await;
    assert_eq!(status, axum::http::StatusCode::OK);
    let published = api.transport.published().len();
    let discard = PlanDiscard {
        revision: read,
        desired_json: r#"{"components":[]}"#,
        event: "discarded",
        service: &[],
    };
    let outcome = discard_plan(&api.commander, "node-01", discard, api.clock.now()).await;
    assert!(matches!(outcome, Err(HubError::Conflict(_))), "{outcome:?}");
    assert_eq!(
        api.transport.published().len(),
        published,
        "nothing withdrawn"
    );
    let (_, view) = api.get(plan_url).await;
    assert!(view["desired"].to_string().contains("air-0"));
    assert!(
        view["sent"].is_object(),
        "the newer plan is still on its way"
    );
}

/// Fifth review P1-04: a rollback that sends a block writes its plan in the
/// configuration's transaction, over the revision it read: a stale revision
/// writes and sends nothing; the right one leaves the plan, `rollback` and
/// `sent` in the history under one revision, and the version, together.
#[tokio::test]
async fn a_rollback_that_sends_is_one_transaction_over_its_revision() {
    use crate::hardware::plan::Plan;
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    sqlx::query("INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at) VALUES('node-01',4,'{\"components\":[]}',1)")
        .execute(api.db.pool())
        .await
        .unwrap();
    let target: Plan =
        serde_json::from_str(r#"{"components":[{"id":"air-0","model":"sht45"}]}"#).unwrap();
    let versions = |api: &TestApi| {
        let pool = api.db.pool().clone();
        async move {
            sqlx::query_scalar::<_, i64>(
                "SELECT count(*) FROM node_config_versions WHERE node_id='node-01'",
            )
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    let before = versions(&api).await;
    api.transport.clear();
    let stale = PlanSent {
        revision: 3,
        sent_json: "{\"components\":[]}",
        service: &[],
        desired: Some(&target),
    };
    let outcome = set_peripherals(&api.commander, "node-01", sht45(), Some(stale), now).await;
    assert!(matches!(outcome, Err(HubError::Conflict(_))), "{outcome:?}");
    assert_eq!(versions(&api).await, before, "no version without its plan");
    assert!(api.transport.published().is_empty());
    let right = PlanSent {
        revision: 4,
        sent_json: "{\"components\":[]}",
        service: &[],
        desired: Some(&target),
    };
    let v = set_peripherals(&api.commander, "node-01", sht45(), Some(right), now)
        .await
        .unwrap()
        .unwrap();
    let (revision, desired, sent): (i64, String, Option<i64>) = sqlx::query_as(
        "SELECT revision,desired_json,sent_version FROM node_component_plans WHERE node_id='node-01'",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!((revision, sent), (5, Some(i64::from(v))));
    assert!(desired.contains("air-0"));
    let events: Vec<(String, i64)> = sqlx::query_as(
        "SELECT event,revision FROM node_config_history WHERE node_id='node-01' ORDER BY id",
    )
    .fetch_all(api.db.pool())
    .await
    .unwrap();
    assert_eq!(events, vec![("rollback".into(), 5), ("sent".into(), 5)]);
    // Sixth review P2-01: the version names the same revision.
    let on_version: Option<i64> = sqlx::query_scalar(
        "SELECT plan_revision FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(v))
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(on_version, Some(5));
}

/// Sixth review P1-03: a rollback's block replaces a pending one instead of
/// merging with it. Nothing of another withdrawn group rides along, and the
/// versions that carried the pending block are superseded.
#[tokio::test]
async fn a_rollback_block_replaces_the_pending_one() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    let pending = PeripheralConfig {
        sht45: Some(true),
        veml7700: Some(true),
        ..PeripheralConfig::default()
    };
    let old = set_peripherals(&api.commander, "node-01", pending, None, now)
        .await
        .unwrap()
        .unwrap();
    let back = PeripheralConfig {
        sht45: Some(false),
        ..PeripheralConfig::default()
    };
    let v = replace_peripherals(&api.commander, "node-01", back, None, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, Some(back), "no merged VEML7700");
    assert_eq!(version_state(&api, old).await.0, "superseded");
    assert_eq!(version_state(&api, v).await.0, "enqueued");
    // An ordinary change after it repeats the rollback's block, not the old.
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, Some(back));
}

/// Sixth review P1-03: the confirmed plan holds scale settings the Node's
/// report cannot show, so it never equals the observed plan as text. A
/// rollback while an SHT45 change is pending still withdraws that change:
/// the Node needs nothing to hold the confirmed setup.
#[tokio::test]
async fn a_rollback_withdraws_a_pending_change_beside_confirmed_scale_settings() {
    let api = TestApi::start().await;
    api.with_node().await;
    // The Node reports a NAU7802 scale as well.
    let mut status: serde_json::Value = serde_json::from_slice(include_bytes!(
        "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
    ))
    .unwrap();
    status["message_id"] = serde_json::json!(uuid::Uuid::now_v7().to_string());
    status["sequence"] = serde_json::json!(13);
    status["data"]["capabilities"]["sensors"].as_array_mut().unwrap().push(serde_json::json!({"sensor_id":"scale-0","point":"scale","kinds":["scale_raw","scale_spread"],"present":true,"healthy":true,"errors":0,"model":"nau7802","bus":"i2c","evidence":"responding"}));
    let envelope = Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
        status.to_string().as_bytes(),
    )
    .unwrap();
    rhizo_storage::repo::ingest::persist_status(
        &api.db,
        &envelope,
        api.clock.now().timestamp_millis(),
    )
    .await
    .unwrap();
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let mut confirmed = plan["desired"]["components"].as_array().unwrap().clone();
    let scale = confirmed
        .iter_mut()
        .find(|c| c["id"] == "scale-0")
        .expect("the scale is observed");
    scale["scale"] = serde_json::json!({"gain": 64, "rate": 10});
    let confirmed = serde_json::json!({"components": confirmed}).to_string();
    sqlx::query("INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at,applied_json,applied_at) VALUES('node-01',3,?,1,?,1)")
        .bind(&confirmed)
        .bind(&confirmed)
        .execute(api.db.pool())
        .await
        .unwrap();
    // An SHT45 the offline Node never applied.
    let mut wanted: serde_json::Value = serde_json::from_str(&confirmed).unwrap();
    wanted["components"]
        .as_array_mut()
        .unwrap()
        .push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    let (_, saved) = api.json("PUT", plan_url, wanted).await;
    let (status, view) = api
        .json(
            "POST",
            &format!("{plan_url}/apply"),
            serde_json::json!({"revision": saved["revision"]}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{view}");
    let sent = last(&api).config_version;
    assert_eq!(last(&api).peripherals.and_then(|p| p.sht45), Some(true));
    api.transport.clear();
    let (status, view) = api.plan_action(plan_url, "rollback").await;
    assert_eq!(status, axum::http::StatusCode::OK, "{view}");
    assert!(!view["desired"].to_string().contains("air-0"), "{view}");
    assert!(
        view["desired"].to_string().contains("\"gain\":64"),
        "{view}"
    );
    let withdrawn = last(&api);
    assert_eq!(withdrawn.config_version, sent + 1);
    assert_eq!(withdrawn.peripherals, None, "the SHT45 is not sent again");
    assert_eq!(version_state(&api, sent).await.0, "superseded");
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    assert_eq!(last(&api).peripherals, None);
}

/// Review P1: the versions an unresolved plan refers to survive pruning, and
/// a plan with no evidence left is never taken as applied.
#[tokio::test]
async fn versions_an_open_plan_needs_survive_pruning() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    sqlx::query("INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at) VALUES('node-01',0,'{\"components\":[]}',1)")
        .execute(api.db.pool())
        .await
        .unwrap();
    let plan = PlanSent {
        revision: 0,
        sent_json: "{\"components\":[]}",
        service: &[],
        desired: None,
    };
    let v = set_peripherals(&api.commander, "node-01", sht45(), Some(plan), now)
        .await
        .unwrap()
        .unwrap();
    for i in 0..60 {
        set_interval(&api.commander, "node-01", 60 + i, now)
            .await
            .unwrap()
            .unwrap();
    }
    let kept: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(v))
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(kept, 1, "the plan's version is kept");
    let block: Option<String> = sqlx::query_scalar(
        "SELECT sent_block_json FROM node_component_plans WHERE node_id='node-01'",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert!(
        block.is_some_and(|b| b.contains("sht45")),
        "and its block is kept with the plan"
    );
}

/// Review P1: a Node that reports a version ahead of the database proves
/// nothing about an older pump permission, which is not restored.
#[tokio::test]
async fn a_node_ahead_does_not_confirm_an_older_pump_permission() {
    let api = TestApi::start().await;
    api.with_node().await;
    let (status, _) = api
        .json("PUT", "/api/v1/nodes/node-01/config", full_body(true))
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    sqlx::query("UPDATE nodes SET applied_config_version=40 WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert!(api.transport.published().is_empty());
}

/// Review P1, as the fourth review corrected it: a refusal for now is
/// re-sent once its delay since the last try passed (the first one minute
/// after the commit, not at the next pass), the tries are counted, and the
/// Node applying the version leaves it `applied`. A version that could not be
/// enqueued is retried the same way.
#[tokio::test]
async fn refusals_for_now_and_failed_enqueues_are_retried() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let minute = chrono::Duration::minutes(1);
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    refuse(&api, v, "watering").await;
    assert_eq!(version_state(&api, v).await.0, "rejected");
    api.transport.clear();
    assert_eq!(
        retry_pending(&api.commander, now).await.unwrap(),
        0,
        "not before its delay"
    );
    assert_eq!(
        retry_pending(&api.commander, now + minute).await.unwrap(),
        1
    );
    assert_eq!(last(&api).config_version, v);
    assert_eq!(version_state(&api, v).await, ("enqueued".into(), 1));
    apply(&api, v).await;
    assert_eq!(version_state(&api, v).await.0, "applied");
    api.transport.fail_next(1);
    assert!(
        set_interval(&api.commander, "node-01", 90, now)
            .await
            .is_err()
    );
    let w = v + 1;
    api.transport.clear();
    assert_eq!(retry_pending(&api.commander, now).await.unwrap(), 0);
    assert_eq!(
        retry_pending(&api.commander, now + minute).await.unwrap(),
        1
    );
    assert_eq!(last(&api).config_version, w);
    // The next try waits two minutes after this one.
    set_state(&api, w, "pending").await;
    assert_eq!(
        retry_pending(&api.commander, now + minute * 2)
            .await
            .unwrap(),
        0
    );
    assert_eq!(
        retry_pending(&api.commander, now + minute * 3)
            .await
            .unwrap(),
        1
    );
}

/// Fourth review P1: a permanent refusal that the Node reports while the Hub
/// hands the version to the client is not overwritten by `enqueued`, and a
/// changed reason replaces the stored one.
#[tokio::test]
async fn a_refusal_during_the_enqueue_stands() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    // The transport reports the refusal from inside the publish, before the
    // Hub records the enqueue.
    let db = api.db.clone();
    api.transport.on_publish(move |_| {
        let db = db.clone();
        Box::pin(async move {
            sqlx::query("UPDATE nodes SET status_json=json_set(coalesce(status_json,'{}'),'$.config_rejected',json('{\"config_version\":8,\"reason\":\"resources\"}')) WHERE node_id='node-01'")
                .execute(db.pool())
                .await
                .unwrap();
        })
    });
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 8);
    assert_eq!(
        version_state(&api, v).await.0,
        "rejected",
        "the refusal stands"
    );
    api.transport.clear();
    assert_eq!(
        restore_retained(&api.commander).await.unwrap(),
        0,
        "refused for good"
    );
    refuse(&api, v, "watering").await;
    let (state, _) = version_state(&api, v).await;
    assert_eq!(state, "rejected");
    let reason: Option<String> = sqlx::query_scalar(
        "SELECT rejection FROM node_config_versions WHERE node_id='node-01' AND version=8",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(
        reason.as_deref(),
        Some("watering"),
        "a changed reason replaces the old one"
    );
}

/// Fourth review P1: every connection is a try of an unconfirmed version, so
/// reconnecting does not get around the budget; a version the Node applied is
/// still put back after the budget is spent.
#[tokio::test]
async fn reconnects_spend_the_retry_budget() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    refuse(&api, v, "watering").await;
    for _ in 0..crate::control::lifecycle::MAX_ATTEMPTS {
        assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
        refuse_again(&api, v).await;
    }
    assert_eq!(
        version_state(&api, v).await.1,
        crate::control::lifecycle::MAX_ATTEMPTS
    );
    api.transport.clear();
    assert_eq!(
        restore_retained(&api.commander).await.unwrap(),
        0,
        "the budget is spent"
    );
    assert_eq!(
        retry_pending(&api.commander, now + chrono::Duration::days(1))
            .await
            .unwrap(),
        0
    );
    apply(&api, v).await;
    assert_eq!(
        restore_retained(&api.commander).await.unwrap(),
        1,
        "an applied version is put back"
    );
}

/// Fifth review P1-03: a temporary refusal that turns permanent between the
/// read and the claim is not tried again: the trigger keeps the state
/// `rejected` and changes only the reason, so the claim matches the reason.
#[tokio::test]
async fn a_refusal_that_turns_permanent_before_the_claim_stands() {
    use crate::control::lifecycle::{Newest, State};
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    refuse(&api, v, "watering").await;
    // What the retry pass read.
    let seen = Newest {
        version: i64::from(v),
        state: State::Rejected,
        rejection: Some("watering"),
        pump_enabled: false,
        block_fits: true,
    };
    // Meanwhile the Node reports a permanent refusal of the same version.
    sqlx::query("UPDATE nodes SET status_json=json_remove(status_json,'$.config_rejected') WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    refuse(&api, v, "resources").await;
    let (state, reason): (String, Option<String>) = sqlx::query_as(
        "SELECT state,rejection FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(v))
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(
        (state.as_str(), reason.as_deref()),
        ("rejected", Some("resources"))
    );
    let ms = now.timestamp_millis();
    assert!(
        !crate::control::versions::claim(
            &mut api.db.pool().acquire().await.unwrap(),
            "node-01",
            seen,
            0,
            ms
        )
        .await
        .unwrap(),
        "claimed on a stale reading"
    );
    assert_eq!(version_state(&api, v).await, ("rejected".into(), 0));
    // The fresh reading claims (were it retryable) and counts the try.
    let fresh = Newest {
        rejection: Some("resources"),
        ..seen
    };
    assert!(
        crate::control::versions::claim(
            &mut api.db.pool().acquire().await.unwrap(),
            "node-01",
            fresh,
            0,
            ms
        )
        .await
        .unwrap()
    );
    assert_eq!(version_state(&api, v).await, ("pending".into(), 1));
    // And the retry pass itself leaves the permanent refusal alone.
    refuse(&api, v, "resources").await;
    set_state(&api, v, "rejected").await;
    api.transport.clear();
    assert_eq!(
        retry_pending(&api.commander, now + chrono::Duration::days(1))
            .await
            .unwrap(),
        0
    );
}

async fn version_state(api: &TestApi, v: u32) -> (String, i64) {
    sqlx::query_as(
        "SELECT state,attempts FROM node_config_versions WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(v))
    .fetch_one(api.db.pool())
    .await
    .unwrap()
}

async fn set_state(api: &TestApi, v: u32, state: &str) {
    sqlx::query("UPDATE node_config_versions SET state=? WHERE node_id='node-01' AND version=?")
        .bind(state)
        .bind(i64::from(v))
        .execute(api.db.pool())
        .await
        .unwrap();
}

async fn refuse(api: &TestApi, v: u32, reason: &str) {
    sqlx::query("UPDATE nodes SET status_json=json_set(coalesce(status_json,'{}'),'$.config_rejected',json(?)) WHERE node_id='node-01'")
        .bind(format!(r#"{{"config_version":{v},"reason":"{reason}"}}"#))
        .execute(api.db.pool())
        .await
        .unwrap();
}

/// The Node refuses the re-sent version again: a new status naming it.
async fn refuse_again(api: &TestApi, v: u32) {
    sqlx::query("UPDATE nodes SET status_json=json_remove(status_json,'$.config_rejected') WHERE node_id='node-01'")
        .execute(api.db.pool())
        .await
        .unwrap();
    refuse(api, v, "watering").await;
}

async fn apply(api: &TestApi, v: u32) {
    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(i64::from(v))
        .execute(api.db.pool())
        .await
        .unwrap();
}

/// Fourth review P1: the stop wins over a pump permission whose request
/// arrived before it, wherever that request waited: here before its first
/// database read (the arrival is stamped, then the stop happens, then the
/// handler runs).
#[tokio::test]
async fn a_stop_wins_over_a_permission_that_arrived_before_it() {
    let api = TestApi::start().await;
    api.with_node().await;
    let arrived = api.commander.arrival();
    stop_pump(&api.commander, "node-01", api.clock.now())
        .await
        .unwrap();
    assert!(api.commander.stopped_since("node-01", arrived));
    let state = api.state.clone();
    let response = crate::api::node_config::put(
        axum::extract::State(state),
        Some(axum::Extension(arrived)),
        axum::extract::Path("node-01".to_owned()),
        axum::Json(full_body(true)),
    )
    .await;
    assert_eq!(response.status(), axum::http::StatusCode::CONFLICT);
    assert!(!last(&api).pump.enabled, "the stop is the last word");
    // A request that arrives after the stop is a new decision.
    assert!(
        !api.commander
            .stopped_since("node-01", api.commander.arrival())
    );
    let (status, _) = api
        .json("PUT", "/api/v1/nodes/node-01/config", full_body(true))
        .await;
    assert_eq!(status, axum::http::StatusCode::ACCEPTED);
    // A stop of another Node does not refuse this one.
    let arrived = api.commander.arrival();
    stop_pump(&api.commander, "node-02", api.clock.now())
        .await
        .ok();
    assert!(!api.commander.stopped_since("node-01", arrived));
}

/// Fourth review P1: a plan with a hardware change and a Hub-side
/// out-of-service mark, applied while the broker is away, stores both in the
/// configuration's transaction: the retry delivers the hardware change later,
/// and the mark is already there, not lost with the 503.
#[tokio::test]
async fn service_marks_are_committed_with_the_hardware_change() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, node) = api.get("/api/v1/hardware/nodes/node-01").await;
    let sensor = node["components"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["class"] == "sensor")
        .and_then(|c| c["id"].as_str())
        .expect("the test Node reports a sensor")
        .to_owned();
    let (_, plan) = api.get(plan_url).await;
    let mut components = plan["desired"]["components"].as_array().unwrap().clone();
    for c in &mut components {
        if c["id"] == sensor.as_str() {
            c["enabled"] = serde_json::json!(false);
        }
    }
    components.push(serde_json::json!({"id": "air-0", "model": "sht45"}));
    let (status, _) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": components}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK);
    api.transport.fail_next(1);
    let (status, _) = api.plan_action(plan_url, "apply").await;
    assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
    let marked: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM component_service WHERE node_id='node-01' AND component_id=?",
    )
    .bind(&sensor)
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(
        marked, 1,
        "the out-of-service mark is stored with the change"
    );
    let pending: String = sqlx::query_scalar("SELECT state FROM node_config_versions WHERE node_id='node-01' ORDER BY version DESC LIMIT 1")
        .fetch_one(api.db.pool())
        .await
        .unwrap();
    assert_eq!(
        pending, "pending",
        "the hardware change waits for the retry"
    );
}

/// Sixth review P1-02, seventh review P1-01: a version the Node applied and
/// then lost (reflashed, reprovisioned) while the broker lost its retained
/// message too is put back at the next connection, word for word, as a new
/// try (`pending`, attempts from 1) that keeps `ever_applied`. A pump
/// permission is not: only where the Node reports exactly that version.
#[tokio::test]
async fn an_applied_version_the_node_lost_is_put_back_without_the_pump() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let v = i64::from(v);
    let report = |version: Option<i64>| {
        sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
            .bind(version)
    };
    let state = || {
        sqlx::query_as::<_, (String, i64, i64)>(
            "SELECT state,attempts,ever_applied FROM node_config_versions WHERE node_id='node-01' AND version=?",
        )
        .bind(v)
        .fetch_one(api.db.pool())
    };
    for lost in [None, Some(0), Some(v - 1)] {
        report(Some(v)).execute(api.db.pool()).await.unwrap();
        assert_eq!(state().await.unwrap().0, "applied");
        report(lost).execute(api.db.pool()).await.unwrap();
        api.transport.clear();
        assert_eq!(
            restore_retained(&api.commander).await.unwrap(),
            1,
            "{lost:?}"
        );
        let back = last(&api);
        assert_eq!(i64::from(back.config_version), v);
        assert!(!back.pump.enabled);
        assert_eq!(
            state().await.unwrap(),
            ("enqueued".into(), 1, 1),
            "a new try that keeps the evidence"
        );
    }

    // The same with a pump permission the Node applied: not put back once
    // the Node no longer reports it.
    let row = stored(api.commander.db(), "node-01").await.unwrap();
    let mut armed = base_config(&row, u32::try_from(v + 1).unwrap());
    armed.pump.enabled = true;
    sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,created_at) VALUES('node-01',?,?,0,'full','pending',1)")
        .bind(v + 1)
        .bind(serde_json::to_string(&armed).unwrap())
        .execute(api.db.pool())
        .await
        .unwrap();
    report(Some(v + 1)).execute(api.db.pool()).await.unwrap();
    report(None).execute(api.db.pool()).await.unwrap();
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert!(api.transport.published().is_empty());
}

/// Sixth review P1-04: a save answers with the revision it committed, apart
/// from the view read after it, so a page applies what it saved and never a
/// plan another operator saved in between.
#[tokio::test]
async fn a_save_names_the_revision_it_committed() {
    let api = TestApi::start().await;
    api.with_node().await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let components = plan["desired"]["components"].clone();
    let (status, first) = api
        .json(
            "PUT",
            plan_url,
            serde_json::json!({"components": components}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::OK, "{first}");
    assert_eq!(first["saved_revision"], first["revision"]);
    let mine = first["saved_revision"].as_i64().unwrap();
    // Another operator saves over it; applying my revision is refused.
    api.json(
        "PUT",
        plan_url,
        serde_json::json!({"components": [], "revision": mine}),
    )
    .await;
    let (status, body) = api
        .json(
            "POST",
            &format!("{plan_url}/apply"),
            serde_json::json!({"revision": mine}),
        )
        .await;
    assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
}

/// Seventh review P1-01: what happens to a lost version once it is put back.
/// The Node refuses it for good: the refusal is kept and the next connection
/// does not send it again. It refuses for now, or the hand-over fails: the
/// bounded retry sends it again without a new connection. `ever_applied`
/// stays throughout.
#[tokio::test]
async fn a_restored_version_can_be_refused_or_retried_like_any_other() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v = i64::from(
        set_interval(&api.commander, "node-01", 60, now)
            .await
            .unwrap()
            .unwrap(),
    );
    let lose = || {
        sqlx::query(
            "UPDATE nodes SET applied_config_version=?,status_json=json_remove(status_json,'$.config_rejected') WHERE node_id='node-01'",
        )
    };
    let apply = || sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'");
    let refuse = |reason: &'static str| {
        sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.config_rejected',json(?)) WHERE node_id='node-01'")
            .bind(format!(r#"{{"config_version":{v},"reason":"{reason}"}}"#))
    };
    let state = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT state,ever_applied FROM node_config_versions WHERE node_id='node-01' AND version=?",
        )
        .bind(v)
        .fetch_one(api.db.pool())
    };
    let later = |minutes: i64| now + chrono::Duration::minutes(minutes);

    // Lost, put back, refused for good: kept, not sent again.
    apply().bind(v).execute(api.db.pool()).await.unwrap();
    lose()
        .bind(None::<i64>)
        .execute(api.db.pool())
        .await
        .unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    refuse("resources").execute(api.db.pool()).await.unwrap();
    assert_eq!(state().await.unwrap(), ("rejected".into(), 1));
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert_eq!(retry_pending(&api.commander, later(120)).await.unwrap(), 0);
    assert!(api.transport.published().is_empty());

    // The Node took it after all; lost again, refused for now: retried.
    apply().bind(v).execute(api.db.pool()).await.unwrap();
    lose()
        .bind(None::<i64>)
        .execute(api.db.pool())
        .await
        .unwrap();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    refuse("watering").execute(api.db.pool()).await.unwrap();
    api.transport.clear();
    assert_eq!(retry_pending(&api.commander, later(130)).await.unwrap(), 1);
    assert_eq!(i64::from(last(&api).config_version), v);

    // Applied, lost again, and the hand-over fails: the retry sends it.
    apply().bind(v).execute(api.db.pool()).await.unwrap();
    lose()
        .bind(None::<i64>)
        .execute(api.db.pool())
        .await
        .unwrap();
    api.transport.clear();
    api.transport.fail_next(1);
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 0);
    assert_eq!(state().await.unwrap(), ("pending".into(), 1));
    assert_eq!(retry_pending(&api.commander, later(140)).await.unwrap(), 1);
    assert_eq!(i64::from(last(&api).config_version), v);
    assert_eq!(state().await.unwrap(), ("enqueued".into(), 1));
}

/// Seventh review P1-02: Apply sends the whole wanted setup, so a part added
/// and applied while the Node was offline, then taken out of the plan again,
/// never reaches the Node, whether the second Apply sends something else or
/// nothing at all. Repeated additions and a changed part go out together.
#[tokio::test]
async fn a_repeated_apply_to_an_offline_node_sends_only_the_current_plan() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let plan_url = "/api/v1/nodes/node-01/components/plan";
    let (_, plan) = api.get(plan_url).await;
    let base = plan["desired"]["components"].as_array().unwrap().clone();
    let apply = |extra: Vec<serde_json::Value>| {
        let mut components = base.clone();
        components.extend(extra);
        let api = &api;
        async move {
            let (_, saved) = api
                .json(
                    "PUT",
                    plan_url,
                    serde_json::json!({"components": components}),
                )
                .await;
            let (status, view) = api
                .json(
                    "POST",
                    &format!("{plan_url}/apply"),
                    serde_json::json!({"revision": saved["saved_revision"]}),
                )
                .await;
            assert_eq!(status, axum::http::StatusCode::OK, "{view}");
        }
    };
    let rain = serde_json::json!({"id": "rain-0", "model": "sen0575"});
    let air = serde_json::json!({"id": "air-0", "model": "sht45"});
    let light = serde_json::json!({"id": "lux-0", "model": "veml7700"});

    // A rain gauge, then instead an SHT45: the rain gauge is not carried on.
    apply(vec![rain.clone()]).await;
    let first = last(&api);
    assert_eq!(first.peripherals.and_then(|p| p.rain), Some(true));
    apply(vec![air.clone()]).await;
    let second = last(&api);
    assert_eq!(second.peripherals.and_then(|p| p.sht45), Some(true));
    assert_ne!(
        second.peripherals.and_then(|p| p.rain),
        Some(true),
        "{second:?}"
    );
    assert_eq!(
        version_state(&api, first.config_version).await.0,
        "superseded"
    );

    // Both added, one after the other: both go out.
    apply(vec![air.clone(), light.clone()]).await;
    let third = last(&api);
    assert_eq!(third.peripherals.and_then(|p| p.sht45), Some(true));
    assert_eq!(third.peripherals.and_then(|p| p.veml7700), Some(true));

    // Everything taken out again: nothing to send, the pending block is
    // withdrawn by a newer version without it.
    apply(vec![]).await;
    let fourth = last(&api);
    assert_eq!(fourth.config_version, third.config_version + 1);
    assert_eq!(fourth.peripherals, None, "{fourth:?}");
    assert_eq!(
        version_state(&api, third.config_version).await.0,
        "superseded"
    );
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    assert_eq!(last(&api).peripherals, None);
}
