//! The Node declares what it can do, and the declaration matches reality.
//!
//! [ADR-016](../../../docs/adr/016-plant-binding-and-policy-model.md) forbids
//! the Hub from assuming what a Node can do: `node == pump controller` is
//! exactly the assumption that makes monitoring-only plants second-class.
//!
//! The assertion that carries the weight is that the declaration and the
//! sampling come from **one** table. A Node that declared `illuminance` and
//! never sent it would be a bug the Hub could not detect until a plant sat in
//! `Uncertain` forever waiting for a reading that was never coming.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser;
use node_simulator::envelope::Publication;
use node_simulator::{Cli, Node};
use rhizo_mqtt_contract::payload::{
    ConnectivityMode, MeasurementKind, NodeStatus, Quality, TelemetryBatch,
};
use rhizo_mqtt_contract::{Envelope, NodeId, Topic};

static NEXT: AtomicU64 = AtomicU64::new(0);

fn scratch_state_file() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("rhizo-capability-tests");
    let _ = std::fs::create_dir_all(&path);
    path.push(format!(
        "{}-{}.state.json",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    for extension in ["json", "json.corrupt", "json.tmp"] {
        let _ = std::fs::remove_file(path.with_extension(extension));
    }
    let _ = std::fs::remove_file(&path);
    path
}

fn settings_at(state_file: &str, extra: &[&str]) -> Cli {
    let mut args = vec![
        "node-simulator",
        "--node-id",
        "node-01",
        "--telemetry-interval",
        "10",
        "--state-file",
        state_file,
    ];
    args.extend_from_slice(extra);
    let cli = Cli::try_parse_from(args).expect("test flags must parse");
    cli.validate().expect("test flags must validate");
    cli
}

fn settings(extra: &[&str]) -> Cli {
    settings_at(&scratch_state_file().display().to_string(), extra)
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

fn batches(published: &[Publication]) -> Vec<TelemetryBatch> {
    published
        .iter()
        .filter(|p| matches!(p.topic, Topic::Telemetry(_)))
        .map(|p| {
            Envelope::<TelemetryBatch>::from_json(p.payload.as_bytes())
                .unwrap()
                .data
        })
        .collect()
}

fn declared_kinds(status: &NodeStatus) -> Vec<MeasurementKind> {
    status
        .capabilities
        .sensors
        .iter()
        .flat_map(|s| s.kinds.clone())
        .collect()
}

/// The criterion that matters: what is declared is what is sampled, exactly.
#[test]
fn declared_capabilities_match_the_sampled_kinds_exactly() {
    for sensors in [
        "soil,weight,tank,leak",
        "soil",
        "tank,leak",
        "weight",
        "soil,tank",
    ] {
        let mut node = Node::new(&settings(&["--sensors", sensors]));
        let status = statuses(&node.on_connected().unwrap())
            .pop()
            .expect("connecting publishes status");
        let batch = batches(&node.tick(10_000))
            .pop()
            .expect("a sampling cycle produces a batch");

        let declared = declared_kinds(&status);
        let sampled: Vec<_> = batch.samples.iter().map(|s| s.kind.clone()).collect();
        assert_eq!(
            declared, sampled,
            "`--sensors {sensors}` declares {declared:?} but samples {sampled:?}"
        );

        // ...and every sample names a sensor that was actually declared.
        for sample in &batch.samples {
            let sensor_id = sample
                .sensor_id
                .as_ref()
                .expect("samples name their sensor");
            assert!(
                status
                    .capabilities
                    .sensors
                    .iter()
                    .any(|s| s.sensor_id.as_str() == sensor_id.as_str()),
                "sample from undeclared sensor {}",
                sensor_id.as_str()
            );
        }
    }
}

#[test]
fn a_node_with_no_actuators_declares_an_empty_array_and_still_runs() {
    let mut node = Node::new(&settings(&["--actuators", ""]));
    let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
    assert!(
        status.capabilities.actuators.is_empty(),
        "the shape most real plants have, not an edge case to tolerate"
    );
    assert!(
        !status.capabilities.sensors.is_empty(),
        "and it still senses everything"
    );

    // It keeps running: sampling, heartbeats, and a working status.
    let mut cycles = 0;
    for _ in 0..5 {
        cycles += batches(&node.tick(10_000)).len();
    }
    assert!(
        cycles >= 4,
        "a monitoring-only Node is a fully working Node"
    );

    // The wire shape is an empty array, not an absent field: the Hub must be
    // able to tell "declared none" from "did not say".
    let json: serde_json::Value =
        serde_json::from_str(&node.on_connected().unwrap()[0].payload).unwrap();
    assert_eq!(
        json["data"]["capabilities"]["actuators"],
        serde_json::json!([])
    );
}

#[test]
fn sensor_ids_are_stable_across_a_restart() {
    let state_file = scratch_state_file().display().to_string();
    let ids_of = |node: &mut Node| -> Vec<String> {
        statuses(&node.on_connected().unwrap())
            .pop()
            .unwrap()
            .capabilities
            .sensors
            .iter()
            .map(|s| s.sensor_id.as_str().to_owned())
            .collect()
    };

    let mut first = Node::new(&settings_at(&state_file, &[]));
    let before = ids_of(&mut first);
    drop(first);

    let mut second = Node::new(&settings_at(&state_file, &[]));
    assert_eq!(
        ids_of(&mut second),
        before,
        "a sensor id the Hub bound a plant to must survive a reboot"
    );
    assert!(!before.is_empty());
}

#[test]
fn a_sen0601_publishes_what_the_firmware_publishes() {
    // Calibrated moisture is `ok` with its calibration; temperature and
    // conductivity of the probe stay raw, as in `firmware/node-app/src/sensors.rs`.
    for (args, moisture) in [
        (&["--sensors", "soil"][..], Quality::Ok),
        (
            &["--sensors", "soil", "--uncalibrated-soil"][..],
            Quality::Uncalibrated,
        ),
    ] {
        let mut node = Node::new(&settings(args));
        let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
        let probe = &status.capabilities.sensors[0];
        assert_eq!(probe.sensor_id.as_str(), "soil-1");
        assert_eq!(probe.hardware.model.as_deref(), Some("sen0601"));
        let batch = batches(&node.tick(10_000)).pop().unwrap();
        for sample in &batch.samples {
            assert_eq!(sample.point.as_str(), "soil-1");
            assert_eq!(
                sample.sensor_id.as_ref().map(|s| s.as_str()),
                Some("soil-1")
            );
            let expected = if sample.kind == MeasurementKind::SoilMoisture {
                moisture
            } else {
                Quality::Uncalibrated
            };
            assert_eq!(sample.quality, expected, "{:?}", sample.kind);
            assert_eq!(
                sample.calibration_ref.is_some(),
                sample.kind == MeasurementKind::SoilMoisture && moisture == Quality::Ok
            );
        }
    }
}

#[test]
fn applied_policy_versions_is_present_and_empty_before_any_policy_arrives() {
    let mut node = Node::new(&settings(&[]));
    let published = node.on_connected().unwrap();
    let status = statuses(&published).pop().unwrap();
    assert!(status.applied_policy_versions.is_empty());

    // Present as an empty object on the wire, not omitted: "no policy applied"
    // and "did not say" are different answers to the Hub's drift check.
    let json: serde_json::Value = serde_json::from_str(&published[0].payload).unwrap();
    assert_eq!(
        json["data"]["applied_policy_versions"],
        serde_json::json!({})
    );
}

#[test]
fn connectivity_reports_the_nodes_own_view() {
    let mut node = Node::new(&settings(&[]));

    // Before any connection: isolated, because the Node has no evidence of
    // a Hub and claiming otherwise would be a guess.
    assert_eq!(node.connectivity().mode, ConnectivityMode::Isolated);

    let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
    let connectivity = status.connectivity.expect("status declares connectivity");
    assert_eq!(connectivity.mode, ConnectivityMode::Connected);

    // An isolation, and the duration it ran for.
    node.on_disconnected();
    node.tick(6 * 60 * 60 * 1_000);
    let isolated = node.connectivity();
    assert_eq!(isolated.mode, ConnectivityMode::Isolated);
    assert_eq!(isolated.isolated_ms, 6 * 60 * 60 * 1_000);

    let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
    let connectivity = status.connectivity.unwrap();
    assert_eq!(connectivity.mode, ConnectivityMode::Connected);
    assert_eq!(
        connectivity.isolated_ms,
        6 * 60 * 60 * 1_000,
        "the first status after a reconnection is the only way the Hub can \
         learn that a plant ran alone for six hours"
    );
}

#[test]
fn a_node_with_no_sensors_declares_none_and_publishes_none() {
    let mut node = Node::new(&settings(&["--sensors", ""]));
    let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
    assert!(status.capabilities.sensors.is_empty());
    for _ in 0..5 {
        assert!(
            batches(&node.tick(10_000)).is_empty(),
            "an empty batch MUST NOT be published"
        );
    }
}

#[test]
fn the_declaration_carries_the_point_each_sensor_samples_at() {
    let mut node = Node::new(&settings(&[]));
    let status = statuses(&node.on_connected().unwrap()).pop().unwrap();
    let mut node_batch = Node::new(&settings(&[]));
    node_batch.on_connected().unwrap();
    let batch = batches(&node_batch.tick(10_000)).pop().unwrap();

    for sample in &batch.samples {
        let sensor_id = sample.sensor_id.as_ref().unwrap();
        let declared = status
            .capabilities
            .sensors
            .iter()
            .find(|s| s.sensor_id.as_str() == sensor_id.as_str())
            .expect("a declared sensor");
        assert_eq!(
            declared.point.as_str(),
            sample.point.as_str(),
            "a sample's point must match the sensor's declared point, or a \
             policy bound to that point would never see it"
        );
    }
}

#[test]
fn the_node_id_is_not_derived_from_anything_the_declaration_says() {
    // A sanity check on the fixture, so the tests above are about
    // `node-01` and not about whatever the default happened to be.
    let node = Node::new(&settings(&[]));
    assert_eq!(node.node_id(), &NodeId::parse("node-01").unwrap());
}
