//! Cameras on a Node (PRD 200, ADR-031 §4 and §5): one generic service and
//! transport-specific backends.
//!
//! - [`CameraBackend`] is what a transport implements: identify, configure,
//!   trigger, wait, stream, sleep. The SPI frame-memory modules
//!   ([`arducam`]) implement it here, host-tested against a fake bus. The
//!   parallel (DVP) backend on the ESP32-S3 implements the same trait in
//!   `esp32-node` once its compiler exists.
//! - [`CameraService`] is the same on every Node: the shared policy
//!   (`rhizo_policy::camera`), the deadline, the failure count, the hash and
//!   the bounded streaming. It is a step machine: no call waits for the camera,
//!   so a caller on a shared executor stays responsive, and a caller on its own
//!   task or core can simply loop.
//!
//! **The JPEG is never held whole in the Node's RAM.** It stays in the
//! camera's own frame memory (SPI modules) or frame buffer (DVP) and is read in
//! chunks of the caller's size, once for the hash when the backend can read it
//! twice, and once for the upload.
//!
//! **Cancelling.** Every backend call here is a bounded register access or a
//! bounded transfer. The service enforces the capture deadline between calls;
//! it cannot interrupt a call that blocks inside a C driver, which is why a
//! DVP camera runs on its own task and is marked disabled, never waited for,
//! when its call overruns (ADR-031 §5).
use crate::ports::SensorError;
#[allow(unused_imports)]
use crate::prelude::*;
use crate::resources::CameraKind;
use rhizo_mqtt_contract::payload::{FrameSize, JpegSource};
use rhizo_policy::camera::{CameraLimits, Context, Health, Ledger, Refusal};
use serde::{Deserialize, Serialize};

/// Provisioned over USB: which camera, and how it is mounted.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct CameraProvision {
    /// Kind.
    pub kind: CameraKind,
    /// Mounted upside down.
    #[serde(default)]
    pub vflip: bool,
    /// Mirrored.
    #[serde(default)]
    pub hmirror: bool,
}

/// What switching a camera off really does. Driver deinitialisation does not
/// guarantee zero current; only a switched supply does (ADR-031 §5).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PowerControl {
    /// The sensor's own standby; the module still draws its standby current.
    SensorStandby,
    /// Only the driver is released; the sensor stays powered.
    DriverOnly,
    /// The board can cut the camera's supply.
    SupplySwitched,
}

/// A camera failure. Fixed text, safe for the status.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CameraError {
    /// The bus failed.
    Bus,
    /// No answer, or a wrong test value.
    NotFound,
    /// The camera answered with an ID this firmware does not know.
    UnknownModel,
    /// The capture or a wait overran its deadline.
    Timeout,
    /// The frame is empty or larger than allowed.
    BadLength,
    /// The frame does not start like a JPEG.
    NotJpeg,
    /// The setting is not available on this camera.
    Unsupported,
    /// This camera needs data the firmware does not carry yet.
    NotReady,
}

impl CameraError {
    /// Fixed text.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bus => "bus_error",
            Self::NotFound => "camera_not_found",
            Self::UnknownModel => "unknown_camera_model",
            Self::Timeout => "camera_timeout",
            Self::BadLength => "bad_frame_length",
            Self::NotJpeg => "not_jpeg",
            Self::Unsupported => "unsupported_setting",
            Self::NotReady => "camera_support_incomplete",
        }
    }
}

impl From<SensorError> for CameraError {
    fn from(_: SensorError) -> Self {
        Self::Bus
    }
}

/// What a camera says about itself after [`CameraBackend::identify`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Identity {
    /// Detected model, for example `ov2640` or `arducam-mega-5mp`.
    pub model: &'static str,
    /// Where JPEG is made.
    pub jpeg: JpegSource,
    /// Sizes, smallest first.
    pub frame_sizes: &'static [FrameSize],
    /// Default size.
    pub default_frame_size: FrameSize,
    /// Controls offered.
    pub controls: &'static [&'static str],
    /// Largest frame it can hold.
    pub max_bytes: u32,
}

/// What a picture is taken with.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CaptureSettings {
    /// Frame size.
    pub frame_size: FrameSize,
    /// JPEG quality 4 (best) to 63.
    pub quality: u8,
    /// Flip.
    pub vflip: bool,
    /// Mirror.
    pub hmirror: bool,
}

/// A camera on a transport. Every method returns promptly: a register access
/// or a bounded transfer, never a wait for the picture.
pub trait CameraBackend {
    /// Wakes the camera, checks it answers and reads its model.
    fn identify(&mut self) -> Result<Identity, CameraError>;
    /// Applies settings. Called after `identify`.
    fn configure(&mut self, settings: &CaptureSettings) -> Result<(), CameraError>;
    /// Starts one exposure into the camera's frame memory.
    fn trigger(&mut self) -> Result<(), CameraError>;
    /// `Some(length)` once the frame is complete.
    fn done(&mut self) -> Result<Option<u32>, CameraError>;
    /// Moves back to the start of the frame. `Ok(false)` when this camera
    /// cannot read a frame twice.
    fn rewind(&mut self) -> Result<bool, CameraError>;
    /// Reads the next bytes of the frame; 0 at its end.
    fn read(&mut self, out: &mut [u8]) -> Result<usize, CameraError>;
    /// Puts the camera to sleep. Safe at any time.
    fn sleep(&mut self);
    /// What [`Self::sleep`] achieves.
    fn power_control(&self) -> PowerControl;
}

/// A finished frame, still in the camera.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Frame {
    /// Length in bytes.
    pub bytes: u32,
    /// SHA-256 as lowercase hex, when the frame could be read twice.
    pub sha256: Option<String>,
}

/// One step's result.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Step {
    /// Nothing to do.
    Idle,
    /// Still exposing.
    Waiting,
    /// The frame is ready to announce and stream.
    Ready(Frame),
    /// The attempt failed and was counted.
    Failed(CameraError),
}

#[derive(Clone, Debug, Eq, PartialEq)]
enum Phase {
    Idle,
    Exposing { deadline_mono_ms: u64 },
    Ready { bytes: u32, sent: u32 },
}

/// Longest a capture may take from trigger to a complete frame.
pub const CAPTURE_DEADLINE_MS: u64 = 5_000;
/// Chunk size for the hash pass.
pub const HASH_CHUNK: usize = 1024;

/// The camera on this Node: policy, deadlines, failures and streaming.
pub struct CameraService<B: CameraBackend> {
    backend: B,
    provision: CameraProvision,
    limits: CameraLimits,
    /// Failure state, in memory only.
    pub health: Health,
    identity: Option<Identity>,
    phase: Phase,
    /// Last failure for the status.
    pub last_error: Option<CameraError>,
}

impl<B: CameraBackend> CameraService<B> {
    /// A service for a provisioned camera. Nothing is touched until a check
    /// or a capture.
    pub fn new(backend: B, provision: CameraProvision) -> Self {
        Self {
            backend,
            provision,
            limits: CameraLimits::DEFAULT,
            health: Health::default(),
            identity: None,
            phase: Phase::Idle,
            last_error: None,
        }
    }

    /// The model and capabilities, once the camera answered.
    pub fn identity(&self) -> Option<Identity> {
        self.identity
    }

    /// Whether a frame is being exposed or streamed.
    pub fn busy(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// The compiled limits.
    pub fn limits(&self) -> &CameraLimits {
        &self.limits
    }

    /// What sleeping achieves on this camera.
    pub fn power_control(&self) -> PowerControl {
        self.backend.power_control()
    }

    fn fail(&mut self, error: CameraError, mono_ms: u64) -> Step {
        self.backend.sleep();
        self.phase = Phase::Idle;
        self.last_error = Some(error);
        self.health.failed(&self.limits, mono_ms);
        Step::Failed(error)
    }

    /// Wakes the camera, reads its model and puts it back to sleep.
    pub fn check(&mut self, mono_ms: u64) -> Result<Identity, CameraError> {
        if self.busy() {
            return Err(CameraError::Timeout);
        }
        let result = self.backend.identify();
        self.backend.sleep();
        match result {
            Ok(identity) => {
                self.identity = Some(identity);
                self.health.succeeded();
                self.last_error = None;
                Ok(identity)
            }
            Err(e) => {
                let _ = self.fail(e, mono_ms);
                Err(e)
            }
        }
    }

    /// Starts a picture if the policy allows it now. `settings` come from the
    /// Hub's validated configuration.
    pub fn begin(
        &mut self,
        ledger: &Ledger,
        ctx: &Context,
        manual: bool,
        settings: &rhizo_mqtt_contract::payload::CameraSettings,
    ) -> Result<(), Begin> {
        if self.busy() {
            return Err(Begin::Busy);
        }
        rhizo_policy::camera::may_capture(&self.limits, ledger, &self.health, ctx, manual)
            .map_err(Begin::Refused)?;
        let identity = match self.backend.identify() {
            Ok(i) => i,
            Err(e) => {
                let _ = self.fail(e, ctx.mono_ms);
                return Err(Begin::Camera(e));
            }
        };
        self.identity = Some(identity);
        let frame_size = settings
            .frame_size
            .filter(|f| identity.frame_sizes.contains(f))
            .unwrap_or(identity.default_frame_size);
        let wanted = CaptureSettings {
            frame_size,
            quality: settings.quality.unwrap_or(12),
            vflip: settings.vflip ^ self.provision.vflip,
            hmirror: settings.hmirror ^ self.provision.hmirror,
        };
        if let Err(e) = self
            .backend
            .configure(&wanted)
            .and_then(|()| self.backend.trigger())
        {
            let _ = self.fail(e, ctx.mono_ms);
            return Err(Begin::Camera(e));
        }
        self.phase = Phase::Exposing {
            deadline_mono_ms: ctx.mono_ms + CAPTURE_DEADLINE_MS,
        };
        Ok(())
    }

    /// Advances an exposure. When the frame is complete it is hashed (when the
    /// camera can read it twice) and rewound for the upload.
    pub fn poll(&mut self, mono_ms: u64) -> Step {
        let Phase::Exposing { deadline_mono_ms } = self.phase else {
            return if matches!(self.phase, Phase::Idle) {
                Step::Idle
            } else {
                Step::Waiting
            };
        };
        let length = match self.backend.done() {
            Ok(Some(n)) => n,
            Ok(None) if mono_ms < deadline_mono_ms => return Step::Waiting,
            Ok(None) => return self.fail(CameraError::Timeout, mono_ms),
            Err(e) => return self.fail(e, mono_ms),
        };
        let max = self.identity.map_or(
            rhizo_mqtt_contract::payload::CameraCaptured::MAX_BYTES,
            |i| {
                i.max_bytes
                    .min(rhizo_mqtt_contract::payload::CameraCaptured::MAX_BYTES)
            },
        );
        if length < 4 || length > max {
            return self.fail(CameraError::BadLength, mono_ms);
        }
        let sha256 = match self.backend.rewind() {
            Ok(true) => match self.hash(length) {
                Ok(h) => Some(h),
                Err(e) => return self.fail(e, mono_ms),
            },
            Ok(false) => None,
            Err(e) => return self.fail(e, mono_ms),
        };
        self.phase = Phase::Ready {
            bytes: length,
            sent: 0,
        };
        Step::Ready(Frame {
            bytes: length,
            sha256,
        })
    }

    fn hash(&mut self, length: u32) -> Result<String, CameraError> {
        let mut sha = crate::sha256::Sha256::new();
        let mut buf = [0u8; HASH_CHUNK];
        let mut left = length as usize;
        let mut first = true;
        while left > 0 {
            let want = left.min(HASH_CHUNK);
            let n = self.backend.read(&mut buf[..want])?;
            if n == 0 {
                return Err(CameraError::BadLength);
            }
            if first {
                first = false;
                if n < 2 || buf[0] != 0xFF || buf[1] != 0xD8 {
                    return Err(CameraError::NotJpeg);
                }
            }
            sha.update(&buf[..n]);
            left -= n;
        }
        if !self.backend.rewind()? {
            return Err(CameraError::Bus);
        }
        Ok(sha.finish_hex())
    }

    /// Reads the next upload chunk into `out`. Returns 0 when the whole frame
    /// was read. The first chunk is checked to be a JPEG.
    pub fn read_chunk(&mut self, out: &mut [u8], mono_ms: u64) -> Result<usize, CameraError> {
        let Phase::Ready { bytes, sent } = self.phase else {
            return Err(CameraError::NotReady);
        };
        if sent >= bytes {
            return Ok(0);
        }
        let want = out.len().min((bytes - sent) as usize);
        let n = match self.backend.read(&mut out[..want]) {
            Ok(0) => {
                let _ = self.fail(CameraError::BadLength, mono_ms);
                return Err(CameraError::BadLength);
            }
            Ok(n) => n,
            Err(e) => {
                let _ = self.fail(e, mono_ms);
                return Err(e);
            }
        };
        if sent == 0 && (n < 2 || out[0] != 0xFF || out[1] != 0xD8) {
            let _ = self.fail(CameraError::NotJpeg, mono_ms);
            return Err(CameraError::NotJpeg);
        }
        self.phase = Phase::Ready {
            bytes,
            sent: sent + n as u32,
        };
        Ok(n)
    }

    /// Goes back to the start of the ready frame for another upload.
    /// `Ok(false)` when this camera cannot read a frame twice.
    pub fn restart_stream(&mut self) -> Result<bool, CameraError> {
        let Phase::Ready { bytes, .. } = self.phase else {
            return Ok(false);
        };
        if self.backend.rewind()? {
            self.phase = Phase::Ready { bytes, sent: 0 };
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// The Hub stored the picture (201 or 200): success.
    pub fn stored(&mut self) {
        self.backend.sleep();
        self.phase = Phase::Idle;
        self.health.succeeded();
        self.last_error = None;
    }

    /// The upload failed or was refused: the frame is given up, and the
    /// camera sleeps. `count` is false for a refusal that is not the camera's
    /// fault (quota, rate, disabled).
    pub fn abandon(&mut self, error: CameraError, count: bool, mono_ms: u64) {
        if count {
            let _ = self.fail(error, mono_ms);
        } else {
            self.backend.sleep();
            self.phase = Phase::Idle;
        }
    }

    /// The owner switched the camera off or a dose needs the Node: stop now.
    pub fn stop(&mut self) {
        self.backend.sleep();
        self.phase = Phase::Idle;
    }
}

/// Why a picture did not start.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Begin {
    /// The policy says no.
    Refused(Refusal),
    /// A picture is already in progress.
    Busy,
    /// The camera failed.
    Camera(CameraError),
}

impl Begin {
    /// Fixed text.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Refused(r) => r.as_str(),
            Self::Busy => "camera_busy",
            Self::Camera(e) => e.as_str(),
        }
    }
}

/// SPI frame-memory camera modules.
pub mod arducam {
    use super::*;

    /// An SPI device with a chip select the driver controls, so a chunked
    /// burst can release the bus between chunks.
    pub trait SpiBus {
        /// Asserts chip select.
        fn select(&mut self);
        /// Releases chip select. Safe at any time.
        fn deselect(&mut self);
        /// Full-duplex transfer in place while selected.
        fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError>;
        /// Waits.
        fn delay_ms(&mut self, ms: u32);
    }

    impl<T: SpiBus + ?Sized> SpiBus for alloc::boxed::Box<T> {
        fn select(&mut self) {
            (**self).select();
        }
        fn deselect(&mut self) {
            (**self).deselect();
        }
        fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError> {
            (**self).transfer(buf)
        }
        fn delay_ms(&mut self, ms: u32) {
            (**self).delay_ms(ms);
        }
    }

    fn write_reg(bus: &mut dyn SpiBus, address: u8, value: u8) -> Result<(), CameraError> {
        let mut buf = [address | 0x80, value];
        bus.select();
        let r = bus.transfer(&mut buf);
        bus.deselect();
        r.map_err(CameraError::from)
    }

    /// The Mega clocks two bytes after the address; the Mini one.
    fn read_reg(bus: &mut dyn SpiBus, address: u8, dummies: usize) -> Result<u8, CameraError> {
        let mut buf = [0u8; 3];
        buf[0] = address & 0x7F;
        let len = 1 + dummies;
        bus.select();
        let r = bus.transfer(&mut buf[..len]);
        bus.deselect();
        r.map_err(CameraError::from)?;
        Ok(buf[len - 1])
    }

    /// Arducam Mega 3MP and 5MP (B0400, B0401). Register facts from the
    /// MIT-licensed Arducam_Mega library; no code copied. **Not checked on a
    /// module** (M13-054).
    pub mod mega {
        use super::*;

        const SENSOR_RESET: u8 = 0x07;
        const RESET_ENABLE: u8 = 0x40;
        const FORMAT: u8 = 0x20;
        const JPEG: u8 = 0x01;
        const RESOLUTION: u8 = 0x21;
        const POWER_MODE: u8 = 0x28;
        const QUALITY: u8 = 0x2A;
        const ROTATION: u8 = 0x2B;
        const FIFO: u8 = 0x04;
        const FIFO_CLEAR: u8 = 0x01;
        const FIFO_START: u8 = 0x02;
        const BURST: u8 = 0x3C;
        const SENSOR_ID: u8 = 0x40;
        const STATE: u8 = 0x44;
        const STATE_IDLE: u8 = 0x02;
        const CAPTURE_DONE: u8 = 0x04;
        const FIFO_SIZE: [u8; 3] = [0x45, 0x46, 0x47];
        /// Bounded wait for the module's own controller, in polls of 2 ms.
        const IDLE_POLLS: u32 = 250;

        /// Sizes and their register codes.
        const SIZES: [(FrameSize, u8); 7] = [
            (FrameSize::Qvga, 0x03),
            (FrameSize::Vga, 0x05),
            (FrameSize::Svga, 0x06),
            (FrameSize::Hd, 0x08),
            (FrameSize::Uxga, 0x0A),
            (FrameSize::Fhd, 0x0B),
            (FrameSize::Qxga, 0x0C),
        ];
        const SIZES_5MP: [FrameSize; 8] = [
            FrameSize::Qvga,
            FrameSize::Vga,
            FrameSize::Svga,
            FrameSize::Hd,
            FrameSize::Uxga,
            FrameSize::Fhd,
            FrameSize::Qxga,
            FrameSize::Qsxga,
        ];
        const SIZES_3MP: [FrameSize; 7] = [
            FrameSize::Qvga,
            FrameSize::Vga,
            FrameSize::Svga,
            FrameSize::Hd,
            FrameSize::Uxga,
            FrameSize::Fhd,
            FrameSize::Qxga,
        ];

        fn code(size: FrameSize) -> u8 {
            SIZES
                .iter()
                .find(|(s, _)| *s == size)
                .map_or(0x0D, |(_, c)| *c)
        }

        /// The module.
        pub struct Mega<S: SpiBus> {
            bus: S,
            first_read: bool,
        }

        impl<S: SpiBus> Mega<S> {
            /// Wraps the bus. Touches nothing.
            pub fn new(bus: S) -> Self {
                Self {
                    bus,
                    first_read: true,
                }
            }

            fn wait_idle(&mut self) -> Result<(), CameraError> {
                for _ in 0..IDLE_POLLS {
                    if read_reg(&mut self.bus, STATE, 2)? & 0x03 == STATE_IDLE {
                        return Ok(());
                    }
                    self.bus.delay_ms(2);
                }
                Err(CameraError::Timeout)
            }

            fn set(&mut self, address: u8, value: u8) -> Result<(), CameraError> {
                write_reg(&mut self.bus, address, value)?;
                self.wait_idle()
            }

            /// Model name for a sensor ID.
            pub fn model(id: u8) -> Option<(&'static str, bool)> {
                match id {
                    0x81 | 0x83 | 0x85 => Some(("arducam-mega-5mp", true)),
                    0x82 | 0x84 | 0x86 => Some(("arducam-mega-3mp", false)),
                    _ => None,
                }
            }
        }

        impl<S: SpiBus> CameraBackend for Mega<S> {
            fn identify(&mut self) -> Result<Identity, CameraError> {
                write_reg(&mut self.bus, POWER_MODE, 0)?;
                write_reg(&mut self.bus, SENSOR_RESET, RESET_ENABLE)?;
                self.wait_idle().map_err(|_| CameraError::NotFound)?;
                let id = read_reg(&mut self.bus, SENSOR_ID, 2)?;
                let (model, five) = Self::model(id).ok_or(CameraError::UnknownModel)?;
                Ok(Identity {
                    model,
                    jpeg: JpegSource::Sensor,
                    frame_sizes: if five { &SIZES_5MP } else { &SIZES_3MP },
                    default_frame_size: FrameSize::Uxga,
                    controls: &["quality", "rotate_180"],
                    max_bytes: rhizo_mqtt_contract::payload::CameraCaptured::MAX_BYTES,
                })
            }

            fn configure(&mut self, s: &CaptureSettings) -> Result<(), CameraError> {
                if s.vflip != s.hmirror {
                    // The module only rotates by 180 degrees.
                    return Err(CameraError::Unsupported);
                }
                self.set(FORMAT, JPEG)?;
                self.set(RESOLUTION, code(s.frame_size))?;
                let quality = match s.quality {
                    0..=10 => 0,
                    11..=30 => 1,
                    _ => 2,
                };
                self.set(QUALITY, quality)?;
                self.set(ROTATION, u8::from(s.vflip))
            }

            fn trigger(&mut self) -> Result<(), CameraError> {
                write_reg(&mut self.bus, FIFO, FIFO_CLEAR)?;
                write_reg(&mut self.bus, FIFO, FIFO_START)?;
                self.first_read = true;
                Ok(())
            }

            fn done(&mut self) -> Result<Option<u32>, CameraError> {
                if read_reg(&mut self.bus, STATE, 2)? & CAPTURE_DONE == 0 {
                    return Ok(None);
                }
                let mut len = 0u32;
                for (i, r) in FIFO_SIZE.iter().enumerate() {
                    len |= u32::from(read_reg(&mut self.bus, *r, 2)?) << (8 * i);
                }
                Ok(Some(len & 0x00FF_FFFF))
            }

            fn rewind(&mut self) -> Result<bool, CameraError> {
                // The library documents no read-pointer reset.
                Ok(false)
            }

            fn read(&mut self, out: &mut [u8]) -> Result<usize, CameraError> {
                if out.is_empty() {
                    return Ok(0);
                }
                self.bus.select();
                let mut cmd = [BURST];
                let mut r = self.bus.transfer(&mut cmd);
                if r.is_ok() && self.first_read {
                    let mut dummy = [0u8];
                    r = self.bus.transfer(&mut dummy);
                }
                if r.is_ok() {
                    out.fill(0);
                    r = self.bus.transfer(out);
                }
                self.bus.deselect();
                r.map_err(CameraError::from)?;
                self.first_read = false;
                Ok(out.len())
            }

            fn sleep(&mut self) {
                let _ = write_reg(&mut self.bus, POWER_MODE, 1);
                self.bus.deselect();
            }

            fn power_control(&self) -> PowerControl {
                PowerControl::SensorStandby
            }
        }
    }

    /// Arducam Mini 2MP Plus (B0067): an ArduChip frame memory on SPI and an
    /// OV2640 configured over SCCB (I2C). **Capture is blocked:** the OV2640
    /// register tables in the ArduCAM library are LGPL-2.1 and do not go into
    /// this image; a licence-clean set (ported from Espressif's Apache-2.0
    /// `esp32-camera`) must be checked on the module first (M13-048). The
    /// frame-memory protocol and the sensor check are complete.
    pub mod mini {
        use super::*;
        use crate::ports::I2cBus;

        const TEST: u8 = 0x00;
        const FIFO: u8 = 0x04;
        const FIFO_CLEAR: u8 = 0x01;
        const FIFO_START: u8 = 0x02;
        const FIFO_RDPTR_RST: u8 = 0x10;
        const FIFO_WRPTR_RST: u8 = 0x20;
        const GPIO: u8 = 0x06;
        const GPIO_PWDN: u8 = 0x02;
        const GPIO_PWREN: u8 = 0x04;
        const GPIO_RESET_RELEASED: u8 = 0x01;
        const TRIG: u8 = 0x41;
        const CAP_DONE: u8 = 0x08;
        const FIFO_SIZE: [u8; 3] = [0x42, 0x43, 0x44];
        const BURST: u8 = 0x3C;
        /// OV2640 SCCB address, 7-bit.
        pub const SCCB: u8 = 0x30;
        /// 8 MiB frame memory on the Plus.
        const MAX_FIFO: u32 = 0x7F_FFFF;
        const SIZES: [FrameSize; 4] = [
            FrameSize::Qvga,
            FrameSize::Vga,
            FrameSize::Svga,
            FrameSize::Uxga,
        ];

        /// An OV2640 register sequence: (register, value) pairs.
        pub type Sequence = &'static [(u8, u8)];

        /// The sensor sequences. Empty until a licence-clean set is checked.
        #[derive(Clone, Copy, Debug)]
        pub struct Ov2640Tables {
            /// JPEG mode initialisation.
            pub jpeg_init: Sequence,
            /// One sequence per size in `SIZES` order.
            pub sizes: [Sequence; 4],
        }

        /// No tables in this image yet.
        pub const NO_TABLES: Ov2640Tables = Ov2640Tables {
            jpeg_init: &[],
            sizes: [&[], &[], &[], &[]],
        };

        /// The module.
        pub struct Mini<S: SpiBus, I: I2cBus> {
            bus: S,
            sccb: I,
            tables: Ov2640Tables,
        }

        impl<S: SpiBus, I: I2cBus> Mini<S, I> {
            /// Wraps the buses. Touches nothing.
            pub fn new(bus: S, sccb: I, tables: Ov2640Tables) -> Self {
                Self { bus, sccb, tables }
            }

            fn sensor(&mut self, register: u8, value: u8) -> Result<(), CameraError> {
                self.sccb
                    .write(SCCB, &[register, value])
                    .map_err(CameraError::from)
            }

            fn sensor_read(&mut self, register: u8) -> Result<u8, CameraError> {
                let mut out = [0u8];
                self.sccb
                    .write_read(SCCB, &[register], &mut out)
                    .map_err(CameraError::from)?;
                Ok(out[0])
            }
        }

        impl<S: SpiBus, I: I2cBus> CameraBackend for Mini<S, I> {
            fn identify(&mut self) -> Result<Identity, CameraError> {
                write_reg(&mut self.bus, GPIO, GPIO_PWREN | GPIO_RESET_RELEASED)?;
                self.bus.delay_ms(10);
                write_reg(&mut self.bus, TEST, 0x55)?;
                if read_reg(&mut self.bus, TEST, 1)? != 0x55 {
                    return Err(CameraError::NotFound);
                }
                self.sensor(0xFF, 0x01)?;
                let pid = self.sensor_read(0x0A)?;
                let ver = self.sensor_read(0x0B)?;
                if pid != 0x26 || !(0x40..=0x42).contains(&ver) {
                    return Err(CameraError::UnknownModel);
                }
                Ok(Identity {
                    model: "ov2640",
                    jpeg: JpegSource::Sensor,
                    frame_sizes: &SIZES,
                    default_frame_size: FrameSize::Uxga,
                    controls: &["quality"],
                    max_bytes: MAX_FIFO,
                })
            }

            fn configure(&mut self, s: &CaptureSettings) -> Result<(), CameraError> {
                let index = SIZES
                    .iter()
                    .position(|f| *f == s.frame_size)
                    .ok_or(CameraError::Unsupported)?;
                let tables = self.tables;
                if tables.jpeg_init.is_empty() || tables.sizes[index].is_empty() {
                    return Err(CameraError::NotReady);
                }
                // Soft reset, then the sequences.
                self.sensor(0xFF, 0x01)?;
                self.sensor(0x12, 0x80)?;
                self.bus.delay_ms(100);
                for (r, v) in tables.jpeg_init.iter().chain(tables.sizes[index]) {
                    self.sensor(*r, *v)?;
                }
                Ok(())
            }

            fn trigger(&mut self) -> Result<(), CameraError> {
                write_reg(&mut self.bus, FIFO, FIFO_CLEAR)?;
                write_reg(&mut self.bus, FIFO, FIFO_WRPTR_RST | FIFO_RDPTR_RST)?;
                write_reg(&mut self.bus, FIFO, FIFO_START)
            }

            fn done(&mut self) -> Result<Option<u32>, CameraError> {
                if read_reg(&mut self.bus, TRIG, 1)? & CAP_DONE == 0 {
                    return Ok(None);
                }
                let mut len = 0u32;
                for (i, r) in FIFO_SIZE.iter().enumerate() {
                    let mut b = read_reg(&mut self.bus, *r, 1)?;
                    if i == 2 {
                        b &= 0x7F;
                    }
                    len |= u32::from(b) << (8 * i);
                }
                Ok(Some(len & MAX_FIFO))
            }

            fn rewind(&mut self) -> Result<bool, CameraError> {
                write_reg(&mut self.bus, FIFO, FIFO_RDPTR_RST)?;
                Ok(true)
            }

            fn read(&mut self, out: &mut [u8]) -> Result<usize, CameraError> {
                if out.is_empty() {
                    return Ok(0);
                }
                self.bus.select();
                let mut cmd = [BURST];
                let mut r = self.bus.transfer(&mut cmd);
                if r.is_ok() {
                    out.fill(0);
                    r = self.bus.transfer(out);
                }
                self.bus.deselect();
                r.map_err(CameraError::from)?;
                Ok(out.len())
            }

            fn sleep(&mut self) {
                let _ = write_reg(
                    &mut self.bus,
                    GPIO,
                    GPIO_PWDN | GPIO_PWREN | GPIO_RESET_RELEASED,
                );
                self.bus.deselect();
            }

            fn power_control(&self) -> PowerControl {
                PowerControl::SensorStandby
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::arducam::{SpiBus, mega::Mega, mini};
    use super::*;
    use rhizo_mqtt_contract::payload::CameraSettings;
    use rhizo_policy::camera::DAY_MS;

    /// A fake Arducam Mega: a register file, a frame, and a capture that
    /// completes after a number of polls.
    struct FakeMega {
        regs: [u8; 128],
        frame: Vec<u8>,
        pos: usize,
        selected: bool,
        cmd: Option<u8>,
        pending: Vec<u8>,
        polls_left: u32,
        triggered: bool,
        hang: bool,
        dummy_due: bool,
    }

    impl FakeMega {
        fn new(frame: Vec<u8>) -> Self {
            let mut regs = [0u8; 128];
            regs[0x40] = 0x81;
            regs[0x44] = 0x02;
            Self {
                regs,
                frame,
                pos: 0,
                selected: false,
                cmd: None,
                pending: Vec::new(),
                polls_left: 2,
                triggered: false,
                hang: false,
                dummy_due: false,
            }
        }
    }

    impl SpiBus for &mut FakeMega {
        fn select(&mut self) {
            self.selected = true;
            self.cmd = None;
        }
        fn deselect(&mut self) {
            self.selected = false;
        }
        fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError> {
            assert!(self.selected, "transfer without chip select");
            for b in buf.iter_mut() {
                let out = match self.cmd {
                    None => {
                        let c = *b;
                        self.cmd = Some(c);
                        if c == 0x3C {
                            self.dummy_due = self.pos == 0;
                        } else if c & 0x80 == 0 {
                            let reg = c & 0x7F;
                            let mut v = self.regs[usize::from(reg)];
                            if reg == 0x44 && self.triggered && !self.hang {
                                if self.polls_left == 0 {
                                    v |= 0x04;
                                } else {
                                    self.polls_left -= 1;
                                }
                            }
                            if (0x45..=0x47).contains(&reg) {
                                v = (self.frame.len() >> (8 * (reg - 0x45))) as u8;
                            }
                            self.pending = vec![0, v];
                        }
                        0
                    }
                    Some(0x3C) => {
                        if self.dummy_due {
                            self.dummy_due = false;
                            0xEE
                        } else {
                            let v = self.frame.get(self.pos).copied().unwrap_or(0);
                            self.pos += 1;
                            v
                        }
                    }
                    Some(c) if c & 0x80 != 0 => {
                        let reg = c & 0x7F;
                        self.regs[usize::from(reg)] = *b;
                        if reg == 0x04 && *b == 0x02 {
                            self.triggered = true;
                            self.pos = 0;
                        }
                        0
                    }
                    Some(_) => {
                        if self.pending.is_empty() {
                            0
                        } else {
                            self.pending.remove(0)
                        }
                    }
                };
                *b = out;
            }
            Ok(())
        }
        fn delay_ms(&mut self, _ms: u32) {}
    }

    fn jpeg(n: usize) -> Vec<u8> {
        let mut v: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
        v[0] = 0xFF;
        v[1] = 0xD8;
        v
    }

    fn ctx(mono: u64) -> Context {
        Context {
            enabled: true,
            wall_ms: Some(20_000 * DAY_MS),
            mono_ms: mono,
            ..Context::default()
        }
    }

    const PROV: CameraProvision = CameraProvision {
        kind: CameraKind::ArducamMega,
        vflip: false,
        hmirror: false,
    };

    #[test]
    fn a_mega_picture_streams_in_chunks_without_holding_the_frame() {
        let frame = jpeg(5000);
        let mut fake = FakeMega::new(frame.clone());
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        svc.begin(&Ledger::default(), &ctx(0), false, &settings)
            .unwrap();
        assert_eq!(svc.identity().unwrap().model, "arducam-mega-5mp");
        assert_eq!(svc.poll(10), Step::Waiting);
        assert_eq!(svc.poll(20), Step::Waiting);
        let Step::Ready(f) = svc.poll(30) else {
            panic!("ready")
        };
        assert_eq!(f.bytes, 5000);
        assert_eq!(f.sha256, None, "the Mega cannot read a frame twice");
        let mut got = Vec::new();
        let mut chunk = [0u8; 512];
        loop {
            let n = svc.read_chunk(&mut chunk, 40).unwrap();
            if n == 0 {
                break;
            }
            got.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(got, frame, "the leading dummy byte is dropped once");
        svc.stored();
        assert!(!svc.busy());
        assert_eq!(fake.regs[0x28], 1, "asleep after the picture");
    }

    #[test]
    fn a_camera_that_never_finishes_times_out_and_backs_off() {
        let mut fake = FakeMega::new(jpeg(100));
        fake.hang = true;
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        svc.begin(&Ledger::default(), &ctx(0), false, &settings)
            .unwrap();
        assert_eq!(svc.poll(CAPTURE_DEADLINE_MS - 1), Step::Waiting);
        assert_eq!(
            svc.poll(CAPTURE_DEADLINE_MS),
            Step::Failed(CameraError::Timeout)
        );
        assert_eq!(svc.health.failures_in_row, 1);
        assert_eq!(
            svc.begin(
                &Ledger::default(),
                &ctx(CAPTURE_DEADLINE_MS + 1),
                false,
                &settings
            ),
            Err(Begin::Refused(Refusal::Faulted))
        );
    }

    #[test]
    fn a_missing_camera_fails_the_attempt_and_stays_asleep() {
        let mut fake = FakeMega::new(jpeg(100));
        fake.regs[0x40] = 0x00;
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        assert_eq!(
            svc.begin(&Ledger::default(), &ctx(0), false, &settings),
            Err(Begin::Camera(CameraError::UnknownModel))
        );
        assert!(!svc.busy());
    }

    #[test]
    fn a_frame_that_is_not_a_jpeg_is_refused_before_upload() {
        let mut frame = jpeg(300);
        frame[0] = 0x00;
        let mut fake = FakeMega::new(frame);
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        svc.begin(&Ledger::default(), &ctx(0), false, &settings)
            .unwrap();
        while svc.poll(1) == Step::Waiting {}
        let mut chunk = [0u8; 64];
        assert_eq!(svc.read_chunk(&mut chunk, 2), Err(CameraError::NotJpeg));
        assert!(!svc.busy());
    }

    #[test]
    fn watering_and_switching_off_stop_a_picture_before_it_starts() {
        let mut fake = FakeMega::new(jpeg(100));
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        let mut c = ctx(0);
        c.dose_active = true;
        assert_eq!(
            svc.begin(&Ledger::default(), &c, false, &settings),
            Err(Begin::Refused(Refusal::Watering))
        );
        let mut c = ctx(0);
        c.enabled = false;
        assert_eq!(
            svc.begin(&Ledger::default(), &c, true, &settings),
            Err(Begin::Refused(Refusal::Disabled))
        );
    }

    #[test]
    fn the_mega_refuses_a_flip_it_cannot_do() {
        let mut fake = FakeMega::new(jpeg(100));
        let mut svc = CameraService::new(Mega::new(&mut fake), PROV);
        let settings = CameraSettings {
            enabled: true,
            vflip: true,
            ..CameraSettings::default()
        };
        assert_eq!(
            svc.begin(&Ledger::default(), &ctx(0), false, &settings),
            Err(Begin::Camera(CameraError::Unsupported))
        );
    }

    /// The Mini is found and identified, but without licence-clean tables a
    /// picture is refused rather than taken with a guessed configuration.
    #[test]
    fn the_mini_without_tables_says_so() {
        struct Arduchip {
            test: u8,
            cmd: Option<u8>,
        }
        impl SpiBus for Arduchip {
            fn select(&mut self) {
                self.cmd = None;
            }
            fn deselect(&mut self) {}
            fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError> {
                for b in buf.iter_mut() {
                    match self.cmd {
                        None => {
                            self.cmd = Some(*b);
                            *b = 0;
                        }
                        Some(0x80) => {
                            self.test = *b;
                            *b = 0;
                        }
                        Some(0x00) => *b = self.test,
                        Some(_) => *b = 0,
                    }
                }
                Ok(())
            }
            fn delay_ms(&mut self, _: u32) {}
        }
        let mut sensor = crate::fakes::FakeI2c::default();
        sensor.reply(mini::SCCB, 0x0A, &[0x26]);
        sensor.reply(mini::SCCB, 0x0B, &[0x42]);
        let backend = mini::Mini::new(Arduchip { test: 0, cmd: None }, sensor, mini::NO_TABLES);
        let mut svc = CameraService::new(
            backend,
            CameraProvision {
                kind: CameraKind::ArducamMini2mpPlus,
                vflip: false,
                hmirror: false,
            },
        );
        assert_eq!(svc.check(0).unwrap().model, "ov2640");
        let settings = CameraSettings {
            enabled: true,
            ..CameraSettings::default()
        };
        assert_eq!(
            svc.begin(&Ledger::default(), &ctx(0), false, &settings),
            Err(Begin::Camera(CameraError::NotReady))
        );
    }
}
