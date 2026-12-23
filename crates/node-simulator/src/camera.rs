//! A simulated camera Component (PRD 200, F-200-21).
//!
//! The same decisions as a real Node, from the shared `rhizo_policy::camera`:
//! schedule slots once each, one 24-hour budget for scheduled and manual
//! pictures, nothing while a dose runs, back-off after failures. Pictures are
//! drawn here (a plant that grows with time), so no third-party photo is ever
//! used. Each one is announced on `camera/captured`; a grant is turned into an
//! upload job that the run loop performs over plain TCP, so the
//! `upload-interrupted` fault can cut a body in half.
//!
//! A card of [`CARD_CAPACITY`] pictures keeps what could not be uploaded; the
//! `camera-storage-full` fault makes it hold nothing, so a picture taken while
//! the Hub is away is lost and counted as missed.
use std::collections::VecDeque;
use std::sync::Arc;

use rhizo_mqtt_contract::payload::{
    CameraCapability, CameraCaptured, CameraCommand, CameraGrant, CameraSettings, CameraState,
    CameraStatus, CameraTransport, CaptureLight, CaptureTrigger, FrameSize, GrantResult,
    JpegSource, SensorId,
};
use rhizo_mqtt_contract::{CommandId, Topic, UtcMillis};
use rhizo_policy::camera::{
    CameraLimits, Context, Health, Ledger, SLOT_GRACE_MS, Scheduled, may_capture, scheduled,
};

use crate::envelope::Publication;
use crate::node::Node;

/// Pictures the simulated card holds.
pub const CARD_CAPACITY: usize = 8;
/// A notice without a grant is repeated after this long.
const REANNOUNCE_MS: u64 = 60_000;
/// Camera commands remembered for deduplication.
const SEEN_COMMANDS: usize = 32;

/// One picture on the card.
#[derive(Clone, Debug)]
pub struct Picture {
    capture_id: CommandId,
    taken_at_ms: i64,
    trigger: CaptureTrigger,
    command_id: Option<CommandId>,
    frame_size: FrameSize,
    jpeg: Arc<Vec<u8>>,
    sha256: String,
    announced_mono_ms: Option<u64>,
    uploading: bool,
}

/// An upload the run loop performs.
#[derive(Clone, Debug)]
pub struct UploadJob {
    /// Which picture.
    pub capture_id: CommandId,
    /// Grant URL.
    pub url: String,
    /// Bearer token.
    pub token: String,
    /// Body.
    pub jpeg: Arc<Vec<u8>>,
    /// Hash header.
    pub sha256: String,
    /// Send half the body and close (`upload-interrupted`).
    pub interrupt: bool,
}

/// How an upload ended.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum UploadOutcome {
    /// The HTTP status.
    Status(u16),
    /// No answer.
    Failed,
}

/// The camera's state.
#[derive(Debug)]
pub struct SimCamera {
    id: SensorId,
    settings: CameraSettings,
    applied_version: Option<u32>,
    refused: Option<String>,
    ledger: Ledger,
    health: Health,
    card: VecDeque<Picture>,
    jobs: Vec<UploadJob>,
    missed_today: u16,
    missed_day: i64,
    last_ok_ms: Option<i64>,
    last_error: Option<String>,
    seen: VecDeque<CommandId>,
    manual_due: Option<CommandId>,
}

impl SimCamera {
    /// A camera that takes no picture until the Hub's settings turn it on.
    #[must_use]
    pub fn new() -> Self {
        Self {
            id: SensorId::parse("camera-0").unwrap_or_else(|_| unreachable!()),
            settings: CameraSettings::default(),
            applied_version: None,
            refused: None,
            ledger: Ledger::default(),
            health: Health::default(),
            card: VecDeque::new(),
            jobs: Vec::new(),
            missed_today: 0,
            missed_day: 0,
            last_ok_ms: None,
            last_error: None,
            seen: VecDeque::new(),
            manual_due: None,
        }
    }

    /// The manifest entry.
    #[must_use]
    pub fn capability(&self, faulted: bool) -> CameraCapability {
        CameraCapability {
            camera_id: self.id.clone(),
            transport: CameraTransport::Simulated,
            model: (!faulted).then(|| "simulated".to_owned()),
            healthy: !faulted && !self.health.disabled,
            jpeg: JpegSource::Sensor,
            frame_sizes: vec![
                FrameSize::Vga,
                FrameSize::Svga,
                FrameSize::Hd,
                FrameSize::Uxga,
            ],
            default_frame_size: FrameSize::Svga,
            controls: vec!["quality".into(), "vflip".into(), "hmirror".into()],
            storage: "sd".into(),
            max_jpeg_bytes: CameraCaptured::MAX_BYTES,
        }
    }

    /// The status block.
    #[must_use]
    pub fn status(&self, wall_ms: Option<i64>) -> CameraStatus {
        let state = if self.health.disabled {
            CameraState::Disabled
        } else if !self.settings.enabled {
            CameraState::Off
        } else if self.health.retry_at_mono_ms.is_some() {
            CameraState::Faulted
        } else if self.card.iter().any(|p| p.uploading) {
            CameraState::Uploading
        } else {
            CameraState::Ready
        };
        CameraStatus {
            camera_id: self.id.clone(),
            state,
            applied_config_version: self.applied_version,
            settings_refused: self.refused.clone(),
            last_ok_ms: self.last_ok_ms.map(UtcMillis),
            last_error: self.last_error.clone(),
            failures_in_row: self.health.failures_in_row,
            missed_today: self.missed_today,
            taken_24h: wall_ms.map_or(0, |w| self.ledger.taken_24h(w)),
            buffered: u16::try_from(self.card.len()).unwrap_or(u16::MAX),
        }
    }

    /// Applies settings from `node.config`, or reports why not.
    pub fn configure(&mut self, settings: CameraSettings, version: u32) {
        match settings.validate() {
            Ok(()) => {
                if settings.enabled && !self.settings.enabled {
                    self.health.reset();
                }
                self.settings = settings;
                self.applied_version = Some(version);
                self.refused = None;
                if !self.settings.enabled {
                    // The owner switched cameras off: nothing waits on the card.
                    self.card.clear();
                    self.jobs.clear();
                }
            }
            Err(e) => self.refused = Some(format!("{e:?}")),
        }
    }

    /// The upload jobs since the last call.
    pub fn take_jobs(&mut self) -> Vec<UploadJob> {
        std::mem::take(&mut self.jobs)
    }
}

impl Default for SimCamera {
    fn default() -> Self {
        Self::new()
    }
}

/// Draws a JPEG of a plant whose size follows the day number, so a timelapse
/// shows growth. Deterministic for a given time.
#[must_use]
pub fn draw(at_ms: i64, frame: FrameSize) -> Vec<u8> {
    let (w, h) = frame.pixels();
    let (w, h) = (u32::from(w).min(800), u32::from(h).min(600));
    let days = (at_ms / 86_400_000).rem_euclid(365) as f32;
    let hour = (at_ms / 3_600_000).rem_euclid(24) as f32;
    let light = 0.55 + 0.45 * ((hour - 6.0) / 12.0 * std::f32::consts::PI).sin().max(0.0);
    let radius = 40.0 + days.min(120.0) * 1.2;
    let img = image::RgbImage::from_fn(w, h, |x, y| {
        let (fx, fy) = (x as f32, y as f32);
        let cx = w as f32 / 2.0;
        let pot_top = h as f32 * 0.72;
        let px = |r: f32, g: f32, b: f32| {
            image::Rgb([(r * light) as u8, (g * light) as u8, (b * light) as u8])
        };
        if fy > pot_top && (fx - cx).abs() < w as f32 * 0.18 {
            return px(150.0, 82.0, 45.0);
        }
        let leaf = |ax: f32, ay: f32, r: f32| {
            let dx = (fx - ax) / r;
            let dy = (fy - ay) / (r * 0.55);
            dx * dx + dy * dy < 1.0
        };
        let base = pot_top - 10.0;
        if leaf(cx - radius * 0.6, base - radius * 0.5, radius * 0.7)
            || leaf(cx + radius * 0.6, base - radius * 0.7, radius * 0.7)
            || leaf(cx, base - radius * 1.2, radius * 0.6)
        {
            return px(60.0, 150.0 + (fy % 7.0) * 3.0, 70.0);
        }
        if (fx - cx).abs() < 3.0 && fy > base - radius * 1.2 && fy < pot_top {
            return px(70.0, 120.0, 60.0);
        }
        px(225.0, 228.0, 220.0)
    });
    let mut out = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 80);
    if encoder.encode_image(&img).is_err() {
        return Vec::new();
    }
    out
}

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

impl Node {
    /// Whether a dose is running or pending, for the camera's policy.
    fn camera_context(&mut self) -> Context {
        let dose_active = self.dose_in_progress();
        Context {
            enabled: self.camera.as_ref().is_some_and(|c| c.settings.enabled),
            wall_ms: self.wall_now().map(|w| w.0),
            mono_ms: self.monotonic_ms(),
            dose_active,
            dose_ended_mono_ms: self.dose_ended_mono_ms(),
        }
    }

    /// Advances the camera: scheduled pictures, a pending manual picture,
    /// and notices for pictures on the card.
    pub(crate) fn step_camera(&mut self) -> Vec<Publication> {
        if self.camera.is_none() {
            return Vec::new();
        }
        let ctx = self.camera_context();
        if let Some(wall) = ctx.wall_ms {
            let day = wall.div_euclid(rhizo_policy::camera::DAY_MS);
            let slots = {
                let Some(cam) = self.camera.as_mut() else {
                    return Vec::new();
                };
                if cam.missed_day != day {
                    cam.missed_day = day;
                    cam.missed_today = 0;
                }
                cam.settings.schedule_utc_minutes
            };
            if ctx.enabled {
                let decision = self
                    .camera
                    .as_ref()
                    .map(|c| scheduled(slots.as_slice(), &c.ledger, wall));
                match decision {
                    Some(Scheduled::Due(slot)) => {
                        // Watering first: a slot during a dose waits within
                        // its grace time, then counts as missed.
                        if self
                            .take_picture(&ctx, CaptureTrigger::Schedule, None)
                            .is_ok()
                        {
                            if let Some(c) = self.camera.as_mut() {
                                c.ledger.mark_slot(slot);
                            }
                        } else if wall - slot.at_ms() >= SLOT_GRACE_MS - 60_000
                            && let Some(c) = self.camera.as_mut()
                        {
                            c.ledger.mark_slot(slot);
                            c.missed_today = c.missed_today.saturating_add(1);
                        }
                    }
                    Some(Scheduled::Missed(slot)) => {
                        if let Some(c) = self.camera.as_mut() {
                            c.ledger.mark_slot(slot);
                            c.missed_today = c.missed_today.saturating_add(1);
                        }
                    }
                    _ => {}
                }
            }
            let manual = self.camera.as_mut().and_then(|c| c.manual_due.take());
            if let Some(command) = manual {
                let _ = self.take_picture(&ctx, CaptureTrigger::Manual, Some(command));
            }
        }
        self.announce_pictures()
    }

    fn take_picture(
        &mut self,
        ctx: &Context,
        trigger: CaptureTrigger,
        command_id: Option<CommandId>,
    ) -> Result<(), rhizo_policy::camera::Refusal> {
        let fault = self.fault_on("camera-fault");
        let storage_full = self.fault_on("camera-storage-full");
        let connected = self.is_connected();
        let id = CommandId::from_uuid(self.new_uuid());
        let Some(cam) = self.camera.as_mut() else {
            return Ok(());
        };
        let limits = CameraLimits::DEFAULT;
        if let Err(r) = may_capture(
            &limits,
            &cam.ledger,
            &cam.health,
            ctx,
            trigger == CaptureTrigger::Manual,
        ) {
            cam.last_error = Some(r.as_str().to_owned());
            tracing::info!(reason = r.as_str(), "camera picture refused");
            return Err(r);
        }
        let Some(wall) = ctx.wall_ms else {
            return Err(rhizo_policy::camera::Refusal::NoClock);
        };
        if fault {
            cam.health.failed(&limits, ctx.mono_ms);
            cam.last_error = Some("camera_timeout".into());
            tracing::warn!("camera-fault: the capture failed");
            return Ok(());
        }
        let frame_size = cam.settings.frame_size.unwrap_or(FrameSize::Svga);
        let jpeg = draw(wall, frame_size);
        if jpeg.is_empty() {
            cam.health.failed(&limits, ctx.mono_ms);
            cam.last_error = Some("not_jpeg".into());
            return Ok(());
        }
        cam.ledger
            .record(wall, trigger == CaptureTrigger::Manual, None);
        let capacity = if storage_full { 0 } else { CARD_CAPACITY };
        if !connected && cam.card.len() >= capacity {
            if capacity == 0 {
                cam.missed_today = cam.missed_today.saturating_add(1);
                cam.last_error = Some("card_full".into());
                tracing::warn!("camera: the card is full; the picture is lost");
                return Ok(());
            }
            cam.card.pop_front();
        }
        let sha256 = sha256_hex(&jpeg);
        cam.card.push_back(Picture {
            capture_id: id,
            taken_at_ms: wall,
            trigger,
            command_id,
            frame_size,
            jpeg: Arc::new(jpeg),
            sha256,
            announced_mono_ms: None,
            uploading: false,
        });
        tracing::info!(?trigger, "camera picture taken");
        Ok(())
    }

    fn announce_pictures(&mut self) -> Vec<Publication> {
        if !self.is_connected() {
            return Vec::new();
        }
        let mono = self.monotonic_ms();
        let lights_on = self.lights_on();
        let light = self.light_readings();
        let notices: Vec<CameraCaptured> = match self.camera.as_mut() {
            None => return Vec::new(),
            Some(cam) => cam
                .card
                .iter_mut()
                .filter(|p| {
                    !p.uploading
                        && p.announced_mono_ms
                            .is_none_or(|at| mono.saturating_sub(at) >= REANNOUNCE_MS)
                })
                .map(|p| {
                    let retry = p.announced_mono_ms.is_some();
                    p.announced_mono_ms = Some(mono);
                    CameraCaptured {
                        capture_id: p.capture_id,
                        camera_id: cam.id.clone(),
                        taken_at_ms: UtcMillis(p.taken_at_ms),
                        trigger: if retry {
                            CaptureTrigger::Retry
                        } else {
                            p.trigger
                        },
                        command_id: p.command_id,
                        bytes: u32::try_from(p.jpeg.len()).unwrap_or(u32::MAX),
                        sha256: Some(p.sha256.clone()),
                        frame_size: p.frame_size,
                        lights_on: lights_on.clone(),
                        light: light.clone(),
                    }
                })
                .collect(),
        };
        notices
            .into_iter()
            .filter_map(|n| self.seal_now(Topic::CameraCaptured(self.node_id().clone()), n))
            .collect()
    }

    /// Handles `commands/camera`. A command never starts a picture during a
    /// dose, without a clock or after its expiry, and is applied once.
    pub(crate) fn on_camera_command(&mut self, payload: &[u8]) -> Vec<Publication> {
        let Some(envelope) = self.decode_command::<CameraCommand>(payload, "command.camera") else {
            return Vec::new();
        };
        let command = envelope.data;
        if command.validate().is_err() {
            tracing::warn!("camera command refused: malformed");
            return Vec::new();
        }
        let Some(now) = self.wall_now() else {
            tracing::warn!("camera command refused: clock not synchronised");
            return Vec::new();
        };
        if command.expires_at_ms <= now || command.issued_at_ms.0 > now.0 + 60_000 {
            tracing::warn!("camera command refused: expired or from the future");
            return Vec::new();
        }
        let Some(cam) = self.camera.as_mut() else {
            return Vec::new();
        };
        if cam.id != command.camera_id || cam.seen.contains(&command.command_id) {
            return Vec::new();
        }
        if cam.seen.len() >= SEEN_COMMANDS {
            cam.seen.pop_front();
        }
        cam.seen.push_back(command.command_id);
        match command.action {
            rhizo_mqtt_contract::payload::CameraAction::Capture => {
                cam.manual_due = Some(command.command_id);
            }
            rhizo_mqtt_contract::payload::CameraAction::Check => {
                if !self.fault_on("camera-fault")
                    && let Some(cam) = self.camera.as_mut()
                {
                    cam.health.succeeded();
                    cam.last_error = None;
                }
            }
        }
        Vec::new()
    }

    /// Handles `camera/grant`.
    pub(crate) fn on_camera_grant(&mut self, payload: &[u8]) -> Vec<Publication> {
        let Some(envelope) = self.decode::<CameraGrant>(payload, "camera.grant") else {
            return Vec::new();
        };
        let grant = envelope.data;
        let interrupt = self.fault_on("upload-interrupted");
        let Some(cam) = self.camera.as_mut() else {
            return Vec::new();
        };
        let Some(index) = cam
            .card
            .iter()
            .position(|p| p.capture_id == grant.capture_id)
        else {
            return Vec::new();
        };
        match grant.result {
            GrantResult::Granted => {
                let (Some(url), Some(token)) = (grant.url, grant.token) else {
                    return Vec::new();
                };
                if cam.card[index].uploading {
                    return Vec::new(); // a repeated grant
                }
                cam.card[index].uploading = true;
                let p = &cam.card[index];
                cam.jobs.push(UploadJob {
                    capture_id: p.capture_id,
                    url,
                    token,
                    jpeg: Arc::clone(&p.jpeg),
                    sha256: p.sha256.clone(),
                    interrupt,
                });
            }
            result if result.drop_copy() => {
                cam.card.remove(index);
                if result == GrantResult::RefusedDisabled {
                    cam.last_error = Some("refused_disabled".into());
                }
            }
            result => {
                // Quota or rate: keep it and ask again later.
                cam.last_error = Some(format!("{result:?}").to_lowercase());
            }
        }
        Vec::new()
    }

    /// The upload jobs since the last call.
    pub fn take_camera_uploads(&mut self) -> Vec<UploadJob> {
        self.camera
            .as_mut()
            .map(SimCamera::take_jobs)
            .unwrap_or_default()
    }

    /// The run loop reports how an upload ended.
    pub fn camera_upload_done(&mut self, capture_id: CommandId, outcome: UploadOutcome) {
        let wall = self.wall_now().map(|w| w.0);
        let mono = self.monotonic_ms();
        let Some(cam) = self.camera.as_mut() else {
            return;
        };
        let Some(index) = cam.card.iter().position(|p| p.capture_id == capture_id) else {
            return;
        };
        match outcome {
            UploadOutcome::Status(200 | 201) => {
                cam.card.remove(index);
                cam.health.succeeded();
                cam.last_ok_ms = wall;
                cam.last_error = None;
            }
            UploadOutcome::Status(409 | 413 | 415 | 422) => {
                cam.card.remove(index);
                cam.last_error = Some("upload_refused".into());
            }
            other => {
                let p = &mut cam.card[index];
                p.uploading = false;
                p.announced_mono_ms = Some(mono);
                cam.last_error = Some(format!("upload_failed {other:?}"));
                tracing::warn!(?other, "camera upload failed; it will be announced again");
            }
        }
    }

    /// Handles `camera/config`: applies settings newer than the ones held,
    /// or reports why not in the status.
    pub(crate) fn on_camera_config(&mut self, payload: &[u8]) -> Vec<Publication> {
        let Some(envelope) =
            self.decode::<rhizo_mqtt_contract::payload::CameraConfig>(payload, "camera.config")
        else {
            return Vec::new();
        };
        let config = envelope.data;
        let Some(cam) = self.camera.as_mut() else {
            return Vec::new();
        };
        if config.camera_id != cam.id
            || cam
                .applied_version
                .is_some_and(|v| config.config_version <= v)
        {
            return Vec::new();
        }
        cam.configure(config.settings, config.config_version);
        // Report the applied version, or the refusal, at once.
        if !self.is_connected() {
            return Vec::new();
        }
        self.status_publication(rhizo_mqtt_contract::payload::NodeStatusValue::Online, None)
            .map(|p| vec![p])
            .unwrap_or_default()
    }

    /// Light channels on now.
    fn lights_on(&self) -> Vec<SensorId> {
        self.lit_channels()
            .into_iter()
            .filter_map(|c| SensorId::parse(&c).ok())
            .collect()
    }

    /// The latest light readings with their own times.
    fn light_readings(&self) -> Vec<CaptureLight> {
        self.recent_light()
    }
}

/// Performs one upload with a plain HTTP/1.1 PUT. Only `http://` is used: the
/// simulator talks to a Hub on a trusted test network.
pub async fn upload(job: UploadJob) -> UploadOutcome {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let Some(rest) = job.url.strip_prefix("http://") else {
        return UploadOutcome::Failed;
    };
    let (authority, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let path = if path.is_empty() { "/" } else { path };
    let Ok(mut stream) = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::TcpStream::connect(authority),
    )
    .await
    .unwrap_or_else(|_| Err(std::io::Error::other("timeout"))) else {
        return UploadOutcome::Failed;
    };
    let head = format!(
        "PUT {path} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {}\r\nContent-Type: image/jpeg\r\nContent-Length: {}\r\nX-Rhizo-Sha256: {}\r\nConnection: close\r\n\r\n",
        job.token,
        job.jpeg.len(),
        job.sha256
    );
    let body: &[u8] = if job.interrupt {
        &job.jpeg[..job.jpeg.len() / 2]
    } else {
        &job.jpeg
    };
    if stream.write_all(head.as_bytes()).await.is_err() {
        return UploadOutcome::Failed;
    }
    for chunk in body.chunks(1024) {
        if stream.write_all(chunk).await.is_err() {
            return UploadOutcome::Failed;
        }
    }
    if job.interrupt {
        tracing::warn!("upload-interrupted: the body was cut in half");
        let _ = stream.shutdown().await;
        return UploadOutcome::Failed;
    }
    let mut response = Vec::new();
    let read = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        let mut buf = [0u8; 512];
        while !response.windows(2).any(|w| w == b"\r\n") {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => response.extend_from_slice(&buf[..n]),
            }
        }
    })
    .await;
    if read.is_err() {
        return UploadOutcome::Failed;
    }
    let line = String::from_utf8_lossy(&response);
    line.split(' ')
        .nth(1)
        .and_then(|s| s.parse().ok())
        .map_or(UploadOutcome::Failed, UploadOutcome::Status)
}
