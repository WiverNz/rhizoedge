//! The camera Component's whole flow on a Node, without I/O (PRD 200,
//! ADR-031 §5 to §7): settings, schedule, commands, the capture notice, the
//! grant and the upload. Every firmware family runs this same machine and
//! only moves the bytes it asks for:
//!
//! - [`Action::Publish`]: send the notice on `camera/captured`.
//! - [`Action::Connect`], [`Action::Send`], [`Action::Receive`]: one HTTP PUT
//!   over the platform's own TCP socket, the body read from the camera in
//!   chunks of [`CHUNK`] bytes, never held whole.
//!
//! The platform calls [`CameraTask::step`] often (every 100 ms is plenty) on
//! the camera's own task or core, and feeds back what happened. Nothing here
//! waits, so a slow camera or network never holds the pump guard, the main
//! loop or telemetry.
//!
//! **Lost frames.** A camera that can read a frame twice is retried from its
//! own frame memory. One that cannot (the Arducam Mega) loses the frame when
//! its upload fails; the next scheduled or manual picture is taken anew. A
//! frame is given up after [`MAX_ANNOUNCES`] notices without a grant.
use crate::camera::{Begin, CameraBackend, CameraError, CameraService, Frame, Step};
use crate::http::{self, Target};
#[allow(unused_imports)]
use crate::prelude::*;
use rhizo_mqtt_contract::payload::{
    CameraAction, CameraCapability, CameraCaptured, CameraCommand, CameraConfig, CameraGrant,
    CameraSettings, CameraState, CameraStatus, CameraTransport, CaptureLight, CaptureTrigger,
    GrantResult, SensorId,
};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use rhizo_policy::camera::{Context, Ledger, Scheduled, SlotKey, scheduled};

/// Upload chunk size.
pub const CHUNK: usize = 1024;
/// A notice without a grant is repeated after this long.
pub const REANNOUNCE_MS: u64 = 60_000;
/// Notices for one frame before it is given up.
pub const MAX_ANNOUNCES: u8 = 5;
/// Longest an upload may take from connect to answer.
pub const UPLOAD_DEADLINE_MS: u64 = 30_000;
/// Camera commands remembered for deduplication.
const SEEN: usize = 16;

/// What the platform knows at a step.
#[derive(Clone, Debug, Default)]
pub struct Tick {
    /// Monotonic time.
    pub mono_ms: u64,
    /// Synchronised wall time.
    pub wall_ms: Option<i64>,
    /// A dose runs or a pump command is pending.
    pub dose_active: bool,
    /// When the last dose ended, monotonic.
    pub dose_ended_mono_ms: Option<u64>,
    /// The broker is connected.
    pub connected: bool,
    /// 16 fresh random bytes for a Capture ID.
    pub random: [u8; 16],
    /// Lights on now.
    pub lights_on: Vec<SensorId>,
    /// The latest light readings with their own times.
    pub light: Vec<CaptureLight>,
}

/// What the platform must do next.
#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    /// Nothing.
    None,
    /// Publish this on `camera/captured`.
    Publish(Box<CameraCaptured>),
    /// Open a TCP connection; answer with [`CameraTask::connected`].
    Connect(Target),
    /// Write these bytes; answer with [`CameraTask::sent`].
    Send(Vec<u8>),
    /// Read the response's first line; answer with [`CameraTask::response`].
    Receive,
    /// Close the connection.
    Close,
    /// The ledger changed: persist it (once per picture).
    PersistLedger,
}

#[derive(Clone, Debug, PartialEq)]
enum Phase {
    Idle,
    Exposing {
        trigger: CaptureTrigger,
        command: Option<CommandId>,
        slot: Option<SlotKey>,
        taken_at: i64,
    },
    Announced {
        frame: Frame,
        notice: Box<CameraCaptured>,
        at_mono: u64,
        count: u8,
    },
    Connecting {
        notice: Box<CameraCaptured>,
        head: Vec<u8>,
        started: u64,
    },
    Streaming {
        notice: Box<CameraCaptured>,
        head: Option<Vec<u8>>,
        started: u64,
    },
    Waiting {
        notice: Box<CameraCaptured>,
        started: u64,
    },
}

/// The camera Component.
pub struct CameraTask<B: CameraBackend> {
    id: SensorId,
    transport: CameraTransport,
    service: CameraService<B>,
    settings: CameraSettings,
    applied_version: Option<u32>,
    refused: Option<String>,
    /// Persisted by the platform after [`Action::PersistLedger`].
    pub ledger: Ledger,
    phase: Phase,
    manual: Option<CommandId>,
    seen: Vec<CommandId>,
    missed_today: u16,
    missed_day: i64,
    last_ok_ms: Option<i64>,
    last_error: Option<&'static str>,
    persist: bool,
    wall_ms: Option<i64>,
    pending_connect: Option<Target>,
}

impl<B: CameraBackend> CameraTask<B> {
    /// A task for a provisioned camera with the persisted ledger. It takes no
    /// picture until settings arrive and turn it on.
    pub fn new(
        id: SensorId,
        transport: CameraTransport,
        service: CameraService<B>,
        ledger: Ledger,
    ) -> Self {
        Self {
            id,
            transport,
            service,
            settings: CameraSettings::default(),
            applied_version: None,
            refused: None,
            ledger,
            phase: Phase::Idle,
            manual: None,
            seen: Vec::new(),
            missed_today: 0,
            missed_day: 0,
            last_ok_ms: None,
            last_error: None,
            persist: false,
            wall_ms: None,
            pending_connect: None,
        }
    }

    /// The Component id.
    pub fn id(&self) -> &SensorId {
        &self.id
    }

    /// `camera/config`. Older or repeated versions are ignored; settings
    /// outside the compiled limits are refused and reported, the old ones kept.
    pub fn on_config(&mut self, config: &CameraConfig) {
        if config.camera_id != self.id
            || self
                .applied_version
                .is_some_and(|v| config.config_version <= v)
        {
            return;
        }
        match config.settings.validate() {
            Ok(()) => {
                if config.settings.enabled && !self.settings.enabled {
                    self.service.health.reset();
                }
                self.settings = config.settings;
                self.refused = None;
                if !self.settings.enabled {
                    self.drop_frame();
                }
            }
            Err(e) => self.refused = Some(format!("{e:?}")),
        }
        self.applied_version = Some(config.config_version);
    }

    /// `commands/camera`. Refused without a clock, after expiry, from the
    /// future, repeated, or for another camera.
    pub fn on_command(&mut self, command: &CameraCommand, wall_ms: Option<i64>, mono_ms: u64) {
        let Some(wall) = wall_ms else {
            return;
        };
        if command.camera_id != self.id
            || command.validate().is_err()
            || command.expires_at_ms.0 <= wall
            || command.issued_at_ms.0 > wall + 60_000
            || self.seen.contains(&command.command_id)
        {
            return;
        }
        if self.seen.len() >= SEEN {
            self.seen.remove(0);
        }
        self.seen.push(command.command_id);
        match command.action {
            CameraAction::Capture => self.manual = Some(command.command_id),
            CameraAction::Check => {
                if matches!(self.phase, Phase::Idle) {
                    let r = self.service.check(mono_ms);
                    self.last_error = r.err().map(CameraError::as_str);
                }
            }
        }
    }

    /// `camera/grant` for the frame being announced.
    pub fn on_grant(&mut self, grant: &CameraGrant) {
        let Phase::Announced { notice, .. } = &self.phase else {
            return;
        };
        if notice.capture_id != grant.capture_id {
            return;
        }
        let notice = notice.clone();
        match grant.result {
            GrantResult::Granted => {
                let target = grant.url.as_deref().and_then(http::parse_url);
                let head = target
                    .as_ref()
                    .zip(grant.token.as_deref())
                    .and_then(|(t, token)| {
                        http::put_head(t, token, notice.bytes, notice.sha256.as_deref())
                    });
                match (target, head) {
                    (Some(target), Some(head)) => {
                        self.phase = Phase::Connecting {
                            notice,
                            head: head.into_bytes(),
                            started: 0,
                        };
                        self.pending_connect = Some(target);
                    }
                    _ => self.give_up("bad_grant", false, 0),
                }
            }
            r if r.drop_copy() => {
                self.last_error = Some(match r {
                    GrantResult::RefusedDisabled => "refused_disabled",
                    GrantResult::Duplicate => "duplicate",
                    _ => "refused_invalid",
                });
                self.drop_frame();
            }
            // Quota or rate: keep the frame and ask again later.
            _ => self.last_error = Some("refused_try_later"),
        }
    }

    fn drop_frame(&mut self) {
        if !matches!(self.phase, Phase::Idle) {
            self.service.stop();
        }
        self.phase = Phase::Idle;
    }

    fn give_up(&mut self, why: &'static str, camera_fault: bool, mono_ms: u64) {
        self.last_error = Some(why);
        self.service
            .abandon(CameraError::Bus, camera_fault, mono_ms);
        self.phase = Phase::Idle;
    }

    /// The TCP connection opened or failed.
    pub fn connected(&mut self, ok: bool, mono_ms: u64) {
        if let Phase::Connecting { notice, head, .. } = &self.phase {
            if ok {
                self.phase = Phase::Streaming {
                    notice: notice.clone(),
                    head: Some(head.clone()),
                    started: mono_ms,
                };
            } else {
                self.retry_or_drop(notice.clone(), mono_ms, "hub_unreachable");
            }
        }
    }

    /// The last [`Action::Send`] was written, or failed.
    pub fn sent(&mut self, ok: bool, mono_ms: u64) {
        if !ok && let Phase::Streaming { notice, .. } = &self.phase {
            self.retry_or_drop(notice.clone(), mono_ms, "upload_failed");
        }
    }

    /// The status of the response, or `None` when none came.
    pub fn response(&mut self, status: Option<u16>, mono_ms: u64) {
        let Phase::Waiting { notice, .. } = &self.phase else {
            return;
        };
        let notice = notice.clone();
        match status {
            Some(s) if http::stored(s) => {
                self.service.stored();
                self.last_ok_ms = self.wall_ms;
                self.last_error = None;
                self.phase = Phase::Idle;
            }
            // The Hub refused these bytes for good.
            Some(409 | 413 | 415 | 422) => self.give_up("upload_refused", false, mono_ms),
            _ => self.retry_or_drop(notice, mono_ms, "upload_failed"),
        }
    }

    /// After a failed upload: announce again if the frame can be read again,
    /// otherwise it is lost.
    fn retry_or_drop(&mut self, notice: Box<CameraCaptured>, mono_ms: u64, why: &'static str) {
        self.last_error = Some(why);
        match self.service.restart_stream() {
            Ok(true) => {
                let frame = Frame {
                    bytes: notice.bytes,
                    sha256: notice.sha256.clone(),
                };
                self.phase = Phase::Announced {
                    frame,
                    notice,
                    at_mono: mono_ms,
                    count: 1,
                };
            }
            _ => {
                self.service.abandon(CameraError::Bus, false, mono_ms);
                self.missed_today = self.missed_today.saturating_add(1);
                self.phase = Phase::Idle;
            }
        }
    }

    fn context(&self, t: &Tick) -> Context {
        Context {
            enabled: self.settings.enabled,
            wall_ms: t.wall_ms,
            mono_ms: t.mono_ms,
            dose_active: t.dose_active,
            dose_ended_mono_ms: t.dose_ended_mono_ms,
        }
    }

    /// Advances one step.
    pub fn step(&mut self, t: &Tick) -> Action {
        self.wall_ms = t.wall_ms;
        if let Some(target) = self.pending_connect.take() {
            return Action::Connect(target);
        }
        if core::mem::take(&mut self.persist) {
            return Action::PersistLedger;
        }
        if let Some(wall) = t.wall_ms {
            let day = wall.div_euclid(rhizo_policy::camera::DAY_MS);
            if day != self.missed_day {
                self.missed_day = day;
                self.missed_today = 0;
            }
        }
        // A dose starting while a picture is taken stops the picture.
        if t.dose_active && matches!(self.phase, Phase::Exposing { .. }) {
            self.service.stop();
            self.phase = Phase::Idle;
            self.last_error = Some("watering");
        }
        match core::mem::replace(&mut self.phase, Phase::Idle) {
            Phase::Idle => self.idle(t),
            Phase::Exposing {
                trigger,
                command,
                slot,
                taken_at,
            } => match self.service.poll(t.mono_ms) {
                Step::Waiting => {
                    self.phase = Phase::Exposing {
                        trigger,
                        command,
                        slot,
                        taken_at,
                    };
                    Action::None
                }
                Step::Ready(frame) => {
                    self.ledger
                        .record(taken_at, trigger == CaptureTrigger::Manual, slot);
                    self.persist = true;
                    let notice = Box::new(CameraCaptured {
                        capture_id: CommandId::from_uuid(
                            uuid::Builder::from_random_bytes(t.random).into_uuid(),
                        ),
                        camera_id: self.id.clone(),
                        taken_at_ms: UtcMillis(taken_at),
                        trigger,
                        command_id: command,
                        bytes: frame.bytes,
                        sha256: frame.sha256.clone(),
                        frame_size: self.settings.frame_size.unwrap_or(
                            self.service
                                .identity()
                                .map_or(rhizo_mqtt_contract::payload::FrameSize::Svga, |i| {
                                    i.default_frame_size
                                }),
                        ),
                        lights_on: t.lights_on.clone(),
                        light: t.light.clone(),
                    });
                    self.phase = Phase::Announced {
                        frame,
                        notice: notice.clone(),
                        at_mono: t.mono_ms,
                        count: 1,
                    };
                    if t.connected {
                        Action::Publish(notice)
                    } else {
                        Action::None
                    }
                }
                Step::Failed(e) => {
                    self.last_error = Some(e.as_str());
                    if let Some(slot) = slot {
                        self.ledger.mark_slot(slot);
                        self.persist = true;
                    }
                    Action::None
                }
                Step::Idle => Action::None,
            },
            Phase::Announced {
                frame,
                notice,
                at_mono,
                count,
            } => {
                if t.mono_ms.saturating_sub(at_mono) < REANNOUNCE_MS || !t.connected {
                    self.phase = Phase::Announced {
                        frame,
                        notice,
                        at_mono,
                        count,
                    };
                    return Action::None;
                }
                if count >= MAX_ANNOUNCES {
                    self.service.abandon(CameraError::Timeout, false, t.mono_ms);
                    self.missed_today = self.missed_today.saturating_add(1);
                    self.last_error = Some("no_grant");
                    return Action::None;
                }
                let mut again = notice.clone();
                again.trigger = CaptureTrigger::Retry;
                self.phase = Phase::Announced {
                    frame,
                    notice: again.clone(),
                    at_mono: t.mono_ms,
                    count: count + 1,
                };
                Action::Publish(again)
            }
            Phase::Connecting {
                notice,
                head,
                started,
            } => {
                // Waiting for `connected`; the deadline covers a stuck connect.
                let started = if started == 0 { t.mono_ms } else { started };
                if t.mono_ms.saturating_sub(started) > UPLOAD_DEADLINE_MS {
                    self.retry_or_drop(notice, t.mono_ms, "upload_timeout");
                    return Action::Close;
                }
                self.phase = Phase::Connecting {
                    notice,
                    head,
                    started,
                };
                Action::None
            }
            Phase::Streaming {
                notice,
                head,
                started,
            } => {
                if t.mono_ms.saturating_sub(started) > UPLOAD_DEADLINE_MS {
                    self.retry_or_drop(notice, t.mono_ms, "upload_timeout");
                    return Action::Close;
                }
                if let Some(head) = head {
                    self.phase = Phase::Streaming {
                        notice,
                        head: None,
                        started,
                    };
                    return Action::Send(head);
                }
                let mut buf = vec![0u8; CHUNK];
                match self.service.read_chunk(&mut buf, t.mono_ms) {
                    Ok(0) => {
                        self.phase = Phase::Waiting { notice, started };
                        Action::Receive
                    }
                    Ok(n) => {
                        buf.truncate(n);
                        self.phase = Phase::Streaming {
                            notice,
                            head: None,
                            started,
                        };
                        Action::Send(buf)
                    }
                    Err(e) => {
                        self.last_error = Some(e.as_str());
                        Action::Close
                    }
                }
            }
            Phase::Waiting { notice, started } => {
                if t.mono_ms.saturating_sub(started) > UPLOAD_DEADLINE_MS {
                    self.retry_or_drop(notice, t.mono_ms, "upload_timeout");
                    return Action::Close;
                }
                self.phase = Phase::Waiting { notice, started };
                Action::None
            }
        }
    }

    fn idle(&mut self, t: &Tick) -> Action {
        let ctx = self.context(t);
        let Some(wall) = t.wall_ms else {
            return Action::None;
        };
        if let Some(command) = self.manual.take() {
            return self.start(&ctx, CaptureTrigger::Manual, Some(command), None, wall);
        }
        if !self.settings.enabled {
            return Action::None;
        }
        match scheduled(
            self.settings.schedule_utc_minutes.as_slice(),
            &self.ledger,
            wall,
        ) {
            Scheduled::Due(slot) => {
                if t.dose_active
                    || t.dose_ended_mono_ms.is_some_and(|e| {
                        t.mono_ms.saturating_sub(e) < rhizo_policy::camera::DOSE_SETTLE_MS
                    })
                {
                    // Watering first: the slot waits within its grace time.
                    return Action::None;
                }
                self.start(&ctx, CaptureTrigger::Schedule, None, Some(slot), wall)
            }
            Scheduled::Missed(slot) => {
                self.ledger.mark_slot(slot);
                self.missed_today = self.missed_today.saturating_add(1);
                self.persist = true;
                Action::None
            }
            Scheduled::Nothing => Action::None,
        }
    }

    fn start(
        &mut self,
        ctx: &Context,
        trigger: CaptureTrigger,
        command: Option<CommandId>,
        slot: Option<SlotKey>,
        wall: i64,
    ) -> Action {
        match self.service.begin(
            &self.ledger,
            ctx,
            trigger == CaptureTrigger::Manual,
            &self.settings,
        ) {
            Ok(()) => {
                self.phase = Phase::Exposing {
                    trigger,
                    command,
                    slot,
                    taken_at: wall,
                };
            }
            Err(e) => {
                self.last_error = Some(e.as_str());
                if let (Some(slot), Begin::Camera(_) | Begin::Refused(_)) = (slot, e) {
                    // Watering waits above; anything else would repeat every
                    // step, so the slot counts as missed.
                    self.ledger.mark_slot(slot);
                    self.missed_today = self.missed_today.saturating_add(1);
                    self.persist = true;
                }
            }
        }
        Action::None
    }

    /// Wakes the camera, reads its model and puts it back to sleep, when no
    /// picture is in progress. For the start of the camera's task.
    pub fn check_now(&mut self, mono_ms: u64) -> bool {
        if !matches!(self.phase, Phase::Idle) {
            return false;
        }
        let r = self.service.check(mono_ms);
        self.last_error = r.err().map(CameraError::as_str);
        r.is_ok()
    }

    /// The manifest entry, once the camera answered.
    pub fn capability(&self) -> CameraCapability {
        let identity = self.service.identity();
        CameraCapability {
            camera_id: self.id.clone(),
            transport: self.transport,
            model: identity.map(|i| i.model.to_owned()),
            healthy: identity.is_some() && !self.service.health.disabled,
            jpeg: identity.map_or(rhizo_mqtt_contract::payload::JpegSource::Sensor, |i| i.jpeg),
            frame_sizes: identity.map(|i| i.frame_sizes.to_vec()).unwrap_or_default(),
            default_frame_size: identity
                .map_or(rhizo_mqtt_contract::payload::FrameSize::Svga, |i| {
                    i.default_frame_size
                }),
            controls: identity
                .map(|i| i.controls.iter().map(|c| (*c).to_owned()).collect())
                .unwrap_or_default(),
            storage: "none".into(),
            max_jpeg_bytes: identity.map_or(0, |i| i.max_bytes.min(CameraCaptured::MAX_BYTES)),
        }
    }

    /// The status block.
    pub fn status(&self, wall_ms: Option<i64>) -> CameraStatus {
        let state = if self.service.health.disabled {
            CameraState::Disabled
        } else if !self.settings.enabled {
            CameraState::Off
        } else {
            match self.phase {
                Phase::Exposing { .. } => CameraState::Capturing,
                Phase::Announced { .. }
                | Phase::Connecting { .. }
                | Phase::Streaming { .. }
                | Phase::Waiting { .. } => CameraState::Uploading,
                Phase::Idle if self.service.health.retry_at_mono_ms.is_some() => {
                    CameraState::Faulted
                }
                Phase::Idle => CameraState::Ready,
            }
        };
        CameraStatus {
            camera_id: self.id.clone(),
            state,
            applied_config_version: self.applied_version,
            settings_refused: self.refused.clone(),
            last_ok_ms: self.last_ok_ms.map(UtcMillis),
            last_error: self.last_error.map(str::to_owned),
            failures_in_row: self.service.health.failures_in_row,
            missed_today: self.missed_today,
            taken_24h: wall_ms.map_or(0, |w| self.ledger.taken_24h(w)),
            buffered: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::camera::{CameraProvision, CaptureSettings, Identity, PowerControl};
    use crate::resources::CameraKind;
    use rhizo_mqtt_contract::payload::{FrameSize, JpegSource, Slots};
    use rhizo_policy::camera::{DAY_MS, MINUTE_MS};

    struct MemCam {
        frame: Vec<u8>,
        pos: usize,
        polls: u32,
        rewind: bool,
        triggered: bool,
    }

    impl CameraBackend for MemCam {
        fn identify(&mut self) -> Result<Identity, CameraError> {
            Ok(Identity {
                model: "memory",
                jpeg: JpegSource::Sensor,
                frame_sizes: &[FrameSize::Svga],
                default_frame_size: FrameSize::Svga,
                controls: &[],
                max_bytes: 1 << 20,
            })
        }
        fn configure(&mut self, _: &CaptureSettings) -> Result<(), CameraError> {
            Ok(())
        }
        fn trigger(&mut self) -> Result<(), CameraError> {
            self.triggered = true;
            self.pos = 0;
            Ok(())
        }
        fn done(&mut self) -> Result<Option<u32>, CameraError> {
            if self.polls > 0 {
                self.polls -= 1;
                return Ok(None);
            }
            Ok(Some(self.frame.len() as u32))
        }
        fn rewind(&mut self) -> Result<bool, CameraError> {
            if self.rewind {
                self.pos = 0;
            }
            Ok(self.rewind)
        }
        fn read(&mut self, out: &mut [u8]) -> Result<usize, CameraError> {
            let n = out.len().min(self.frame.len() - self.pos);
            out[..n].copy_from_slice(&self.frame[self.pos..self.pos + n]);
            self.pos += n;
            Ok(n)
        }
        fn sleep(&mut self) {}
        fn power_control(&self) -> PowerControl {
            PowerControl::SensorStandby
        }
    }

    const T0: i64 = 20_000 * DAY_MS + 540 * MINUTE_MS; // 09:00 UTC

    fn task(rewind: bool) -> CameraTask<MemCam> {
        let mut frame: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
        frame[0] = 0xFF;
        frame[1] = 0xD8;
        let cam = MemCam {
            frame,
            pos: 0,
            polls: 1,
            rewind,
            triggered: false,
        };
        let svc = CameraService::new(
            cam,
            CameraProvision {
                kind: CameraKind::ArducamMega,
                vflip: false,
                hmirror: false,
            },
        );
        let mut t = CameraTask::new(
            SensorId::parse("camera-0").unwrap(),
            CameraTransport::SpiFifo,
            svc,
            Ledger::default(),
        );
        t.on_config(&CameraConfig {
            config_version: 1,
            camera_id: SensorId::parse("camera-0").unwrap(),
            settings: CameraSettings {
                enabled: true,
                schedule_utc_minutes: Slots::from_slice(&[540]).unwrap(),
                ..CameraSettings::default()
            },
        });
        t
    }

    fn tick(mono: u64, wall: i64) -> Tick {
        Tick {
            mono_ms: mono,
            wall_ms: Some(wall),
            connected: true,
            random: [7; 16],
            ..Tick::default()
        }
    }

    /// Runs until a notice is published.
    fn until_notice(t: &mut CameraTask<MemCam>, mono: &mut u64) -> Box<CameraCaptured> {
        for _ in 0..20 {
            *mono += 100;
            if let Action::Publish(n) = t.step(&tick(*mono, T0 + 1000)) {
                return n;
            }
        }
        panic!("no notice")
    }

    fn grant(n: &CameraCaptured, result: GrantResult) -> CameraGrant {
        CameraGrant {
            capture_id: n.capture_id,
            result,
            url: Some("http://hub:8091/ingest/v1/captures/x".into()),
            token: Some("tok".into()),
            expires_at_ms: None,
        }
    }

    #[test]
    fn a_scheduled_picture_is_announced_and_streamed_in_chunks() {
        let mut t = task(true);
        let mut mono = 0;
        let n = until_notice(&mut t, &mut mono);
        assert_eq!(n.trigger, CaptureTrigger::Schedule);
        assert_eq!(n.bytes, 3000);
        assert!(
            n.sha256.is_some(),
            "a camera that can rewind sends its hash"
        );
        assert_eq!(t.step(&tick(mono, T0)), Action::PersistLedger);
        t.on_grant(&grant(&n, GrantResult::Granted));
        assert!(
            matches!(t.step(&tick(mono, T0)), Action::Connect(ref target) if target.port == 8091)
        );
        t.connected(true, mono);
        let Action::Send(head) = t.step(&tick(mono, T0)) else {
            panic!("head")
        };
        assert!(
            String::from_utf8(head)
                .unwrap()
                .contains("Content-Length: 3000")
        );
        let mut body = Vec::new();
        loop {
            match t.step(&tick(mono, T0)) {
                Action::Send(b) => {
                    assert!(b.len() <= CHUNK);
                    body.extend(b);
                    t.sent(true, mono);
                }
                Action::Receive => break,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(body.len(), 3000);
        t.response(Some(201), mono);
        let s = t.status(Some(T0));
        assert_eq!(s.state, CameraState::Ready);
        assert_eq!(s.last_error, None);
        assert_eq!(s.taken_24h, 1);
        // The slot is done: nothing more today.
        for _ in 0..10 {
            mono += 100;
            assert_eq!(t.step(&tick(mono, T0 + 5_000)), Action::None);
        }
    }

    #[test]
    fn without_a_grant_the_notice_repeats_then_the_frame_is_given_up() {
        let mut t = task(true);
        let mut mono = 0;
        let first = until_notice(&mut t, &mut mono);
        let mut notices = 1;
        for _ in 0..(MAX_ANNOUNCES as u64 + 2) {
            mono += REANNOUNCE_MS;
            if let Action::Publish(n) = t.step(&tick(mono, T0 + 1000)) {
                assert_eq!(n.capture_id, first.capture_id);
                assert_eq!(n.trigger, CaptureTrigger::Retry);
                notices += 1;
            }
        }
        assert_eq!(notices, MAX_ANNOUNCES as u32);
        let s = t.status(Some(T0));
        assert_eq!(s.missed_today, 1);
        assert_eq!(s.last_error.as_deref(), Some("no_grant"));
    }

    #[test]
    fn a_failed_upload_is_retried_only_when_the_frame_can_be_read_again() {
        for rewind in [true, false] {
            let mut t = task(rewind);
            let mut mono = 0;
            let n = until_notice(&mut t, &mut mono);
            let _ = t.step(&tick(mono, T0));
            t.on_grant(&grant(&n, GrantResult::Granted));
            let _ = t.step(&tick(mono, T0));
            t.connected(false, mono);
            let s = t.status(Some(T0));
            if rewind {
                assert_eq!(s.state, CameraState::Uploading, "announced again");
                mono += REANNOUNCE_MS;
                assert!(matches!(t.step(&tick(mono, T0)), Action::Publish(_)));
            } else {
                assert_eq!(s.missed_today, 1, "the Mega cannot read the frame twice");
                assert_eq!(s.state, CameraState::Ready);
            }
        }
    }

    #[test]
    fn refusals_drop_or_keep_the_frame_and_switching_off_stops_everything() {
        let mut t = task(true);
        let mut mono = 0;
        let n = until_notice(&mut t, &mut mono);
        t.on_grant(&grant(&n, GrantResult::RefusedQuota));
        assert_eq!(
            t.status(Some(T0)).state,
            CameraState::Uploading,
            "kept for later"
        );
        t.on_grant(&grant(&n, GrantResult::RefusedDisabled));
        assert_eq!(
            t.status(Some(T0)).last_error.as_deref(),
            Some("refused_disabled")
        );
        t.on_config(&CameraConfig {
            config_version: 2,
            camera_id: SensorId::parse("camera-0").unwrap(),
            settings: CameraSettings::default(),
        });
        assert_eq!(t.status(Some(T0)).state, CameraState::Off);
        assert_eq!(t.status(Some(T0)).applied_config_version, Some(2));
        // An older version is ignored.
        t.on_config(&CameraConfig {
            config_version: 1,
            camera_id: SensorId::parse("camera-0").unwrap(),
            settings: CameraSettings {
                enabled: true,
                ..CameraSettings::default()
            },
        });
        assert_eq!(t.status(Some(T0)).state, CameraState::Off);
    }

    #[test]
    fn watering_holds_the_slot_and_stops_a_picture_in_progress() {
        let mut t = task(true);
        let mut wet = tick(100, T0 + 1000);
        wet.dose_active = true;
        assert_eq!(t.step(&wet), Action::None);
        assert_eq!(
            t.status(Some(T0)).state,
            CameraState::Ready,
            "the slot waits"
        );
        // The dose ends; after settling the picture starts and a new dose
        // stops it again.
        let mut dry = tick(40_000, T0 + 40_000);
        dry.dose_ended_mono_ms = Some(100);
        assert_eq!(t.step(&dry), Action::None);
        assert_eq!(t.status(Some(T0)).state, CameraState::Capturing);
        let mut again = tick(40_100, T0 + 40_100);
        again.dose_active = true;
        let _ = t.step(&again);
        assert_eq!(t.status(Some(T0)).last_error.as_deref(), Some("watering"));
    }

    #[test]
    fn commands_need_a_clock_and_count_once() {
        let mut t = task(true);
        let cmd = CameraCommand {
            command_id: CommandId::from_uuid(uuid::Uuid::from_u128(9)),
            camera_id: SensorId::parse("camera-0").unwrap(),
            action: CameraAction::Capture,
            issued_at_ms: UtcMillis(T0 - 1000),
            expires_at_ms: UtcMillis(T0 + 60_000),
        };
        t.on_command(&cmd, None, 0);
        assert!(t.manual.is_none(), "no clock, no command");
        t.on_command(&cmd, Some(T0), 0);
        assert!(t.manual.is_some());
        t.manual = None;
        t.on_command(&cmd, Some(T0), 0);
        assert!(t.manual.is_none(), "a repeated command is ignored");
    }
}
