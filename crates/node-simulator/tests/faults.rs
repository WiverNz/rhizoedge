//! Every fault in the catalogue does what it claims.
//!
//! One test per fault, asserting its **observable effect** rather than that a
//! flag was set. A fault that is enabled and does nothing is worse than no
//! fault: a scenario built on it passes while testing nothing at all.
//!
//! Faults may only ever make the Node behave worse. Each test below therefore
//! also has an implicit second assertion - none of them causes a dose.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

use clap::Parser;
use node_simulator::cli::Fault;
use node_simulator::envelope::Publication;
use node_simulator::{Cli, Node};
use rhizo_mqtt_contract::payload::{
    CommandResult, CommandStatus, MeasurementKind, MeasurementValue, Quality, RejectReason,
    TelemetryBatch,
};
use rhizo_mqtt_contract::safety::LeakState;
use rhizo_mqtt_contract::{Envelope, MessageId, NodeId, Topic};
use uuid::Uuid;

const SYNCED_AT_MS: i64 = 1_756_121_400_000;
static NEXT: AtomicU64 = AtomicU64::new(0);

fn scratch_state_file() -> PathBuf {
    let mut path = std::env::temp_dir();
    path.push("rhizo-fault-tests");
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

fn settings(extra: &[&str]) -> Cli {
    let state_file = scratch_state_file().display().to_string();
    let mut args = vec![
        "node-simulator",
        "--armed-at-start",
        "--node-id",
        "node-01",
        "--telemetry-interval",
        "10",
        "--initial-moisture",
        "20",
        "--state-file",
        &state_file,
    ];
    args.extend_from_slice(extra);
    let cli = Cli::try_parse_from(args).expect("test flags must parse");
    cli.validate().expect("test flags must validate");
    cli
}

fn id() -> NodeId {
    NodeId::parse("node-01").unwrap()
}

fn envelope(kind: &str, data: serde_json::Value) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({
        "v": 1,
        "kind": kind,
        "message_id": MessageId::from_uuid(Uuid::from_u128(1)),
        "node_id": "node-01",
        "data": data,
    }))
    .unwrap()
}

fn water(n: u128, requested_ml: f32) -> Vec<u8> {
    envelope(
        "command.water",
        serde_json::json!({
            "command_id": rhizo_mqtt_contract::CommandId::from_uuid(Uuid::from_u128(n)),
            "requested_ml": requested_ml,
            "issued_at_ms": SYNCED_AT_MS,
            "expires_at_ms": SYNCED_AT_MS + 120_000,
        }),
    )
}

/// A connected, synchronised Node.
fn ready(extra: &[&str]) -> Node {
    let mut node = Node::new(&settings(extra));
    node.on_connected().unwrap();
    node.on_message(
        &Topic::Time(id()),
        &envelope(
            "hub.time",
            serde_json::json!({ "hub_time_ms": SYNCED_AT_MS }),
        ),
    );
    node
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

fn results(published: &[Publication]) -> Vec<CommandResult> {
    published
        .iter()
        .filter(|p| matches!(p.topic, Topic::CommandResult(_)))
        .map(|p| {
            Envelope::<CommandResult>::from_json(p.payload.as_bytes())
                .unwrap()
                .data
        })
        .collect()
}

/// One complete telemetry batch.
fn one_batch(node: &mut Node) -> TelemetryBatch {
    for _ in 0..200 {
        let published = node.tick(10_000);
        if let Some(batch) = batches(&published).into_iter().next() {
            return batch;
        }
    }
    panic!("no sampling cycle produced a batch");
}

/// One sampling cycle's soil-moisture sample.
fn moisture(node: &mut Node) -> rhizo_mqtt_contract::payload::MeasurementSample {
    for _ in 0..200 {
        let published = node.tick(10_000);
        if let Some(batch) = batches(&published).into_iter().next() {
            return batch
                .samples
                .into_iter()
                .find(|s| s.kind == MeasurementKind::SoilMoisture)
                .expect("the soil sensor is enabled");
        }
    }
    panic!("no sampling cycle produced a batch");
}

fn run_to_completion(node: &mut Node) -> Vec<CommandResult> {
    let mut all = Vec::new();
    for _ in 0..1_000 {
        all.extend(results(&node.tick(100)));
        if !node.pump_running() {
            break;
        }
    }
    all
}

// ------------------------------------------------------------- light faults

fn light_on(node: &mut Node, issued: i64) {
    node.on_message(
        &Topic::CommandLight(id()),
        &envelope(
            "command.light",
            serde_json::json!({
                "command_id": rhizo_mqtt_contract::CommandId::from_uuid(Uuid::from_u128(issued as u128 + 900)),
                "actuator_id": "light-1",
                "output_percent": 100,
                "lease_seconds": 600,
                "issued_at_ms": SYNCED_AT_MS + issued,
                "expires_at_ms": SYNCED_AT_MS + 3_600_000,
            }),
        ),
    );
}

fn value(batch: &TelemetryBatch, kind: &str, point: &str) -> Option<f64> {
    batch
        .samples
        .iter()
        .find(|s| s.kind.as_str() == kind && s.point.as_str() == point)
        .and_then(|s| match s.value {
            Some(MeasurementValue::Scalar(v)) => Some(v),
            _ => None,
        })
}

/// Each light fault breaks a different link between the reported level, the
/// current and the light, which is what the Hub's verification has to tell
/// apart, and none of them reaches the pump.
#[test]
fn light_faults_separate_reported_level_current_and_light() {
    let args = [
        "--actuators",
        "pump-0,light-1:grow_light",
        "--sensors",
        "soil,lux,par,power",
        "--no-noise",
    ];
    let mut node = ready(&args);
    for _ in 0..7 {
        node.tick(10_000);
    }
    light_on(&mut node, 70_000);
    let lit = one_batch(&mut node);
    assert_eq!(value(&lit, "light_output", "light-1"), Some(100.0));
    let ppfd = value(&lit, "ppfd", "canopy").unwrap();
    assert!(ppfd > 200.0, "{ppfd}");
    for (fault, name, volts, amps, light) in [
        (Fault::LampDead, "lamp-dead", 24.0, 0.0, false),
        (Fault::LampSupplyOff, "lamp-supply-off", 0.0, 0.0, false),
        (
            Fault::LightSensorCovered,
            "light-sensor-covered",
            24.0,
            0.78,
            false,
        ),
    ] {
        node.enable_fault(fault);
        let b = one_batch(&mut node);
        assert_eq!(
            value(&b, "light_output", "light-1"),
            Some(100.0),
            "{name}: still reported on"
        );
        assert_eq!(value(&b, "load_voltage", "light-1"), Some(volts), "{name}");
        assert!(
            (value(&b, "load_current", "light-1").unwrap() - amps).abs() < 1e-9,
            "{name}"
        );
        assert_eq!(
            value(&b, "ppfd", "canopy").unwrap() > 100.0,
            light,
            "{name}"
        );
        node.disable_fault(name);
        assert!(!node.pump_running(), "{name} moved water");
    }
    node.enable_fault(Fault::StaleLightSensor);
    let b = one_batch(&mut node);
    assert!(value(&b, "ppfd", "canopy").is_none() && value(&b, "illuminance", "canopy").is_none());
    assert!(value(&b, "light_output", "light-1").is_some());
}

/// The rain gauge counts whole tips, keeps counting across a Node restart
/// only as the hardware would, and its faults reach no actuator.
#[test]
fn rain_gauge_counts_tips_and_its_faults_are_visible() {
    let args = [
        "--sensors",
        "soil,rain",
        "--no-noise",
        "--rain-mm-per-hour",
        "10",
    ];
    let mut node = ready(&args);
    let first = one_batch(&mut node);
    let tips0 = value(&first, "rain_tips", "rain").unwrap();
    for _ in 0..36 {
        node.tick(10_000);
    }
    let later = one_batch(&mut node);
    let tips = value(&later, "rain_tips", "rain").unwrap();
    assert!(
        tips - tips0 >= 1.0,
        "10 mm/h tips about every 100 s: {tips0} -> {tips}"
    );
    let mm = value(&later, "rainfall_total", "rain").unwrap();
    assert!((mm - tips * 0.2794).abs() < 1e-6);
    // Light drizzle: nothing for a while.
    node.environment_mut().rain.rate_mm_h = 0.1;
    let before = value(&one_batch(&mut node), "rain_tips", "rain").unwrap();
    for _ in 0..60 {
        node.tick(10_000);
    }
    let after = value(&one_batch(&mut node), "rain_tips", "rain").unwrap();
    assert!(after - before <= 1.0);
    // A restarted gauge reports a smaller counter, never negative rain.
    node.environment_mut().rain.restart_counter();
    assert_eq!(value(&one_batch(&mut node), "rain_tips", "rain"), Some(0.0));
    // Power loss: no answer, nothing counted while out; back on, the working
    // time restarts at 0 so a Hub can tell the restart from rain.
    for _ in 0..12 {
        node.tick(10_000);
    }
    let before_up = value(&one_batch(&mut node), "rain_gauge_uptime", "rain").unwrap();
    assert!(before_up >= 1.0, "{before_up}");
    node.environment_mut().rain.rate_mm_h = 10.0;
    node.environment_mut().rain.set_powered(false);
    let out = one_batch(&mut node);
    assert!(value(&out, "rain_tips", "rain").is_none());
    for _ in 0..30 {
        node.tick(10_000);
    }
    node.environment_mut().rain.set_powered(true);
    let back = one_batch(&mut node);
    assert_eq!(value(&back, "rain_gauge_uptime", "rain"), Some(0.0));
    assert!(value(&back, "rain_tips", "rain").unwrap() <= 1.0);
    node.environment_mut().rain.rate_mm_h = 0.0;
    node.enable_fault(Fault::RainGaugeUnplugged);
    let b = one_batch(&mut node);
    let rain: Vec<_> = b
        .samples
        .iter()
        .filter(|s| s.point.as_str() == "rain")
        .collect();
    assert_eq!(rain.len(), 3);
    assert!(rain.iter().all(|s| s.value.is_none() && s.quality == rhizo_mqtt_contract::payload::Quality::Fault));
    node.disable_fault("rain-gauge-unplugged");
    node.enable_fault(Fault::StaleRain);
    let b = one_batch(&mut node);
    assert!(
        value(&b, "rain_tips", "rain").is_none() && value(&b, "soil_moisture", "soil-1").is_some()
    );
    assert!(!node.pump_running(), "rain moved water");
}

/// The NAU7802 scale: raw counts that follow the load, a fault when it does
/// not answer, a rail reading for an overload, a wide spread when it rings.
#[test]
fn scale_reports_raw_counts_and_its_faults_are_visible() {
    use rhizo_mqtt_contract::payload::Quality;
    let mut node = ready(&["--sensors", "soil,scale", "--no-noise"]);
    let raw = |b: &TelemetryBatch| value(b, "scale_raw", "scale");
    let start = raw(&one_batch(&mut node)).unwrap();
    node.environment_mut().scale.add_g(500.0);
    for _ in 0..3 {
        node.tick(10_000);
    }
    let heavier = raw(&one_batch(&mut node)).unwrap();
    let per_gram = node.environment_mut().scale.params().counts_per_gram;
    assert!(
        ((heavier - start) / per_gram - 500.0).abs() < 1.0,
        "{start} {heavier}"
    );

    node.enable_fault(Fault::ScaleUnplugged);
    let b = one_batch(&mut node);
    let scale: Vec<_> = b
        .samples
        .iter()
        .filter(|s| s.point.as_str() == "scale")
        .collect();
    assert_eq!(scale.len(), 2);
    assert!(
        scale
            .iter()
            .all(|s| s.value.is_none() && s.quality == Quality::Fault)
    );
    node.disable_fault("scale-unplugged");

    node.enable_fault(Fault::ScaleOverload);
    assert_eq!(raw(&one_batch(&mut node)), Some(8_388_607.0));
    node.disable_fault("scale-overload");

    node.enable_fault(Fault::ScaleUnstable);
    assert!(value(&one_batch(&mut node), "scale_spread", "scale").unwrap() > 1_000.0);
    node.disable_fault("scale-unstable");
    assert!(!node.pump_running(), "a scale moved water");
}

// ------------------------------------------------------------ sensor faults

#[test]
fn stuck_sensor_repeats_one_bit_identical_reading_forever() {
    let mut node = ready(&[]);
    let moving: Vec<u64> = (0..3)
        .map(|_| {
            moisture(&mut node)
                .value
                .map(|v| match v {
                    MeasurementValue::Scalar(s) => s.to_bits(),
                    MeasurementValue::Boolean(b) => u64::from(b),
                })
                .unwrap()
        })
        .collect();
    assert!(
        moving.windows(2).any(|w| w[0] != w[1]),
        "a healthy sensor must actually move, or the fault proves nothing"
    );

    node.enable_fault(Fault::StuckSensor);
    let frozen: Vec<u64> = (0..5)
        .map(|_| {
            moisture(&mut node)
                .value
                .map(|v| match v {
                    MeasurementValue::Scalar(s) => s.to_bits(),
                    MeasurementValue::Boolean(b) => u64::from(b),
                })
                .unwrap()
        })
        .collect();
    assert!(
        frozen.windows(2).all(|w| w[0] == w[1]),
        "bit-identical, not merely similar: {frozen:?}"
    );

    node.disable_fault("stuck-sensor");
    let thawed = moisture(&mut node);
    assert_ne!(
        thawed.value.map(|v| match v {
            MeasurementValue::Scalar(s) => s.to_bits(),
            MeasurementValue::Boolean(b) => u64::from(b),
        }),
        Some(frozen[0]),
        "disabling the fault must really unfreeze the sensor"
    );
}

#[test]
fn invalid_soil_emits_out_of_range_or_failed_reads_and_never_a_non_finite_number() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::InvalidSoil { rate: 1.0 });

    let mut out_of_range = 0;
    let mut failed_reads = 0;
    for _ in 0..40 {
        let sample = moisture(&mut node);
        match sample.value {
            Some(MeasurementValue::Scalar(v)) => {
                assert!(
                    v.is_finite(),
                    "protocol §4 forbids emitting a non-finite number"
                );
                assert!(!(0.0..=100.0).contains(&v), "{v} is inside the valid range");
                assert_eq!(sample.quality, Quality::Suspect);
                out_of_range += 1;
            }
            None => {
                assert_eq!(
                    sample.quality,
                    Quality::Fault,
                    "a failed read publishes null with fault quality"
                );
                failed_reads += 1;
            }
            Some(MeasurementValue::Boolean(_)) => panic!("moisture is a scalar kind"),
        }
    }
    assert!(out_of_range > 0, "both shapes must occur");
    assert!(failed_reads > 0, "both shapes must occur");
}

#[test]
fn leak_asserts_the_sensor_and_refuses_every_dose() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::Leak);
    assert_eq!(node.environment().tank.leak(), LeakState::Detected);

    let result = &results(&node.on_message(&Topic::CommandWater(id()), &water(1, 40.0)))[0];
    assert_eq!(result.reason, Some(RejectReason::LeakDetected));
    assert!(!node.pump_running());

    node.disable_fault("leak");
    assert_eq!(node.environment().tank.leak(), LeakState::Clear);
}

#[test]
fn tank_empty_drives_the_level_to_zero_and_refuses() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::TankEmpty);
    assert_eq!(node.environment().tank.true_percent(), 0.0);

    let result = &results(&node.on_message(&Topic::CommandWater(id()), &water(1, 40.0)))[0];
    assert_eq!(result.reason, Some(RejectReason::TankLow));
    assert!(!node.pump_running());
}

// ------------------------------------------------------------- clock faults

#[test]
fn clock_unsync_causes_every_water_command_to_be_refused() {
    let mut node = ready(&[]);
    assert!(node.clock_synced(), "synchronised before the fault");

    node.enable_fault(Fault::ClockUnsync);
    assert!(!node.clock_synced());
    let result = &results(&node.on_message(&Topic::CommandWater(id()), &water(1, 40.0)))[0];
    assert_eq!(result.reason, Some(RejectReason::ClockUnsynced));
    assert!(!node.pump_running());

    node.disable_fault("clock-unsync");
    assert!(node.clock_synced(), "and the fault is reversible");
}

#[test]
fn clock_skew_offsets_the_nodes_idea_of_the_time() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::ClockSkew { seconds: 3_600 });

    // An hour ahead: a command that expires in two minutes is long expired as
    // far as this Node is concerned.
    let result = &results(&node.on_message(&Topic::CommandWater(id()), &water(1, 40.0)))[0];
    assert_eq!(
        result.reason,
        Some(RejectReason::Expired),
        "the skew must reach the expiry check, not only the published timestamp"
    );

    // ...and the same skew appears in what the Node publishes, so the two
    // cannot disagree.
    let published = node.tick(10_000);
    let envelope = published
        .iter()
        .find(|p| matches!(p.topic, Topic::Telemetry(_)))
        .map(|p| serde_json::from_str::<serde_json::Value>(&p.payload).unwrap())
        .expect("a batch");
    let node_time = envelope["node_time_ms"].as_i64().unwrap();
    assert!(
        node_time >= SYNCED_AT_MS + 3_600_000,
        "the published timestamp must carry the skew too"
    );
}

// -------------------------------------------------------------- pump faults

#[test]
fn pump_no_delivery_runs_the_pump_without_moving_water() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::PumpNoDelivery);
    let tank_before = node.environment().tank.remaining_ml();
    let moisture_before = node.environment().soil.true_vwc();

    node.on_message(&Topic::CommandWater(id()), &water(1, 40.0));
    assert!(node.pump_running(), "the pump really runs");
    let results = run_to_completion(&mut node);

    assert_eq!(results[0].delivered_ml, Some(0.0));
    assert_eq!(node.environment().tank.remaining_ml(), tank_before);
    assert!(node.environment().soil.true_vwc() <= moisture_before);
}

#[test]
fn pump_stuck_on_is_stopped_by_the_independent_run_guard() {
    let mut node = ready(&[]);
    node.on_message(&Topic::CommandWater(id()), &water(1, 40.0));
    node.enable_fault(Fault::PumpStuckOn);

    let results = run_to_completion(&mut node);
    assert!(
        !node.pump_running(),
        "something else has to stop it, and does"
    );
    assert_eq!(
        results[0].status,
        CommandStatus::Failed,
        "a pump the guard had to cut is a hardware failure, not a completion"
    );
}

// ----------------------------------------------------------- restart faults

#[test]
fn restart_reboots_the_node_once_and_does_not_loop() {
    let cli = settings(&["--fault", "restart"]);
    let mut node = Node::new(&cli);
    let boot_before = node.store().state().boot_count;

    node.tick(100);
    assert!(node.take_restart_notice(), "the run loop must be told");
    assert_eq!(node.store().state().boot_count, boot_before + 1);

    // A second tick must not restart again, or the Node would never run.
    node.tick(100);
    assert!(!node.take_restart_notice());
    assert_eq!(node.store().state().boot_count, boot_before + 1);
}

#[test]
fn a_restart_reboots_the_node_but_not_the_plant() {
    let mut node = ready(&[]);
    node.environment_mut().soil.set_vwc(11.0);
    node.environment_mut().tank.set_percent(42.0);
    let boot_before = node.store().state().boot_count;

    node.restart();

    assert_eq!(node.store().state().boot_count, boot_before + 1);
    assert!(!node.clock_synced(), "a boot has no wall clock");
    assert_eq!(node.uptime_ms(), 0);
    assert_eq!(
        node.environment().soil.true_vwc(),
        11.0,
        "the soil does not dry out because the controller rebooted"
    );
    assert_eq!(node.environment().tank.true_percent(), 42.0);
}

#[test]
fn restart_mid_dose_kills_the_node_after_the_state_write_and_reports_interrupted() {
    let mut node = ready(&["--fault", "restart-mid-dose"]);
    let boot_before = node.store().state().boot_count;

    let published = node.on_message(&Topic::CommandWater(id()), &water(9, 40.0));

    assert!(!node.pump_running(), "the Node died during actuation");
    assert_eq!(node.store().state().boot_count, boot_before + 1);
    let interrupted = results(&published)
        .into_iter()
        .chain(results(&node.on_connected().unwrap()))
        .find(|r| r.command_id == rhizo_mqtt_contract::CommandId::from_uuid(Uuid::from_u128(9)))
        .expect("the interrupted dose must be reported");
    assert_eq!(interrupted.status, CommandStatus::Interrupted);
    assert_eq!(interrupted.delivered_ml, None);

    // The fault is one-shot: the next command runs normally.
    node.on_message(
        &Topic::Time(id()),
        &envelope(
            "hub.time",
            serde_json::json!({ "hub_time_ms": SYNCED_AT_MS + 1 }),
        ),
    );
    node.on_message(&Topic::CommandWater(id()), &water(10, 40.0));
    assert!(node.pump_running(), "the fault must not fire twice");
}

// ------------------------------------------------------------ disconnection

#[test]
fn disconnect_isolates_the_node_while_it_keeps_sampling() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::Disconnect { seconds: 60 });
    assert!(node.is_isolated_by_fault());
    assert!(!node.is_connected(), "the connection is really gone");

    let moisture_before = node.environment().soil.true_vwc();
    for _ in 0..6 {
        // Ten seconds each: the model evolves and cycles are buffered, but
        // nothing reaches the broker.
        assert!(
            batches(&node.tick(10_000)).is_empty(),
            "nothing can be published while isolated"
        );
    }
    assert!(node.buffered_cycles() > 0, "cycles go to the bounded ring");
    assert!(
        node.environment().soil.true_vwc() < moisture_before,
        "the plant keeps drying while the Node is alone"
    );
    assert!(!node.is_isolated_by_fault(), "the isolation elapses");
}

// -------------------------------------------------------------- composition

#[test]
fn faults_compose_and_the_most_restrictive_refusal_wins() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::Leak);
    node.enable_fault(Fault::TankEmpty);
    assert_eq!(node.faults().len(), 2);
    assert_eq!(node.environment().tank.leak(), LeakState::Detected);
    assert_eq!(node.environment().tank.true_percent(), 0.0);

    // The gate checks leak before tank, so the leak is the reported reason -
    // and either way there is no dose.
    let result = &results(&node.on_message(&Topic::CommandWater(id()), &water(1, 40.0)))[0];
    assert_eq!(result.reason, Some(RejectReason::LeakDetected));
    assert!(!node.pump_running());
}

/// Whatever is injected, nothing can produce a dose that the gate did not
/// authorise. This is the property the whole fault catalogue is subordinate to.
#[test]
fn no_fault_can_cause_a_dose() {
    let every_fault = [
        Fault::Disconnect { seconds: 1 },
        Fault::Duplicate { rate: 1.0 },
        Fault::Reorder { rate: 1.0 },
        Fault::InvalidSoil { rate: 1.0 },
        Fault::StuckSensor,
        Fault::ClockUnsync,
        Fault::ClockSkew { seconds: -90 },
        Fault::Leak,
        Fault::TankEmpty,
        Fault::PumpNoDelivery,
        Fault::PumpStuckOn,
    ];
    for fault in every_fault {
        let mut node = ready(&[]);
        let tank_before = node.environment().tank.remaining_ml();
        node.enable_fault(fault);
        for _ in 0..50 {
            node.tick(10_000);
        }
        assert!(
            !node.pump_running(),
            "{fault} started the pump with no command at all"
        );
        assert!(
            node.environment().tank.remaining_ml() <= tank_before,
            "{fault} moved water"
        );
    }
}

/// The four `stale-*` faults withhold exactly one measurement kind and leave
/// every other stream running.
///
/// The point of the fault is a Node that is *present and reporting* while one
/// input silently ages out - which is what SAFETY-005 and SAFETY-017 are about.
/// A fault that stopped telemetry altogether would exercise the offline path
/// instead, and the scenarios built on it would prove the wrong thing.
#[test]
fn stale_kind_faults_withhold_one_measurement_and_leave_the_rest_reporting() {
    for (fault, name, withheld) in [
        (
            Fault::StaleSoil,
            "stale-soil",
            MeasurementKind::SoilMoisture,
        ),
        (Fault::StaleTank, "stale-tank", MeasurementKind::TankLevel),
        (Fault::StaleLeak, "stale-leak", MeasurementKind::LeakState),
        (
            Fault::StaleWeight,
            "stale-weight",
            MeasurementKind::PotWeight,
        ),
    ] {
        let mut node = ready(&[]);
        let before = one_batch(&mut node);
        assert!(
            before.samples.iter().any(|s| s.kind == withheld),
            "{name}: the kind must be present before the fault"
        );

        node.enable_fault(fault);
        let during = one_batch(&mut node);
        assert!(
            !during.samples.iter().any(|s| s.kind == withheld),
            "{name} did not withhold {withheld:?}"
        );
        assert!(
            !during.samples.is_empty(),
            "{name} stopped telemetry entirely; that is the offline fault, not this one"
        );
        for other in before.samples.iter().map(|s| s.kind.clone()) {
            if other == withheld {
                continue;
            }
            assert!(
                during.samples.iter().any(|s| s.kind == other),
                "{name} also withheld {other:?}"
            );
        }
        assert!(!node.pump_running(), "{name} moved water");

        node.disable_fault(name);
        let after = one_batch(&mut node);
        assert!(
            after.samples.iter().any(|s| s.kind == withheld),
            "{name}: disabling the fault must restore the stream"
        );
    }
}

/// `disconnect-mid-dose` accepts the dose, energises the pump, and then loses
/// the socket before the result can be published.
///
/// The interesting part is the ordering. The in-flight record must already be
/// durable and the pump already running when the link drops, because the
/// failure being modelled is a Hub that never learns what the dose did - not
/// a Node that refused it.
#[test]
fn disconnect_mid_dose_accepts_the_dose_then_loses_the_link() {
    let mut node = ready(&[]);
    node.enable_fault(Fault::DisconnectMidDose);

    let published = node.on_message(&Topic::CommandWater(id()), &water(7, 40.0));

    assert!(
        published.is_empty(),
        "nothing can reach the broker once the socket has gone: {published:?}"
    );
    assert!(node.pump_running(), "the dose must have actually started");
    assert!(
        node.is_isolated_by_fault(),
        "the run loop has to observe the injected isolation and drop the socket"
    );
    assert!(node.isolation_remaining_ms() > 0);
    assert!(
        !node
            .faults()
            .active()
            .any(|f| f.name() == "disconnect-mid-dose"),
        "the fault is one-shot; leaving it armed would re-isolate on every dose"
    );
}

#[test]
fn an_unplugged_probe_is_absent_in_status_and_null_in_telemetry() {
    use rhizo_mqtt_contract::payload::Evidence;
    let mut node = ready(&[]);
    node.enable_fault(Fault::UnpluggedSoil);
    let batch = one_batch(&mut node);
    let soil = |s: &&rhizo_mqtt_contract::payload::MeasurementSample| {
        matches!(
            s.kind,
            MeasurementKind::SoilMoisture | MeasurementKind::SoilEc
        )
    };
    assert!(batch.samples.iter().any(|s| soil(&s)));
    assert!(batch.samples.iter().filter(soil).all(|s| s.value.is_none()));
    let status = node.status_now();
    let probe = &status.capabilities.sensors[0];
    assert!(!probe.present && !probe.healthy);
    assert_eq!(probe.hardware.evidence, Some(Evidence::Configured));
    assert_eq!(
        status.commands.unwrap(),
        [
            "water",
            "calibrate",
            "tare",
            "config.peripherals",
            "config.hardware",
            "config.gauge"
        ]
    );
}

#[test]
fn config_reject_keeps_the_previous_configuration_and_says_why() {
    let mut node = ready(&["--fault", "config-reject"]);
    let published = node.on_message(
        &Topic::Config(id()),
        &envelope(
            "node.config",
            serde_json::json!({
                "config_version": 4, "telemetry_interval_seconds": 60,
                "pump": {"ml_per_second": 8.2, "enabled": false},
                "tank": {"min_percent": 10.0},
                "sensors": {"soil": true, "weight": false, "tank": true, "leak": true},
            }),
        ),
    );
    let status: Envelope<rhizo_mqtt_contract::payload::NodeStatus> =
        Envelope::from_json(published[0].payload.as_bytes()).unwrap();
    assert_eq!(status.data.applied_config_version, None);
    let refused = status.data.config_rejected.unwrap();
    assert_eq!(
        (refused.config_version, refused.reason.as_str()),
        (4, "resources")
    );
    assert!(
        results(&published).is_empty(),
        "a refusal never moves the pump"
    );
}

#[test]
fn every_fault_in_the_catalogue_has_a_test_here() {
    // The catalogue and this file must not drift apart: a fault added without
    // a test is a fault nobody has checked does anything.
    let covered = [
        "disconnect",
        "duplicate",
        "reorder",
        "invalid-soil",
        "stale-soil",
        "stale-tank",
        "stale-leak",
        "stale-weight",
        "stuck-sensor",
        "unplugged-soil",
        "clock-unsync",
        "clock-skew",
        "leak",
        "tank-empty",
        "pump-no-delivery",
        "pump-stuck-on",
        "restart-mid-dose",
        "disconnect-mid-dose",
        "restart",
        "policy-interrupt",
        "miss-wake",
        "sleep-without-announcing",
        "lamp-dead",
        "lamp-supply-off",
        "light-sensor-covered",
        "stale-light-sensor",
        "rain-gauge-unplugged",
        "stale-rain",
        "scale-unplugged",
        "scale-overload",
        "scale-unstable",
        "camera-fault",
        "upload-interrupted",
        "camera-storage-full",
        // Tested in tests/ota.rs, with the update they break.
        "ota-interrupt",
        "ota-corrupt",
        "ota-trial-fail",
        "ota-crash",
        "config-reject",
    ];
    assert_eq!(
        covered.len(),
        Fault::NAMES.len(),
        "the catalogue changed; add or remove a test to match"
    );
    for spec in Fault::NAMES {
        let name = spec.split(':').next().unwrap();
        assert!(covered.contains(&name), "`{name}` has no test");
    }
    // `duplicate` and `reorder` are transport faults, tested as a pure pipeline
    // in `fault::pipeline_tests`; `policy-interrupt` is tested with policy
    // activation in M2-016. Both are named here so the count cannot drift.
}

/// Builds a connected battery Node that has just finished its warm-up.
fn battery_node(extra: &[&str]) -> Node {
    let mut args = vec![
        "--power-mode",
        "battery",
        "--wake-interval-seconds",
        "900",
        "--sensor-warmup-ms",
        "2000",
        "--no-noise",
    ];
    if !extra.contains(&"--awake-budget-seconds") {
        args.extend_from_slice(&["--awake-budget-seconds", "20"]);
    }
    args.extend_from_slice(extra);
    let mut node = Node::new(&settings(&args));
    node.on_connected().unwrap();
    node.on_message(
        &Topic::Time(id()),
        &envelope(
            "hub.time",
            serde_json::json!({ "hub_time_ms": SYNCED_AT_MS }),
        ),
    );
    node
}

/// Runs the Node until it announces its sleep, returning the publications.
fn until_asleep(node: &mut Node) -> Vec<Publication> {
    let mut published = Vec::new();
    for _ in 0..600 {
        published.extend(node.tick(1_000));
        if node.take_sleep_notice() {
            return published;
        }
    }
    panic!("the Node never went to sleep");
}

/// A battery Node announces its sleep **before** leaving, and the
/// announcement is a retained offline status carrying `reason: "sleeping"`.
#[test]
fn a_battery_node_announces_its_sleep_before_disconnecting() {
    let mut node = battery_node(&[]);
    let published = until_asleep(&mut node);
    let announcement = published
        .last()
        .expect("a sleeping Node publishes before it leaves");
    let value: serde_json::Value = serde_json::from_str(&announcement.payload).unwrap();
    assert_eq!(value["kind"], "node.status");
    assert_eq!(value["data"]["status"], "offline");
    assert_eq!(value["data"]["reason"], "sleeping");
    assert_eq!(value["data"]["power"]["mode"], "battery");
    assert_eq!(value["data"]["power"]["wake_interval_seconds"], 900);
    assert!(
        announcement.retain,
        "a fresh subscriber must see a sleeping Node, not a stale online one"
    );
    // The announcement is the *last* thing published: the socket closes after it.
    assert!(
        published.iter().any(|p| {
            let v: serde_json::Value = serde_json::from_str(&p.payload).unwrap();
            v["kind"] == "telemetry.batch"
        }),
        "the wake must publish its readings before it sleeps"
    );
    assert!(node.is_sleeping());
    // And nothing at all is published while it sleeps.
    let mut asleep = Vec::new();
    for _ in 0..600 {
        asleep.extend(node.tick(1_000));
    }
    assert!(
        asleep.is_empty(),
        "a sleeping Node publishes nothing: {asleep:?}"
    );
}

/// `miss-wake:<n>` skips whole cycles **without announcing anything**. From the
/// Hub's side the Node simply stopped waking, which is what SCEN-111 needs.
#[test]
fn miss_wake_skips_cycles_without_announcing() {
    let mut node = battery_node(&["--fault", "miss-wake:2"]);
    until_asleep(&mut node);
    assert!(node.is_sleeping());

    // Two whole intervals pass, and the Node stays dark for both.
    let mut published = Vec::new();
    for _ in 0..1_800 {
        published.extend(node.tick(1_000));
    }
    assert!(
        published.is_empty(),
        "a missed wake announces nothing at all: {published:?}"
    );
    assert!(node.is_sleeping(), "still asleep through the skipped wakes");

    // The third wake happens normally.
    for _ in 0..900 {
        node.tick(1_000);
        if !node.is_sleeping() {
            break;
        }
    }
    assert!(
        !node.is_sleeping(),
        "the Node wakes once the misses run out"
    );
}

/// `sleep-without-announcing` leaves the broker silently, so the Last Will is
/// the only thing the Hub hears - `connection_lost`, and therefore `isolated`
/// rather than `sleeping` (SCEN-112, SAFETY-021).
#[test]
fn sleep_without_announcing_publishes_no_status() {
    let mut node = battery_node(&["--fault", "sleep-without-announcing"]);
    let published = until_asleep(&mut node);
    assert!(node.is_sleeping());
    let statuses: Vec<serde_json::Value> = published
        .iter()
        .map(|p| serde_json::from_str(&p.payload).unwrap())
        .filter(|v: &serde_json::Value| v["kind"] == "node.status")
        .collect();
    assert!(
        statuses.iter().all(|v| v["data"]["status"] == "online"),
        "nothing may explain this absence: {statuses:?}"
    );
    // The will is still armed, and it says the session dropped rather than that
    // the Node is asleep.
    let will: serde_json::Value = serde_json::from_str(&node.will().unwrap().payload).unwrap();
    assert_eq!(will["data"]["status"], "offline");
    assert_eq!(will["data"]["reason"], "connection_lost");
}

/// The awake window is bounded by *work*, not by a clock: a Node mid-dose
/// stays up however long the dose takes.
#[test]
fn a_dose_holds_the_node_awake_past_its_budget() {
    // A one-second idle budget against a twenty-second dose: the budget is
    // deliberately far shorter than the work.
    let mut node = battery_node(&[
        "--awake-budget-seconds",
        "1",
        "--ml-per-second",
        "1",
        "--no-service-window",
    ]);
    node.on_message(&Topic::CommandWater(id()), &water(1, 20.0));
    assert!(node.pump_running(), "the dose must actually be running");
    for second in 0..10 {
        node.tick(1_000);
        assert!(
            !node.is_sleeping(),
            "second {second}: a budget that could truncate a dose would strand an energised pump"
        );
        assert!(
            node.pump_running(),
            "second {second}: the dose is still running"
        );
    }
    // Once the pump stops, the Node is free to sleep again.
    for _ in 0..40 {
        node.tick(1_000);
        if node.is_sleeping() {
            return;
        }
    }
    panic!("the Node never slept after the dose completed");
}

/// M14-016: after a power-on the Node stays reachable for ten minutes, however
/// short the wake the Hub asked for, and an ordinary wake is not made longer.
#[test]
fn a_battery_node_stays_awake_ten_minutes_after_a_reset() {
    let mut node = battery_node(&["--awake-budget-seconds", "1"]);
    for second in 1..600 {
        node.tick(1_000);
        assert!(!node.is_sleeping(), "asleep after {second} s");
    }
    until_asleep(&mut node);
    while node.is_sleeping() {
        node.tick(1_000);
    }
    let awake = (1..60)
        .find(|_| {
            node.tick(1_000);
            node.is_sleeping()
        })
        .expect("a timer wake ends by itself");
    assert!(awake < 10, "{awake} s");
}

/// Battery telemetry is published as ordinary measurements, and drains.
#[test]
fn a_battery_node_publishes_its_own_supply_as_telemetry() {
    let mut node = battery_node(&[]);
    let published = until_asleep(&mut node);
    let batch = published
        .iter()
        .map(|p| serde_json::from_str::<serde_json::Value>(&p.payload).unwrap())
        .find(|v| v["kind"] == "telemetry.batch")
        .expect("a wake publishes a sampling cycle");
    let kinds: Vec<&str> = batch["data"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| s["kind"].as_str().unwrap())
        .collect();
    assert!(kinds.contains(&"battery_voltage"), "{kinds:?}");
    assert!(kinds.contains(&"battery_percent"), "{kinds:?}");
    let volts = batch["data"]["samples"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["kind"] == "battery_voltage")
        .unwrap();
    assert_eq!(volts["unit"], "volt");

    let before = node.battery_percent();
    for _ in 0..3_000 {
        node.tick(1_000);
    }
    assert!(
        node.battery_percent() < before,
        "wake cycles cost charge: {before} -> {}",
        node.battery_percent()
    );
}

/// A `node.config` with **no** `power` block declares nothing and must change
/// nothing. Treating its absence as an explicit `always_on` lets a stale
/// retained configuration silently retire a battery Node's sleep - which is
/// exactly what a broker holding a pre-ADR-018 `node.config` does on the
/// Node's first subscribe.
#[test]
fn a_configuration_with_no_power_block_does_not_retire_battery_mode() {
    let mut node = battery_node(&[]);
    assert!(node.power_state().is_battery());
    node.on_message(
        &Topic::Config(id()),
        &envelope(
            "node.config",
            serde_json::json!({
                "config_version": 9,
                "telemetry_interval_seconds": 300,
                "pump": {"ml_per_second": 8.2, "enabled": true},
                "tank": {"min_percent": 15.0}
            }),
        ),
    );
    assert!(
        node.power_state().is_battery(),
        "an absent power block declares nothing"
    );

    // An *explicit* always-on declaration does retire it, which is the
    // difference the rule turns on.
    node.on_message(
        &Topic::Config(id()),
        &envelope(
            "node.config",
            serde_json::json!({
                "config_version": 10,
                "telemetry_interval_seconds": 300,
                "pump": {"ml_per_second": 8.2, "enabled": true},
                "tank": {"min_percent": 15.0},
                "power": {"mode": "always_on"}
            }),
        ),
    );
    assert!(!node.power_state().is_battery());
    assert!(!node.is_sleeping());
}

/// `SYNCED_AT_MS` is 11:30 UTC; the slot is a minute later.
const CAMERA_SLOT: u16 = 691;

fn camera_config(enabled: bool) -> Vec<u8> {
    camera_config_v(enabled, 2, &[CAMERA_SLOT])
}

fn camera_config_v(enabled: bool, version: u32, slots: &[u16]) -> Vec<u8> {
    envelope(
        "camera.config",
        serde_json::json!({
            "config_version": version,
            "camera_id": "camera-0",
            "enabled": enabled,
            "schedule_utc_minutes": slots,
        }),
    )
}

fn captured(published: &[Publication]) -> Vec<rhizo_mqtt_contract::payload::CameraCaptured> {
    published
        .iter()
        .filter(|p| matches!(p.topic, Topic::CameraCaptured(_)))
        .map(|p| {
            Envelope::<rhizo_mqtt_contract::payload::CameraCaptured>::from_json(
                p.payload.as_bytes(),
            )
            .unwrap()
            .data
        })
        .collect()
}

fn camera_command(n: u128) -> Vec<u8> {
    camera_command_at(n, 0)
}

/// A command issued `after_ms` after the Node's clock was set.
fn camera_command_at(n: u128, after_ms: i64) -> Vec<u8> {
    envelope(
        "command.camera",
        serde_json::json!({
            "command_id": rhizo_mqtt_contract::CommandId::from_uuid(Uuid::from_u128(n)),
            "camera_id": "camera-0",
            "action": "capture",
            "issued_at_ms": SYNCED_AT_MS + after_ms,
            "expires_at_ms": SYNCED_AT_MS + after_ms + 120_000,
        }),
    )
}

fn grant(capture: &rhizo_mqtt_contract::payload::CameraCaptured) -> Vec<u8> {
    envelope(
        "camera.grant",
        serde_json::json!({
            "capture_id": capture.capture_id,
            "result": "granted",
            "url": "http://127.0.0.1:9/ingest/v1/captures/x",
            "token": "t",
            "expires_at_ms": SYNCED_AT_MS + 300_000,
        }),
    )
}

fn camera_status(node: &Node) -> rhizo_mqtt_contract::payload::CameraStatus {
    node.status_now().cameras.unwrap().remove(0)
}

#[test]
fn a_simulated_camera_takes_its_slot_once_and_a_fault_fails_visibly() {
    let mut node = ready(&["--camera"]);
    let mut seen = Vec::new();
    for _ in 0..12 {
        seen.extend(captured(&node.tick(10_000)));
    }
    assert!(seen.is_empty(), "off until the Hub's settings turn it on");
    node.on_message(&Topic::CameraConfig(id()), &camera_config(true));
    for _ in 0..12 {
        seen.extend(captured(&node.tick(10_000)));
    }
    // Without a grant the notice repeats every minute, always for the same
    // capture: one picture for one slot.
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|c| c.capture_id == seen[0].capture_id));
    let picture = seen.remove(0);
    assert!(picture.validate().is_ok() && picture.sha256.is_some());
    node.on_message(&Topic::CameraGrant(id()), &grant(&picture));
    node.on_message(&Topic::CameraGrant(id()), &grant(&picture));
    let jobs = node.take_camera_uploads();
    assert_eq!(jobs.len(), 1, "a repeated grant starts no second upload");
    assert!(!jobs[0].interrupt);
    assert_eq!(jobs[0].jpeg.len() as u32, picture.bytes);
    node.camera_upload_done(
        picture.capture_id,
        node_simulator::camera::UploadOutcome::Status(201),
    );
    let status = camera_status(&node);
    assert_eq!(status.buffered, 0);
    assert!(status.last_ok_ms.is_some());
    assert_eq!(status.taken_24h, 1);

    node.enable_fault(Fault::CameraFault);
    node.on_message(&Topic::CommandCamera(id()), &camera_command_at(10, 240_000));
    let after: Vec<_> = (0..3).flat_map(|_| captured(&node.tick(10_000))).collect();
    assert!(after.is_empty());
    let status = camera_status(&node);
    assert_eq!(status.failures_in_row, 1);
    assert_eq!(
        status.state,
        rhizo_mqtt_contract::payload::CameraState::Faulted
    );
    assert!(!node.status_now().capabilities.cameras[0].healthy);
}

#[test]
fn an_interrupted_upload_keeps_the_picture_for_another_try() {
    let mut node = ready(&["--camera"]);
    node.on_message(&Topic::CameraConfig(id()), &camera_config_v(true, 2, &[]));
    node.enable_fault(Fault::UploadInterrupted);
    node.on_message(&Topic::CommandCamera(id()), &camera_command(20));
    let picture = (0..3)
        .flat_map(|_| captured(&node.tick(10_000)))
        .next()
        .expect("a manual picture");
    node.on_message(&Topic::CameraGrant(id()), &grant(&picture));
    let jobs = node.take_camera_uploads();
    assert!(jobs[0].interrupt, "the fault reaches the upload");
    node.camera_upload_done(
        picture.capture_id,
        node_simulator::camera::UploadOutcome::Failed,
    );
    assert_eq!(camera_status(&node).buffered, 1);
    // Announced again after a minute, as a retry of the same capture.
    let again: Vec<_> = (0..8).flat_map(|_| captured(&node.tick(10_000))).collect();
    assert_eq!(again.len(), 1);
    assert_eq!(again[0].capture_id, picture.capture_id);
    assert_eq!(
        again[0].trigger,
        rhizo_mqtt_contract::payload::CaptureTrigger::Retry
    );
}

#[test]
fn a_full_card_loses_an_offline_picture_and_says_so() {
    let mut node = ready(&["--camera"]);
    node.on_message(&Topic::CameraConfig(id()), &camera_config_v(true, 2, &[]));
    node.enable_fault(Fault::CameraStorageFull);
    node.on_disconnected();
    node.on_message(&Topic::CommandCamera(id()), &camera_command(30));
    node.tick(10_000);
    let status = camera_status(&node);
    assert_eq!(status.buffered, 0);
    assert_eq!(status.missed_today, 1);
    assert_eq!(status.last_error.as_deref(), Some("card_full"));
    // Turning cameras off clears what waits on the card.
    node.on_message(&Topic::CameraConfig(id()), &camera_config_v(false, 3, &[]));
    assert_eq!(
        camera_status(&node).state,
        rhizo_mqtt_contract::payload::CameraState::Off
    );
}
