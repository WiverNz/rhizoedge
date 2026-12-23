//! The camera's own thread and the main loop's end of it (PRD 200, ADR-031
//! §5), for firmware with `std` threads (ESP-IDF). The Pico runs the same
//! [`crate::camera_task::CameraTask`] on its second core instead.
//!
//! The main loop holds a [`Link`]. Every `Link` call takes at most a short
//! mutex that the camera thread never holds while it calls the camera, the
//! bus or the network, so **a camera, SPI transfer or upload that blocks for
//! ever stalls the camera thread alone**; the main loop, telemetry and every
//! dose go on. `tests/camera_isolation.rs` checks exactly that with a camera
//! stuck mid-exposure, an SPI read that never returns and a Hub that accepts
//! the upload and never answers.
use crate::camera::CameraBackend;
use crate::camera_task::{Action, CameraTask, Tick};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{
    CameraCapability, CameraCaptured, CameraCommand, CameraConfig, CameraGrant, CameraStatus,
    CaptureLight, SensorId,
};
use rhizo_policy::camera::Ledger;
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};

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

#[derive(Default)]
struct Flags {
    dose_active: bool,
    dose_end_ms: Option<u64>,
    wall_offset_ms: Option<i64>,
    connected: bool,
}

/// What both ends share. Each lock is held for a copy, never across a call
/// into the camera, the bus or the network.
#[derive(Default)]
pub struct Shared {
    flags: Mutex<Flags>,
    snapshot: Mutex<Option<(CameraCapability, CameraStatus)>>,
}

/// The main loop's end.
pub struct Link {
    tx: Sender<In>,
    rx: Receiver<Out>,
    shared: Arc<Shared>,
    now_ms: fn() -> u64,
}

impl Link {
    /// Queues a message; a stopped thread is ignored.
    pub fn send(&self, message: In) {
        let _ = self.tx.send(message);
    }

    /// The next message from the thread, if any.
    pub fn poll(&self) -> Option<Out> {
        self.rx.try_recv().ok()
    }

    /// Marks a dose running or ended. Called around every dose.
    pub fn dose(&self, active: bool) {
        let now = (self.now_ms)();
        if let Ok(mut f) = self.shared.flags.lock() {
            if f.dose_active && !active {
                f.dose_end_ms = Some(now);
            }
            f.dose_active = active;
        }
    }

    /// The wall clock, when synchronised, and whether the broker is connected.
    pub fn clock(&self, wall_ms: Option<i64>, connected: bool) {
        let now = (self.now_ms)() as i64;
        if let Ok(mut f) = self.shared.flags.lock() {
            f.wall_offset_ms = wall_ms.map(|w| w - now);
            f.connected = connected;
        }
    }

    /// The manifest entry and status the thread last published.
    pub fn snapshot(&self) -> Option<(CameraCapability, CameraStatus)> {
        self.shared.snapshot.lock().ok().and_then(|s| s.clone())
    }
}

/// One open upload connection.
pub trait Conn {
    /// Writes every byte; `false` on any failure or timeout.
    fn write_all(&mut self, bytes: &[u8]) -> bool;
    /// Reads until the first line of the response, at most a few hundred bytes.
    fn read_head(&mut self) -> Vec<u8>;
}

/// Opens upload connections.
pub trait Net {
    /// The connection type.
    type Conn: Conn;
    /// Connects with a bounded timeout.
    fn connect(&mut self, host: &str, port: u16) -> Option<Self::Conn>;
}

/// Plain TCP through `std::net`, 5 s to connect, 10 s per read or write.
/// The Hub is reached by IP address only (`ingest.public_url` names one); a
/// host name is refused, which also keeps a resolver out of the image.
pub struct StdNet;

impl Conn for std::net::TcpStream {
    fn write_all(&mut self, bytes: &[u8]) -> bool {
        std::io::Write::write_all(self, bytes).is_ok()
    }
    fn read_head(&mut self) -> Vec<u8> {
        let mut response = Vec::new();
        let mut buf = [0u8; 128];
        while response.len() < 512 && !response.windows(2).any(|w| w == b"\r\n") {
            match std::io::Read::read(self, &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => response.extend_from_slice(&buf[..n]),
            }
        }
        response
    }
}

impl Net for StdNet {
    type Conn = std::net::TcpStream;
    fn connect(&mut self, host: &str, port: u16) -> Option<Self::Conn> {
        use std::time::Duration;
        let ip: std::net::IpAddr = host.parse().ok()?;
        let addr = std::net::SocketAddr::new(ip, port);
        let s = std::net::TcpStream::connect_timeout(&addr, Duration::from_secs(5)).ok()?;
        let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
        let _ = s.set_read_timeout(Some(Duration::from_secs(10)));
        Some(s)
    }
}

/// The camera thread's end.
pub struct Worker {
    inbox: Receiver<In>,
    outbox: Sender<Out>,
    shared: Arc<Shared>,
}

/// A connected pair. `now_ms` is the monotonic clock both ends use.
pub fn pair(now_ms: fn() -> u64) -> (Link, Worker) {
    let (tx, inbox) = channel();
    let (outbox, rx) = channel();
    let shared = Arc::new(Shared::default());
    (
        Link {
            tx,
            rx,
            shared: shared.clone(),
            now_ms,
        },
        Worker {
            inbox,
            outbox,
            shared,
        },
    )
}

impl Worker {
    /// Runs the camera until the main loop's end is dropped. `random` gives
    /// 16 fresh bytes; `idle` sleeps between steps.
    pub fn run<B: CameraBackend, N: Net>(
        self,
        mut task: CameraTask<B>,
        mut net: N,
        now_ms: fn() -> u64,
        mut random: impl FnMut() -> [u8; 16],
        idle: impl Fn(),
    ) {
        let _ = task.check_now(now_ms());
        let mut conn: Option<N::Conn> = None;
        let mut light: (Vec<SensorId>, Vec<CaptureLight>) = (Vec::new(), Vec::new());
        loop {
            let mono = now_ms();
            let (dose_active, dose_end, offset, connected) = match self.shared.flags.lock() {
                Ok(f) => (f.dose_active, f.dose_end_ms, f.wall_offset_ms, f.connected),
                Err(_) => return,
            };
            let wall = offset.map(|o| mono as i64 + o);
            loop {
                match self.inbox.try_recv() {
                    Ok(In::Config(c)) => task.on_config(&c),
                    Ok(In::Command(c)) => task.on_command(&c, wall, mono),
                    Ok(In::Grant(g)) => task.on_grant(&g),
                    Ok(In::Light(on, readings)) => light = (on, readings),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
            }
            let tick = Tick {
                mono_ms: mono,
                wall_ms: wall,
                dose_active,
                dose_ended_mono_ms: dose_end,
                connected,
                random: random(),
                lights_on: light.0.clone(),
                light: light.1.clone(),
            };
            let action = task.step(&tick);
            let busy = !matches!(action, Action::None);
            match action {
                Action::None => {}
                Action::Publish(n) => {
                    let _ = self.outbox.send(Out::Publish(n));
                }
                Action::PersistLedger => {
                    let _ = self.outbox.send(Out::Ledger(task.ledger.clone()));
                }
                Action::Connect(target) => {
                    conn = net.connect(&target.host, target.port);
                    task.connected(conn.is_some(), now_ms());
                }
                Action::Send(bytes) => {
                    let ok = conn.as_mut().is_some_and(|c| c.write_all(&bytes));
                    task.sent(ok, now_ms());
                }
                Action::Receive => {
                    let head = conn.as_mut().map(Conn::read_head).unwrap_or_default();
                    conn = None;
                    task.response(crate::http::status(&head), now_ms());
                }
                Action::Close => conn = None,
            }
            if let Ok(mut snap) = self.shared.snapshot.lock() {
                *snap = Some((task.capability(), task.status(wall)));
            }
            if !busy {
                idle();
            }
        }
    }
}
