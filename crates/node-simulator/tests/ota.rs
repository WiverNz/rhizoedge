//! Firmware updates of a simulated Node (M13-027 without hardware).
//!
//! The decisions are the firmware's own shared updater; these tests drive it
//! through the simulated Node: its pump, its stored state, its restarts and its
//! two slots with the bootloader's return.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser;
use node_simulator::envelope::Publication;
use node_simulator::ota::DownloadOutcome;
use node_simulator::{Cli, Node};
use rhizo_firmware::testing;
use rhizo_mqtt_contract::payload::{
    CommandResult, CommandStatus, NodeDiagnostics, NodeStatus, RejectReason, UpdateReport,
    UpdateState,
};
use rhizo_mqtt_contract::{CommandId, Envelope, MessageId, NodeId, Topic};
use uuid::Uuid;

const NOW: i64 = 1_756_121_400_000;
static NEXT: AtomicU64 = AtomicU64::new(0);

fn state_file() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("rhizo-ota-tests");
    let _ = std::fs::create_dir_all(&path);
    path.push(format!(
        "{}-{}.state.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let _ = std::fs::remove_file(&path);
    path
}

fn settings(file: &std::path::Path, extra: &[&str]) -> Cli {
    let file = file.display().to_string();
    let mut args = vec![
        "node-simulator",
        "--node-id",
        "node-02",
        "--board",
        "devkitm1",
        "--telemetry-interval",
        "10",
        "--state-file",
        &file,
    ];
    args.extend_from_slice(extra);
    let cli = Cli::try_parse_from(args).unwrap();
    cli.validate().unwrap();
    cli
}

fn id() -> NodeId {
    NodeId::parse("node-02").unwrap()
}

fn envelope(kind: &str, data: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "v": 1, "kind": kind,
        "message_id": MessageId::from_uuid(Uuid::from_u128(u128::from(NEXT.fetch_add(1, Ordering::Relaxed)) + 1_000_000)),
        "node_id": "node-02", "data": data,
    }))
    .unwrap()
}

/// Connected and synchronised, as after every start.
fn connect(node: &mut Node) -> Vec<Publication> {
    let mut out = node.on_connected().unwrap();
    out.extend(node.on_message(
        &Topic::Time(id()),
        &envelope("hub.time", serde_json::json!({"hub_time_ms": NOW})),
    ));
    out
}

fn node(extra: &[&str]) -> (Node, Cli) {
    node_simulator::ota::use_test_keys(testing::trust());
    let cli = settings(&state_file(), extra);
    let mut n = Node::new(&cli);
    connect(&mut n);
    (n, cli)
}

fn image(release: u32) -> Vec<u8> {
    (0..40_000u32)
        .map(|i| (i % 253) as u8 ^ release as u8)
        .collect()
}

fn signed(release: u32) -> Vec<u8> {
    testing::signed(&testing::manifest("devkitm1", release, &image(release)))
}

fn manage(n: u128, action: &str, release: u32) -> Vec<u8> {
    let signed = signed(release);
    let mut data = serde_json::json!({
        "command_id": CommandId::from_uuid(Uuid::from_u128(n)),
        "action": action,
        "issued_at_ms": NOW,
        "expires_at_ms": NOW + 120_000,
    });
    if action == "update" {
        data["update"] = serde_json::json!({
            "release_id": format!("devkitm1-r{release}"),
            "version": format!("rhizo-node-test-r{release}"),
            "release": release,
            "size": image(release).len(),
            "manifest_sha256": rhizo_firmware::sha256_hex(&signed),
            "port": 8091,
            "manifest_path": "/ingest/v1/firmware/x/manifest",
            "image_path": "/ingest/v1/firmware/x/image",
            "token": "t",
        });
    }
    envelope("command.manage", data)
}

fn statuses(published: &[Publication]) -> Vec<NodeStatus> {
    published
        .iter()
        .filter(|p| matches!(p.topic, Topic::Status(_)))
        .map(|p| {
            Envelope::<NodeStatus>::from_json(p.payload.as_bytes())
                .unwrap()
                .data
        })
        .collect()
}

fn report(published: &[Publication]) -> UpdateReport {
    *statuses(published).last().unwrap().update.clone().unwrap()
}

fn send(node: &mut Node, n: u128, action: &str, release: u32) -> Vec<Publication> {
    node.on_message(&Topic::CommandManage(id()), &manage(n, action, release))
}

fn complete(release: u32) -> DownloadOutcome {
    DownloadOutcome::Complete {
        manifest: signed(release),
        image: image(release),
    }
}

/// Runs the update to the restart and starts the new image, connected.
fn install(node: &mut Node, release: u32) -> Vec<Publication> {
    send(node, 1, "update", release);
    assert_eq!(node.take_firmware_downloads().len(), 1);
    let out = node.firmware_download_done(complete(release));
    assert_eq!(report(&out).state, UpdateState::Restarting);
    node.tick(10); // restarts into the new slot
    connect(node)
}

fn water(node: &mut Node, n: u128) -> Vec<CommandResult> {
    node.on_message(
        &Topic::CommandWater(id()),
        &envelope(
            "command.water",
            serde_json::json!({
                "command_id": CommandId::from_uuid(Uuid::from_u128(n)),
                "requested_ml": 5.0, "issued_at_ms": NOW, "expires_at_ms": NOW + 120_000,
            }),
        ),
    )
    .iter()
    .filter(|p| matches!(p.topic, Topic::CommandResult(_)))
    .map(|p| {
        Envelope::<CommandResult>::from_json(p.payload.as_bytes())
            .unwrap()
            .data
    })
    .collect()
}

#[test]
fn a_successful_update_confirms_and_keeps_identity_and_stored_state() {
    let (mut n, _) = node(&[]);
    let before = statuses(&connect(&mut n)).pop().unwrap();
    assert!(
        before
            .commands
            .as_ref()
            .unwrap()
            .contains(&"manage".to_owned())
    );
    let boot = before.boot_generation;
    let out = install(&mut n, 10);
    let trial = statuses(&out).pop().unwrap();
    assert_eq!(
        trial.firmware_version.as_deref(),
        Some("rhizo-node-test-r10")
    );
    assert!(trial.firmware.as_ref().unwrap().pending_verify);
    assert_eq!(trial.update.as_ref().unwrap().state, UpdateState::Trial);
    assert_eq!(trial.boot_generation, boot + 1);
    // The self-test passes on the next tick: broker and Hub time are there.
    let out = n.tick(10);
    assert_eq!(report(&out).state, UpdateState::Confirmed);
    let after = statuses(&connect(&mut n)).pop().unwrap();
    let fw = after.firmware.unwrap();
    assert_eq!(
        (fw.active_slot.as_deref(), fw.release, fw.pending_verify),
        (Some("ota_1"), Some(10), false)
    );
    // Identity, limits and the daily record came through the restart.
    assert_eq!(
        after.water_usage.map(|w| w.delivered_24h_ml),
        before.water_usage.map(|w| w.delivered_24h_ml)
    );
    assert_eq!(after.applied_config_version, before.applied_config_version);
}

#[test]
fn watering_is_refused_from_acceptance_to_confirmation() {
    let (mut n, _) = node(&[]);
    send(&mut n, 1, "update", 10);
    let r = water(&mut n, 50);
    assert_eq!(
        (r[0].status, r[0].reason),
        (CommandStatus::Rejected, Some(RejectReason::Updating))
    );
    assert!(n.firmware_update_blocks_pump());
    n.firmware_download_done(complete(10));
    n.tick(10);
    connect(&mut n);
    // On trial, before the self-test ran.
    assert!(n.firmware_update_blocks_pump());
    let r = water(&mut n, 51);
    assert_eq!(r[0].reason, Some(RejectReason::Updating));
    n.tick(10);
    assert!(!n.firmware_update_blocks_pump());
}

#[test]
fn incompatible_corrupt_and_interrupted_downloads_leave_the_running_image() {
    let (mut n, _) = node(&[]);
    // Another board: refused before anything is written.
    send(&mut n, 1, "update", 10);
    n.take_firmware_downloads();
    let img = image(10);
    let other = testing::signed(&testing::manifest("xiao-esp32c6", 10, &img));
    let mut cmd: serde_json::Value = serde_json::from_slice(&manage(2, "update", 10)).unwrap();
    cmd["data"]["update"]["manifest_sha256"] = rhizo_firmware::sha256_hex(&other).into();
    n.on_message(
        &Topic::CommandManage(id()),
        &serde_json::to_vec(&cmd).unwrap(),
    );
    // The first update is still running: the second was refused.
    let out = n.firmware_download_done(DownloadOutcome::Failed("connection_lost"));
    assert_eq!(
        (report(&out).state, report(&out).reason.as_deref()),
        (UpdateState::Failed, Some("connection_lost"))
    );
    // A repeated id would be answered as a repeat: a new command.
    let mut cmd5: serde_json::Value = serde_json::from_slice(&manage(5, "update", 10)).unwrap();
    cmd5["data"]["update"]["manifest_sha256"] = rhizo_firmware::sha256_hex(&other).into();
    n.on_message(
        &Topic::CommandManage(id()),
        &serde_json::to_vec(&cmd5).unwrap(),
    );
    let out = n.firmware_download_done(DownloadOutcome::Complete {
        manifest: other,
        image: img.clone(),
    });
    assert_eq!(
        (report(&out).state, report(&out).reason.as_deref()),
        (UpdateState::Refused, Some("wrong_board"))
    );
    // A changed byte in the image.
    let mut bad = img.clone();
    bad[100] ^= 1;
    send(&mut n, 3, "update", 10);
    let out = n.firmware_download_done(DownloadOutcome::Complete {
        manifest: signed(10),
        image: bad,
    });
    assert_eq!(report(&out).reason.as_deref(), Some("image_hash_mismatch"));
    // Half the image.
    send(&mut n, 4, "update", 10);
    let out = n.firmware_download_done(DownloadOutcome::Interrupted {
        manifest: signed(10),
        partial: img[..20_000].to_vec(),
    });
    assert_eq!(report(&out).reason.as_deref(), Some("connection_lost"));
    n.tick(10);
    let s = statuses(&connect(&mut n)).pop().unwrap();
    assert_eq!(s.firmware.unwrap().active_slot.as_deref(), Some("ota_0"));
    assert!(!n.firmware_update_blocks_pump());
}

#[test]
fn a_repeated_command_starts_no_second_download() {
    let (mut n, _) = node(&[]);
    send(&mut n, 1, "update", 10);
    send(&mut n, 1, "update", 10);
    assert_eq!(n.take_firmware_downloads().len(), 1);
}

#[test]
fn a_new_image_that_never_hears_the_hub_returns_after_five_minutes() {
    let (mut n, _) = node(&["--fault", "ota-trial-fail"]);
    install(&mut n, 10);
    let mut out = Vec::new();
    for _ in 0..31 {
        out = n.tick(10_000);
    }
    let _ = out;
    let s = statuses(&connect(&mut n)).pop().unwrap();
    assert_eq!(
        s.firmware_version
            .as_deref()
            .map(|v| v.contains("test-r10")),
        Some(false)
    );
    let u = s.update.unwrap();
    assert_eq!(
        (u.state, u.reason.as_deref()),
        (UpdateState::RolledBack, Some("trial_timeout"))
    );
    assert!(!n.firmware_update_blocks_pump());
}

#[test]
fn a_new_image_that_crashes_is_rolled_back_by_the_bootloader() {
    let (mut n, _) = node(&["--fault", "ota-crash"]);
    install(&mut n, 10);
    n.tick(10); // the crash
    let s = statuses(&connect(&mut n)).pop().unwrap();
    assert_eq!(
        s.firmware.as_ref().unwrap().active_slot.as_deref(),
        Some("ota_0")
    );
    let u = s.update.unwrap();
    assert_eq!(
        (u.state, u.reason.as_deref()),
        (UpdateState::RolledBack, Some("new_image_did_not_start"))
    );
}

#[test]
fn a_requested_rollback_returns_to_the_previous_image() {
    let (mut n, _) = node(&[]);
    install(&mut n, 10);
    n.tick(10);
    send(&mut n, 7, "rollback", 0);
    n.tick(10);
    let s = statuses(&connect(&mut n)).pop().unwrap();
    assert_eq!(
        s.firmware.as_ref().unwrap().active_slot.as_deref(),
        Some("ota_0")
    );
    let u = s.update.unwrap();
    assert_eq!(
        (u.state, u.reason.as_deref()),
        (UpdateState::RolledBack, Some("requested"))
    );
}

#[test]
fn diagnostics_answer_once_a_minute_with_bounded_logs() {
    let (mut n, _) = node(&[]);
    let out = send(&mut n, 1, "diagnostics", 0);
    let d: Vec<NodeDiagnostics> = out
        .iter()
        .filter(|p| matches!(p.topic, Topic::Diagnostics(_)))
        .map(|p| {
            Envelope::<NodeDiagnostics>::from_json(p.payload.as_bytes())
                .unwrap()
                .data
        })
        .collect();
    assert_eq!(d.len(), 1);
    assert!(
        !d[0].logs.is_empty() && d[0].logs.len() <= rhizo_mqtt_contract::payload::MAX_LOG_LINES
    );
    assert_eq!(d[0].active_slot.as_deref(), Some("ota_0"));
    let again = send(&mut n, 2, "diagnostics", 0);
    assert!(
        !again
            .iter()
            .any(|p| matches!(p.topic, Topic::Diagnostics(_)))
    );
}

#[test]
fn two_nodes_update_independently() {
    let (mut a, _) = node(&[]);
    let (mut b, _) = node(&[]);
    install(&mut a, 10);
    a.tick(10);
    let sb = statuses(&connect(&mut b)).pop().unwrap();
    assert_eq!(
        sb.firmware.unwrap().release,
        Some(rhizo_firmware::update::FIRMWARE_RELEASE)
    );
    assert!(sb.update.is_none());
    assert!(!b.firmware_update_blocks_pump());
}

/// `ota-interrupt` and `ota-corrupt` act on the real download: a small HTTP
/// server stands in for the Hub's listener.
#[test]
fn the_download_faults_cut_or_change_the_image() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut s, _)) = listener.accept().await else {
                    return;
                };
                let mut req = vec![0u8; 2048];
                let n = s.read(&mut req).await.unwrap_or(0);
                let text = String::from_utf8_lossy(&req[..n]).to_string();
                let body = if text.contains("/manifest") {
                    signed(10)
                } else {
                    image(10)
                };
                let head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = s.write_all(head.as_bytes()).await;
                let _ = s.write_all(&body).await;
            }
        });
        let job = |interrupt, corrupt| node_simulator::ota::DownloadJob {
            command_id: CommandId::from_uuid(Uuid::from_u128(1)),
            authority: format!("127.0.0.1:{port}"),
            download:
                serde_json::from_value(
                    serde_json::from_slice::<serde_json::Value>(&manage(1, "update", 10)).unwrap()
                        ["data"]["update"]
                        .clone(),
                )
                .unwrap(),
            interrupt,
            corrupt,
        };
        match node_simulator::ota::download(job(false, false)).await {
            DownloadOutcome::Complete {
                manifest,
                image: got,
            } => {
                assert_eq!((manifest, got), (signed(10), image(10)));
            }
            other => panic!("{other:?}"),
        }
        match node_simulator::ota::download(job(true, false)).await {
            DownloadOutcome::Interrupted { partial, .. } => {
                assert_eq!(partial.len(), image(10).len() / 2)
            }
            other => panic!("{other:?}"),
        }
        match node_simulator::ota::download(job(false, true)).await {
            DownloadOutcome::Complete { image: got, .. } => assert_ne!(got, image(10)),
            other => panic!("{other:?}"),
        }
    });
}
