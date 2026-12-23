//! Node cameras (PRD 200, ADR-031 §6): manifest, settings, status, the capture
//! notice, the upload grant and the camera command.
//!
//! Pictures never travel over MQTT. A Node announces a picture with
//! [`CameraCaptured`], the Hub answers with a [`CameraGrant`], and the JPEG
//! goes in one HTTP PUT to the Hub's separate ingest listener.
use crate::{CommandId, UtcMillis, payload::SensorId};
use alloc::{string::String, vec::Vec};
use serde::{Deserialize, Serialize};

/// How a camera reaches the Node. Not a vendor: a transport.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraTransport {
    /// A parallel camera on the chip's camera interface (ESP32-S3).
    Dvp,
    /// A camera module with its own frame memory read over SPI.
    SpiFifo,
    /// A simulated camera.
    Simulated,
}

/// Where the JPEG is made.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JpegSource {
    /// The sensor or the module encodes JPEG.
    Sensor,
    /// The Node converts a raw frame.
    Software,
}

/// Frame sizes a Node may offer. Names, not pixels, so a Node can refuse what
/// its sensor does not have.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrameSize {
    /// 320x240.
    Qvga,
    /// 640x480.
    Vga,
    /// 800x600.
    Svga,
    /// 1280x720.
    Hd,
    /// 1600x1200.
    Uxga,
    /// 1920x1080.
    Fhd,
    /// 2048x1536.
    Qxga,
    /// 2592x1944.
    Qsxga,
}

impl FrameSize {
    /// Width and height in pixels.
    pub const fn pixels(self) -> (u16, u16) {
        match self {
            Self::Qvga => (320, 240),
            Self::Vga => (640, 480),
            Self::Svga => (800, 600),
            Self::Hd => (1280, 720),
            Self::Uxga => (1600, 1200),
            Self::Fhd => (1920, 1080),
            Self::Qxga => (2048, 1536),
            Self::Qsxga => (2592, 1944),
        }
    }
}

/// A camera Component in the manifest.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraCapability {
    /** Component, for example `camera-0`. */
    pub camera_id: SensorId,
    /** How it is connected. */
    pub transport: CameraTransport,
    /** The model the driver read from the camera, never a provisioned guess.
    Absent until the camera answered. */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /** Whether it answered at its last check. */
    pub healthy: bool,
    /** Where JPEG comes from. */
    pub jpeg: JpegSource,
    /** Frame sizes it can take, smallest first. */
    pub frame_sizes: Vec<FrameSize>,
    /** The size used when the settings name none. */
    pub default_frame_size: FrameSize,
    /** `vflip`, `hmirror`, `white_balance`, `exposure`, `quality`. */
    #[serde(default)]
    pub controls: Vec<String>,
    /** `none` or `sd`. */
    pub storage: String,
    /** Largest JPEG it will announce. */
    pub max_jpeg_bytes: u32,
}

/// Scheduled picture times, minutes after midnight UTC, at most
/// [`CameraSettings::MAX_SLOTS`]. Fixed capacity so that `NodeConfig` stays
/// `Copy`; on the wire it is a plain JSON array.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    len: u8,
    minutes: [u16; CameraSettings::MAX_SLOTS],
}

impl Default for Slots {
    fn default() -> Self {
        Self {
            len: 0,
            minutes: [0; CameraSettings::MAX_SLOTS],
        }
    }
}

impl core::fmt::Debug for Slots {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.debug_list().entries(self.as_slice()).finish()
    }
}

impl Slots {
    /// From a slice; `None` when it holds more than the capacity.
    pub fn from_slice(minutes: &[u16]) -> Option<Self> {
        if minutes.len() > CameraSettings::MAX_SLOTS {
            return None;
        }
        let mut out = Self::default();
        out.minutes[..minutes.len()].copy_from_slice(minutes);
        out.len = minutes.len() as u8;
        Some(out)
    }
    /// The times.
    pub fn as_slice(&self) -> &[u16] {
        &self.minutes[..usize::from(self.len)]
    }
}

impl Serialize for Slots {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_slice().serialize(s)
    }
}

impl<'de> Deserialize<'de> for Slots {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let v: Vec<u16> = Vec::deserialize(d)?;
        Self::from_slice(&v)
            .ok_or_else(|| <D::Error as serde::de::Error>::custom("more than 48 camera times"))
    }
}

/// Camera settings in the retained `config` (Hub to Node).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraSettings {
    /** Off stops every scheduled and manual picture. The master switch. */
    pub enabled: bool,
    /** Picture times as minutes after midnight **UTC**, ascending. The Hub
    converts the owner's local times and republishes when the offset changes,
    so daylight-saving time is the Hub's work, not the Node's. */
    #[serde(default)]
    pub schedule_utc_minutes: Slots,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Frame size; absent means the camera's default. */
    pub frame_size: Option<FrameSize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** JPEG quality 4 (best) to 63. */
    pub quality: Option<u8>,
    #[serde(default)]
    /** Flip upside down. */
    pub vflip: bool,
    #[serde(default)]
    /** Mirror left to right. */
    pub hmirror: bool,
}

/// Why camera settings were refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CameraSettingsError {
    /// A time of 1440 or later.
    SlotRange,
    /// Times not ascending, or closer than the minimum gap.
    SlotGap,
    /// Quality outside 4..=63.
    Quality,
}

impl CameraSettings {
    /// At most this many scheduled pictures a day.
    pub const MAX_SLOTS: usize = 48;
    /// At least this many minutes between scheduled pictures, also across
    /// midnight.
    pub const MIN_GAP_MINUTES: u16 = 10;

    /// Checks the bounds every Node enforces. A Node refuses settings that
    /// fail, keeps the ones it has and reports the refusal.
    pub fn validate(&self) -> Result<(), CameraSettingsError> {
        let slots = self.schedule_utc_minutes.as_slice();
        for pair in slots.windows(2) {
            if pair[1] < pair[0] + Self::MIN_GAP_MINUTES {
                return Err(CameraSettingsError::SlotGap);
            }
        }
        if slots.iter().any(|m| *m >= 1440) {
            return Err(CameraSettingsError::SlotRange);
        }
        if let (Some(first), Some(last)) = (slots.first(), slots.last())
            && slots.len() > 1
            && first + 1440 - last < Self::MIN_GAP_MINUTES
        {
            return Err(CameraSettingsError::SlotGap);
        }
        if let Some(q) = self.quality
            && !(4..=63).contains(&q)
        {
            return Err(CameraSettingsError::Quality);
        }
        Ok(())
    }
}

/// `camera/config` (Hub to Node, retained): one camera's settings with their
/// own version. Separate from `node.config` on purpose: a camera setting must
/// never travel with, or change, anything that concerns the pump.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraConfig {
    /** Monotonic Hub-owned version. The Node reports the one it applied. */
    pub config_version: u32,
    /** Component. */
    pub camera_id: SensorId,
    /** Settings. */
    #[serde(flatten)]
    pub settings: CameraSettings,
}

/// What a camera is doing.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraState {
    /// Not provisioned or switched off.
    Off,
    /// Waiting for its next picture.
    Ready,
    /// Taking a picture.
    Capturing,
    /// Sending a picture.
    Uploading,
    /// Failed; retried after a pause that grows.
    Faulted,
    /// Failed too often; stays off until the owner or a restart re-enables it.
    Disabled,
}

/// A camera's state in the retained `status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraStatus {
    /** Component. */
    pub camera_id: SensorId,
    /** State. */
    pub state: CameraState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** `config_version` of the camera settings the Node applied. */
    pub applied_config_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Why the last settings were refused, when they were. */
    pub settings_refused: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Last picture the Hub stored. */
    pub last_ok_ms: Option<UtcMillis>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Last failure, short and fixed text. */
    pub last_error: Option<String>,
    /** Failures in a row. */
    pub failures_in_row: u16,
    /** Scheduled pictures missed in the current UTC day. */
    pub missed_today: u16,
    /** Pictures taken in the last 24 hours, scheduled and manual together. */
    pub taken_24h: u16,
    /** Pictures waiting on the Node's card. */
    pub buffered: u16,
}

/// Why a picture was taken.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CaptureTrigger {
    /// A scheduled time.
    Schedule,
    /// A `commands/camera` capture.
    Manual,
    /// A picture kept on the card through an outage.
    Retry,
}

/// A light reading the Node held when it took the picture.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CaptureLight {
    /** Sensor. */
    pub sensor_id: SensorId,
    /** `illuminance` (lux) or `ppfd` (µmol/m²/s). */
    pub kind: String,
    /** Value. */
    pub value: f32,
    /** When it was measured, never the capture time. */
    pub at_ms: UtcMillis,
}

/// `camera/captured`: the Node has a picture and asks to upload it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CameraCaptured {
    /** UUIDv7 made by the Node; one picture, one ID, for ever. */
    pub capture_id: CommandId,
    /** Component. */
    pub camera_id: SensorId,
    /** When the frame was taken. */
    pub taken_at_ms: UtcMillis,
    /** Why. */
    pub trigger: CaptureTrigger,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The command, for a manual picture. */
    pub command_id: Option<CommandId>,
    /** JPEG length. */
    pub bytes: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Lowercase hex SHA-256 of the JPEG, when the Node could read the frame
    twice. Without it the Hub hashes what it receives, and a retry with other
    bytes is refused. */
    pub sha256: Option<String>,
    /** Frame size. */
    pub frame_size: FrameSize,
    #[serde(default)]
    /** Light channels on when it was taken. */
    pub lights_on: Vec<SensorId>,
    #[serde(default)]
    /** The Node's latest light readings with their own times. */
    pub light: Vec<CaptureLight>,
}

/// Why a capture notice was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CaptureError {
    /// Zero bytes or more than the global cap.
    Size,
    /// Not 64 lowercase hex digits.
    Hash,
}

impl CameraCaptured {
    /// The largest picture any Hub accepts (2 MiB).
    pub const MAX_BYTES: u32 = 2 * 1024 * 1024;

    /// Structural checks.
    pub fn validate(&self) -> Result<(), CaptureError> {
        if self.bytes == 0 || self.bytes > Self::MAX_BYTES {
            return Err(CaptureError::Size);
        }
        if let Some(sha) = &self.sha256
            && (sha.len() != 64
                || !sha
                    .bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)))
        {
            return Err(CaptureError::Hash);
        }
        Ok(())
    }
}

/// The Hub's answer to a capture notice.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GrantResult {
    /// Upload with the token.
    Granted,
    /// Already stored with this hash: drop the copy.
    Duplicate,
    /// Cameras are off for this Node or this camera: drop the copy.
    RefusedDisabled,
    /// No room: keep the copy and try later.
    RefusedQuota,
    /// Too many pictures: keep the copy and try later.
    RefusedRate,
    /// Too large or malformed: drop the copy.
    RefusedInvalid,
}

impl GrantResult {
    /// Whether the Node must delete its copy.
    pub const fn drop_copy(self) -> bool {
        matches!(
            self,
            Self::Duplicate | Self::RefusedDisabled | Self::RefusedInvalid
        )
    }
}

/// `camera/grant`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraGrant {
    /** The capture it answers. */
    pub capture_id: CommandId,
    /** Outcome. */
    pub result: GrantResult,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Where to PUT the JPEG, when granted. */
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Bearer token, when granted. The same notice always gets the same
    token while the grant lasts, so a repeated MQTT message is harmless. */
    pub token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** When the token stops working. */
    pub expires_at_ms: Option<UtcMillis>,
}

/// What a camera command asks.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraAction {
    /// Take a picture now.
    Capture,
    /// Wake the camera, read its model, put it back to sleep.
    Check,
}

/// `commands/camera`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CameraCommand {
    /** Idempotency key. */
    pub command_id: CommandId,
    /** Component. */
    pub camera_id: SensorId,
    /** What to do. */
    pub action: CameraAction,
    /** Hub issue time. */
    pub issued_at_ms: UtcMillis,
    /** Expiry. */
    pub expires_at_ms: UtcMillis,
}

impl CameraCommand {
    /// The longest a camera command may live.
    pub const MAX_LIFETIME_MS: i64 = 120_000;

    /// Expiry after issue, at most two minutes.
    pub fn validate(&self) -> Result<(), crate::payload::CommandError> {
        let issued = self.issued_at_ms.0;
        let expires = self.expires_at_ms.0;
        if expires <= issued || expires - issued > Self::MAX_LIFETIME_MS {
            return Err(crate::payload::CommandError::Expiry);
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(slots: &[u16]) -> CameraSettings {
        CameraSettings {
            enabled: true,
            schedule_utc_minutes: Slots::from_slice(slots).unwrap(),
            ..CameraSettings::default()
        }
    }

    #[test]
    fn settings_keep_the_compiled_limits() {
        assert!(settings(&[540]).validate().is_ok());
        assert!(settings(&[0, 10, 20]).validate().is_ok());
        assert_eq!(
            settings(&[0, 9]).validate(),
            Err(CameraSettingsError::SlotGap)
        );
        assert_eq!(
            settings(&[20, 10]).validate(),
            Err(CameraSettingsError::SlotGap)
        );
        assert_eq!(
            settings(&[5, 1436]).validate(),
            Err(CameraSettingsError::SlotGap)
        );
        assert_eq!(
            settings(&[1440]).validate(),
            Err(CameraSettingsError::SlotRange)
        );
        let many: Vec<u16> = (0..49).map(|i| i * 20).collect();
        assert!(Slots::from_slice(&many).is_none());
        let json = serde_json::to_string(&many).unwrap();
        assert!(serde_json::from_str::<Slots>(&json).is_err());
        let s = settings(&[540, 1200]);
        let back: CameraSettings =
            serde_json::from_str(&serde_json::to_string(&s).unwrap()).unwrap();
        assert_eq!(back, s);
        let mut q = settings(&[]);
        q.quality = Some(3);
        assert_eq!(q.validate(), Err(CameraSettingsError::Quality));
    }

    #[test]
    fn a_capture_notice_needs_a_size_and_a_hash() {
        let json = r#"{"capture_id":"018fd7b1-4c2e-7f10-a3b8-9d1e2f304061","camera_id":"camera-0",
            "taken_at_ms":1798000000000,"trigger":"schedule","bytes":1000,
            "sha256":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","frame_size":"uxga"}"#;
        let mut c: CameraCaptured = serde_json::from_str(json).unwrap();
        assert!(c.validate().is_ok());
        let good = c.sha256.clone();
        c.sha256 = Some("AA".repeat(32));
        assert_eq!(c.validate(), Err(CaptureError::Hash));
        c.sha256 = None;
        assert!(
            c.validate().is_ok(),
            "a Node that cannot read twice sends none"
        );
        c.sha256 = good;
        c.bytes = CameraCaptured::MAX_BYTES + 1;
        assert_eq!(c.validate(), Err(CaptureError::Size));
    }

    #[test]
    fn refusals_say_whether_to_keep_the_picture() {
        assert!(GrantResult::Duplicate.drop_copy());
        assert!(GrantResult::RefusedDisabled.drop_copy());
        assert!(!GrantResult::RefusedQuota.drop_copy());
        assert!(!GrantResult::RefusedRate.drop_copy());
    }

    /// A camera setting cannot be read as a Node configuration, nor the other
    /// way round, so `camera/config` can never change watering (PRD 200).
    #[test]
    fn camera_and_node_configuration_never_stand_in_for_each_other() {
        let camera = r#"{"config_version":3,"camera_id":"camera-0","enabled":true,
            "schedule_utc_minutes":[480],"pump":{"ml_per_second":99.0,"enabled":true}}"#;
        assert!(serde_json::from_str::<crate::payload::NodeConfig>(camera).is_err());
        let parsed: CameraConfig = serde_json::from_str(camera).unwrap();
        assert_eq!(
            parsed.config_version, 3,
            "unknown pump fields are ignored, not applied"
        );
        let node = r#"{"config_version":9,"telemetry_interval_seconds":900,
            "pump":{"ml_per_second":8.2,"enabled":true},"tank":{"min_percent":15.0}}"#;
        assert!(serde_json::from_str::<CameraConfig>(node).is_err());
        // The envelope kind is bound to the topic as well.
        let id = crate::NodeId::parse("node-01").unwrap();
        assert_ne!(
            crate::MessageKind::for_topic(&crate::Topic::CameraConfig(id.clone())),
            crate::MessageKind::for_topic(&crate::Topic::Config(id))
        );
    }
}
