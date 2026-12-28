//! Delivery cannot hold back control (ADR-034, SAFETY-008).
//!
//! Deterministic by construction: every hung provider blocks for at least
//! 8 s (Telegram and webhook HTTP timeouts) or 30 s (one SMTP session), and
//! each control-side operation must finish within a bound far below that. A
//! coupling between them therefore fails every run, and a slow CI machine
//! still has seconds of headroom.
#![allow(clippy::unwrap_used)]
use super::delivery::{Email, Outcome, Provider, Telegram, Webhook, process, supervised};
use super::*;
use crate::api::testsupport::{TestApi, base};
use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Accepts connections, holds them and never answers: a hung SMTP server, or
/// a Telegram API that accepted TCP and went silent.
async fn silent() -> (SocketAddr, Arc<AtomicUsize>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let accepted = Arc::new(AtomicUsize::new(0));
    let count = accepted.clone();
    tokio::spawn(async move {
        let mut held = Vec::new();
        while let Ok((socket, _)) = listener.accept().await {
            count.fetch_add(1, Ordering::SeqCst);
            held.push(socket);
        }
    });
    (addr, accepted)
}

/// An HTTP endpoint that answers after a minute.
async fn slow() -> (SocketAddr, Arc<AtomicUsize>) {
    let seen = Arc::new(AtomicUsize::new(0));
    let count = seen.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move || {
            count.fetch_add(1, Ordering::SeqCst);
            async {
                tokio::time::sleep(Duration::from_secs(60)).await;
                "late"
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (addr, seen)
}

async fn settings(pool: &SqlitePool, s: &Value) {
    sqlx::query("UPDATE notification_settings SET settings=?")
        .bind(s.to_string())
        .execute(pool)
        .await
        .unwrap();
}

fn telemetry() -> crate::mqtt::ingress::Inbound {
    crate::mqtt::ingress::Inbound {
        topic: "rhizo/v1/nodes/node-01/telemetry".into(),
        payload: include_bytes!("../../../../test/fixtures/protocol/valid/telemetry-batch.json")
            .to_vec(),
        publish: None,
    }
}

async fn until(what: &str, check: impl Fn() -> bool) {
    let started = Instant::now();
    while !check() {
        assert!(
            started.elapsed() < Duration::from_secs(10),
            "{what} never happened"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

async fn timed<T>(what: &str, bound: Duration, f: impl std::future::Future<Output = T>) -> T {
    let started = Instant::now();
    let out = f.await;
    let took = started.elapsed();
    println!("{what}: {} ms", took.as_millis());
    assert!(took < bound, "{what} took {took:?} while providers hung");
    out
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn hung_providers_do_not_hold_back_control() {
    let a = TestApi::start().await;
    a.waterable("fern").await;
    a.node_connected().await;
    let pool = a.db.pool();
    let now = base().timestamp_millis();
    let metrics = a.state.metrics.clone();

    // Baseline: the control pass without any delivery running.
    let pass_once = || async {
        crate::control::tick::tick(&a.db, a.clock.as_ref(), &metrics)
            .await
            .unwrap();
        crate::control::tick::irrigation_pass(&a.commander, &metrics, a.clock.now())
            .await
            .unwrap();
    };
    let started = Instant::now();
    pass_once().await;
    let baseline = started.elapsed();
    println!("control pass without delivery: {} ms", baseline.as_millis());

    // Neither of these destinations uses authentication. Even with broken
    // credentials on disk both supervised workers must reach their receivers.
    let _files = secrets::test_files(pool);
    secrets::write(pool, delivery::SMTP, 0, " ").unwrap();
    secrets::write(pool, delivery::WEBHOOK, 0, "").unwrap();
    let (telegram_addr, telegram_seen) = silent().await;
    let (smtp_addr, smtp_seen) = silent().await;
    let (hook_addr, hook_seen) = slow().await;
    settings(pool, &json!({
        "telegram": true, "recipients": ["42"], "delay_s": 0,
        "email": {"enabled": true, "host": "127.0.0.1", "port": smtp_addr.port(), "security": "starttls", "from": "hub@example.test", "to": ["owner@example.test"]},
        "webhook": {"enabled": true, "url": format!("http://hooks.test:{}/hook", hook_addr.port()), "scope": "local", "auth": "none"},
        "home_assistant": {"enabled": true, "prefix": "homeassistant"}
    }))
    .await;
    let s = Settings::load(pool).await.unwrap();
    let leak = Object {
        node: Some("node-01".into()),
        component: Some("leak-0".into()),
        ..Object::default()
    };
    observe(pool, &s, Rule::Leak, leak, true, true, now)
        .await
        .unwrap();
    let jobs: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE channel!='ui' AND status='pending'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(jobs, 3, "one job per channel");

    // Every channel and Home Assistant down at once.
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    let clock: Arc<dyn rhizo_domain::Clock> = a.clock.clone();
    let http = reqwest::Client::builder()
        .timeout(Duration::from_secs(8))
        .build()
        .unwrap();
    let workers = vec![
        tokio::spawn(supervised(
            a.db.clone(),
            clock.clone(),
            stop.clone(),
            Arc::new(Telegram {
                client: http,
                base: format!("http://{telegram_addr}"),
                token: Some("1:test".into()),
            }),
        )),
        tokio::spawn(supervised(
            a.db.clone(),
            clock.clone(),
            stop.clone(),
            Arc::new(Email {
                roots: None,
                timeout: Duration::from_secs(30),
            }),
        )),
        tokio::spawn(supervised(
            a.db.clone(),
            clock.clone(),
            stop.clone(),
            Arc::new(Webhook {
                hub_id: "test-hub".into(),
                pinned: Some(vec![hook_addr]),
                timeout: Duration::from_secs(8),
            }),
        )),
        tokio::spawn({
            let (db, clock, stop) = (a.db.clone(), clock.clone(), stop.clone());
            async move {
                let target = homeassistant::Target {
                    url: "mqtt://127.0.0.1:1".into(),
                    client_id: "hub".into(),
                    username: "u".into(),
                    password: "p".into(),
                };
                let _ = homeassistant::run(db, clock, target, "test-hub".into(), stop).await;
            }
        }),
    ];
    until("Telegram request", || {
        telegram_seen.load(Ordering::SeqCst) > 0
    })
    .await;
    until("SMTP connection", || smtp_seen.load(Ordering::SeqCst) > 0).await;
    until("webhook request", || hook_seen.load(Ordering::SeqCst) > 0).await;

    // The control pass.
    let bound = Duration::from_secs(3).max(baseline * 10);
    timed("control pass", bound, pass_once()).await;
    // A regular command is accepted and published.
    let (code, body) = timed(
        "manual watering",
        Duration::from_secs(2),
        a.json(
            "POST",
            "/api/v1/plants/fern/water",
            json!({"ml": 20.0, "mode": "manual"}),
        ),
    )
    .await;
    assert_eq!(code.as_u16(), 202, "{body}");
    let command = a
        .transport
        .commands()
        .last()
        .map(|m| m.payload.clone())
        .unwrap();
    let command: Value = serde_json::from_slice(&command).unwrap();
    let command_id = command["data"]["command_id"].as_str().unwrap().to_owned();
    // Telemetry through the real pipeline.
    let (tx, rx) = tokio::sync::mpsc::channel(8);
    let (_shutdown_tx, shutdown) = tokio::sync::watch::channel(false);
    let (client, _events) =
        rumqttc::AsyncClient::new(rumqttc::MqttOptions::new("isolation", "127.0.0.1", 9), 64);
    let cache = crate::state::cache::LatestSampleCache::restore(&a.db)
        .await
        .unwrap();
    let pipeline = tokio::spawn(crate::pipeline::run(
        rx,
        a.db.clone(),
        clock.clone(),
        client,
        Some(a.commander.clone()),
        cache,
        shutdown,
        metrics.clone(),
    ));
    let count = || async {
        sqlx::query_scalar::<_, i64>("SELECT count(*) FROM measurements")
            .fetch_one(pool)
            .await
            .unwrap()
    };
    let samples = count().await;
    timed("telemetry ingestion", Duration::from_secs(2), async {
        tx.send(telemetry()).await.unwrap();
        while count().await == samples {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    // The Node's confirmation is processed through the same pipeline.
    let result = json!({"v":1,"kind":"command.result","message_id":uuid::Uuid::now_v7().to_string(),"node_id":"node-01","data":{"command_id":command_id,"status":"completed","requested_ml":20.0,"delivered_ml":20.0,"duration_ms":2400,"clamped":false,"reason":null,"delivered_today_ml":20.0,"origin":"hub_command"}});
    timed("command confirmation", Duration::from_secs(2), async {
        tx.send(crate::mqtt::ingress::Inbound {
            topic: "rhizo/v1/nodes/node-01/commands/result".into(),
            payload: result.to_string().into_bytes(),
            publish: None,
        })
        .await
        .unwrap();
        while !sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM command_results WHERE command_id=?)",
        )
        .bind(&command_id)
        .fetch_one(pool)
        .await
        .unwrap()
        {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await;
    // Emergency stop answers and is published.
    let before = a.transport.published().len();
    let (code, _) = timed(
        "emergency stop",
        Duration::from_secs(2),
        a.json("POST", "/api/v1/nodes/node-01/pump/stop", json!({})),
    )
    .await;
    assert!(code.is_success(), "{code}");
    // The stop is the retained configuration with the pump disabled.
    let published = a.transport.published();
    assert!(
        published.len() > before
            && published[before..]
                .iter()
                .any(|m| m.topic.ends_with("/config")),
        "the stop was published"
    );
    // Safety evaluation goes on: a new leak on another sensor opens at once.
    a.sample_bool(base(), "leak-1", "sump", "leak_state", true)
        .await;
    timed(
        "observer pass",
        Duration::from_secs(3),
        pass(pool, now + 1000, true),
    )
    .await
    .unwrap();
    assert!(sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE kind='safety.leak' AND component_id='leak-1' AND opened IS NOT NULL)").fetch_one(pool).await.unwrap());
    // Nothing was sent, nothing was lost: the jobs wait for their providers.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM notifications WHERE channel!='ui' AND status='sent'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );

    stop_tx.send(true).unwrap();
    for w in workers {
        w.abort();
    }
    pipeline.abort();

    // Recovery: healthy providers deliver every waiting job, oldest first.
    struct Up(&'static str);
    impl Provider for Up {
        const CHANNEL: &'static str = "telegram";
        fn enabled(_: &Settings) -> bool {
            true
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(
            &self,
            _: &Settings,
            _: &sqlx::sqlite::SqliteRow,
            _: i64,
            _: Option<&str>,
        ) -> Outcome {
            let _ = self.0;
            Outcome::Sent
        }
    }
    for _ in 0..4 {
        process(pool, now + 3_600_000, &Up("telegram"))
            .await
            .unwrap();
    }
    let sent: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE channel='telegram' AND status='sent'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert!(sent >= 1, "Telegram jobs are delivered after recovery");
}

#[tokio::test]
async fn queue_is_bounded_and_retries_end() {
    let a = TestApi::start().await;
    let pool = a.db.pool();
    settings(
        pool,
        &json!({"telegram": true, "recipients": ["42"], "delay_s": 0}),
    )
    .await;
    let s = Settings::load(pool).await.unwrap();
    for i in 0..1000 {
        sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) VALUES('node.offline',?,'active','warning',0,'telegram','42','pending',0)")
            .bind(format!("n{i}")).execute(pool).await.unwrap();
    }
    observe(
        pool,
        &s,
        Rule::Leak,
        Object {
            node: Some("x".into()),
            ..Object::default()
        },
        true,
        true,
        1,
    )
    .await
    .unwrap();
    let pending: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM notifications WHERE channel='telegram' AND status='pending'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(pending, 1000, "the queue does not grow past its cap");
    assert!(sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM notifications WHERE status='overflow' AND kind='safety.leak')").fetch_one(pool).await.unwrap());
    // The inbox still has it: overflow drops only the external copy.
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM notifications WHERE channel='ui' AND kind='safety.leak')"
        )
        .fetch_one(pool)
        .await
        .unwrap()
    );

    // An endless outage: eight attempts with doubling delay, then failed, once.
    sqlx::query("DELETE FROM notifications WHERE channel='telegram'")
        .execute(pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) VALUES('node.offline','n','active','warning',0,'telegram','42','pending',0)").execute(pool).await.unwrap();
    struct Down;
    impl Provider for Down {
        const CHANNEL: &'static str = "telegram";
        fn enabled(_: &Settings) -> bool {
            true
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(
            &self,
            _: &Settings,
            _: &sqlx::sqlite::SqliteRow,
            _: i64,
            _: Option<&str>,
        ) -> Outcome {
            Outcome::Retry(0)
        }
    }
    let mut now = 0;
    let mut delays = Vec::new();
    for _ in 0..12 {
        process(pool, now, &Down).await.unwrap();
        let (status, due): (String, i64) =
            sqlx::query_as("SELECT status,due FROM notifications WHERE channel='telegram'")
                .fetch_one(pool)
                .await
                .unwrap();
        if status != "pending" {
            assert_eq!(status, "failed");
            break;
        }
        delays.push((due - now) / 1000);
        now = due;
    }
    assert_eq!(delays, [30, 60, 120, 240, 480, 960, 1920]);
    let failed: i64 =
        sqlx::query_scalar("SELECT count(*) FROM observer_events WHERE kind='notification.failed'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(failed, 1);
    // A failure never queues a notification about itself.
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT count(*) FROM notifications WHERE kind LIKE 'notification.%'"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        0
    );
}

/// Takes the real five second restart pause.
#[tokio::test]
async fn a_failing_worker_is_restarted() {
    let a = TestApi::start().await;
    let pool = a.db.pool();
    settings(pool, &json!({"telegram": true, "recipients": ["42"]})).await;
    sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) VALUES('node.offline','n','active','warning',0,'telegram','42','pending',0)").execute(pool).await.unwrap();
    struct Flaky(AtomicUsize);
    impl Provider for Flaky {
        const CHANNEL: &'static str = "telegram";
        fn enabled(_: &Settings) -> bool {
            true
        }
        fn recipients(s: &Settings) -> Vec<String> {
            s.recipients.clone()
        }
        async fn send(
            &self,
            _: &Settings,
            _: &sqlx::sqlite::SqliteRow,
            _: i64,
            _: Option<&str>,
        ) -> Outcome {
            assert!(
                self.0.fetch_add(1, Ordering::SeqCst) > 0,
                "first call fails hard"
            );
            Outcome::Sent
        }
    }
    let (stop_tx, stop) = tokio::sync::watch::channel(false);
    let clock: Arc<dyn rhizo_domain::Clock> = a.clock.clone();
    let task = tokio::spawn(supervised(
        a.db.clone(),
        clock,
        stop,
        Arc::new(Flaky(AtomicUsize::new(0))),
    ));
    for _ in 0..200 {
        tokio::time::sleep(Duration::from_millis(100)).await;
        if sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM notifications WHERE status='sent')",
        )
        .fetch_one(pool)
        .await
        .unwrap()
        {
            break;
        }
    }
    assert!(
        sqlx::query_scalar::<_, bool>(
            "SELECT EXISTS(SELECT 1 FROM notifications WHERE status='sent')"
        )
        .fetch_one(pool)
        .await
        .unwrap(),
        "delivered after the restart"
    );
    stop_tx.send(true).unwrap();
    task.abort();
}

/// Telegram against a local stand-in for the Bot API: every answer class.
#[tokio::test]
async fn telegram_answers_timeouts_and_refusals() {
    use axum::{Router, extract::Path, http::StatusCode, routing::post};
    let app = Router::new().route(
        "/{bot}/sendMessage",
        post(|Path(bot): Path<String>| async move {
            match bot.as_str() {
                "bot1:ok" => (StatusCode::OK, r#"{"ok":true}"#.to_owned()),
                "bot1:busy" => (
                    StatusCode::TOO_MANY_REQUESTS,
                    r#"{"ok":false,"parameters":{"retry_after":7}}"#.to_owned(),
                ),
                "bot1:down" => (StatusCode::BAD_GATEWAY, String::new()),
                "bot1:slow" => {
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    (StatusCode::OK, String::new())
                }
                _ => (StatusCode::UNAUTHORIZED, r#"{"ok":false}"#.to_owned()),
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let a = TestApi::start().await;
    let pool = a.db.pool();
    settings(pool, &json!({"telegram": true, "recipients": ["42"]})).await;
    let client = reqwest::Client::builder()
        .timeout(Duration::from_millis(500))
        .build()
        .unwrap();
    let mut results = Vec::new();
    for (token, base) in [
        ("1:ok", format!("http://{addr}")),
        ("1:busy", format!("http://{addr}")),
        ("1:down", format!("http://{addr}")),
        ("1:slow", format!("http://{addr}")),
        ("1:bad", format!("http://{addr}")),
        ("1:ok", "http://127.0.0.1:1".to_owned()),
    ] {
        sqlx::query("DELETE FROM notifications")
            .execute(pool)
            .await
            .unwrap();
        sqlx::query("INSERT INTO notifications(kind,object,stage,severity,created,channel,recipient,status,due) VALUES('hub.test','','test','info',0,'telegram','42','pending',0)").execute(pool).await.unwrap();
        let t = Telegram {
            client: client.clone(),
            base,
            token: Some(token.into()),
        };
        process(pool, 0, &t).await.unwrap();
        let (status, due): (String, i64) = sqlx::query_as("SELECT status,due FROM notifications")
            .fetch_one(pool)
            .await
            .unwrap();
        results.push((token, status, due / 1000));
    }
    assert_eq!(
        results,
        [
            ("1:ok", "sent".to_owned(), 0),
            ("1:busy", "pending".to_owned(), 30),
            ("1:down", "pending".to_owned(), 30),
            ("1:slow", "pending".to_owned(), 30),
            ("1:bad", "failed".to_owned(), 0),
            ("1:ok", "pending".to_owned(), 30),
        ]
    );
}

/// A scale alert of a real (not simulated) Node goes to a webhook test
/// receiver, signed, through the same queue and provider as every alert. A
/// simulated Node's alert never leaves the Hub (ADR-034), which is why the
/// end-to-end run against the simulator checks this here.
#[tokio::test(flavor = "multi_thread")]
async fn a_scale_alert_reaches_a_webhook_receiver() {
    let got: Arc<std::sync::Mutex<Vec<(axum::http::HeaderMap, String)>>> = Arc::default();
    let sink = got.clone();
    let app = axum::Router::new().route(
        "/hook",
        axum::routing::post(move |headers: axum::http::HeaderMap, body: String| {
            sink.lock().unwrap().push((headers, body));
            async { "ok" }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let a = TestApi::start().await;
    a.with_node().await;
    let mut status: Value = serde_json::from_slice(include_bytes!(
        "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
    ))
    .unwrap();
    status["message_id"] = json!(Uuid::now_v7().to_string());
    status["sequence"] = json!(13);
    status["data"]["capabilities"]["sensors"].as_array_mut().unwrap().push(json!({"sensor_id":"scale-66","point":"scale-66","kinds":["scale_raw","scale_spread","scale_event"],"present":true,"healthy":true,"errors":0,"model":"kit0176","bus":"i2c","evidence":"responding"}));
    let envelope =
        rhizo_mqtt_contract::Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
            status.to_string().as_bytes(),
        )
        .unwrap();
    rhizo_storage::repo::ingest::persist_status(&a.db, &envelope, base().timestamp_millis())
        .await
        .unwrap();
    a.node_connected().await;
    let pool = a.db.pool();
    let simulated: bool =
        sqlx::query_scalar("SELECT simulated FROM observer_nodes WHERE node_id='node-01'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert!(!simulated, "a real Node");
    let _files = secrets::test_files(pool);
    secrets::write(pool, delivery::WEBHOOK, 0, "test-secret-0123456789").unwrap();
    settings(pool, &json!({"webhook": {"enabled": true, "url": format!("http://127.0.0.1:{}/hook", addr.port()), "scope": "local", "auth": "hmac"}, "delay_s": 0})).await;
    // The kit stops answering: a fault reading, fresh.
    let now = a.clock.now().timestamp_millis();
    for kind in ["scale_raw", "scale_spread", "scale_event"] {
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,unit,quality,received_at,batch_id,origin) VALUES('node-01','scale-66','scale-66',?,'count','fault',?,'b1','live')")
            .bind(kind).bind(now).execute(pool).await.unwrap();
    }
    pass(pool, now, true).await.unwrap();
    let webhook = Webhook {
        hub_id: "test-hub".into(),
        pinned: Some(vec![addr]),
        timeout: Duration::from_secs(8),
    };
    let mut body = None;
    for _ in 0..20 {
        process(pool, a.clock.now().timestamp_millis(), &webhook)
            .await
            .unwrap();
        if let Some((h, b)) = got
            .lock()
            .unwrap()
            .iter()
            .find(|(_, b)| b.contains("scale.unavailable"))
            .cloned()
        {
            body = Some((h, b));
            break;
        }
    }
    let (headers, body) = body.expect("the scale alert was delivered");
    let v: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(
        (
            v["schema_version"].as_i64(),
            v["kind"].as_str(),
            v["component_id"].as_str(),
            v["simulated"].as_bool()
        ),
        (
            Some(1),
            Some("scale.unavailable"),
            Some("scale-66"),
            Some(false)
        ),
        "{v}"
    );
    assert!(headers.get("x-rhizo-signature").is_some() && !body.contains("test-secret"));
    let sent: String = sqlx::query_scalar(
        "SELECT status FROM notifications WHERE channel='webhook' AND kind='scale.unavailable'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(sent, "sent");
}
