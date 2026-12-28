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

/// Review P1: discarding a plan while its change is pending (the broker was
/// away) commits a newer version without the change; the old versions are
/// superseded and the next connection restores the safe one.
#[tokio::test]
async fn a_discarded_change_is_superseded_and_not_restored() {
    let api = TestApi::start().await;
    api.with_node().await;
    lists_features(&api).await;
    let now = api.clock.now();
    api.transport.fail_next(1);
    assert!(
        set_peripherals(&api.commander, "node-01", sht45(), None, now)
            .await
            .is_err()
    );
    let v = discard_pending_hardware(&api.commander, "node-01", now)
        .await
        .unwrap()
        .expect("something was withdrawn");
    let old: String = sqlx::query_scalar(
        "SELECT state FROM node_config_versions WHERE node_id='node-01' AND version=8",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(old, "superseded");
    api.transport.clear();
    assert_eq!(restore_retained(&api.commander).await.unwrap(), 1);
    let restored = last(&api);
    assert_eq!(restored.config_version, v);
    assert_eq!(restored.peripherals, None);
    // Later changes do not carry the withdrawn block either.
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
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

/// Review P1: a refusal for now followed by the Node applying the version
/// leaves the version `applied`, not `rejected`; the retry re-sends a
/// refused-for-now version and a version that could not be enqueued, after
/// its delay, and counts the tries.
#[tokio::test]
async fn refusals_for_now_and_failed_enqueues_are_retried() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.config_rejected',json(?)) WHERE node_id='node-01'")
        .bind(format!(r#"{{"config_version":{v},"reason":"watering"}}"#))
        .execute(api.db.pool())
        .await
        .unwrap();
    let state = || {
        sqlx::query_as::<_, (String, i64)>(
            "SELECT state,attempts FROM node_config_versions WHERE node_id='node-01' AND version=?",
        )
        .bind(i64::from(v))
    };
    assert_eq!(
        state().fetch_one(api.db.pool()).await.unwrap().0,
        "rejected"
    );
    api.transport.clear();
    assert_eq!(retry_pending(&api.commander, now).await.unwrap(), 1);
    assert_eq!(last(&api).config_version, v);
    assert_eq!(
        state().fetch_one(api.db.pool()).await.unwrap(),
        ("enqueued".into(), 1)
    );
    sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'")
        .bind(i64::from(v))
        .execute(api.db.pool())
        .await
        .unwrap();
    assert_eq!(state().fetch_one(api.db.pool()).await.unwrap().0, "applied");
    // An enqueue that failed while the connection stayed up is retried once
    // its delay passed.
    api.transport.fail_next(1);
    let w = set_interval(&api.commander, "node-01", 90, now)
        .await
        .err()
        .map(|_| v + 1)
        .unwrap();
    api.transport.clear();
    assert_eq!(
        retry_pending(&api.commander, now).await.unwrap(),
        1,
        "first try now"
    );
    assert_eq!(last(&api).config_version, w);
    sqlx::query(
        "UPDATE node_config_versions SET state='pending' WHERE node_id='node-01' AND version=?",
    )
    .bind(i64::from(w))
    .execute(api.db.pool())
    .await
    .unwrap();
    assert_eq!(
        retry_pending(&api.commander, now).await.unwrap(),
        0,
        "not before its delay"
    );
    assert_eq!(
        retry_pending(&api.commander, now + chrono::Duration::minutes(5))
            .await
            .unwrap(),
        1
    );
}
