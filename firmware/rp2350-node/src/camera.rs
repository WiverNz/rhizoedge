//! The camera on the Pico 2 W (PRD 200, ADR-031 §5): the shared
//! `rhizo_node_app::camera_task::CameraTask` runs on **core 1** with blocking
//! SPI0 (GP18 SCK, GP19 MOSI, GP20 MISO, GP21 CS). Core 0 keeps the pump, the
//! watchdog, Wi-Fi and MQTT; it only exchanges messages with core 1 and moves
//! upload bytes over its own TCP socket. A camera or SPI transfer that blocks
//! stalls core 1 alone; the watchdog is fed on core 0.
//!
//! Power: the camera sleeps between pictures (the module's low-power
//! register); core 1 waits on a timer between steps, so it idles, not spins.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::RefCell;

use embassy_executor::Executor;
use embassy_net::Stack;
use embassy_net::tcp::TcpSocket;
use embassy_rp::Peri;
use embassy_rp::gpio::{Level, Output};
use embassy_rp::multicore::{Stack as CoreStack, spawn_core1};
use embassy_rp::peripherals::{CORE1, PIN_18, PIN_19, PIN_20, PIN_21, SPI0};
use embassy_rp::spi::{Blocking, Config as SpiConfig, Spi};
use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_time::{Duration, Instant, Timer, with_timeout};
use rhizo_mqtt_contract::payload::{
    CameraCapability, CameraCaptured, CameraCommand, CameraConfig, CameraGrant, CameraStatus,
    CameraTransport, SensorId,
};
use rhizo_node_app::camera::arducam::{SpiBus, mega::Mega};
use rhizo_node_app::camera::{CameraProvision, CameraService};
use rhizo_node_app::camera_task::{Action, CameraTask, Tick};
use rhizo_node_app::ports::SensorError;
use rhizo_policy::camera::Ledger;
use static_cell::StaticCell;

/// Messages to core 1.
pub enum In {
    /// `camera/config`.
    Config(CameraConfig),
    /// `commands/camera`.
    Command(CameraCommand),
    /// `camera/grant`.
    Grant(CameraGrant),
    /// Lights on now.
    Light(Vec<SensorId>),
}

/// Messages from core 1.
pub enum Out {
    /// Publish on `camera/captured`.
    Publish(Box<CameraCaptured>),
    /// Persist the ledger.
    Ledger(Ledger),
}

enum NetReq {
    Connect(String, u16),
    Send(Vec<u8>),
    Receive,
    Close,
}

enum NetResp {
    Done(bool),
    Head(Vec<u8>),
}

#[derive(Clone, Copy, Default)]
struct Flags {
    dose_active: bool,
    dose_end_ms: Option<u64>,
    wall_offset_ms: Option<i64>,
    connected: bool,
}

static TO_CAMERA: Channel<CriticalSectionRawMutex, In, 4> = Channel::new();
static FROM_CAMERA: Channel<CriticalSectionRawMutex, Out, 4> = Channel::new();
static NET_REQ: Channel<CriticalSectionRawMutex, NetReq, 1> = Channel::new();
static NET_RESP: Channel<CriticalSectionRawMutex, NetResp, 1> = Channel::new();
static FLAGS: Mutex<CriticalSectionRawMutex, RefCell<Flags>> = Mutex::new(RefCell::new(Flags {
    dose_active: false,
    dose_end_ms: None,
    wall_offset_ms: None,
    connected: false,
}));
static SNAPSHOT: Mutex<CriticalSectionRawMutex, RefCell<Option<(CameraCapability, CameraStatus)>>> =
    Mutex::new(RefCell::new(None));
static RUNNING: Mutex<CriticalSectionRawMutex, RefCell<bool>> = Mutex::new(RefCell::new(false));

fn now_ms() -> u64 {
    Instant::now().as_millis()
}

/// SPI0 with a chip select the driver controls.
struct PicoSpi {
    spi: Spi<'static, SPI0, Blocking>,
    cs: Output<'static>,
}

impl SpiBus for PicoSpi {
    fn select(&mut self) {
        self.cs.set_low();
    }
    fn deselect(&mut self) {
        self.cs.set_high();
    }
    fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError> {
        self.spi
            .blocking_transfer_in_place(buf)
            .map_err(|_| SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, ms: u32) {
        // Core 1 only: a short busy wait inside a register handshake.
        embassy_time::block_for(Duration::from_millis(u64::from(ms)));
    }
}

/// The pins and peripherals the camera takes when it is provisioned.
pub struct Units {
    /// Core 1.
    pub core1: Peri<'static, CORE1>,
    /// SPI0.
    pub spi0: Peri<'static, SPI0>,
    /// GP18 SCK.
    pub sck: Peri<'static, PIN_18>,
    /// GP19 MOSI.
    pub mosi: Peri<'static, PIN_19>,
    /// GP20 MISO.
    pub miso: Peri<'static, PIN_20>,
    /// GP21 CS.
    pub cs: Peri<'static, PIN_21>,
}

/// Starts the camera on core 1. Only the Arducam Mega runs on this image;
/// the Mini waits for its OV2640 tables (M13-048).
pub fn start(units: Units, provision: CameraProvision, ledger: Ledger) -> bool {
    if provision.kind != rhizo_node_app::resources::CameraKind::ArducamMega {
        log::warn!(
            "camera {} is not supported by this image; it stays off",
            provision.kind.as_str()
        );
        return false;
    }
    let mut config = SpiConfig::default();
    config.frequency = 4_000_000;
    let spi = Spi::new_blocking(units.spi0, units.sck, units.mosi, units.miso, config);
    let cs = Output::new(units.cs, Level::High);
    let bus = PicoSpi { spi, cs };
    static mut CORE1_STACK: CoreStack<16384> = CoreStack::new();
    static EXECUTOR1: StaticCell<Executor> = StaticCell::new();
    spawn_core1(
        units.core1,
        // SAFETY: taken once, here, for core 1 only.
        unsafe { &mut *core::ptr::addr_of_mut!(CORE1_STACK) },
        move || {
            let executor = EXECUTOR1.init(Executor::new());
            executor.run(|spawner| {
                spawner
                    .spawn(core1_task(bus, provision, ledger).unwrap_or_else(|_| unreachable!()));
            })
        },
    );
    RUNNING.lock(|r| *r.borrow_mut() = true);
    true
}

#[embassy_executor::task]
async fn core1_task(bus: PicoSpi, provision: CameraProvision, ledger: Ledger) {
    let id = SensorId::parse("camera-0").unwrap_or_else(|_| unreachable!());
    let service = CameraService::new(Mega::new(bus), provision);
    let mut task = CameraTask::new(id, CameraTransport::SpiFifo, service, ledger);
    let _ = task.check_now(now_ms());
    let mut lights: Vec<SensorId> = Vec::new();
    let mut counter: u64 = 0;
    loop {
        let mono = now_ms();
        let flags = FLAGS.lock(|f| *f.borrow());
        let wall = flags.wall_offset_ms.map(|o| mono as i64 + o);
        while let Ok(message) = TO_CAMERA.try_receive() {
            match message {
                In::Config(c) => task.on_config(&c),
                In::Command(c) => task.on_command(&c, wall, mono),
                In::Grant(g) => task.on_grant(&g),
                In::Light(on) => lights = on,
            }
        }
        // Only uniqueness matters for a Capture ID, not secrecy. A picture
        // needs a synchronised clock, so the wall time differs across boots;
        // the counter separates two steps in one millisecond.
        counter = counter.wrapping_add(1);
        let mut random = [0u8; 16];
        random[..8].copy_from_slice(&wall.unwrap_or(mono as i64).to_le_bytes());
        random[8..].copy_from_slice(&counter.to_le_bytes());
        let tick = Tick {
            mono_ms: mono,
            wall_ms: wall,
            dose_active: flags.dose_active,
            dose_ended_mono_ms: flags.dose_end_ms,
            connected: flags.connected,
            random,
            lights_on: lights.clone(),
            light: Vec::new(),
        };
        let action = task.step(&tick);
        let busy = !matches!(action, Action::None);
        match action {
            Action::None => {}
            Action::Publish(n) => FROM_CAMERA.send(Out::Publish(n)).await,
            Action::PersistLedger => FROM_CAMERA.send(Out::Ledger(task.ledger.clone())).await,
            Action::Connect(t) => {
                let ok = net(NetReq::Connect(t.host, t.port)).await;
                task.connected(matches!(ok, Some(NetResp::Done(true))), now_ms());
            }
            Action::Send(bytes) => {
                let ok = net(NetReq::Send(bytes)).await;
                task.sent(matches!(ok, Some(NetResp::Done(true))), now_ms());
            }
            Action::Receive => {
                let head = match net(NetReq::Receive).await {
                    Some(NetResp::Head(h)) => h,
                    _ => Vec::new(),
                };
                task.response(rhizo_node_app::http::status(&head), now_ms());
            }
            Action::Close => {
                let _ = net(NetReq::Close).await;
            }
        }
        let snapshot = (task.capability(), task.status(wall));
        SNAPSHOT.lock(|s| *s.borrow_mut() = Some(snapshot));
        if !busy {
            Timer::after_millis(100).await;
        }
    }
}

/// One request to core 0's socket, bounded so a dead network cannot wedge
/// the camera flow (the task's own deadline then gives the frame up).
async fn net(request: NetReq) -> Option<NetResp> {
    NET_REQ.send(request).await;
    with_timeout(Duration::from_secs(15), NET_RESP.receive())
        .await
        .ok()
}

/// Core 0: carries the camera's upload over a TCP socket of its own.
#[embassy_executor::task]
pub async fn net_task(stack: Stack<'static>) {
    let mut rx = [0u8; 512];
    let mut tx = [0u8; 2048];
    loop {
        let NetReq::Connect(host, port) = NET_REQ.receive().await else {
            NET_RESP.send(NetResp::Done(false)).await;
            continue;
        };
        let Ok(address) = crate::node::resolve(stack, &host).await else {
            NET_RESP.send(NetResp::Done(false)).await;
            continue;
        };
        let mut socket = TcpSocket::new(stack, &mut rx, &mut tx);
        socket.set_timeout(Some(Duration::from_secs(10)));
        let connected = with_timeout(Duration::from_secs(5), socket.connect((address, port)))
            .await
            .is_ok_and(|r| r.is_ok());
        NET_RESP.send(NetResp::Done(connected)).await;
        if !connected {
            continue;
        }
        loop {
            match NET_REQ.receive().await {
                NetReq::Send(bytes) => {
                    let mut sent = 0;
                    let mut ok = true;
                    while sent < bytes.len() {
                        match socket.write(&bytes[sent..]).await {
                            Ok(0) | Err(_) => {
                                ok = false;
                                break;
                            }
                            Ok(n) => sent += n,
                        }
                    }
                    NET_RESP.send(NetResp::Done(ok)).await;
                    if !ok {
                        break;
                    }
                }
                NetReq::Receive => {
                    let mut head = Vec::new();
                    let mut buf = [0u8; 128];
                    while head.len() < 512 && !head.windows(2).any(|w| w == b"\r\n") {
                        match socket.read(&mut buf).await {
                            Ok(0) | Err(_) => break,
                            Ok(n) => head.extend_from_slice(&buf[..n]),
                        }
                    }
                    NET_RESP.send(NetResp::Head(head)).await;
                    break;
                }
                NetReq::Close => {
                    NET_RESP.send(NetResp::Done(true)).await;
                    break;
                }
                NetReq::Connect(..) => {
                    NET_RESP.send(NetResp::Done(false)).await;
                    break;
                }
            }
        }
        socket.abort();
    }
}

/// Whether a camera runs on this boot.
pub fn running() -> bool {
    RUNNING.lock(|r| *r.borrow())
}

/// Hands a camera message from MQTT to core 1; dropped when the queue is full.
pub fn inbound(message: In) {
    let _ = TO_CAMERA.try_send(message);
}

/// The clock and the connection, every loop step.
pub fn clock(wall_ms: Option<i64>, connected: bool) {
    let now = now_ms() as i64;
    FLAGS.lock(|f| {
        let mut f = f.borrow_mut();
        f.wall_offset_ms = wall_ms.map(|w| w - now);
        f.connected = connected;
    });
}

/// Around every dose.
pub fn dose(active: bool) {
    let now = now_ms();
    FLAGS.lock(|f| {
        let mut f = f.borrow_mut();
        if f.dose_active && !active {
            f.dose_end_ms = Some(now);
        }
        f.dose_active = active;
    });
}

/// The next message from core 1.
pub fn outbound() -> Option<Out> {
    FROM_CAMERA.try_receive().ok()
}

/// The manifest entry and status core 1 last published.
pub fn snapshot() -> Option<(CameraCapability, CameraStatus)> {
    SNAPSHOT.lock(|s| s.borrow().clone())
}
