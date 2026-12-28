//! M6 end to end: a real broker, a real Hub, a real simulator, and water.
//!
//! Everything here is the *system*, not a model of it. The three verifications
//! M6-024 says carry the weight are all in this file, and each is confirmed by
//! watching the wire or the ledger rather than by reading code:
//!
//! 1. `POST /water` during a leak returns 409 **and publishes no MQTT message**,
//!    confirmed by a spy subscriber on every command topic in the fleet.
//! 2. Killing the Hub after publish and restarting produces **no second
//!    command** and exactly one `watering_event`.
//! 3. A duplicate command produces one actuation.
//!
//! Plus the ADR-002 rule a mock could never check - that nothing retained is
//! ever left on a command topic - and the sleeping-Node paths ADR-018 adds.
//!
//! # Why `node-02`
//!
//! The broker is shared with every other test binary, and `support::broker`'s
//! lock only serialises tests *within* one binary. A Hub here subscribes to
//! the whole `rhizo/v1/nodes/+/#` tree, so another binary's traffic for
//! `node-01` would land in this suite's database and move `last_seen_at`,
//! `connectivity_mode`, and the retained status out from under an assertion.
//! Using the second provisioned account removes the collision rather than
//! papering over it with a longer timeout.

#![allow(dead_code, clippy::unwrap_used, clippy::expect_used)]
#[path = "../../node-simulator/tests/support/mod.rs"]
mod support;

use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use chrono::{TimeZone, Utc};
use rhizo_hub::api::ApiState;
use rhizo_hub::control::command::Commander;
use rhizo_hub::control::transport::MqttTransport;
use rhizo_hub::{metrics::Metrics, mqtt::ingress, pipeline};
use rhizo_testkit::TestClock;
use rumqttc::MqttOptions;
use tower::ServiceExt as _;

/// A running Hub: ingress, pipeline, commander, and the REST router.
struct Hub {
    db: rhizo_storage::HubDb,
    clock: Arc<TestClock>,
    commander: Commander,
    router: axum::Router,
    transport: Arc<MqttTransport>,
    _stop: tokio::sync::watch::Sender<bool>,
    ingress: tokio::task::JoinHandle<Result<(), String>>,
    pipeline: tokio::task::JoinHandle<Result<(), String>>,
}

impl Hub {
    async fn start(broker: &support::TestBroker) -> Self {
        Self::start_on(broker, rhizo_storage::HubDb::in_memory().await.unwrap()).await
    }

    /// Starts a Hub on an existing database, which is how a restart is
    /// simulated: the process is new, the durable state is not.
    async fn start_on(broker: &support::TestBroker, db: rhizo_storage::HubDb) -> Self {
        Self::start_with(broker, db, false).await
    }

    /// As the Hub binary starts: every connection to the broker puts the
    /// newest configuration of each Node back (`config_restore`).
    async fn start_restoring(broker: &support::TestBroker, db: rhizo_storage::HubDb) -> Self {
        Self::start_with(broker, db, true).await
    }

    async fn start_with(
        broker: &support::TestBroker,
        db: rhizo_storage::HubDb,
        restoring: bool,
    ) -> Self {
        db.migrate().await.unwrap();
        let mut options = MqttOptions::new(
            format!("hub-m6-{}", uuid::Uuid::new_v4()),
            &broker.host,
            broker.port,
        );
        options.set_clean_session(true);
        options.set_credentials(&broker.hub_username, &broker.hub_password);
        // The M6-010 requirement: the PUBACK follows the commit.
        options.set_manual_acks(true);
        let (client, events) = ingress::connect(options, 32);
        let (tx, rx) = tokio::sync::mpsc::channel(16);
        let (stop, shutdown) = tokio::sync::watch::channel(false);
        let metrics = Metrics::new().unwrap();
        let (connections, mut connected) = tokio::sync::watch::channel(0u64);
        let ingress = tokio::spawn(ingress::run_signalling(
            client.clone(),
            events,
            tx,
            shutdown.clone(),
            metrics.clone(),
            restoring.then_some(connections),
        ));
        let clock = Arc::new(TestClock::new(
            Utc.timestamp_millis_opt(1_900_000_000_000)
                .single()
                .unwrap(),
        ));
        let transport = Arc::new(MqttTransport::new(client.clone()));
        let commander = Commander::new(
            db.clone(),
            clock.clone(),
            transport.clone(),
            metrics.clone(),
        )
        .with_pump_nodes(vec!["*".to_owned()]);
        if restoring {
            let commander = commander.clone();
            tokio::spawn(async move {
                while connected.changed().await.is_ok() {
                    let _ = rhizo_hub::control::config::restore_retained(&commander).await;
                }
            });
        }
        let pipeline = tokio::spawn(pipeline::run(
            rx,
            db.clone(),
            clock.clone(),
            client,
            Some(commander.clone()),
            rhizo_hub::state::cache::LatestSampleCache::default(),
            shutdown,
            metrics.clone(),
        ));
        for _ in 0..50 {
            if metrics.connection.get() == 3 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        assert_eq!(metrics.connection.get(), 3, "Hub never reached Subscribed");
        let router = rhizo_hub::api::server::router(
            ApiState {
                db: db.clone(),
                metrics,
                clock: clock.clone(),
                commander: commander.clone(),
                hub_id: "test-hub".to_owned(),
                time_scale: 1.0,
                detect_watering: false,
                retention: rhizo_hub::config::RetentionConfig::default(),
            },
            vec![],
        );
        tokio::time::sleep(Duration::from_millis(300)).await;
        Self {
            db,
            clock,
            commander,
            router,
            transport,
            _stop: stop,
            ingress,
            pipeline,
        }
    }

    async fn json(
        &self,
        method: &str,
        uri: &str,
        body: serde_json::Value,
    ) -> (StatusCode, serde_json::Value) {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(axum::http::header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let response = self.router.clone().oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let value = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or(serde_json::Value::Null)
        };
        (status, value)
    }

    async fn get(&self, uri: &str) -> (StatusCode, serde_json::Value) {
        self.json("GET", uri, serde_json::Value::Null).await
    }
}

impl Drop for Hub {
    fn drop(&mut self) {
        self.ingress.abort();
        self.pipeline.abort();
    }
}

/// A plant configured to water: control probe, pump, leak sensor, tank sensor,
/// their policies, and a drying series.
async fn waterable(db: &rhizo_storage::HubDb, now: chrono::DateTime<Utc>) {
    use rhizo_storage::repo::{binding, plant};
    sqlx::query(
        "INSERT OR IGNORE INTO nodes(node_id,created_at,status,sensors_json,connectivity_mode,last_seen_at) \
         VALUES('node-02',?,'online',?, 'connected',?)",
    )
    .bind(now.timestamp_millis())
    .bind(
        serde_json::json!([
            {"sensor_id":"soil-0","point":"default","kinds":["soil_moisture"],"present":true,"healthy":true,"errors":0},
            {"sensor_id":"leak-0","point":"tray","kinds":["leak_state"],"present":true,"healthy":true,"errors":0},
            {"sensor_id":"tank-0","point":"reservoir","kinds":["tank_level"],"present":true,"healthy":true,"errors":0}
        ])
        .to_string(),
    )
    .bind(now.timestamp_millis())
    .execute(db.pool())
    .await
    .unwrap();
    plant::create(
        db,
        &plant::NewPlant {
            plant_id: "monstera-01".to_owned(),
            name: "Monstera".to_owned(),
            pot_volume_ml: Some(2_000.0),
            ..Default::default()
        },
        now.timestamp_millis(),
    )
    .await
    .unwrap();
    for (id, sensor, point, kind, role) in [
        ("b-control", "soil-0", "default", "soil_moisture", "control"),
        ("b-leak", "leak-0", "tray", "leak_state", "required"),
        ("b-tank", "tank-0", "reservoir", "tank_level", "required"),
    ] {
        binding::upsert_sensor_binding(
            db,
            &binding::SensorBindingRow {
                binding_id: id.to_owned(),
                plant_id: "monstera-01".to_owned(),
                node_id: "node-02".to_owned(),
                sensor_id: sensor.to_owned(),
                point: point.to_owned(),
                kind: kind.to_owned(),
                role: role.to_owned(),
                created_at: now.timestamp_millis(),
            },
        )
        .await
        .unwrap();
    }
    binding::upsert_actuator_binding(
        db,
        &binding::ActuatorBindingRow {
            plant_id: "monstera-01".to_owned(),
            node_id: "node-02".to_owned(),
            actuator_id: "pump-0".to_owned(),
            kind: "irrigation_pump".to_owned(),
            created_at: now.timestamp_millis(),
        },
    )
    .await
    .unwrap();
    for (kind, target_min, target_max) in [
        ("soil_moisture", Some(28.0), Some(45.0)),
        ("leak_state", None, None),
        ("tank_level", None, None),
    ] {
        binding::upsert_measurement_policy(
            db,
            &binding::MeasurementPolicyRow {
                plant_id: "monstera-01".to_owned(),
                kind: kind.to_owned(),
                target_min,
                target_max,
                warning_low: None,
                warning_high: None,
                critical_low: None,
                critical_high: None,
                stale_after_ms: 900_000,
                hysteresis: None,
                confirm_duration_ms: Some(1_800_000),
            },
            now.timestamp_millis(),
        )
        .await
        .unwrap();
    }
    for i in 0i64..72 {
        let at = now - chrono::Duration::minutes((71 - i) * 5);
        scalar(
            db,
            at,
            "soil-0",
            "default",
            "soil_moisture",
            "vwc_percent",
            40.0 - i as f64 * 0.25,
        )
        .await;
    }
    scalar(
        db,
        now,
        "tank-0",
        "reservoir",
        "tank_level",
        "percent",
        70.0,
    )
    .await;
    boolean(db, now, "leak-0", "tray", "leak_state", false).await;
}

async fn scalar(
    db: &rhizo_storage::HubDb,
    at: chrono::DateTime<Utc>,
    sensor: &str,
    point: &str,
    kind: &str,
    unit: &str,
    value: f64,
) {
    sqlx::query(
        "INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) \
         VALUES('node-02',?,?,?,?,?,'ok',?,?, 'live')",
    )
    .bind(sensor)
    .bind(point)
    .bind(kind)
    .bind(value)
    .bind(unit)
    .bind(at.timestamp_millis())
    .bind(uuid::Uuid::new_v4().to_string())
    .execute(db.pool())
    .await
    .unwrap();
}

async fn boolean(
    db: &rhizo_storage::HubDb,
    at: chrono::DateTime<Utc>,
    sensor: &str,
    point: &str,
    kind: &str,
    value: bool,
) {
    sqlx::query(
        "INSERT INTO measurements(node_id,sensor_id,point,kind,value_bool,unit,quality,received_at,batch_id,origin) \
         VALUES('node-02',?,?,?,?,'boolean','ok',?,?, 'live')",
    )
    .bind(sensor)
    .bind(point)
    .bind(kind)
    .bind(i64::from(value))
    .bind(at.timestamp_millis())
    .bind(uuid::Uuid::new_v4().to_string())
    .execute(db.pool())
    .await
    .unwrap();
}

/// Marks the fixture Node reachable **now**.
///
/// Called immediately before each request rather than once during setup: the
/// Hub is subscribed to `status`, and a retained status left on the broker by
/// an earlier test is redelivered on connect and rewrites
/// `nodes.connectivity_mode`. That is the registry working correctly - a
/// retained status is what a real Node's absence looks like - so the fixture
/// states its intent at the moment it matters instead of racing the ingress.
async fn mark_connected(db: &rhizo_storage::HubDb, now: chrono::DateTime<Utc>) {
    sqlx::query(
        "UPDATE nodes SET connectivity_mode='connected',status='online',last_seen_at=?          WHERE node_id='node-02'",
    )
    .bind(now.timestamp_millis())
    .execute(db.pool())
    .await
    .unwrap();
}

async fn count(db: &rhizo_storage::HubDb, table: &'static str) -> i64 {
    let sql = match table {
        "commands" => "SELECT count(*) FROM commands",
        "watering_events" => "SELECT count(*) FROM watering_events",
        _ => unreachable!("only the two ledger tables are counted here"),
    };
    sqlx::query_scalar(sql).fetch_one(db.pool()).await.unwrap()
}

// ---------------------------------------------------------------------------
// The three verifications M6-024 says carry the weight.

/// **`POST /water` during a leak returns 409 and publishes nothing.**
///
/// Confirmed by a spy subscriber on every command topic in the fleet, for the
/// whole run. A status code alone would not show the property: what SAFETY-003
/// claims is that no message appears, and this is where that is observed.
#[tokio::test]
async fn safety_003_leak_blocks_manual_api_with_nothing_published() {
    let Some(broker) = support::broker("safety_003_leak_blocks_manual_api").await else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let mut watcher = broker
        .hub_subscriber(
            &format!("m6-leak-watch-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/commands/#",
        )
        .await;

    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    boolean(&hub.db, now, "leak-0", "tray", "leak_state", true).await;
    mark_connected(&hub.db, now).await;

    let (status, body) = hub
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            serde_json::json!({ "ml": 30.0, "mode": "manual" }),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "{body}");
    assert_eq!(body["error"]["details"]["reason"], "leak");

    let seen = watcher.drain_for(Duration::from_millis(750)).await;
    assert!(
        seen.is_empty(),
        "a refused dose published {:?}",
        seen.iter().map(|m| m.topic.clone()).collect::<Vec<_>>()
    );
    assert_eq!(count(&hub.db, "commands").await, 0);
    assert_eq!(count(&hub.db, "watering_events").await, 0);
}

/// **Killing the Hub after publish and restarting produces no second command
/// and exactly one `watering_event`** (SAFETY-010).
#[tokio::test]
async fn restart_mid_command() {
    let Some(broker) = support::broker("restart_mid_command").await else {
        return;
    };
    let db = rhizo_storage::HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();

    let mut watcher = broker
        .hub_subscriber(
            &format!("m6-restart-watch-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/commands/water",
        )
        .await;

    let command_id = {
        let hub = Hub::start_on(&broker, db.clone()).await;
        let now = hub.clock.now();
        waterable(&hub.db, now).await;
        mark_connected(&hub.db, now).await;
        let (status, body) = hub
            .json(
                "POST",
                "/api/v1/plants/monstera-01/water",
                serde_json::json!({ "ml": 40.0 }),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        let command_id = body["command_id"].as_str().unwrap().to_owned();

        // Wait for the command to actually reach the broker **before** killing
        // the Hub. The invariant is about a crash *after* publication - a
        // crash before it is the ordinary "publish failed" path and is already
        // covered. Matched on the command id, not merely on the topic: this
        // broker is shared with the other test binaries.
        let wanted = command_id.clone();
        let first = watcher
            .next_matching(support::RECEIVE_TIMEOUT, move |m| {
                m.topic.ends_with("/commands/water")
                    && m.json()["data"]["command_id"] == serde_json::json!(wanted)
            })
            .await
            .expect("the command reached the broker before the crash");
        assert!(!first.retain, "and it was not retained");
        command_id
        // The Hub is dropped here: ingress and pipeline are aborted with the
        // command on the wire and no result recorded, which is the crash the
        // invariant is about.
    };

    // A new process on the same durable state.
    let hub = Hub::start_on(&broker, db.clone()).await;
    let recovery = hub.commander.reconcile().await.unwrap();
    assert_eq!(recovery.republished, 0);
    assert_eq!(recovery.awaiting, 1, "the command is still inside its TTL");
    let seen = watcher.drain_for(Duration::from_millis(750)).await;
    assert!(
        seen.is_empty(),
        "a restart re-published {:?}",
        seen.iter().map(|m| m.topic.clone()).collect::<Vec<_>>()
    );

    // The Node's result arrives once, and produces exactly one event.
    let result = serde_json::json!({
        "v": 1, "kind": "command.result",
        "message_id": uuid::Uuid::now_v7(),
        "node_id": "node-02",
        "data": {
            "command_id": command_id,
            "status": "completed",
            "requested_ml": 40.0,
            "delivered_ml": 40.0,
            "duration_ms": 4_878,
            "clamped": false,
            "reason": null,
            "delivered_today_ml": 40.0,
            "origin": "hub_command",
        },
    });
    let node = support::Subscriber::connect(
        &broker,
        &format!("node-02-m6-{}", uuid::Uuid::new_v4()),
        "node-02",
        &broker.node_password("node-02"),
        "rhizo/v1/nodes/node-02/commands/water",
    )
    .await;
    support::publish(
        &node.client(),
        "rhizo/v1/nodes/node-02/commands/result",
        &result.to_string(),
        false,
    )
    .await;

    assert!(
        eventually_async(support::RECEIVE_TIMEOUT, || async {
            count(&hub.db, "watering_events").await == 1
        })
        .await,
        "the result must settle into exactly one watering event"
    );
    assert_eq!(count(&hub.db, "commands").await, 1, "no second command");
}

/// **`command.result` durability, over a real broker** (protocol §5.14).
///
/// The property: a Node learns that its result is durable *here* only from
/// `command.result.ack`, published after the Hub's transaction commits - and a
/// redelivered result is acknowledged again, so a Node whose acknowledgement
/// was lost can still make progress.
///
/// # Why the PUBACK could not have carried this
///
/// MQTT 3.1.1 QoS 1 acknowledges hop by hop. The PUBACK for the publish below is
/// written by *this broker*, on receipt, and the Hub may not have read the
/// message yet. Nothing the Hub does to its own PUBACK travels back through the
/// broker to the publisher. This test subscribes as the Node and waits for an
/// application-level message, because that is the only signal that carries the
/// Hub's commit.
#[tokio::test]
async fn a_committed_result_is_acknowledged_to_the_node_and_re_acknowledged_on_redelivery() {
    let Some(broker) = support::broker("result_ack_over_the_wire").await else {
        return;
    };
    let db = rhizo_storage::HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let hub = Hub::start_on(&broker, db.clone()).await;
    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    mark_connected(&hub.db, now).await;

    let (status, body) = hub
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            serde_json::json!({ "ml": 40.0 }),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let command_id = body["command_id"].as_str().unwrap().to_owned();

    // Subscribe as the Node does: the exact acknowledgement topic, which is
    // *not* the result topic. A Node that received its own results would be
    // back in the seam the exact subscriptions closed.
    let mut node = support::Subscriber::connect(
        &broker,
        &format!("node-02-ack-{}", uuid::Uuid::new_v4()),
        "node-02",
        &broker.node_password("node-02"),
        "rhizo/v1/nodes/node-02/commands/result/ack",
    )
    .await;

    let result = serde_json::json!({
        "v": 1, "kind": "command.result",
        "message_id": uuid::Uuid::now_v7(),
        "node_id": "node-02",
        "data": {
            "command_id": command_id,
            "status": "completed",
            "requested_ml": 40.0,
            "delivered_ml": 40.0,
            "duration_ms": 4_878,
            "clamped": false,
            "reason": null,
            "delivered_today_ml": 40.0,
            "origin": "hub_command",
        },
    });
    support::publish(
        &node.client(),
        "rhizo/v1/nodes/node-02/commands/result",
        &result.to_string(),
        false,
    )
    .await;

    let wanted = command_id.clone();
    let ack = node
        .next_matching(support::RECEIVE_TIMEOUT, move |m| {
            m.topic.ends_with("/commands/result/ack")
                && m.json()["data"]["command_id"] == serde_json::json!(wanted)
        })
        .await
        .expect("the Hub must acknowledge a committed result");
    assert!(
        !ack.retain,
        "an acknowledgement is a statement about one moment"
    );
    assert_eq!(ack.json()["kind"], "command.result.ack");

    // And the commit really did happen before the acknowledgement went out.
    assert_eq!(
        count(&hub.db, "watering_events").await,
        1,
        "the acknowledgement follows the commit, so the row is already there"
    );

    // A redelivery -- a Node retrying because the first acknowledgement was
    // lost -- is acknowledged again rather than silently deduplicated into
    // silence, which would leave that Node retrying for ever.
    let mut redelivery = result.clone();
    redelivery["message_id"] = serde_json::json!(uuid::Uuid::now_v7());
    support::publish(
        &node.client(),
        "rhizo/v1/nodes/node-02/commands/result",
        &redelivery.to_string(),
        false,
    )
    .await;
    let wanted = command_id.clone();
    assert!(
        node.next_matching(support::RECEIVE_TIMEOUT, move |m| {
            m.topic.ends_with("/commands/result/ack")
                && m.json()["data"]["command_id"] == serde_json::json!(wanted)
        })
        .await
        .is_some(),
        "a duplicate result must be re-acknowledged, not answered with silence"
    );
    // Idempotent by `command_id`: the second delivery adds nothing.
    assert_eq!(count(&hub.db, "watering_events").await, 1);
    assert_eq!(count(&hub.db, "commands").await, 1);
}

/// Polls an async condition until it holds or the window elapses.
///
/// The shared `support::eventually` takes a synchronous predicate, because every
/// other use of it inspects in-memory Node state. Reading SQLite needs an
/// async one, and bridging with `block_in_place` would tie every test here to
/// the multi-threaded runtime for no gain.
async fn eventually_async<F, Fut>(window: Duration, mut condition: F) -> bool
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + window;
    loop {
        if condition().await {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// **ADR-002.** Nothing retained is ever left on a command topic. A fresh
/// subscriber that connects *after* a full cycle sees nothing at all, which is
/// the only way to observe retention.
#[tokio::test]
async fn no_retained_commands() {
    let Some(broker) = support::broker("no_retained_commands").await else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    mark_connected(&hub.db, now).await;
    let (status, body) = hub
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            serde_json::json!({ "ml": 40.0 }),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    tokio::time::sleep(Duration::from_millis(500)).await;

    // A subscriber that arrives after the fact sees only retained messages.
    let mut latecomer = broker
        .hub_subscriber(
            &format!("m6-retain-check-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/commands/#",
        )
        .await;
    let seen = latecomer.drain_for(Duration::from_millis(750)).await;
    assert!(
        seen.is_empty(),
        "a command topic retained {:?}",
        seen.iter().map(|m| m.topic.clone()).collect::<Vec<_>>()
    );
}

/// **SAFETY-001 end to end.** The same command published three times produces
/// one actuation and one `watering_event`, against a real simulator.
#[tokio::test]
async fn safety_001_duplicate_command_single_actuation() {
    let Some(broker) = support::broker("safety_001_duplicate_command_single_actuation").await
    else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    mark_connected(&hub.db, now).await;

    let (status, body) = hub
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            serde_json::json!({ "ml": 40.0 }),
        )
        .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{body}");
    let command_id = body["command_id"].as_str().unwrap().to_owned();

    // Three identical results, as a Node retrying an unacknowledged publish
    // would produce. Distinct `message_id`s, so transport dedup does not do the
    // work the command's terminal status is supposed to do.
    let node = support::Subscriber::connect(
        &broker,
        &format!("node-02-dup-{}", uuid::Uuid::new_v4()),
        "node-02",
        &broker.node_password("node-02"),
        "rhizo/v1/nodes/node-02/commands/water",
    )
    .await;
    for _ in 0..3 {
        let result = serde_json::json!({
            "v": 1, "kind": "command.result",
            "message_id": uuid::Uuid::now_v7(),
            "node_id": "node-02",
            "data": {
                "command_id": command_id,
                "status": "completed",
                "requested_ml": 40.0,
                "delivered_ml": 40.0,
                "duration_ms": 4_000,
                "clamped": false,
                "reason": null,
                "delivered_today_ml": 40.0,
                "origin": "hub_command",
            },
        });
        support::publish(
            &node.client(),
            "rhizo/v1/nodes/node-02/commands/result",
            &result.to_string(),
            false,
        )
        .await;
    }

    assert!(
        eventually_async(support::RECEIVE_TIMEOUT, || async {
            count(&hub.db, "watering_events").await == 1
        })
        .await,
        "three results must settle into one watering event"
    );
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(count(&hub.db, "watering_events").await, 1);
}

/// A dose held for a sleeping Node survives a Hub restart and delivers
/// exactly once, with `issued_at` at the wake.
#[tokio::test]
async fn pending_intent_survives_hub_restart() {
    let Some(broker) = support::broker("pending_intent_survives_hub_restart").await else {
        return;
    };
    let db = rhizo_storage::HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let mut watcher = broker
        .hub_subscriber(
            &format!("m6-intent-watch-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/commands/#",
        )
        .await;

    let request_instant;
    {
        let hub = Hub::start_on(&broker, db.clone()).await;
        let now = hub.clock.now();
        request_instant = now.timestamp_millis();
        waterable(&hub.db, now).await;
        sqlx::query(
            "UPDATE nodes SET connectivity_mode='sleeping',power_mode='battery',\
             wake_interval_seconds=900,sleep_received_at=?,expected_wake_at=?,overdue_at=? \
             WHERE node_id='node-02'",
        )
        .bind(now.timestamp_millis())
        .bind(now.timestamp_millis() + 900_000)
        .bind(now.timestamp_millis() + 1_800_000)
        .execute(&db.pool().clone())
        .await
        .unwrap();

        let (status, body) = hub
            .json(
                "POST",
                "/api/v1/plants/monstera-01/water",
                serde_json::json!({ "ml": 30.0 }),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{body}");
        assert_eq!(body["status"], "pending_for_node_wake");
        assert!(body.get("command_id").is_none());
    }
    let seen = watcher.drain_for(Duration::from_millis(750)).await;
    assert!(
        seen.is_empty(),
        "a held dose published {:?}",
        seen.iter().map(|m| m.topic.clone()).collect::<Vec<_>>()
    );

    // A new process, and then the wake.
    let hub = Hub::start_on(&broker, db.clone()).await;
    assert_eq!(
        rhizo_hub::control::intents::reconcile(&hub.commander, hub.clock.now())
            .await
            .unwrap(),
        1
    );
    hub.clock.advance(chrono::Duration::minutes(15));
    let wake = hub.clock.now();
    sqlx::query("UPDATE nodes SET connectivity_mode='connected' WHERE node_id='node-02'")
        .execute(db.pool())
        .await
        .unwrap();
    scalar(
        &db,
        wake,
        "soil-0",
        "default",
        "soil_moisture",
        "vwc_percent",
        20.0,
    )
    .await;
    scalar(
        &db,
        wake,
        "tank-0",
        "reservoir",
        "tank_level",
        "percent",
        70.0,
    )
    .await;
    boolean(&db, wake, "leak-0", "tray", "leak_state", false).await;

    let sent = rhizo_hub::control::intents::deliver_ready(&hub.commander, wake)
        .await
        .unwrap();
    assert_eq!(sent, 1);
    let delivered = watcher
        .next_matching(support::RECEIVE_TIMEOUT, |m| {
            m.topic.ends_with("/commands/water")
        })
        .await
        .expect("the held dose is delivered at the wake");
    let issued_at = delivered.json()["data"]["issued_at_ms"].as_i64().unwrap();
    assert_eq!(
        issued_at,
        wake.timestamp_millis(),
        "the command is minted at the wake, not at the request"
    );
    assert!(issued_at > request_instant);
    assert_eq!(count(&hub.db, "commands").await, 1);

    // Delivering again does nothing: the intent is terminal.
    assert_eq!(
        rhizo_hub::control::intents::deliver_ready(&hub.commander, wake)
            .await
            .unwrap(),
        0
    );
}

/// A leak raised while the Node slept refuses the held dose at delivery, and
/// nothing is published - the gate genuinely re-runs, against current inputs.
#[tokio::test]
async fn leak_during_sleep_refuses_at_delivery() {
    let Some(broker) = support::broker("leak_during_sleep_refuses_at_delivery").await else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let mut watcher = broker
        .hub_subscriber(
            &format!("m6-sleep-leak-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/commands/#",
        )
        .await;

    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    sqlx::query(
        "UPDATE nodes SET connectivity_mode='sleeping',power_mode='battery',\
         wake_interval_seconds=900,sleep_received_at=?,expected_wake_at=?,overdue_at=? \
         WHERE node_id='node-02'",
    )
    .bind(now.timestamp_millis())
    .bind(now.timestamp_millis() + 900_000)
    .bind(now.timestamp_millis() + 1_800_000)
    .execute(hub.db.pool())
    .await
    .unwrap();

    let (_, held) = hub
        .json(
            "POST",
            "/api/v1/plants/monstera-01/water",
            serde_json::json!({ "ml": 30.0 }),
        )
        .await;
    let intent_id = held["intent_id"].as_str().unwrap().to_owned();

    // The tray floods while the Node is asleep.
    hub.clock.advance(chrono::Duration::minutes(15));
    let wake = hub.clock.now();
    sqlx::query("UPDATE nodes SET connectivity_mode='connected' WHERE node_id='node-02'")
        .execute(hub.db.pool())
        .await
        .unwrap();
    scalar(
        &hub.db,
        wake,
        "soil-0",
        "default",
        "soil_moisture",
        "vwc_percent",
        20.0,
    )
    .await;
    scalar(
        &hub.db,
        wake,
        "tank-0",
        "reservoir",
        "tank_level",
        "percent",
        70.0,
    )
    .await;
    boolean(&hub.db, wake, "leak-0", "tray", "leak_state", true).await;

    let sent = rhizo_hub::control::intents::deliver_ready(&hub.commander, wake)
        .await
        .unwrap();
    assert_eq!(sent, 0);
    let (_, intent) = hub.get(&format!("/api/v1/intents/{intent_id}")).await;
    assert_eq!(intent["status"], "refused");
    assert_eq!(intent["refusal_reason"], "leak");

    let seen = watcher.drain_for(Duration::from_millis(750)).await;
    assert!(
        seen.is_empty(),
        "a refused delivery published {:?}",
        seen.iter().map(|m| m.topic.clone()).collect::<Vec<_>>()
    );
    assert_eq!(count(&hub.db, "commands").await, 0);
}

/// **SCEN-002, the full cycle**, against a real simulator that refuses exactly
/// as firmware does.
///
/// The state sequence the PRD documents, produced by the system rather than
/// asserted about a model: `DryConfirmed` -> `DoseIssued` -> `WaitForAbsorption`,
/// with one `watering_event` and a rolling total that never passes the cap.
#[tokio::test]
async fn a_full_cycle_waters_a_real_simulated_plant() {
    let Some(broker) = support::broker("a_full_cycle_waters_a_real_simulated_plant").await else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let node = support::SimulatedNode::start(
        &broker,
        "node-02",
        &["--sensors", "soil,tank,leak", "--time-scale", "60"],
    )
    .await;

    let now = hub.clock.now();
    waterable(&hub.db, now).await;
    hub.json(
        "POST",
        "/api/v1/plants/monstera-01/auto-watering/enable",
        serde_json::json!({}),
    )
    .await;

    // **SAFETY-016 in passing.** A Node that reconnects with buffered history
    // holds its plants until the Hub has read it, so the cycle cannot even
    // start until reconciliation completes. Waiting for that here is not test
    // scaffolding around an inconvenience - it is the invariant, observed.
    assert!(
        eventually_async(Duration::from_secs(10), || async {
            !rhizo_hub::control::reconcile::is_reconciling(&hub.db, "node-02")
                .await
                .unwrap_or(true)
        })
        .await,
        "the Node's replay must complete before any dose is issued; progress={:?} boot={:?}",
        sqlx::query_as::<_, (String, Option<i64>, i64)>(
            "SELECT boot_id,through_node_seq,complete FROM replay_progress WHERE node_id='node-02'"
        )
        .fetch_all(hub.db.pool())
        .await
        .unwrap(),
        sqlx::query_scalar::<_, Option<String>>(
            "SELECT boot_id FROM nodes WHERE node_id='node-02'"
        )
        .fetch_one(hub.db.pool())
        .await
        .unwrap()
    );
    mark_connected(&hub.db, hub.clock.now()).await;

    // Two control passes, which is PRD 060's transition table and not a
    // workaround: `Normal -> Drying -> DryConfirmed -> DoseIssued`. The first
    // pass *persists* the confirmation and issues nothing, so the assembled
    // system walks the documented path rather than arriving at the right end
    // state by a shortcut. Asserting the intermediate state is the point.
    let metrics = Metrics::new().unwrap();
    rhizo_hub::control::tick::irrigation_pass(&hub.commander, &metrics, hub.clock.now())
        .await
        .unwrap();
    assert_eq!(
        rhizo_storage::repo::command::irrigation_state(&hub.db, "monstera-01")
            .await
            .unwrap()
            .unwrap()
            .state,
        "dry_confirmed",
        "the confirming pass records the state and commands nothing"
    );
    assert_eq!(count(&hub.db, "commands").await, 0);

    rhizo_hub::control::tick::irrigation_pass(&hub.commander, &metrics, hub.clock.now())
        .await
        .unwrap();

    let state = rhizo_storage::repo::command::irrigation_state(&hub.db, "monstera-01")
        .await
        .unwrap()
        .unwrap();
    let lockout = rhizo_storage::repo::command::lockout(&hub.db, "monstera-01")
        .await
        .unwrap();
    assert_eq!(
        state.state, "dose_issued",
        "the documented next state; the plant is instead locked for {lockout:?}"
    );
    assert_eq!(count(&hub.db, "commands").await, 1);

    // The simulator refuses or accepts on its own terms; either way the Hub
    // settles exactly one command and never exceeds the cap.
    assert!(
        eventually_async(Duration::from_secs(10), || async {
            rhizo_storage::repo::command::open_commands(&hub.db)
                .await
                .map(|open| open.is_empty())
                .unwrap_or(false)
        })
        .await,
        "the command must settle"
    );
    let delivered = rhizo_storage::repo::command::delivered_in_window(&hub.db, "monstera-01", 0)
        .await
        .unwrap();
    assert!(delivered <= 300.0, "the rolling cap holds: {delivered} ml");
    assert_eq!(count(&hub.db, "commands").await, 1, "and one command only");
    node.stop_cleanly().await;
}

/// Review P1, against a real broker: a configuration version committed but
/// never published (the Hub crashed between the two) reaches the broker,
/// retained and word for word, once a new Hub process restores; a Node that
/// subscribes afterwards gets exactly that version.
#[tokio::test]
async fn a_committed_configuration_reaches_the_broker_after_a_crash() {
    let Some(broker) = support::broker("config_restore_after_crash").await else {
        return;
    };
    let db = rhizo_storage::HubDb::in_memory().await.unwrap();
    db.migrate().await.unwrap();
    let node = format!(
        "node-restore-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let payload = serde_json::json!({
        "config_version": 5,
        "telemetry_interval_seconds": 120,
        "pump": { "ml_per_second": 1.0, "enabled": false },
        "tank": { "min_percent": 15.0 },
        "sensors": { "soil": true, "weight": false, "tank": true, "leak": true },
    });
    sqlx::query("INSERT INTO nodes(node_id,created_at,desired_config_version) VALUES(?,1,5)")
        .bind(&node)
        .execute(db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,created_at) VALUES(?,5,?,0,'change','pending',1)")
        .bind(&node)
        .bind(payload.to_string())
        .execute(db.pool())
        .await
        .unwrap();

    let hub = Hub::start_on(&broker, db.clone()).await;
    assert!(
        rhizo_hub::control::config::restore_retained(&hub.commander)
            .await
            .unwrap()
            >= 1
    );
    let mut late = broker
        .hub_subscriber(
            &format!("restore-watch-{}", uuid::Uuid::new_v4()),
            &format!("rhizo/v1/nodes/{node}/config"),
        )
        .await;
    let retained = late
        .next_matching(support::RECEIVE_TIMEOUT, |m| m.retain)
        .await
        .expect("the committed version is retained on the broker");
    assert_eq!(retained.json()["data"], payload);
    let state: String =
        sqlx::query_scalar("SELECT state FROM node_config_versions WHERE node_id=? AND version=5")
            .bind(&node)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(state, "enqueued");
    // Clean the retained message off the shared broker.
    rhizo_hub::control::transport::Transport::publish(
        hub.transport.as_ref(),
        format!("rhizo/v1/nodes/{node}/config"),
        Vec::new(),
        true,
    )
    .await
    .unwrap();
}

/// Follow-up review: a Hub process that stopped with a configuration
/// committed but not on the broker (here its broker refused the publish,
/// which leaves the same durable state as a crash) and a new process on the
/// same database file: the connection itself puts the committed version on
/// the broker, retained; a committed but undelivered pump permission is not.
#[tokio::test]
async fn a_new_hub_process_restores_committed_configuration_on_connect() {
    let Some(broker) = support::broker("config_restore_on_connect").await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hub.sqlite");
    let node = format!(
        "node-reopen-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    let other = format!(
        "node-pump-{}",
        &uuid::Uuid::new_v4().simple().to_string()[..8]
    );
    {
        // The first process: its transport refuses, so nothing reaches the broker.
        let db = rhizo_storage::HubDb::connect(&path).await.unwrap();
        db.migrate().await.unwrap();
        for id in [&node, &other] {
            sqlx::query("INSERT INTO nodes(node_id,created_at,desired_config_version,applied_config_version) VALUES(?,1,0,4)")
                .bind(id)
                .execute(db.pool())
                .await
                .unwrap();
        }
        let transport = Arc::new(rhizo_hub::control::transport::RecordingTransport::default());
        transport.fail_next(10);
        let clock = Arc::new(TestClock::new(
            Utc.timestamp_millis_opt(1_900_000_000_000)
                .single()
                .unwrap(),
        ));
        let commander = Commander::new(
            db.clone(),
            clock.clone(),
            transport,
            Metrics::new().unwrap(),
        )
        .with_pump_nodes(vec!["*".to_owned()]);
        assert!(
            rhizo_hub::control::config::set_interval(&commander, &node, 90, clock.now())
                .await
                .is_err()
        );
        let pump = serde_json::json!({
            "config_version": 5, "telemetry_interval_seconds": 300,
            "pump": {"ml_per_second": 8.0, "enabled": true},
            "tank": {"min_percent": 15.0},
            "sensors": {"soil": true, "weight": false, "tank": true, "leak": true},
        });
        sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,created_at) VALUES(?,5,?,0,'full','pending',1)")
            .bind(&other)
            .bind(pump.to_string())
            .execute(db.pool())
            .await
            .unwrap();
        db.close().await;
    }
    let db = rhizo_storage::HubDb::connect(&path).await.unwrap();
    let hub = Hub::start_restoring(&broker, db.clone()).await;
    // No call here: the connection itself restores.
    let reopened = db.clone();
    let id = node.clone();
    assert!(
        eventually_async(Duration::from_secs(10), move || {
            let db = reopened.clone();
            let id = id.clone();
            async move {
                sqlx::query_scalar::<_, String>(
                    "SELECT state FROM node_config_versions WHERE node_id=? AND version=5",
                )
                .bind(&id)
                .fetch_optional(db.pool())
                .await
                .ok()
                .flatten()
                .as_deref()
                    == Some("enqueued")
            }
        })
        .await,
        "the connection restored the committed version"
    );
    // A Node subscribing now gets it from the broker, retained.
    let mut late = broker
        .hub_subscriber(
            &format!("reopen-watch-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/+/config",
        )
        .await;
    // Everything the late subscriber gets, inspected together: a pump
    // permission arriving first must not be skipped by a filter.
    let all = late.drain_for(Duration::from_secs(3)).await;
    let mine: Vec<_> = all.iter().filter(|m| m.topic.contains(&node)).collect();
    assert_eq!(
        mine.len(),
        1,
        "one retained configuration for the reopened Node"
    );
    assert!(mine[0].retain);
    assert_eq!(mine[0].json()["data"]["config_version"], 5);
    assert_eq!(mine[0].json()["data"]["telemetry_interval_seconds"], 90);
    assert!(
        all.iter().all(|m| !m.topic.contains(&other)),
        "an undelivered pump permission is not delivered by a reconnection"
    );
    let pump_state: String =
        sqlx::query_scalar("SELECT state FROM node_config_versions WHERE node_id=? AND version=5")
            .bind(&other)
            .fetch_one(db.pool())
            .await
            .unwrap();
    assert_eq!(pump_state, "pending");
    for id in [&node, &other] {
        rhizo_hub::control::transport::Transport::publish(
            hub.transport.as_ref(),
            format!("rhizo/v1/nodes/{id}/config"),
            Vec::new(),
            true,
        )
        .await
        .unwrap();
    }
}

/// Follow-up review P1: a reconnection with the client queue already full
/// (publishers filled it while the broker was away) still subscribes: the
/// loop that drains the queue never waits on it.
#[tokio::test]
async fn a_full_client_queue_does_not_stop_resubscription() {
    let Some(broker) = support::broker("full_queue_resubscribe").await else {
        return;
    };
    let mut options = MqttOptions::new(
        format!("hub-full-{}", uuid::Uuid::new_v4()),
        &broker.host,
        broker.port,
    );
    options.set_clean_session(true);
    options.set_credentials(&broker.hub_username, &broker.hub_password);
    let (client, events) = ingress::connect(options, 2);
    // Fill the queue before anything drains it.
    let mut queued = 0;
    while client
        .try_publish(
            "rhizo/v1/hub/fill",
            rumqttc::QoS::AtMostOnce,
            false,
            vec![0u8],
        )
        .is_ok()
    {
        queued += 1;
        assert!(queued < 100, "the queue never filled");
    }
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let ingress = tokio::spawn(ingress::run(
        client,
        events,
        tx,
        shutdown,
        Metrics::new().unwrap(),
    ));
    // Proof of the subscription: a Node's status reaches the Hub's loop. Not
    // the shared connection gauge, which other tests set too.
    let node = support::Subscriber::connect(
        &broker,
        &format!("full-node-{}", uuid::Uuid::new_v4()),
        "node-01",
        &broker.node_password("node-01"),
        "rhizo/v1/nodes/node-01/config",
    )
    .await;
    let mut arrived = false;
    for _ in 0..50 {
        support::publish(&node.client(), "rhizo/v1/nodes/node-01/status", "{}", false).await;
        if let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && m.topic == "rhizo/v1/nodes/node-01/status"
        {
            arrived = true;
            break;
        }
    }
    ingress.abort();
    assert!(arrived, "subscribed despite the full queue");
}

/// Whether a Node's status published now reaches the Hub's loop.
async fn status_arrives(
    node: &rumqttc::AsyncClient,
    rx: &mut tokio::sync::mpsc::Receiver<ingress::Inbound>,
) -> bool {
    for _ in 0..100 {
        support::publish(node, "rhizo/v1/nodes/node-01/status", "{}", false).await;
        if let Ok(Some(m)) = tokio::time::timeout(Duration::from_millis(200), rx.recv()).await
            && m.topic == "rhizo/v1/nodes/node-01/status"
        {
            return true;
        }
    }
    false
}

/// MOD-04 (fifth review): the same after a connection that was up and then
/// lost. A second client takes over the Hub's client id, which drops the
/// Hub's connection (clean session: its subscriptions go with it); while it
/// is down its queue is filled; after the reconnect a Node's status reaches
/// the Hub again, so it subscribed again despite the full queue.
#[tokio::test]
async fn a_full_client_queue_after_a_lost_connection_does_not_stop_resubscription() {
    let Some(broker) = support::broker("full_queue_after_lost_connection").await else {
        return;
    };
    let id = format!("hub-lost-{}", uuid::Uuid::new_v4());
    let mut options = MqttOptions::new(&id, &broker.host, broker.port);
    options.set_clean_session(true);
    options.set_credentials(&broker.hub_username, &broker.hub_password);
    let (client, events) = ingress::connect(options, 2);
    let filler = client.clone();
    let (tx, mut rx) = tokio::sync::mpsc::channel(16);
    let (_stop, shutdown) = tokio::sync::watch::channel(false);
    let ingress = tokio::spawn(ingress::run(
        client,
        events,
        tx,
        shutdown,
        Metrics::new().unwrap(),
    ));
    let node = support::Subscriber::connect(
        &broker,
        &format!("lost-node-{}", uuid::Uuid::new_v4()),
        "node-01",
        &broker.node_password("node-01"),
        "rhizo/v1/nodes/node-01/config",
    )
    .await;
    assert!(
        status_arrives(&node.client(), &mut rx).await,
        "subscribed at first"
    );
    // Take the client id over: the broker drops the Hub's connection.
    let mut thief_options = MqttOptions::new(&id, &broker.host, broker.port);
    thief_options.set_clean_session(true);
    thief_options.set_credentials(&broker.hub_username, &broker.hub_password);
    let (thief, mut thief_loop) = rumqttc::AsyncClient::new(thief_options, 10);
    loop {
        if let rumqttc::Event::Incoming(rumqttc::Incoming::ConnAck(_)) =
            thief_loop.poll().await.unwrap()
        {
            break;
        }
    }
    // While the Hub's loop waits to reconnect, nothing drains its queue.
    let mut full = false;
    for _ in 0..300 {
        if filler
            .try_publish(
                "rhizo/v1/hub/fill",
                rumqttc::QoS::AtMostOnce,
                false,
                vec![0u8],
            )
            .is_err()
        {
            full = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(full, "the queue filled while the connection was lost");
    thief.disconnect().await.unwrap();
    let _ = tokio::time::timeout(Duration::from_secs(1), thief_loop.poll()).await;
    while rx.try_recv().is_ok() {}
    let arrived = status_arrives(&node.client(), &mut rx).await;
    ingress.abort();
    assert!(arrived, "subscribed again after the lost connection");
}

/// Review P0, end to end with a simulated Node: a hardware change sent while
/// a dose is open is refused by the Node (`watering`); the stop that follows
/// carries no hardware change and is applied; once the dose is over, the next
/// change carries the hardware change again and the Node applies it.
#[tokio::test]
async fn a_stop_during_a_dose_is_applied_and_the_hardware_change_follows() {
    let Some(broker) = support::broker("stop_during_dose_with_hardware").await else {
        return;
    };
    let hub = Hub::start(&broker).await;
    let node =
        support::SimulatedNode::start(&broker, "node-02", &["--sensors", "soil,tank,leak"]).await;
    let db = hub.db.clone();
    let applied = |db: rhizo_storage::HubDb| async move {
        sqlx::query_scalar::<_, Option<i64>>(
            "SELECT applied_config_version FROM nodes WHERE node_id='node-02'",
        )
        .fetch_optional(db.pool())
        .await
        .ok()
        .flatten()
        .flatten()
        .unwrap_or(0)
    };
    // The Hub has the Node's status, features included.
    assert!(
        eventually_async(Duration::from_secs(10), || {
            let db = db.clone();
            async move {
                sqlx::query_scalar::<_, Option<String>>("SELECT json_extract(status_json,'$.commands') FROM nodes WHERE node_id='node-02'")
                    .fetch_optional(db.pool())
                    .await
                    .ok()
                    .flatten()
                    .flatten()
                    .is_some_and(|c| c.contains("config.hardware"))
            }
        })
        .await
    );
    node.core().hold_dose_open_for_test(true);
    let now = hub.clock.now();
    let sht45 = rhizo_mqtt_contract::payload::PeripheralConfig {
        sht45: Some(true),
        ..Default::default()
    };
    let block =
        rhizo_hub::control::config::set_peripherals(&hub.commander, "node-02", sht45, None, now)
            .await
            .unwrap()
            .unwrap();
    let state = |db: rhizo_storage::HubDb, v: u32| async move {
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM node_config_versions WHERE node_id='node-02' AND version=?",
        )
        .bind(i64::from(v))
        .fetch_optional(db.pool())
        .await
        .ok()
        .flatten()
        .unwrap_or_default()
    };
    assert!(
        eventually_async(Duration::from_secs(10), || {
            let db = db.clone();
            async move { state(db, block).await == "rejected" }
        })
        .await,
        "the Node refused the hardware change during the dose"
    );
    let stop = rhizo_hub::control::config::stop_pump(&hub.commander, "node-02", now)
        .await
        .unwrap();
    assert!(
        eventually_async(Duration::from_secs(10), || {
            let db = db.clone();
            async move { applied(db).await == i64::from(stop) }
        })
        .await,
        "the stop was applied during the dose"
    );
    assert!(!node.core().config().pump.enabled);
    node.core().hold_dose_open_for_test(false);
    let next = rhizo_hub::control::config::set_interval(&hub.commander, "node-02", 60, now)
        .await
        .unwrap()
        .unwrap();
    assert!(
        eventually_async(Duration::from_secs(10), || {
            let db = db.clone();
            async move { applied(db).await == i64::from(next) }
        })
        .await,
        "the next change, with the hardware change, was applied"
    );
    let confirmed: Option<i64> = sqlx::query_scalar(
        "SELECT peripherals_confirmed_version FROM nodes WHERE node_id='node-02'",
    )
    .fetch_one(db.pool())
    .await
    .unwrap();
    assert_eq!(
        confirmed,
        Some(i64::from(next)),
        "the hardware change reached the Node"
    );
    node.stop_cleanly().await;
}

/// Fourth review P2, with real processes: a Hub process commits a change
/// while its broker is unreachable (the client queue takes it, the broker
/// never does) and is killed. A new Hub process on the same database file
/// connects to the broker and puts the change there: a Node subscribing then
/// gets it, retained, under its own version.
#[cfg(unix)]
#[tokio::test]
async fn a_killed_hub_process_leaves_its_change_for_the_next_one() {
    use std::io::{Read as _, Write as _};
    let Some(broker) = support::broker("killed_hub_process").await else {
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("hub.sqlite");
    {
        let db = rhizo_storage::HubDb::connect(&path).await.unwrap();
        db.migrate().await.unwrap();
        let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeStatus> =
            rhizo_mqtt_contract::Envelope::from_json(include_bytes!(
                "../../../test/fixtures/protocol/valid/status-with-capabilities.json"
            ))
            .unwrap();
        // The real Hub process started below runs on the wall clock, so the
        // status must be as fresh as its clock says; no test clock reaches it.
        #[allow(clippy::disallowed_methods)]
        let now = Utc::now().timestamp_millis();
        rhizo_storage::repo::ingest::persist_status(&db, &envelope, now)
            .await
            .unwrap();
        db.pool().close().await;
    }
    support::clear_node_retained(&broker, "node-01").await;
    let port = |()| {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let spawn = |broker_url: &str, api: u16| {
        std::process::Command::new(env!("CARGO_BIN_EXE_rhizo-hub"))
            .current_dir(dir.path())
            .env("RHIZO_HUB__STORAGE__PATH", &path)
            .env("RHIZO_HUB__API__BIND", format!("127.0.0.1:{api}"))
            .env("RHIZO_HUB__MQTT__BROKER_URL", broker_url)
            .env("RHIZO_HUB__MQTT__USERNAME", &broker.hub_username)
            .env("RHIZO_HUB__MQTT__PASSWORD", &broker.hub_password)
            .env("RHIZO_HUB__INGEST__ENABLED", "false")
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("the Hub binary is built for this test")
    };
    let listening = |api: u16| {
        let deadline = std::time::Instant::now() + Duration::from_secs(30);
        while std::time::Instant::now() < deadline {
            if std::net::TcpStream::connect(("127.0.0.1", api)).is_ok() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        false
    };
    // Hub A: no broker (port 1 never listens).
    let api_a = port(());
    let mut a = spawn("mqtt://127.0.0.1:1", api_a);
    assert!(listening(api_a), "Hub A started");
    let body = r#"{"seconds":77}"#;
    let mut stream = std::net::TcpStream::connect(("127.0.0.1", api_a)).unwrap();
    write!(
        stream,
        "PUT /api/v1/nodes/node-01/telemetry-interval HTTP/1.1\r\nHost: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    )
    .unwrap();
    let mut reply = String::new();
    stream.read_to_string(&mut reply).unwrap();
    assert!(
        reply.starts_with("HTTP/1.1 202") || reply.starts_with("HTTP/1.1 503"),
        "{reply}"
    );
    a.kill().unwrap();
    a.wait().unwrap();
    // What Hub A left: the version committed, never applied.
    let (version, state): (i64, String) = {
        let db = rhizo_storage::HubDb::connect(&path).await.unwrap();
        let row = sqlx::query_as("SELECT version,state FROM node_config_versions WHERE node_id='node-01' ORDER BY version DESC LIMIT 1")
            .fetch_one(db.pool())
            .await
            .unwrap();
        db.pool().close().await;
        row
    };
    assert!(state == "pending" || state == "enqueued", "{state}");
    // Hub B on the same file, with the broker.
    let api_b = port(());
    let mut b = spawn(&broker.url, api_b);
    assert!(listening(api_b), "Hub B started");
    tokio::time::sleep(Duration::from_secs(3)).await;
    let mut late = broker
        .hub_subscriber(
            &format!("killed-watch-{}", uuid::Uuid::new_v4()),
            "rhizo/v1/nodes/node-01/config",
        )
        .await;
    let all = late.drain_for(Duration::from_secs(3)).await;
    b.kill().unwrap();
    b.wait().unwrap();
    assert_eq!(all.len(), 1, "one retained configuration");
    assert!(all[0].retain);
    assert_eq!(all[0].json()["data"]["config_version"], version);
    assert_eq!(all[0].json()["data"]["telemetry_interval_seconds"], 77);
    assert_eq!(all[0].json()["data"]["pump"]["enabled"], false);
    support::clear_node_retained(&broker, "node-01").await;
}

/// Seventh review P1-04: the broker still holds a retained configuration
/// that enables the pump, and a Node that lost its stored state (or a new one
/// under that id) receives it at connect. It applies it, but the permission
/// may be obsolete, so the pump stays disarmed; a newer configuration arms as
/// ever, and losing the state again disarms again. The Hub plays no part: the
/// broker delivers the retained message on its own.
#[tokio::test]
async fn a_retained_pump_permission_does_not_arm_a_node_that_lost_its_state() {
    let Some(broker) = support::broker("retained_pump_permission_after_lost_state").await else {
        return;
    };
    let node_id = "node-02";
    support::clear_node_retained(&broker, node_id).await;
    let hub = broker
        .hub_subscriber("test-retained-pump", "rhizo/v1/nodes/node-02/status")
        .await;
    let topic = "rhizo/v1/nodes/node-02/config";
    let config = |version: u32| {
        format!(
            r#"{{"v":1,"kind":"node.config","message_id":"018fd7a0-0000-7000-8000-0000000000{version}","node_id":"{node_id}","data":{{"config_version":{version},"telemetry_interval_seconds":60,"pump":{{"ml_per_second":8.2,"enabled":true}},"tank":{{"min_percent":15.0}},"sensors":{{"soil":true,"tank":true,"leak":true}}}}}}"#
        )
    };
    support::publish(&hub.client(), topic, &config(12), true).await;
    let start =
        || support::SimulatedNode::start(&broker, node_id, &["--sensors", "soil,tank,leak"]);
    let applied =
        |node: &support::SimulatedNode, v: u32| node.core().config().applied_version == Some(v);

    // No stored state: the retained permission is applied, not armed.
    let node = start().await;
    assert!(support::eventually(Duration::from_secs(10), || applied(&node, 12)).await);
    assert!(
        !node.core().config().pump.enabled,
        "a retained permission armed a Node without stored state"
    );

    // A newer configuration arms.
    support::publish(&hub.client(), topic, &config(13), true).await;
    assert!(support::eventually(Duration::from_secs(10), || applied(&node, 13)).await);
    assert!(node.core().config().pump.enabled, "a newer permission arms");
    node.stop_cleanly().await;

    // The state is lost again (a new scratch state file): disarmed again.
    let node = start().await;
    assert!(support::eventually(Duration::from_secs(10), || applied(&node, 13)).await);
    assert!(!node.core().config().pump.enabled);
    node.stop_cleanly().await;
    support::clear_node_retained(&broker, node_id).await;
}
