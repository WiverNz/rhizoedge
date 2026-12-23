//! The camera thread (PRD 200, ADR-031 §5): runs `rhizo_node_app::camera_task`
//! on its own FreeRTOS task, at the main task's priority and far below the
//! pump's guard timer, and moves only the bytes the task asks for.
//!
//! The main loop never waits for it. It sends settings, commands, grants and
//! light readings through a channel, sets the dose flags around every dose,
//! and receives capture notices and ledger updates to publish and persist. A
//! camera or network that hangs stalls this thread alone; watering, telemetry
//! and the guard do not depend on it.

use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use rhizo_mqtt_contract::payload::{
    CameraCapability, CameraCaptured, CameraCommand, CameraConfig, CameraGrant, CameraStatus,
    CameraTransport, CaptureLight, SensorId,
};
use rhizo_node_app::camera::arducam::{mega::Mega, SpiBus};
use rhizo_node_app::camera::{CameraProvision, CameraService};
use rhizo_node_app::camera_task::{Action, CameraTask, Tick};
use rhizo_node_app::resources::CameraKind;
use rhizo_policy::camera::Ledger;

use crate::hal::clock::monotonic_ms;

/// Messages to the camera thread.
pub enum In {
    /// `camera/config`.
    Config(CameraConfig),
    /// `commands/camera`.
    Command(CameraCommand),
    /// `camera/grant`.
    Grant(CameraGrant),
    /// Lights on and the latest light readings.
    Light(Vec<SensorId>, Vec<CaptureLight>),
}

/// Messages from the camera thread.
pub enum Out {
    /// Publish on `camera/captured`.
    Publish(Box<CameraCaptured>),
    /// Persist the ledger.
    Ledger(Ledger),
}

/// State the main loop writes and reads without waiting.
pub struct Shared {
    /// A dose runs or a pump command is pending.
    pub dose_active: AtomicBool,
    /// When the last dose ended, monotonic ms; 0 for none.
    pub dose_end_ms: Mutex<u64>,
    /// Wall minus monotonic time, while synchronised; `i64::MIN` otherwise.
    pub wall_offset_ms: Mutex<i64>,
    /// The broker is connected.
    pub connected: AtomicBool,
    /// The manifest entry and status, refreshed every step.
    pub snapshot: Mutex<Option<(CameraCapability, CameraStatus)>>,
}

/// The main loop's end of the camera.
pub struct Link {
    tx: Sender<In>,
    rx: Receiver<Out>,
    /// Shared flags and the latest snapshot.
    pub shared: Arc<Shared>,
}

impl Link {
    /// Sends a message; a stopped thread is ignored.
    pub fn send(&self, message: In) {
        let _ = self.tx.send(message);
    }

    /// The next message from the thread, if any.
    pub fn poll(&self) -> Option<Out> {
        self.rx.try_recv().ok()
    }

    /// Marks a dose running or ended. Called around every dose.
    pub fn dose(&self, active: bool) {
        if !active && self.shared.dose_active.load(Ordering::Relaxed) {
            if let Ok(mut end) = self.shared.dose_end_ms.lock() {
                *end = monotonic_ms().max(1);
            }
        }
        self.shared.dose_active.store(active, Ordering::Relaxed);
    }

    /// The wall clock, when synchronised.
    pub fn clock(&self, wall_ms: Option<i64>) {
        let offset = wall_ms.map_or(i64::MIN, |w| w - monotonic_ms() as i64);
        if let Ok(mut o) = self.shared.wall_offset_ms.lock() {
            *o = offset;
        }
    }

    /// The manifest entry and status.
    pub fn snapshot(&self) -> Option<(CameraCapability, CameraStatus)> {
        self.shared.snapshot.lock().ok().and_then(|s| s.clone())
    }
}

/// Starts the camera thread for a provisioned camera on an SPI bus.
///
/// Returns `None` for a camera this image cannot run: the Mini 2MP Plus
/// needs its OV2640 tables (M13-048), and a DVP camera needs the ESP32-S3.
pub fn spawn(
    bus: Box<dyn SpiBus + Send>,
    provision: CameraProvision,
    ledger: Ledger,
) -> Option<Link> {
    if provision.kind != CameraKind::ArducamMega {
        log::warn!(
            "camera {} is not supported by this image; it stays off",
            provision.kind.as_str()
        );
        return None;
    }
    let (tx, inbox) = channel::<In>();
    let (outbox, rx) = channel::<Out>();
    let shared = Arc::new(Shared {
        dose_active: AtomicBool::new(false),
        dose_end_ms: Mutex::new(0),
        wall_offset_ms: Mutex::new(i64::MIN),
        connected: AtomicBool::new(false),
        snapshot: Mutex::new(None),
    });
    let thread_shared = shared.clone();
    let config = esp_idf_hal::task::thread::ThreadSpawnConfiguration {
        name: Some(c"camera"),
        stack_size: 12 * 1024,
        // The main task's priority: below the pump guard's timer task.
        priority: 1,
        ..Default::default()
    };
    let previous = esp_idf_hal::task::thread::ThreadSpawnConfiguration::get();
    if config.set().is_err() {
        log::warn!("camera thread configuration refused; the camera stays off");
        return None;
    }
    let spawned = std::thread::Builder::new()
        .stack_size(12 * 1024)
        .spawn(move || run(bus, provision, ledger, &inbox, &outbox, &thread_shared));
    if let Some(p) = previous {
        let _ = p.set();
    }
    match spawned {
        Ok(_) => Some(Link { tx, rx, shared }),
        Err(e) => {
            log::warn!("camera thread not started: {e}");
            None
        }
    }
}

fn random() -> [u8; 16] {
    let mut out = [0u8; 16];
    unsafe { esp_idf_sys::esp_fill_random(out.as_mut_ptr().cast(), out.len()) };
    out
}

fn run(
    bus: Box<dyn SpiBus + Send>,
    provision: CameraProvision,
    ledger: Ledger,
    inbox: &Receiver<In>,
    outbox: &Sender<Out>,
    shared: &Shared,
) {
    let service = CameraService::new(Mega::new(bus), provision);
    let id = SensorId::parse("camera-0").unwrap_or_else(|_| unreachable!());
    let mut task = CameraTask::new(id, CameraTransport::SpiFifo, service, ledger);
    // Check once at start, so the manifest names the model.
    let _ = task.check_now(monotonic_ms());
    let mut stream: Option<TcpStream> = None;
    let mut light: (Vec<SensorId>, Vec<CaptureLight>) = (Vec::new(), Vec::new());
    loop {
        let mono = monotonic_ms();
        let offset = shared.wall_offset_ms.lock().map_or(i64::MIN, |o| *o);
        let wall = (offset != i64::MIN).then(|| mono as i64 + offset);
        loop {
            match inbox.try_recv() {
                Ok(In::Config(c)) => task.on_config(&c),
                Ok(In::Command(c)) => task.on_command(&c, wall, mono),
                Ok(In::Grant(g)) => task.on_grant(&g),
                Ok(In::Light(on, readings)) => light = (on, readings),
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => return,
            }
        }
        let end = shared.dose_end_ms.lock().map_or(0, |e| *e);
        let tick = Tick {
            mono_ms: mono,
            wall_ms: wall,
            dose_active: shared.dose_active.load(Ordering::Relaxed),
            dose_ended_mono_ms: (end != 0).then_some(end),
            connected: shared.connected.load(Ordering::Relaxed),
            random: random(),
            lights_on: light.0.clone(),
            light: light.1.clone(),
        };
        let action = task.step(&tick);
        let busy = !matches!(action, Action::None);
        match action {
            Action::None => {}
            Action::Publish(n) => {
                let _ = outbox.send(Out::Publish(n));
            }
            Action::PersistLedger => {
                let _ = outbox.send(Out::Ledger(task.ledger.clone()));
            }
            Action::Connect(target) => {
                let opened = (target.host.as_str(), target.port)
                    .to_socket_addrs()
                    .ok()
                    .and_then(|mut a| a.next())
                    .and_then(|addr| {
                        TcpStream::connect_timeout(&addr, Duration::from_secs(5)).ok()
                    });
                if let Some(s) = &opened {
                    let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
                    let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
                }
                task.connected(opened.is_some(), monotonic_ms());
                stream = opened;
            }
            Action::Send(bytes) => {
                let ok = stream.as_mut().is_some_and(|s| s.write_all(&bytes).is_ok());
                task.sent(ok, monotonic_ms());
            }
            Action::Receive => {
                let mut response = Vec::new();
                if let Some(s) = stream.as_mut() {
                    let mut buf = [0u8; 128];
                    while response.len() < 512 && !response.windows(2).any(|w| w == b"\r\n") {
                        match s.read(&mut buf) {
                            Ok(0) | Err(_) => break,
                            Ok(n) => response.extend_from_slice(&buf[..n]),
                        }
                    }
                }
                stream = None;
                task.response(rhizo_node_app::http::status(&response), monotonic_ms());
            }
            Action::Close => stream = None,
        }
        if let Ok(mut snap) = shared.snapshot.lock() {
            *snap = Some((task.capability(), task.status(wall)));
        }
        if !busy {
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}
