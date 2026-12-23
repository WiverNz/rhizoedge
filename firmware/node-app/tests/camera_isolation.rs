//! Failure injection (PRD 200, ADR-031 §11.4): a camera that stops answering,
//! an SPI read that never returns and a Hub that never answers an upload must
//! stall the camera thread only. The main loop's `Link` calls stay prompt and
//! a dose runs to completion while the camera thread is stuck.
#![cfg(all(feature = "camera", feature = "std"))]
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use std::sync::OnceLock;
use std::sync::mpsc::{Receiver, channel};
use std::time::{Duration, Instant};

use rhizo_mqtt_contract::payload::{
    CameraAction, CameraCommand, CameraConfig, CameraGrant, CameraSettings, CameraTransport,
    FrameSize, GrantResult, JpegSource, SensorId, Slots, WaterCommand,
};
use rhizo_mqtt_contract::safety::LeakState;
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use rhizo_node_app::camera::{
    CameraBackend, CameraError, CameraProvision, CameraService, CaptureSettings, Identity,
    PowerControl,
};
use rhizo_node_app::camera_link::{Conn, In, Link, Net, Out, pair};
use rhizo_node_app::camera_task::CameraTask;
use rhizo_node_app::command::{GateInputs, handle_water};
use rhizo_node_app::fakes::{FakeNvs, FakePump, call_log};
use rhizo_node_app::persist::PersistedState;
use rhizo_node_app::resources::CameraKind;
use rhizo_policy::camera::Ledger;
use uuid::Uuid;

const WALL_MS: i64 = 1_800_000_000_000;

fn now_ms() -> u64 {
    static START: OnceLock<Instant> = OnceLock::new();
    START.get_or_init(Instant::now).elapsed().as_millis() as u64
}

/// Where the fake camera blocks for ever.
#[derive(Clone, Copy, PartialEq)]
enum Hang {
    Never,
    InExposure,
    InSpiRead,
}

struct StuckCamera {
    hang: Hang,
    gate: Receiver<()>,
    pos: usize,
}

impl StuckCamera {
    fn block(&self) {
        // Nobody ever sends: this call never returns, like a wedged driver.
        let _ = self.gate.recv();
    }
}

impl CameraBackend for StuckCamera {
    fn identify(&mut self) -> Result<Identity, CameraError> {
        Ok(Identity {
            model: "stuck",
            jpeg: JpegSource::Sensor,
            frame_sizes: &[FrameSize::Vga],
            default_frame_size: FrameSize::Vga,
            controls: &[],
            max_bytes: 1 << 20,
        })
    }
    fn configure(&mut self, _: &CaptureSettings) -> Result<(), CameraError> {
        Ok(())
    }
    fn trigger(&mut self) -> Result<(), CameraError> {
        Ok(())
    }
    fn done(&mut self) -> Result<Option<u32>, CameraError> {
        if self.hang == Hang::InExposure {
            self.block();
        }
        Ok(Some(4096))
    }
    fn rewind(&mut self) -> Result<bool, CameraError> {
        self.pos = 0;
        Ok(false)
    }
    fn read(&mut self, out: &mut [u8]) -> Result<usize, CameraError> {
        if self.hang == Hang::InSpiRead && self.pos > 0 {
            self.block();
        }
        for (i, b) in out.iter_mut().enumerate() {
            *b = if self.pos + i == 0 {
                0xFF
            } else if self.pos + i == 1 {
                0xD8
            } else {
                7
            };
        }
        self.pos += out.len();
        Ok(out.len())
    }
    fn sleep(&mut self) {}
    fn power_control(&self) -> PowerControl {
        PowerControl::SensorStandby
    }
}

/// A Hub that accepts the connection and never answers.
struct SilentHub {
    gate: Option<Receiver<()>>,
}

struct SilentConn(Receiver<()>);

impl Conn for SilentConn {
    fn write_all(&mut self, _: &[u8]) -> bool {
        true
    }
    fn read_head(&mut self) -> Vec<u8> {
        let _ = self.0.recv();
        Vec::new()
    }
}

impl Net for SilentHub {
    type Conn = SilentConn;
    fn connect(&mut self, _: &str, _: u16) -> Option<SilentConn> {
        self.gate.take().map(SilentConn)
    }
}

/// Starts a camera thread that takes a manual picture at once.
fn start(hang: Hang, net: SilentHub) -> (Link, std::sync::mpsc::Sender<()>) {
    let (keep, gate) = channel::<()>();
    let (link, worker) = pair(now_ms);
    std::thread::spawn(move || {
        let svc = CameraService::new(
            StuckCamera { hang, gate, pos: 0 },
            CameraProvision {
                kind: CameraKind::ArducamMega,
                vflip: false,
                hmirror: false,
            },
        );
        let task = CameraTask::new(
            SensorId::parse("camera-0").unwrap(),
            CameraTransport::SpiFifo,
            svc,
            Ledger::default(),
        );
        worker.run(
            task,
            net,
            now_ms,
            || [9; 16],
            || {
                std::thread::sleep(Duration::from_millis(5));
            },
        );
    });
    link.clock(Some(WALL_MS), true);
    link.send(In::Config(CameraConfig {
        config_version: 1,
        camera_id: SensorId::parse("camera-0").unwrap(),
        settings: CameraSettings {
            enabled: true,
            schedule_utc_minutes: Slots::default(),
            ..CameraSettings::default()
        },
    }));
    link.send(In::Command(CameraCommand {
        command_id: CommandId::from_uuid(Uuid::from_u128(1)),
        camera_id: SensorId::parse("camera-0").unwrap(),
        action: CameraAction::Capture,
        issued_at_ms: UtcMillis(WALL_MS),
        expires_at_ms: UtcMillis(WALL_MS + 60_000),
    }));
    (link, keep)
}

/// Every `Link` call, timed, plus a dose through the real gate and pump path.
fn main_loop_keeps_running(link: &Link) {
    let started = Instant::now();
    for _ in 0..200 {
        link.clock(Some(WALL_MS), true);
        link.send(In::Light(Vec::new(), Vec::new()));
        let _ = link.poll();
        let _ = link.snapshot();
    }
    assert!(
        started.elapsed() < Duration::from_millis(500),
        "Link calls waited for the camera: {:?}",
        started.elapsed()
    );
    let mut state = PersistedState::default();
    let mut nvs = FakeNvs::new();
    let mut pump = FakePump::new(call_log());
    let command = WaterCommand {
        command_id: CommandId::from_uuid(Uuid::from_u128(7)),
        requested_ml: 20.0,
        issued_at_ms: UtcMillis(WALL_MS),
        expires_at_ms: UtcMillis(WALL_MS + 120_000),
    };
    let inputs = GateInputs {
        clock_synced: true,
        now_ms: UtcMillis(WALL_MS),
        leak: LeakState::Clear,
        tank_percent: Some(80.0),
        tank_min_percent: 15.0,
        pump_enabled: true,
        pump_faulted: false,
        pump_ml_per_second: 8.0,
    };
    let dose = Instant::now();
    link.dose(true);
    let handled = handle_water(&mut state, &mut nvs, &mut pump, &command, &inputs);
    link.dose(false);
    assert!(handled.actuated, "the dose ran");
    assert!(
        dose.elapsed() < Duration::from_millis(500),
        "the dose waited"
    );
}

fn until_stuck(link: &Link) {
    // Give the camera thread time to reach its blocking call.
    std::thread::sleep(Duration::from_millis(300));
    let _ = link.poll();
}

#[test]
fn a_camera_stuck_in_its_exposure_stalls_only_its_own_thread() {
    let (link, _keep) = start(Hang::InExposure, SilentHub { gate: None });
    until_stuck(&link);
    main_loop_keeps_running(&link);
}

#[test]
fn an_spi_read_that_never_returns_stalls_only_its_own_thread() {
    let (gate_keep, gate) = channel::<()>();
    let (link, _keep) = start(Hang::InSpiRead, SilentHub { gate: Some(gate) });
    // Answer the notice with a grant, so the upload starts streaming.
    std::thread::sleep(Duration::from_millis(100));
    let notice = loop {
        if let Some(Out::Publish(n)) = link.poll() {
            break n;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    link.send(In::Grant(CameraGrant {
        capture_id: notice.capture_id,
        result: GrantResult::Granted,
        url: Some("http://hub:8091/ingest/v1/captures/x".into()),
        token: Some("t".into()),
        expires_at_ms: None,
    }));
    until_stuck(&link);
    main_loop_keeps_running(&link);
    drop(gate_keep);
}

#[test]
fn a_hub_that_never_answers_the_upload_stalls_only_its_own_thread() {
    let (gate_keep, gate) = channel::<()>();
    let (link, _keep) = start(Hang::Never, SilentHub { gate: Some(gate) });
    std::thread::sleep(Duration::from_millis(100));
    let notice = loop {
        if let Some(Out::Publish(n)) = link.poll() {
            break n;
        }
        std::thread::sleep(Duration::from_millis(5));
    };
    link.send(In::Grant(CameraGrant {
        capture_id: notice.capture_id,
        result: GrantResult::Granted,
        url: Some("http://hub:8091/ingest/v1/captures/x".into()),
        token: Some("t".into()),
        expires_at_ms: None,
    }));
    until_stuck(&link);
    // The camera thread is now blocked reading the answer.
    let (_, status) = link.snapshot().unwrap();
    assert_eq!(
        status.state,
        rhizo_mqtt_contract::payload::CameraState::Uploading
    );
    main_loop_keeps_running(&link);
    drop(gate_keep);
}
