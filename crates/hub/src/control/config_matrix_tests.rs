//! MOD-04: how the Hub's partial configuration updates behave under the
//! interleavings and failures the audit names. A test whose name ends in
//! `_today` pins a confirmed defect as it stands; MOD-11 is expected to change
//! its assertion, never silently. The others pin safe behaviour to keep.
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

fn sht45() -> PeripheralConfig {
    PeripheralConfig {
        sht45: Some(true),
        ..PeripheralConfig::default()
    }
}

/// Each partial setter publishes a whole retained message with
/// `peripherals: None`. A Node that applied every message keeps the earlier
/// peripherals (absent means unchanged on the Node), but a sleeping Node that
/// wakes to the final retained message only never sees the peripherals change.
#[tokio::test]
async fn a_sleeping_node_misses_a_peripherals_change_superseded_today() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    let v1 = set_peripherals(&api.commander, "node-01", sht45(), now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(last(&api).peripherals, Some(sht45()));
    let v2 = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v2, v1 + 1);
    let retained = last(&api);
    assert_eq!(retained.telemetry_interval_seconds, 60);
    assert_eq!(
        retained.peripherals, None,
        "the retained message no longer carries the peripherals change"
    );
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
        set_peripherals(c, "node-01", sht45(), now),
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

/// A broker refusal publishes nothing and records nothing: the next attempt
/// reserves the same version, which is correct because none was sent.
#[tokio::test]
async fn a_publish_failure_records_nothing_and_the_retry_reuses_the_version() {
    let api = TestApi::start().await;
    api.with_node().await;
    let before = desired(&api).await;
    let now = api.clock.now();
    api.transport.fail_next(1);
    assert!(
        set_interval(&api.commander, "node-01", 60, now)
            .await
            .is_err()
    );
    assert!(api.transport.published().is_empty());
    assert_eq!(desired(&api).await, before);
    let v = set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(v, 8);
    assert_eq!(desired(&api).await, 8);
}

/// The retained message goes out before the desired version is stored. When
/// that store fails the Node may already hold version N while the Hub still
/// records N-1, so the next change is numbered N again and a Node that applied
/// the first ignores it.
#[tokio::test]
async fn a_database_failure_after_publication_reuses_a_sent_version_today() {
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
    assert_eq!(last(&api).config_version, 8, "sent despite the error");
    sqlx::query("DROP TRIGGER fail_desired")
        .execute(api.db.pool())
        .await
        .unwrap();
    let again = set_interval(&api.commander, "node-01", 90, now)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(again, 8, "the sent version is offered a second time");
}

/// A change built from storage keeps the reported power mode and wake
/// interval but not the sensor warmup or awake budget the owner set, and
/// never carries peripherals or an enabled pump.
#[tokio::test]
async fn a_partial_update_drops_warmup_and_awake_budget_today() {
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
    assert_eq!(last(&api).power, Some(power));
    // As the Node reports once it applied the battery mode.
    sqlx::query(
        "UPDATE nodes SET power_mode='battery',wake_interval_seconds=600 WHERE node_id='node-01'",
    )
    .execute(api.db.pool())
    .await
    .unwrap();
    set_interval(&api.commander, "node-01", 60, now)
        .await
        .unwrap()
        .unwrap();
    let after = last(&api);
    let p = after.power.unwrap();
    assert_eq!(
        (p.mode, p.wake_interval_seconds),
        (PowerMode::Battery, Some(600))
    );
    assert_eq!((p.sensor_warmup_ms, p.awake_budget_seconds), (None, None));
    assert!(!after.pump.enabled && after.peripherals.is_none());
}

/// Recovery after a lost retained state republishes the stored version with
/// the pump off: it never restores a pump permission and never invents
/// peripherals. Like a partial update it carries no warmup or budget.
#[tokio::test]
async fn republication_restores_the_version_with_the_pump_off() {
    let api = TestApi::start().await;
    api.with_node().await;
    let now = api.clock.now();
    set_peripherals(&api.commander, "node-01", sht45(), now)
        .await
        .unwrap()
        .unwrap();
    api.transport.clear();
    assert_eq!(republish_all(&api.commander, now).await.unwrap(), 1);
    let restored = last(&api);
    assert_eq!(restored.config_version, 8);
    assert!(!restored.pump.enabled);
    assert_eq!(restored.peripherals, None);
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

/// The power block of a partial update comes from the mode the Node last
/// reported, not from the owner's desired mode. Until a Node reports battery
/// mode, an interval change after a power change sends no power block, and a
/// Node reads an absent block as always-on.
#[tokio::test]
async fn an_unreported_power_change_is_undone_by_the_next_update_today() {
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
    assert_eq!(last(&api).power, None);
}
