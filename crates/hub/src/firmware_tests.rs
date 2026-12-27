//! Registry, update commands, downloads and diagnostics at the Hub.
use super::*;
use crate::api::testsupport::{TestApi, base};
use crate::control::transport::RecordingTransport;
use rhizo_firmware::testing;
use rhizo_mqtt_contract::payload::{ManageCommand, NodeStatus, UpdateState};
use serde_json::json;

fn image(n: u8) -> Vec<u8> {
    (0..50_000u32).map(|i| (i as u8) ^ n).collect()
}

fn package(board: &str, release: u32, experimental: bool) -> Vec<u8> {
    let img = image(release as u8);
    let mut m = testing::manifest(board, release, &img);
    m.experimental = experimental;
    testing::package(&m, &img)
}

/// A Node that reports what an OTA-capable ESP32-C3 image reports.
async fn node(api: &TestApi, id: &str, online: bool, release: u32) {
    node_accepting(api, id, online, release, &["water", "manage"]).await;
}

async fn node_accepting(api: &TestApi, id: &str, online: bool, release: u32, commands: &[&str]) {
    let status = json!({
        "v": 1, "kind": "node.status", "message_id": uuid::Uuid::now_v7().to_string(), "node_id": id,
        "boot_id": uuid::Uuid::now_v7().to_string(), "sequence": 1,
        "data": {
            "boot_generation": 3, "status": if online { "online" } else { "offline" },
            "firmware_version": format!("rhizo-node-test-r{release}"), "protocol_version": 1,
            "hardware": {"manifest_version": 1, "board": "devkitm1", "chip": "esp32c3", "chip_revision": "1.1"},
            "firmware": {"update": "two_slot", "active_slot": "ota_0", "release": release, "security_epoch": 1,
                "update_client": "signed_v1",
                "slots": [{"slot": "ota_0", "size_bytes": 1966080, "has_image": true}, {"slot": "ota_1", "size_bytes": 1966080, "has_image": false}]},
            "commands": commands
        }
    });
    let envelope: Envelope<NodeStatus> =
        Envelope::from_json(status.to_string().as_bytes()).unwrap();
    rhizo_storage::repo::ingest::persist_status(&api.db, &envelope, base().timestamp_millis())
        .await
        .unwrap();
}

async fn ingest(api: &TestApi) -> Arc<crate::ingest::Ingest> {
    crate::ingest::Ingest::new(
        api.db.clone(),
        api.clock.clone(),
        crate::config::IngestConfig {
            enabled: true,
            bind: "127.0.0.1:8091".parse().unwrap(),
            public_url: "http://192.168.1.10:8091".into(),
            trusted_lan: true,
            per_node_per_minute: 6,
        },
    )
    .await
    .unwrap()
}

struct Hub {
    api: TestApi,
    ingest: Arc<crate::ingest::Ingest>,
    transport: Arc<dyn Transport>,
    recorder: RecordingTransport,
}

async fn hub() -> Hub {
    let api = TestApi::start().await;
    let ingest = ingest(&api).await;
    let recorder = RecordingTransport::new();
    Hub {
        transport: Arc::new(recorder.clone()),
        api,
        ingest,
        recorder,
    }
}

impl Hub {
    async fn send(&self, node: &str, request: Request) -> Result<Value, Refusal> {
        let sender = Sender {
            db: &self.api.db,
            transport: &self.transport,
            ingest: Some(&self.ingest),
            now: self.api.clock.now(),
            source: "test".into(),
        };
        send(&sender, node, request).await
    }

    fn commands(&self) -> Vec<ManageCommand> {
        self.recorder
            .published()
            .iter()
            .filter(|p| p.topic.ends_with("/commands/manage"))
            .map(|p| {
                Envelope::<ManageCommand>::from_json(&p.payload)
                    .unwrap()
                    .data
            })
            .collect()
    }

    async fn import(&self, bytes: &[u8]) -> Result<Value, Refusal> {
        import(&self.api.db, base().timestamp_millis(), bytes).await
    }
}

fn now() -> i64 {
    base().timestamp_millis()
}

#[tokio::test]
async fn a_signed_package_is_imported_once_and_a_broken_one_is_refused() {
    let h = hub().await;
    let first = h.import(&package("devkitm1", 10, false)).await.unwrap();
    assert_eq!(first["release_id"], "devkitm1-r10");
    assert_eq!(first["signatures"].as_array().unwrap().len(), 2);
    // The same bytes again: the same release, not a second one.
    assert_eq!(
        h.import(&package("devkitm1", 10, false)).await.unwrap()["release_id"],
        "devkitm1-r10"
    );

    let mut bad = package("devkitm1", 11, false);
    let last = bad.len() - 1;
    bad[last] ^= 1;
    assert_eq!(
        h.import(&bad).await.unwrap_err().code,
        "image_hash_mismatch"
    );

    // One of the two required signatures only.
    let img = image(12);
    let m = testing::manifest("devkitm1", 12, &img);
    let mut signed: rhizo_firmware::SignedManifest =
        serde_json::from_slice(&testing::signed(&m)).unwrap();
    signed.signatures.pop();
    let one = Package::encode(&serde_json::to_vec(&signed).unwrap(), &img);
    assert_eq!(h.import(&one).await.unwrap_err().code, "signature_missing");
    assert_eq!(
        h.import(b"not a package").await.unwrap_err().code,
        "package_malformed"
    );

    let listed = list(&h.api.db).await.unwrap();
    assert_eq!(listed["releases"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_update_is_persisted_published_and_downloaded_with_its_token_only() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    let view = node_view(&h.api.db, "node-02", now()).await.unwrap();
    assert_eq!(view["releases"][0]["why_not"], Value::Null);

    let sent = h
        .send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let commands = h.commands();
    assert_eq!(commands.len(), 1);
    let d = commands[0].update.clone().unwrap();
    assert_eq!((d.release, d.port, d.size), (10, 8091, 50_000));
    assert_eq!(sent["command_id"], commands[0].command_id.to_string());

    // A second update while this one runs is refused and publishes nothing.
    let again = h
        .send("node-02", Request::Update("devkitm1-r10".into()))
        .await;
    assert_eq!(again.unwrap_err().code, "update_running");
    assert_eq!(h.commands().len(), 1);

    // The Node's download: the right token gets both files, anything else nothing.
    let manifest = download(&h.ingest, "devkitm1-r10", "manifest", &d.token)
        .await
        .unwrap();
    assert_eq!(rhizo_firmware::sha256_hex(&manifest), d.manifest_sha256);
    let img = download(&h.ingest, "devkitm1-r10", "image", &d.token)
        .await
        .unwrap();
    assert_eq!(img, image(10));
    // A different last character, whatever the real one is.
    let mut forged = d.token.clone();
    let last = forged.pop().unwrap();
    forged.push(if last == '0' { '1' } else { '0' });
    assert_eq!(
        download(&h.ingest, "devkitm1-r10", "image", &forged)
            .await
            .unwrap_err()
            .status,
        401
    );
    assert_eq!(
        download(&h.ingest, "devkitm1-r11", "image", &d.token)
            .await
            .unwrap_err()
            .status,
        401
    );
    // The token ends with its download window.
    h.api
        .clock
        .advance(chrono::Duration::milliseconds(DOWNLOAD_TTL_MS + 1));
    assert_eq!(
        download(&h.ingest, "devkitm1-r10", "image", &d.token)
            .await
            .unwrap_err()
            .status,
        401
    );
}

#[tokio::test]
async fn the_nodes_report_moves_the_update_to_its_end_and_a_final_state_stays() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let id = h.commands()[0].command_id;
    let report = |state, bytes| UpdateReport {
        command_id: Some(id),
        action: ManageAction::Update,
        state,
        target_version: None,
        target_release: Some(10),
        from_version: None,
        bytes_done: bytes,
        bytes_total: Some(50_000),
        reason: None,
        at_ms: None,
    };
    apply_status(
        &h.api.db,
        "node-02",
        &report(UpdateState::Downloading, Some(25_000)),
        now(),
    )
    .await
    .unwrap();
    let v = node_view(&h.api.db, "node-02", now()).await.unwrap();
    assert_eq!(
        (
            v["current"]["state"].clone(),
            v["current"]["bytes_done"].clone()
        ),
        (json!("downloading"), json!(25_000))
    );
    apply_status(
        &h.api.db,
        "node-02",
        &report(UpdateState::Confirmed, None),
        now(),
    )
    .await
    .unwrap();
    apply_status(
        &h.api.db,
        "node-02",
        &report(UpdateState::Trial, None),
        now(),
    )
    .await
    .unwrap();
    let v = node_view(&h.api.db, "node-02", now()).await.unwrap();
    assert_eq!(v["history"][0]["state"], "confirmed");
    // Progress reports that were lost do not leave a confirmed image half done.
    assert_eq!(v["history"][0]["bytes_done"], 50_000);
    assert_eq!(v["current"], Value::Null);
    // A report about a command this Hub never sent changes nothing.
    let mut stranger = report(UpdateState::Failed, None);
    stranger.command_id = Some(CommandId::from_uuid(uuid::Uuid::now_v7()));
    apply_status(&h.api.db, "node-02", &stranger, now())
        .await
        .unwrap();
    assert_eq!(
        node_view(&h.api.db, "node-02", now()).await.unwrap()["history"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn an_unanswered_command_expires_and_a_silent_update_becomes_unknown() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    h.api
        .clock
        .advance(chrono::Duration::milliseconds(COMMAND_TTL_MS + 1));
    let v = node_view(&h.api.db, "node-02", h.api.clock.now().timestamp_millis())
        .await
        .unwrap();
    assert_eq!(
        (
            v["history"][0]["state"].clone(),
            v["history"][0]["reason"].clone()
        ),
        (json!("expired"), json!("no_answer"))
    );
    // A new update may start; the Node's late report would still be recorded.
    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let id = h.commands()[1].command_id;
    let accepted = UpdateReport {
        command_id: Some(id),
        action: ManageAction::Update,
        state: UpdateState::Accepted,
        target_version: None,
        target_release: Some(10),
        from_version: None,
        bytes_done: None,
        bytes_total: None,
        reason: None,
        at_ms: None,
    };
    apply_status(
        &h.api.db,
        "node-02",
        &accepted,
        h.api.clock.now().timestamp_millis(),
    )
    .await
    .unwrap();
    h.api
        .clock
        .advance(chrono::Duration::milliseconds(SILENT_MS + 1));
    let v = node_view(&h.api.db, "node-02", h.api.clock.now().timestamp_millis())
        .await
        .unwrap();
    assert_eq!(v["history"][0]["state"], "unknown");
}

#[tokio::test]
async fn refusals_publish_nothing() {
    let h = hub().await;
    node(&h.api, "node-02", false, 5).await;
    node(&h.api, "node-03", true, 10).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.import(&package("devkitm1", 11, true)).await.unwrap();
    h.import(&package("xiao-esp32c6", 12, false)).await.unwrap();
    let code = |r: Result<Value, Refusal>| r.unwrap_err().code;
    assert_eq!(
        code(
            h.send("node-02", Request::Update("devkitm1-r10".into()))
                .await
        ),
        "node_offline"
    );
    assert_eq!(
        code(
            h.send("node-03", Request::Update("devkitm1-r10".into()))
                .await
        ),
        "not_newer"
    );
    assert_eq!(
        code(
            h.send("node-03", Request::Update("devkitm1-r11".into()))
                .await
        ),
        "experimental_release"
    );
    assert_eq!(
        code(
            h.send("node-03", Request::Update("xiao-esp32c6-r12".into()))
                .await
        ),
        "wrong_board"
    );
    assert_eq!(
        code(h.send("node-03", Request::Update("nope".into())).await),
        "release_not_found"
    );
    assert_eq!(
        code(h.send("node-09", Request::Diagnostics).await),
        "node_not_found"
    );
    assert_eq!(code(h.send("node-03", Request::Cancel).await), "no_update");
    assert!(h.commands().is_empty());
    // Marked experimental, it takes the experimental release.
    set_experimental(&h.api.db, "node-03", true).await.unwrap();
    h.send("node-03", Request::Update("devkitm1-r11".into()))
        .await
        .unwrap();
    assert_eq!(h.commands().len(), 1);
}

#[tokio::test]
async fn an_open_watering_command_holds_the_update_back() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    sqlx::query("INSERT INTO commands(command_id,node_id,kind,mode,issued_at,expires_at,status) VALUES('c1','node-02','water','manual',?,?, 'published')")
        .bind(now())
        .bind(now() + 120_000)
        .execute(h.api.db.pool())
        .await
        .unwrap();
    let r = h
        .send("node-02", Request::Update("devkitm1-r10".into()))
        .await;
    assert_eq!(r.unwrap_err().code, "watering_in_progress");
    assert!(h.commands().is_empty());
}

#[tokio::test]
async fn updates_of_two_nodes_are_independent() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    node(&h.api, "node-03", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    h.send("node-03", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let c = h.commands();
    assert_eq!(c.len(), 2);
    let topics: Vec<String> = h
        .recorder
        .published()
        .iter()
        .map(|p| p.topic.clone())
        .collect();
    assert!(topics.contains(&"rhizo/v1/nodes/node-02/commands/manage".to_owned()));
    assert!(topics.contains(&"rhizo/v1/nodes/node-03/commands/manage".to_owned()));
    // A token of one Node does not open the download of the other's command.
    let t2 = c[0].update.clone().unwrap().token;
    let t3 = c[1].update.clone().unwrap().token;
    assert_ne!(t2, t3);
}

#[tokio::test]
async fn a_release_in_use_cannot_be_deleted() {
    let h = hub().await;
    node(&h.api, "node-02", true, 10).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.import(&package("devkitm1", 11, false)).await.unwrap();
    assert_eq!(
        delete(&h.api.db, "devkitm1-r10").await.unwrap_err().code,
        "release_in_use"
    );
    delete(&h.api.db, "devkitm1-r11").await.unwrap();
    assert_eq!(
        delete(&h.api.db, "devkitm1-r11").await.unwrap_err().code,
        "release_not_found"
    );
}

#[tokio::test]
async fn diagnostics_replace_the_last_answer_and_carry_no_credential() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    let mut e: Envelope<NodeDiagnostics> = Envelope::from_json(include_bytes!(
        "../../../test/fixtures/protocol/valid/diagnostics.json"
    ))
    .unwrap();
    e.data.logs[0].text = "provision mqtt host user pass hunter2".into();
    store_diagnostics(&h.api.db, "node-02", &e, now())
        .await
        .unwrap();
    store_diagnostics(&h.api.db, "node-02", &e, now() + 1)
        .await
        .unwrap();
    let d = diagnostics(&h.api.db, "node-02").await.unwrap();
    assert_eq!(
        d["diagnostics"]["logs"][0]["text"],
        rhizo_firmware::diag::HIDDEN
    );
    assert!(!d.to_string().contains("hunter2"));
    let n: i64 = sqlx::query_scalar("SELECT count(*) FROM node_diagnostics")
        .fetch_one(h.api.db.pool())
        .await
        .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn the_api_imports_lists_and_marks_experimental_nodes() {
    let api = TestApi::start().await;
    node(&api, "node-02", true, 5).await;
    let request = axum::http::Request::post("/api/v1/firmware")
        .header("content-type", "application/octet-stream")
        .body(axum::body::Body::from(package("devkitm1", 10, false)))
        .unwrap();
    let (status, body) = api.send(request).await;
    assert_eq!(status, 201, "{body}");
    let (_, listed) = api.get("/api/v1/firmware").await;
    assert_eq!(listed["releases"][0]["release_id"], "devkitm1-r10");
    let (status, _) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-02/experimental",
            json!({"experimental": true}),
        )
        .await;
    assert_eq!(status, 200);
    let (status, view) = api.get("/api/v1/nodes/node-02/firmware").await;
    assert_eq!(status, 200);
    assert_eq!(view["experimental"], true);
    assert_eq!(
        view["download_available"], false,
        "the test Hub has no Node-facing listener"
    );
    let (status, body) = api
        .json(
            "POST",
            "/api/v1/nodes/node-02/firmware/update",
            json!({"release_id": "devkitm1-r10"}),
        )
        .await;
    assert_eq!(
        (status.as_u16(), body["error"]["code"].clone()),
        (503, json!("download_unavailable"))
    );
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/nodes/node-02/log-level",
            json!({"level": "debug", "minutes": 500}),
        )
        .await;
    assert_eq!(status, 422);
}

/// End to end without a broker: the Hub's registry and its real download
/// listener, a simulated Node that downloads over TCP, and the Node's reports
/// applied as the pipeline applies them.
#[tokio::test]
async fn a_simulated_node_downloads_installs_and_confirms_through_the_hub() {
    use clap::Parser as _;
    let api = TestApi::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let ingest = crate::ingest::Ingest::new(
        api.db.clone(),
        api.clock.clone(),
        crate::config::IngestConfig {
            enabled: true,
            bind: format!("127.0.0.1:{port}").parse().unwrap(),
            public_url: format!("http://127.0.0.1:{port}"),
            trusted_lan: true,
            per_node_per_minute: 6,
        },
    )
    .await
    .unwrap();
    tokio::spawn(axum::serve(listener, crate::ingest::router(ingest.clone())).into_future());
    let recorder = RecordingTransport::new();
    let h = Hub {
        transport: Arc::new(recorder.clone()),
        api,
        ingest,
        recorder,
    };
    node(&h.api, "node-02", true, 0).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();

    node_simulator::ota::use_test_keys(testing::trust());
    let file =
        std::env::temp_dir().join(format!("rhizo-hub-ota-{}.state.json", uuid::Uuid::now_v7()));
    let cli = node_simulator::Cli::try_parse_from([
        "node-simulator",
        "--node-id",
        "node-02",
        "--board",
        "devkitm1",
        "--download-host",
        "127.0.0.1",
        "--state-file",
        file.to_str().unwrap(),
    ])
    .unwrap();
    let mut sim = node_simulator::Node::new(&cli);
    let hub_time = json!({"v":1,"kind":"hub.time","message_id":uuid::Uuid::now_v7().to_string(),"node_id":"node-02","data":{"hub_time_ms": now()}}).to_string();
    let node_id = NodeId::parse("node-02").unwrap();
    let connect = |sim: &mut node_simulator::Node| {
        let mut out = sim.on_connected().unwrap();
        out.extend(sim.on_message(&Topic::Time(node_id.clone()), hub_time.as_bytes()));
        out
    };
    connect(&mut sim);
    async fn apply(db: &rhizo_storage::HubDb, out: Vec<node_simulator::envelope::Publication>) {
        for p in out.iter().filter(|p| matches!(p.topic, Topic::Status(_))) {
            let s = Envelope::<NodeStatus>::from_json(p.payload.as_bytes()).unwrap();
            if let Some(u) = s.data.update.as_deref() {
                apply_status(db, "node-02", u, now()).await.unwrap();
            }
        }
    }
    let db = h.api.db.clone();

    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let command = h.recorder.published().pop().unwrap();
    apply(
        &db,
        sim.on_message(&Topic::CommandManage(node_id.clone()), &command.payload),
    )
    .await;
    let job = sim.take_firmware_downloads().pop().unwrap();
    let outcome = node_simulator::ota::download(job).await;
    assert!(
        matches!(
            outcome,
            node_simulator::ota::DownloadOutcome::Complete { .. }
        ),
        "{outcome:?}"
    );
    apply(&db, sim.firmware_download_done(outcome)).await;
    sim.tick(10);
    apply(&db, connect(&mut sim)).await;
    apply(&db, sim.tick(10)).await;
    let v = node_view(&h.api.db, "node-02", now()).await.unwrap();
    assert_eq!(v["history"][0]["state"], "confirmed", "{v}");
    let _ = std::fs::remove_file(file);
}

#[test]
fn downloads_are_served_to_the_local_network_only() {
    use crate::ingest::local_network;
    for ok in [
        "127.0.0.1",
        "192.168.178.40",
        "10.1.2.3",
        "172.18.0.1",
        "100.64.0.1",
        "::1",
        "fd00::1",
        "fe80::1",
        "::ffff:192.168.1.2",
    ] {
        assert!(local_network(ok.parse().unwrap()), "{ok}");
    }
    for no in ["8.8.8.8", "2001:db8::1", "::ffff:1.1.1.1", "100.128.0.1"] {
        assert!(!local_network(no.parse().unwrap()), "{no}");
    }
}

#[tokio::test]
async fn identify_needs_a_status_led_and_leaves_no_history() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    let refused = h.send("node-02", Request::Identify).await.unwrap_err();
    assert_eq!(refused.code, "command_unsupported");
    assert!(h.commands().is_empty());
    node_accepting(&h.api, "node-03", true, 5, &["water", "manage", "identify"]).await;
    h.send("node-03", Request::Identify).await.unwrap();
    let c = h.commands();
    assert_eq!(c.len(), 1);
    assert_eq!(c[0].action, ManageAction::Identify);
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM firmware_updates")
        .fetch_one(h.api.db.pool())
        .await
        .unwrap();
    assert_eq!(rows, 0, "identify is not an update");
}

/// The newest `ota.failure` change the observer was given for a Node.
async fn ota_failure(h: &Hub, node: &str) -> Option<i64> {
    sqlx::query_scalar(
        "SELECT value FROM observer_changes WHERE kind='ota.failure' AND node_id=? ORDER BY seq DESC LIMIT 1",
    )
    .bind(node)
    .fetch_optional(h.api.db.pool())
    .await
    .unwrap()
}

#[tokio::test]
async fn a_requested_rollback_that_happened_is_not_an_update_failure() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.send("node-02", Request::Rollback).await.unwrap();
    let c = h.commands();
    let report = UpdateReport {
        command_id: Some(c[0].command_id),
        action: ManageAction::Rollback,
        state: UpdateState::RolledBack,
        target_version: None,
        target_release: None,
        from_version: None,
        bytes_done: None,
        bytes_total: None,
        reason: Some("requested".into()),
        at_ms: None,
    };
    apply_status(&h.api.db, "node-02", &report, now())
        .await
        .unwrap();
    assert_eq!(ota_failure(&h, "node-02").await, Some(0));
    // An update that came back by itself still is one.
    let at = now();
    sqlx::query(
        "INSERT INTO firmware_updates(command_id,node_id,action,state,requested_at,expires_at,updated_at,source) VALUES('u-1','node-02','update','trial',?,?,?,'test')",
    )
    .bind(at + 1)
    .bind(at + 60_000)
    .bind(at + 1)
    .execute(h.api.db.pool())
    .await
    .unwrap();
    sqlx::query(
        "UPDATE firmware_updates SET state='rolled_back', updated_at=? WHERE command_id='u-1'",
    )
    .bind(at + 2)
    .execute(h.api.db.pool())
    .await
    .unwrap();
    assert_eq!(ota_failure(&h, "node-02").await, Some(1));
}

#[tokio::test]
async fn a_restart_is_recorded_and_completed_by_the_nodes_report() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.send("node-02", Request::Restart).await.unwrap();
    let c = h.commands();
    assert_eq!(c[0].action, ManageAction::Restart);
    let mut done = UpdateReport {
        command_id: Some(c[0].command_id),
        action: ManageAction::Restart,
        state: UpdateState::Completed,
        target_version: None,
        target_release: None,
        from_version: None,
        bytes_done: None,
        bytes_total: None,
        reason: Some("requested".into()),
        at_ms: None,
    };
    apply_status(&h.api.db, "node-02", &done, now())
        .await
        .unwrap();
    let v = node_view(&h.api.db, "node-02", now()).await.unwrap();
    assert_eq!(
        (
            v["history"][0]["action"].clone(),
            v["history"][0]["state"].clone()
        ),
        (json!("restart"), json!("completed"))
    );
    done.state = UpdateState::Failed;
    apply_status(&h.api.db, "node-02", &done, now())
        .await
        .unwrap();
    assert_eq!(
        node_view(&h.api.db, "node-02", now()).await.unwrap()["history"][0]["state"],
        "completed"
    );
}

/// Development builds of one commit share a version string: the release
/// number says which one a Node runs (found on the bench, 2026-12-24).
#[tokio::test]
async fn builds_with_one_version_are_told_apart_by_release_number() {
    let h = hub().await;
    node(&h.api, "node-02", true, 3).await;
    for release in 1..=8 {
        let img = image(release as u8);
        let mut m = testing::manifest("devkitm1", release, &img);
        m.version = "rhizo-node-test-r3".into();
        h.import(&testing::package(&m, &img)).await.unwrap();
    }
    let listed = list(&h.api.db).await.unwrap();
    let releases = listed["releases"].as_array().unwrap();
    let running: Vec<_> = releases
        .iter()
        .filter(|r| !r["running_on"].as_array().unwrap().is_empty())
        .map(|r| r["release"].as_i64().unwrap())
        .collect();
    assert_eq!(running, [3]);
    // The six newest stay, and the one the Node runs.
    let mut kept: Vec<_> = releases
        .iter()
        .map(|r| r["release"].as_i64().unwrap())
        .collect();
    kept.sort_unstable();
    assert_eq!(kept, [3, 4, 5, 6, 7, 8]);
}

/// A restart after a confirmed update keeps the rollback; a download that
/// wrote the other slot ends it (found on the bench, 2026-12-24).
#[tokio::test]
async fn a_restart_keeps_the_rollback_and_an_overwriting_download_ends_it() {
    let h = hub().await;
    node(&h.api, "node-02", true, 5).await;
    h.import(&package("devkitm1", 10, false)).await.unwrap();
    h.import(&package("devkitm1", 11, false)).await.unwrap();
    let report = |id, action, state, bytes| UpdateReport {
        command_id: Some(id),
        action,
        state,
        target_version: None,
        target_release: Some(10),
        from_version: None,
        bytes_done: bytes,
        bytes_total: Some(50_000),
        reason: None,
        at_ms: None,
    };
    let possible = || async {
        node_view(&h.api.db, "node-02", now()).await.unwrap()["rollback_possible"].clone()
    };
    h.send("node-02", Request::Update("devkitm1-r10".into()))
        .await
        .unwrap();
    let id = h.commands().last().unwrap().command_id;
    apply_status(
        &h.api.db,
        "node-02",
        &report(id, ManageAction::Update, UpdateState::Confirmed, None),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(possible().await, json!(true));
    h.send("node-02", Request::Restart).await.unwrap();
    let id = h.commands().last().unwrap().command_id;
    apply_status(
        &h.api.db,
        "node-02",
        &report(id, ManageAction::Restart, UpdateState::Completed, None),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(possible().await, json!(true), "a restart changes no slot");
    h.send("node-02", Request::Update("devkitm1-r11".into()))
        .await
        .unwrap();
    let id = h.commands().last().unwrap().command_id;
    apply_status(
        &h.api.db,
        "node-02",
        &report(
            id,
            ManageAction::Update,
            UpdateState::Cancelled,
            Some(12_000),
        ),
        now(),
    )
    .await
    .unwrap();
    assert_eq!(
        possible().await,
        json!(false),
        "the cancelled download wrote the old slot"
    );
}
