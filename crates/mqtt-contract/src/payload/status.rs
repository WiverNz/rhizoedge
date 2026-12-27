//! Node status, capabilities, LWT, and configuration.
use super::{ActuatorKind, MeasurementKind, MeasurementPoint, SensorId};
use alloc::{boxed::Box, collections::BTreeMap, string::String, vec::Vec};
use serde::{Deserialize, Serialize};
/// Online state. Unknown states fail decoding rather than imply health.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum NodeStatusValue {
    Online,
    Offline,
}
/// Node-declared power mode. Unknown values resolve conservatively to always-on.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerMode {
    /// The Node is expected to remain reachable.
    #[default]
    AlwaysOn,
    /// The Node intentionally sleeps between wake cycles.
    Battery,
    /// A future mode, treated as [`PowerMode::AlwaysOn`].
    #[serde(other)]
    Unknown,
}
impl PowerMode {
    /// Resolves an unknown declaration toward continued reachability.
    pub const fn effective(self) -> Self {
        match self {
            Self::Battery => Self::Battery,
            Self::AlwaysOn | Self::Unknown => Self::AlwaysOn,
        }
    }
}
/// Why the Node is awake.
///
/// Diagnostic only. Nothing decides anything from it - which is why an
/// unrecognised value decodes to [`WakeReason::Unknown`] rather than failing:
/// a field nobody acts on must never be able to take a fleet offline.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeReason {
    /// The deep-sleep timer elapsed.
    Timer,
    /// A power-on or reset that is not a timer wake.
    ColdBoot,
    /// An external wake source, such as a pin.
    External,
    /// The watchdog fired.
    Watchdog,
    /// A reason this contract version does not recognise.
    #[serde(other)]
    #[default]
    Unknown,
}

/// Advisory power information reported with status.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PowerStatus {
    /// Actually applied mode.
    pub mode: PowerMode,
    /// Relative interval until the next wake. Hub receipt time remains authoritative.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wake_interval_seconds: Option<u32>,
    /// Node-clock diagnostic only; never a liveness or clock source.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expected_wake_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Reset/wake diagnostic. Typed, and forward-compatible.
    pub wake_reason: Option<WakeReason>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Supply voltage where measurable.
    pub battery_mv: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Elapsed awake time in this cycle.
    pub awake_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /// Evidence about this wake cycle, sent only in battery mode.
    pub cycle: Option<WakeReport>,
}
/// Why a wake ended without delivering its reading. Diagnostic only.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WakeFailure {
    /// Wi-Fi never came up.
    Wifi,
    /// Wi-Fi came up, the broker never accepted a session.
    Mqtt,
    /// A session opened, but the broker did not acknowledge the telemetry.
    Publish,
    /// A failure this contract version does not recognise.
    #[serde(other)]
    Unknown,
}
/// What one wake cycle did, for reliability analysis (ADR-018).
///
/// Diagnostic only: no liveness, safety or watering decision reads it. Times
/// are milliseconds since the firmware started, which leaves out the
/// bootloader.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WakeReport {
    /// Timer wakes since the last cold boot. A gap between two reports is that
    /// many wakes the Hub never heard from.
    pub wake_count: u32,
    /// Earlier wakes since the cold boot that delivered no telemetry.
    #[serde(default)]
    pub failed_wakes: u32,
    /// How many of those came directly before this wake.
    #[serde(default)]
    pub failed_streak: u32,
    /// Why the last failed wake failed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<WakeFailure>,
    /// Measured sleep before this wake, by the RTC counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slept_ms: Option<u64>,
    /// When Wi-Fi had an address.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wifi_ms: Option<u64>,
    /// When the broker accepted the session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt_ms: Option<u64>,
    /// Failed soil sensor reads in the last sample; absent before the first.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sensor_errors: Option<u32>,
    /// Whether the broker acknowledged this wake's telemetry.
    #[serde(default)]
    pub telemetry_acked: bool,
}
/// Connectivity as seen by the Node.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConnectivityMode {
    Connected,
    Isolated,
}
/// Connectivity detail.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Connectivity {
    /** Mode. */
    pub mode: ConnectivityMode,
    /** Isolation duration. */
    pub isolated_ms: u64,
}
/// What a Node really knows about a Component being there.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Evidence {
    /// The part returned an identity of its own.
    Detected,
    /// It answers as the configured model would.
    Responding,
    /// It is configured and does not answer now.
    Configured,
    /// It has no return signal, so nobody can know.
    NotVerifiable,
    /// A future value. Never read as "there".
    #[serde(other)]
    Unknown,
}
/// Which hardware a Component is. All of it is a claim by the Node: shown to a
/// person, never a permission (ADR-025).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentHardware {
    /// Key in the hardware catalog, for example `sen0601`. Absent when the Node
    /// cannot tell, as for a plain contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// How it is connected, for example `rs485_modbus`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<String>,
    /// How the Node knows it is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub evidence: Option<Evidence>,
    /// The part's own firmware version as it reports it, for a module with
    /// an MCU whose behaviour depends on it (DFRobot DFR0528: `0x11`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub firmware: Option<String>,
}
impl ComponentHardware {
    /// A catalog model on a bus.
    #[must_use]
    pub fn new(model: &str, bus: &str, evidence: Evidence) -> Self {
        Self {
            model: Some(model.into()),
            bus: Some(bus.into()),
            evidence: Some(evidence),
            firmware: None,
        }
    }
    /// An output or contact whose far end the Node cannot see.
    #[must_use]
    pub fn unverifiable(bus: &str) -> Self {
        Self {
            model: None,
            bus: Some(bus.into()),
            evidence: Some(Evidence::NotVerifiable),
            firmware: None,
        }
    }
}
/// One declared sensor.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SensorCapability {
    /** Stable id. */
    pub sensor_id: SensorId,
    /** Default point. */
    pub point: MeasurementPoint,
    /** Produced kinds. */
    pub kinds: Vec<MeasurementKind>,
    /** Physically present. */
    pub present: bool,
    /** Health. */
    pub healthy: bool,
    /** Error count. */
    pub errors: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Calibration applicability/state. */
    pub calibrated: Option<bool>,
    /** Which hardware it is. */
    #[serde(flatten)]
    pub hardware: ComponentHardware,
}
/// One declared actuator.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActuatorCapability {
    /** Stable id. */
    pub actuator_id: SensorId,
    /** Strongly typed kind. */
    pub kind: ActuatorKind,
    /** Physically present. */
    pub present: bool,
    /** Health. */
    pub healthy: bool,
    /** Which hardware it is. */
    #[serde(flatten)]
    pub hardware: ComponentHardware,
    /// Catalog key of a switch in the actuator's supply line that the Node
    /// turns on only while it runs, for example `dfr0457` (M11-019). Absent:
    /// the supply is always on. An operator's claim, like `model`, and never a
    /// permission. Driven by the same MCU, so not an independent stop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supply_switch: Option<String>,
}
/// One declared display. It only shows; nothing can be sent to it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DisplayCapability {
    /** Stable id. */
    pub display_id: SensorId,
    /** Answered the last time it was drawn. */
    pub present: bool,
    /** Health. */
    pub healthy: bool,
    /** Which hardware it is. */
    #[serde(flatten)]
    pub hardware: ComponentHardware,
}
/// Node capability declaration. Empty actuators is valid.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct NodeCapabilities {
    #[serde(default)]
    /** Sensors. */
    pub sensors: Vec<SensorCapability>,
    #[serde(default)]
    /** Actuators. */
    pub actuators: Vec<ActuatorCapability>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /** Displays. */
    pub displays: Vec<DisplayCapability>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /** Cameras (PRD 200). */
    pub cameras: Vec<crate::payload::CameraCapability>,
}
/// The controller board, as the firmware knows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HardwareInfo {
    /** Version of the manifest fields. */
    pub manifest_version: u16,
    /** Compiled board profile, for example `devkitm1`. */
    pub board: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Board revision, when somebody told the Node; boards cannot report it. */
    pub board_revision: Option<String>,
    /** Chip, for example `esp32c3`. */
    pub chip: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Chip revision read from the chip. */
    pub chip_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Power modes this image can run in. Absent means nobody said. */
    pub power_modes: Option<Vec<PowerMode>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Size of the flash chip, as the chip answers. */
    pub flash_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Memory the firmware can allocate from, used and free together. */
    pub heap_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Limits on sleep that no message can change (M14-016). Absent means there
    are none, and the Hub then does not offer battery operation. */
    pub sleep_limits: Option<SleepLimits>,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    /** Set only by the simulator: nothing it reports was measured. The Hub
    keeps its calibrations apart from those of real parts (M13-057). */
    pub simulated: bool,
}
/// What the Node keeps for itself when a message asks it to sleep.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SleepLimits {
    /** Longest sleep a message can set. */
    pub max_sleep_seconds: u32,
    /** Awake time in every 24 observed hours. */
    pub min_awake_seconds_per_day: u32,
    /** Awake time after a power-on or a reset. */
    pub awake_seconds_after_reset: u32,
}
/// The least memory that was ever free since the Node started.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Heap. */
    pub min_free_heap_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Stack of the main task. */
    pub min_free_stack_bytes: Option<u32>,
}
/// One firmware slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareSlot {
    /** Name, for example `ota_1`. */
    pub slot: String,
    /** Size of the slot. */
    pub size_bytes: u32,
    /** Whether a readable image is in it. */
    pub has_image: bool,
}
/// The manifest version this contract writes.
pub const MANIFEST_VERSION: u16 = 1;
/// How the installed image could be replaced.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateSupport {
    /// Two firmware slots exist. This says nothing about an update client.
    TwoSlot,
    /// One slot: only a cable can replace the image.
    None,
    /// A future value, treated as [`UpdateSupport::None`].
    #[serde(other)]
    Unknown,
}
/// The installed firmware image.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareInfo {
    /** Slot layout. */
    pub update: UpdateSupport,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The slot that is running, for example `ota_0`. */
    pub active_slot: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    /** The slots, when the Node can name them. */
    pub slots: Vec<FirmwareSlot>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Release number of the running image (ADR-026). 0 for a build without one. */
    pub release: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Highest security epoch this Node has confirmed. */
    pub security_epoch: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Git commit of the running image. */
    pub git_commit: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Build time of the running image. */
    pub built_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Whether this image installs signed updates over the air, and if not why. */
    pub update_client: Option<UpdateClient>,
    #[serde(default, skip_serializing_if = "core::ops::Not::not")]
    /** The running image has not confirmed itself yet. */
    pub pending_verify: bool,
}
/// Whether a Node can install a signed update.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateClient {
    /// Installs releases signed by the keys it holds (manifest schema 1).
    SignedV1,
    /// The image holds no complete trust store, so it refuses every update.
    NoTrustStore,
    /// A future value, treated as unable.
    #[serde(other)]
    Unknown,
}
/// What the Node's own 24-hour water limit has left. Volumes are calculated from
/// run time, not measured. A report, never an input to a watering decision.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct WaterUsage {
    /** Volume counted in the last 24 observed hours. */
    pub delivered_24h_ml: f32,
    /** Volume the limit still allows. */
    pub remaining_ml: f32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Pump rates the Node accepts, ml/min, set over the cable only. */
    pub pump_rate_ml_per_min: Option<[u16; 2]>,
}
/// Compile-time limits reported read-only.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct ReportedLimits {
    /** Run seconds. */
    pub max_run_seconds: u32,
    /** Per-run ml. */
    pub max_ml_per_run: f32,
    /** Daily ml. */
    pub max_daily_ml: f32,
}
/// Retained Node status data.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeStatus {
    /** Monotonic boot generation persisted by the Node. */
    pub boot_generation: u64,
    /** Online/offline. */
    pub status: NodeStatusValue,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** LWT/shutdown reason. */
    pub reason: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Firmware version. */
    pub firmware_version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Protocol version. */
    pub protocol_version: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Config version. */
    pub applied_config_version: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Uptime. */
    pub uptime_ms: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Free heap. */
    pub free_heap_bytes: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Wi-Fi RSSI. */
    pub rssi_dbm: Option<i16>,
    #[serde(default)]
    /** Active policies per plant. */
    pub applied_policy_versions: BTreeMap<String, u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Node connectivity. */
    pub connectivity: Option<Connectivity>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Advisory power declaration. Absence and unknown modes mean always-on. */
    pub power: Option<Box<PowerStatus>>,
    #[serde(default)]
    /** Declared capabilities. */
    pub capabilities: NodeCapabilities,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Read-only hard limits. */
    pub limits: Option<ReportedLimits>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The board. Boxed to keep the message small on a Node's stack. */
    pub hardware: Option<Box<HardwareInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The installed image. */
    pub firmware: Option<Box<FirmwareInfo>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Commands this Node accepts, by the last topic part. Absent means a
    firmware from before this field. */
    pub commands: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The Node's own daily limit, on a Node with a pump. */
    pub water_usage: Option<WaterUsage>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Why the Node would refuse a dose now. Empty means it knows no reason;
    absent means it did not say. A report, never an input to a decision. */
    pub pump_blocks: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Memory headroom. */
    pub memory: Option<MemoryInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Cameras, on a Node that has one. */
    pub cameras: Option<Vec<crate::payload::CameraStatus>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The newest firmware update or rollback and where it is (§5.17). */
    pub update: Option<Box<crate::payload::UpdateReport>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** The newest configuration this Node refused and why (§5.7). A report:
    the Node runs `applied_config_version` either way. */
    pub config_rejected: Option<ConfigRejection>,
}

/// A configuration the Node refused (mqtt-v1 §5.7). Kept until a newer one is
/// applied; not persisted, so a restart forgets it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigRejection {
    /** The refused `config_version`. */
    pub config_version: u32,
    /** A code of [`ConfigRejection::REASONS`]; an unknown one is shown as text. */
    pub reason: String,
}

impl ConfigRejection {
    /// The reasons a Node gives.
    ///
    /// - `invalid`: a field out of its range.
    /// - `peripherals`: the `peripherals` block conflicts with what is
    ///   provisioned, for example an address used by a soil probe.
    /// - `resources`: the board has no free pins or units for it.
    /// - `version_jump`: the version is more than 10,000 above the applied one.
    /// - `too_often`: settings arrived faster than the Node accepts them.
    /// - `watering`: a dose is open; hardware does not change under it.
    /// - `pump_limit`: it would widen or create the range of the pump.
    pub const REASONS: [&'static str; 7] = [
        "invalid",
        "peripherals",
        "resources",
        "version_jump",
        "too_often",
        "watering",
        "pump_limit",
    ];
}
/// Semantic status validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum StatusError {
    /// An announced sleep did not carry a valid relative wake interval.
    SleepWakeInterval,
}
/// Shortest relative wake interval a sleep announcement may declare.
pub const SLEEP_WAKE_INTERVAL_MIN_SECONDS: u32 = 30;
/// Longest relative wake interval a sleep announcement may declare.
pub const SLEEP_WAKE_INTERVAL_MAX_SECONDS: u32 = 86_400;
impl NodeStatus {
    /// Whether this status *claims* to be an intentional sleep.
    ///
    /// The claim alone opens nothing. Only
    /// [`Self::announced_sleep_interval_seconds`] decides whether a wake window
    /// may be opened, which is why the two are separate.
    pub fn announces_sleep(&self) -> bool {
        self.status == NodeStatusValue::Offline
            && matches!(self.reason.as_deref(), Some("sleeping"))
    }
    /// The one place the sleep-announcement rule lives.
    ///
    /// A wake window may be opened only by an offline status that says
    /// `sleeping`, carries a battery-mode `power` block, and declares a relative
    /// interval inside
    /// `SLEEP_WAKE_INTERVAL_MIN_SECONDS..=SLEEP_WAKE_INTERVAL_MAX_SECONDS`.
    /// Every consumer -- the decoder, the Hub registry, and later the firmware
    /// -- asks this function instead of re-deriving the rule, for the same
    /// reason there is one `validate_water_command`: a second copy that drifted
    /// would change which absences count as expected without anything turning
    /// red.
    ///
    /// The interval is **relative**. No Node timestamp is consulted here and
    /// `expected_wake_ms` is never read, so a Node with a wrong clock cannot
    /// widen its own window (SAFETY-021).
    pub fn announced_sleep_interval_seconds(&self) -> Option<u32> {
        if !self.announces_sleep() {
            return None;
        }
        let power = self.power.as_deref()?;
        if power.mode.effective() != PowerMode::Battery {
            return None;
        }
        power.wake_interval_seconds.filter(|seconds| {
            (SLEEP_WAKE_INTERVAL_MIN_SECONDS..=SLEEP_WAKE_INTERVAL_MAX_SECONDS).contains(seconds)
        })
    }
    /// The power mode this status actually declares, resolved conservatively.
    ///
    /// `None` means the status carried no `power` block at all -- a v1 payload
    /// written before ADR-018, which declares nothing and must therefore change
    /// nothing. An unrecognised mode is *not* `None`: it is an explicit
    /// declaration that resolves to [`PowerMode::AlwaysOn`], because sleeping is
    /// the branch that makes a Node unreachable (SAFETY-012).
    pub fn declared_power_mode(&self) -> Option<PowerMode> {
        self.power.as_deref().map(|power| power.mode.effective())
    }
    /// Validates the bounded sleep announcement without consulting Node time.
    pub fn validate(&self) -> Result<(), StatusError> {
        if self.announces_sleep() && self.announced_sleep_interval_seconds().is_none() {
            return Err(StatusError::SleepWakeInterval);
        }
        Ok(())
    }
}
/// Pump tuning, never safety limits.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct PumpConfig {
    /** Calibration factor. */
    pub ml_per_second: f32,
    /** Operational enable. */
    pub enabled: bool,
    /// Operating run limit, 1..=`FIRMWARE_MAX_RUN_SECONDS`. It can only shorten a
    /// run; the compile-time maximum applies with or without it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_limit_seconds: Option<u32>,
    /// Minimum pause between Node runs, 0..=86400. Absent means none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_seconds: Option<u32>,
}
/// Tank threshold tuning.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct TankConfig {
    /** Minimum level. */
    pub min_percent: f32,
}
/// Legacy physical sensor enable switches.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SensorConfig {
    #[serde(default)]
    /** Soil. */
    pub soil: bool,
    #[serde(default)]
    /** Weight. */
    pub weight: bool,
    #[serde(default)]
    /** Tank. */
    pub tank: bool,
    #[serde(default)]
    /** Leak. */
    pub leak: bool,
}
/// Desired power behaviour (M5-019, ADR-018).
///
/// Every field is optional and an **absent block means always-on**, so a v1
/// configuration written before ADR-018 keeps its meaning exactly. An
/// unrecognised `mode` resolves to always-on for the same reason the status side
/// does: sleeping is the branch that makes a Node unreachable, and uncertainty
/// must not take it (SAFETY-012).
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PowerConfig {
    #[serde(default)]
    /** Desired mode. */
    pub mode: PowerMode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** How long the Node should sleep between wakes. */
    pub wake_interval_seconds: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** How long peripherals need after power-on before a reading is usable. */
    pub sensor_warmup_ms: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** How long an *idle* wake may last. An active watering cycle extends it;
    a budget that could truncate a dose would be a way to strand an energised
    pump (ADR-018 §5). */
    pub awake_budget_seconds: Option<u32>,
}
impl PowerConfig {
    /** The mode this configuration actually asks for, resolved conservatively. */
    pub const fn effective_mode(&self) -> PowerMode {
        self.mode.effective()
    }
}
/// Retained desired Node configuration.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct NodeConfig {
    /** Monotonic Hub-owned version. */
    pub config_version: u32,
    /** Sampling interval. */
    pub telemetry_interval_seconds: u32,
    /** Pump tuning. */
    pub pump: PumpConfig,
    /** Tank tuning. */
    pub tank: TankConfig,
    #[serde(default)]
    /** Sensor switches. */
    pub sensors: SensorConfig,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Desired power behaviour. An absent block means always-on. */
    pub power: Option<PowerConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Monitoring-only peripherals. An absent block changes nothing. */
    pub peripherals: Option<PeripheralConfig>,
}
/// The hardware of a Node the Hub may set without USB (PRD 132, M13-057).
///
/// The first four fields are the monitoring-only parts of 2026-12-23, applied
/// by a Node that lists [`PERIPHERALS_FEATURE`]. The rest are applied only by
/// a Node that also lists [`HARDWARE_FEATURE`]; an older Node ignores them, so
/// the Hub sends them to no other (§9).
///
/// What stays USB: the Wi-Fi, broker and identity, contact **inversion** (an
/// inverted input reads a broken wire as safe), the sensors' own Modbus
/// addresses, and a pump range the Node does not have yet. The range of the
/// fitted pump is a Node limit the Hub may only narrow or remove (SAFETY-007).
/// An absent field keeps what the Node has. Every field is a fact about
/// wiring, never a permission: a fitted pump still needs `pump.enabled`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PeripheralConfig {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** SHT45 air sensor at its fixed address 0x44. */
    pub sht45: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** VEML7700 light sensor at its fixed address 0x10. */
    pub veml7700: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** SEN0641 Modbus address 1-247, or 0 for none. */
    pub par: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** SH1106 I2C address 0x3C or 0x3D, or 0 for none. */
    pub oled: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** SEN0601 Modbus addresses the Node polls, 0 for an unused place; all 0:
    no soil probe. A change drops the calibrations of addresses that go. */
    pub soil: Option<[u8; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Two-point moisture calibrations, one per soil address; address 0 is an
    unused place. Tenths of a percent, as `provision soil-cal`. */
    pub soil_cal: Option<[SoilCalibrationConfig; 3]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A tank minimum contact is fitted (never its inversion). */
    pub tank: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A leak contact is fitted (never its inversion). */
    pub leak: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A tank-full contact is fitted. */
    pub tank_high: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A DFR0457 switches the pump driver's supply (M11-019). */
    pub pump_switch: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Light channels fitted, bit 0 for channel 1. A new channel starts off,
    on/off only and with the compiled limits; a kept one keeps its own. */
    pub lights: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** INA260 power monitors; address 0 is an unused place. */
    pub ina260: Option<[PowerMonitorConfig; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** HUSB238 USB PD sink at 0x08. */
    pub husb238: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** SEN0575 rain gauge at 0x1D, with the bucket the gauge holds. */
    pub rain: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** NAU7802 load-cell scale at its fixed address 0x2A. Monitoring only. */
    pub scale: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Power the scale's ADC down between readings (battery Nodes). */
    pub scale_low_power: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A second load cell on the NAU7802's channel 2 (B+/B-, Adafruit rev C
    only). The two channels are read one after the other, never together. */
    pub scale_channel_b: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** NAU7802 PGA gain: 1, 2, 4, 8, 16, 32, 64 or 128. */
    pub scale_gain: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** NAU7802 conversion rate, samples/s: 10, 20, 40, 80 or 320. */
    pub scale_rate: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** NAU7802 excitation (internal LDO, E+), mV: 2400, 2700 or 3000. */
    pub scale_ldo_mv: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** DFRobot KIT0176 weight kits by I2C address 0x64-0x67; 0 is an
    unused place, all 0: none. Monitoring only. */
    pub kit0176: Option<[u8; 4]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A battery fuel gauge (ADR-036); driver `none` removes it. Monitoring
    only: no reading of it reaches a watering decision. Needs
    [`GAUGE_FEATURE`]. */
    pub battery_gauge: Option<GaugeConfig>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** A narrower range of the fitted pump, ml/min, inside the one the Node
    has; `[0, 0]` removes the pump. Refused with `pump_limit` otherwise. */
    pub pump_rate: Option<[u16; 2]>,
}
/// The driver family of a battery fuel gauge. A commercial module names one
/// of these through the Hub's catalog (`driver_model`); the Node only ever
/// sees the family, so a new module with a known chip needs no change here.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GaugeDriver {
    /// No gauge.
    #[default]
    None,
    /// Analog Devices (Maxim) MAX17043: voltage and state of charge.
    Max17043,
    /// TI BQ27441-G1 (G1A or G1B): voltage, charge, current, power,
    /// capacities, temperature, health; configurable.
    Bq27441,
    /// DFRobot DFR0528 UPS HAT: its own MCU and register map at 0x10.
    Dfr0528,
}
impl GaugeDriver {
    /// Wire name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Max17043 => "max17043",
            Self::Bq27441 => "bq27441",
            Self::Dfr0528 => "dfr0528",
        }
    }
    /// The family of a wire name.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        [Self::None, Self::Max17043, Self::Bq27441, Self::Dfr0528]
            .into_iter()
            .find(|d| d.as_str() == raw)
    }
}
/// A battery fuel gauge of [`PeripheralConfig::battery_gauge`]. Zero in a
/// battery parameter leaves the gauge's own value; only a configurable gauge
/// (BQ27441) uses them, any other refuses a non-zero one.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct GaugeConfig {
    /** Driver family; `none` removes the gauge. */
    pub driver: GaugeDriver,
    /** 7-bit address, 0 for the driver's default. */
    #[serde(default)]
    pub address: u8,
    /** BQ27441 CHEM_ID the Node expects (0x0128 G1A, 0x0312 G1B); 0 any. A
    different chip is reported and never configured. */
    #[serde(default)]
    pub chem_id: u16,
    /** Design Capacity, mAh (BQ27441 State subclass 82, offset 10). */
    #[serde(default)]
    pub design_capacity_mah: u16,
    /** Design Energy, mWh (offset 12). */
    #[serde(default)]
    pub design_energy_mwh: u16,
    /** Terminate Voltage, mV, 2500-3700 (offset 16). */
    #[serde(default)]
    pub terminate_mv: u16,
    /** Taper Rate, 0.1 h rate: Design Capacity / (0.1 x taper current)
    (offset 27), at most 2000. */
    #[serde(default)]
    pub taper_rate: u16,
    /** Put the gauge to sleep between readings where its driver can
    (MAX17043 CONFIG.SLEEP). A sleeping MAX17043 tracks no charge. */
    #[serde(default)]
    pub low_power: bool,
}
impl GaugeConfig {
    /** Whether every value is in the range its driver accepts. */
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let params = self.design_capacity_mah != 0
            || self.design_energy_mwh != 0
            || self.terminate_mv != 0
            || self.taper_rate != 0;
        let address_ok = match self.driver {
            GaugeDriver::None => true,
            GaugeDriver::Max17043 => matches!(self.address, 0 | 0x36),
            GaugeDriver::Bq27441 => matches!(self.address, 0 | 0x55),
            // The HAT's address register (0x00) takes 1-127.
            GaugeDriver::Dfr0528 => self.address <= 0x7F,
        };
        let bq_ok = self.design_capacity_mah <= 8000
            && self.design_energy_mwh <= 32_767
            && (self.terminate_mv == 0 || (2500..=3700).contains(&self.terminate_mv))
            && self.taper_rate <= 2000;
        address_ok
            && match self.driver {
                GaugeDriver::Bq27441 => bq_ok,
                // Nothing to configure: a parameter would be silently ignored.
                _ => !params && self.chem_id == 0,
            }
            && !(self.low_power && self.driver == GaugeDriver::Dfr0528)
    }
}
/// One soil calibration of [`PeripheralConfig::soil_cal`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct SoilCalibrationConfig {
    /** Sensor address, 0 for none. */
    pub address: u8,
    /** Reading in the drier soil. */
    pub raw_low: u16,
    /** Water content of the drier soil. */
    pub vwc_low: u16,
    /** Reading in the wetter soil. */
    pub raw_high: u16,
    /** Water content of the wetter soil. */
    pub vwc_high: u16,
}
/// One INA260 of [`PeripheralConfig::ina260`].
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct PowerMonitorConfig {
    /** 0x40-0x4F, 0 for an unused place. */
    pub address: u8,
    /** What it measures. */
    #[serde(default)]
    pub point: PowerPoint,
}
/// Where an INA260 sits.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PowerPoint {
    /// The pump supply.
    Pump,
    /// Light channel 1.
    #[default]
    Light1,
    /// Light channel 2.
    Light2,
    /// Light channel 3.
    Light3,
    /// Light channel 4.
    Light4,
    /// The supply of the whole Node.
    Supply,
}
impl PowerPoint {
    /// The measurement point the Node reports.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pump => "pump",
            Self::Light1 => "light-1",
            Self::Light2 => "light-2",
            Self::Light3 => "light-3",
            Self::Light4 => "light-4",
            Self::Supply => "supply",
        }
    }
    /// The point for a measurement point name, if it is one of these.
    #[must_use]
    pub fn parse(point: &str) -> Option<Self> {
        [
            Self::Pump,
            Self::Light1,
            Self::Light2,
            Self::Light3,
            Self::Light4,
            Self::Supply,
        ]
        .into_iter()
        .find(|p| p.as_str() == point)
    }
}
/// The `commands` entry of a Node that applies the monitoring fields of
/// [`PeripheralConfig`].
pub const PERIPHERALS_FEATURE: &str = "config.peripherals";
/// The `commands` entry of a Node that also applies its other fields
/// (M13-057).
pub const HARDWARE_FEATURE: &str = "config.hardware";
/// The `commands` entry of a Node that applies
/// [`PeripheralConfig::battery_gauge`] (ADR-036). A Node without it ignores
/// the field, so the Hub sends it only where listed.
pub const GAUGE_FEATURE: &str = "config.gauge";
impl PeripheralConfig {
    /** Whether every value is in its range. Combinations are the Node's check. */
    #[must_use]
    pub fn is_valid(&self) -> bool {
        let soil_ok = self.soil.is_none_or(|s| s.iter().all(|a| *a <= 247));
        let cal_ok = self.soil_cal.is_none_or(|c| {
            c.iter().all(|c| {
                c.address == 0 || (c.address <= 247 && c.vwc_low <= 1000 && c.vwc_high <= 1000)
            })
        });
        let ina_ok = self.ina260.is_none_or(|m| {
            m.iter()
                .all(|m| m.address == 0 || (0x40..=0x4F).contains(&m.address))
        });
        let rate_ok = self
            .pump_rate
            .is_none_or(|[lo, hi]| (lo == 0 && hi == 0) || (lo > 0 && lo <= hi));
        self.par.is_none_or(|a| a <= 247)
            && self.oled.is_none_or(|a| matches!(a, 0 | 0x3C | 0x3D))
            && soil_ok
            && cal_ok
            && ina_ok
            && rate_ok
            && self.lights.is_none_or(|l| l < 16)
            && self
                .scale_gain
                .is_none_or(|g| g.is_power_of_two() && g <= 128)
            && self
                .scale_rate
                .is_none_or(|r| matches!(r, 10 | 20 | 40 | 80 | 320))
            && self
                .scale_ldo_mv
                .is_none_or(|v| matches!(v, 2400 | 2700 | 3000))
            && self.battery_gauge.is_none_or(|g| g.is_valid())
            && self.kit0176.is_none_or(|k| {
                k.iter().all(|a| *a == 0 || (0x64..=0x67).contains(a))
                    && k.iter()
                        .enumerate()
                        .all(|(i, a)| *a == 0 || !k[..i].contains(a))
            })
    }
    /** This block with every field `newer` sets taken from `newer`: what a
    Node holds after two blocks, since an absent field keeps what it had. */
    #[must_use]
    pub fn merged(self, newer: Self) -> Self {
        Self {
            sht45: newer.sht45.or(self.sht45),
            veml7700: newer.veml7700.or(self.veml7700),
            par: newer.par.or(self.par),
            oled: newer.oled.or(self.oled),
            soil: newer.soil.or(self.soil),
            soil_cal: newer.soil_cal.or(self.soil_cal),
            tank: newer.tank.or(self.tank),
            leak: newer.leak.or(self.leak),
            tank_high: newer.tank_high.or(self.tank_high),
            pump_switch: newer.pump_switch.or(self.pump_switch),
            lights: newer.lights.or(self.lights),
            ina260: newer.ina260.or(self.ina260),
            husb238: newer.husb238.or(self.husb238),
            rain: newer.rain.or(self.rain),
            scale: newer.scale.or(self.scale),
            scale_low_power: newer.scale_low_power.or(self.scale_low_power),
            scale_channel_b: newer.scale_channel_b.or(self.scale_channel_b),
            scale_gain: newer.scale_gain.or(self.scale_gain),
            scale_rate: newer.scale_rate.or(self.scale_rate),
            scale_ldo_mv: newer.scale_ldo_mv.or(self.scale_ldo_mv),
            kit0176: newer.kit0176.or(self.kit0176),
            battery_gauge: newer.battery_gauge.or(self.battery_gauge),
            pump_rate: newer.pump_rate.or(self.pump_rate),
        }
    }
    /** Whether it sets anything beyond the monitoring fields of 2026-12-23. */
    #[must_use]
    pub const fn needs_hardware_feature(&self) -> bool {
        self.soil.is_some()
            || self.soil_cal.is_some()
            || self.tank.is_some()
            || self.leak.is_some()
            || self.tank_high.is_some()
            || self.pump_switch.is_some()
            || self.lights.is_some()
            || self.ina260.is_some()
            || self.husb238.is_some()
            || self.rain.is_some()
            || self.scale.is_some()
            || self.scale_low_power.is_some()
            || self.scale_channel_b.is_some()
            || self.scale_gain.is_some()
            || self.scale_rate.is_some()
            || self.scale_ldo_mv.is_some()
            || self.kit0176.is_some()
            || self.battery_gauge.is_some()
            || self.pump_rate.is_some()
    }
}
/// Config validation failure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ConfigError {
    TelemetryInterval,
    PumpRate,
    /// `pump.run_limit_seconds` or `pump.cooldown_seconds` is out of range.
    PumpLimits,
    TankMinimum,
    /// `power.wake_interval_seconds` is outside the range the status side
    /// publishes. **Rejected, never clamped** (ADR-011).
    WakeInterval,
    /// `power.sensor_warmup_ms` is outside 0..=60000 (mqtt-v1.md §5.7).
    SensorWarmup,
    /// `peripherals` names an address out of range (PRD 132).
    Peripherals,
    /// `power.awake_budget_seconds` is outside 5..=300 (mqtt-v1.md §5.7).
    ///
    /// The floor matters: a budget short enough to end a wake before its
    /// readings are published would be a Node that samples nothing.
    AwakeBudget,
}
/// Shortest peripheral warm-up a configuration may ask for.
pub const SENSOR_WARMUP_MIN_MS: u32 = 0;
/// Longest peripheral warm-up a configuration may ask for.
pub const SENSOR_WARMUP_MAX_MS: u32 = 60_000;
/// Shortest idle awake budget a configuration may ask for.
pub const AWAKE_BUDGET_MIN_SECONDS: u32 = 5;
/// Longest idle awake budget a configuration may ask for.
pub const AWAKE_BUDGET_MAX_SECONDS: u32 = 300;
impl NodeConfig {
    /** Rejects, never clamps, invalid configuration. */
    pub fn validate(&self) -> Result<(), ConfigError> {
        if !(10..=3600).contains(&self.telemetry_interval_seconds) {
            return Err(ConfigError::TelemetryInterval);
        }
        if !self.pump.ml_per_second.is_finite() || !(0.1..=100.0).contains(&self.pump.ml_per_second)
        {
            return Err(ConfigError::PumpRate);
        }
        if self
            .pump
            .run_limit_seconds
            .is_some_and(|s| !(1..=crate::safety::FIRMWARE_MAX_RUN_SECONDS).contains(&s))
            || self.pump.cooldown_seconds.is_some_and(|s| s > 86_400)
        {
            return Err(ConfigError::PumpLimits);
        }
        if !self.tank.min_percent.is_finite() || !(0.0..=100.0).contains(&self.tank.min_percent) {
            return Err(ConfigError::TankMinimum);
        }
        // The bounds are the status side's, not a second copy: a Node may not
        // be *configured* to sleep for a duration it could not legally
        // *announce*, and one constant cannot drift from the other.
        if let Some(power) = self.power
            && power.effective_mode() == PowerMode::Battery
            && let Some(seconds) = power.wake_interval_seconds
            && !(SLEEP_WAKE_INTERVAL_MIN_SECONDS..=SLEEP_WAKE_INTERVAL_MAX_SECONDS)
                .contains(&seconds)
        {
            return Err(ConfigError::WakeInterval);
        }
        if self.peripherals.is_some_and(|p| !p.is_valid()) {
            return Err(ConfigError::Peripherals);
        }
        if let Some(power) = self.power {
            if let Some(ms) = power.sensor_warmup_ms
                && !(SENSOR_WARMUP_MIN_MS..=SENSOR_WARMUP_MAX_MS).contains(&ms)
            {
                return Err(ConfigError::SensorWarmup);
            }
            if let Some(seconds) = power.awake_budget_seconds
                && !(AWAKE_BUDGET_MIN_SECONDS..=AWAKE_BUDGET_MAX_SECONDS).contains(&seconds)
            {
                return Err(ConfigError::AwakeBudget);
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_wake_report_is_optional_and_tolerates_a_newer_failure() {
        let old: PowerStatus = serde_json::from_str(r#"{"mode":"battery"}"#).unwrap();
        assert_eq!(old.cycle, None);
        let new: PowerStatus = serde_json::from_str(
            r#"{"mode":"battery","cycle":{"wake_count":4,"last_failure":"dns"}}"#,
        )
        .unwrap();
        let cycle = new.cycle.unwrap();
        assert_eq!(cycle.wake_count, 4);
        assert_eq!(cycle.last_failure, Some(WakeFailure::Unknown));
        assert!(!cycle.telemetry_acked);
    }

    #[test]
    fn config_rejects_each_range_and_ignores_smuggling() {
        let json = r#"{"config_version":1,"telemetry_interval_seconds":300,"pump":{"ml_per_second":8.2,"enabled":true},"tank":{"min_percent":15},"sensors":{},"ntp_server":"bad","max_ml_per_run":9999}"#;
        let c: NodeConfig = serde_json::from_str(json).unwrap();
        assert!(c.validate().is_ok());
        let mut x = c;
        x.telemetry_interval_seconds = 9;
        assert_eq!(x.validate(), Err(ConfigError::TelemetryInterval));
        let mut x = c;
        x.pump.ml_per_second = 0.;
        assert_eq!(x.validate(), Err(ConfigError::PumpRate));
        for (run, pause) in [(Some(0), None), (Some(21), None), (None, Some(86_401))] {
            let mut x = c;
            x.pump.run_limit_seconds = run;
            x.pump.cooldown_seconds = pause;
            assert_eq!(x.validate(), Err(ConfigError::PumpLimits));
        }
        let mut x = c;
        x.tank.min_percent = 101.;
        assert_eq!(x.validate(), Err(ConfigError::TankMinimum));
    }
    #[test]
    fn an_older_or_newer_manifest_is_read_conservatively() {
        // No manifest at all: today's flashed firmware.
        let old: NodeCapabilities = serde_json::from_str(
            r#"{"sensors":[{"sensor_id":"soil-1","point":"soil-1","kinds":["soil_moisture"],"present":true,"healthy":true,"errors":0}],"actuators":[]}"#,
        )
        .unwrap();
        assert_eq!(old.sensors[0].hardware, ComponentHardware::default());
        assert!(!serde_json::to_string(&old).unwrap().contains("evidence"));
        // A later one, with values this version does not know.
        let new: SensorCapability = serde_json::from_str(
            r#"{"sensor_id":"x-0","point":"air","kinds":["co2"],"present":true,"healthy":true,"errors":0,"model":"scd99","bus":"i2c","evidence":"certified","extra":1}"#,
        )
        .unwrap();
        assert_eq!(new.hardware.evidence, Some(Evidence::Unknown));
        assert_eq!(new.hardware.model.as_deref(), Some("scd99"));
        let firmware: FirmwareInfo =
            serde_json::from_str(r#"{"update":"three_slot","security_epoch":4}"#).unwrap();
        assert_eq!(firmware.update, UpdateSupport::Unknown);
    }
    #[test]
    fn status_without_actuators_is_normal() {
        let s = NodeStatus {
            boot_generation: 1,
            status: NodeStatusValue::Online,
            reason: None,
            firmware_version: None,
            protocol_version: Some(1),
            applied_config_version: None,
            uptime_ms: None,
            free_heap_bytes: None,
            rssi_dbm: None,
            applied_policy_versions: BTreeMap::new(),
            connectivity: None,
            power: None,
            capabilities: NodeCapabilities::default(),
            limits: None,
            hardware: None,
            firmware: None,
            commands: None,
            water_usage: None,
            pump_blocks: None,
            memory: None,
            cameras: None,
            update: None,
            config_rejected: None,
        };
        let value = serde_json::to_string(&s).unwrap();
        assert!(
            serde_json::from_str::<NodeStatus>(&value)
                .unwrap()
                .capabilities
                .actuators
                .is_empty()
        );
    }
    #[test]
    fn power_mode_unknown_is_always_on_and_sleep_is_bounded() {
        let mode: PowerMode = serde_json::from_str("\"future_mode\"").unwrap();
        assert_eq!(mode.effective(), PowerMode::AlwaysOn);
        let power = PowerStatus {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(900),
            expected_wake_ms: Some(u64::MAX),
            wake_reason: Some(WakeReason::Timer),
            battery_mv: Some(3_280),
            awake_ms: Some(4_120),
            cycle: None,
        };
        let mut status = NodeStatus {
            boot_generation: 1,
            status: NodeStatusValue::Offline,
            reason: Some("sleeping".into()),
            firmware_version: None,
            protocol_version: Some(1),
            applied_config_version: None,
            uptime_ms: None,
            free_heap_bytes: None,
            rssi_dbm: None,
            applied_policy_versions: BTreeMap::new(),
            connectivity: None,
            power: Some(Box::new(power)),
            capabilities: NodeCapabilities::default(),
            limits: None,
            hardware: None,
            firmware: None,
            commands: None,
            water_usage: None,
            pump_blocks: None,
            memory: None,
            cameras: None,
            update: None,
            config_rejected: None,
        };
        assert_eq!(status.validate(), Ok(()));
        assert_eq!(status.announced_sleep_interval_seconds(), Some(900));
        assert_eq!(status.declared_power_mode(), Some(PowerMode::Battery));
        status.power.as_mut().unwrap().wake_interval_seconds = Some(29);
        assert_eq!(status.validate(), Err(StatusError::SleepWakeInterval));
        assert_eq!(status.announced_sleep_interval_seconds(), None);
        status.power.as_mut().unwrap().wake_interval_seconds = Some(86_401);
        assert_eq!(status.validate(), Err(StatusError::SleepWakeInterval));
        status.power = None;
        assert_eq!(status.validate(), Err(StatusError::SleepWakeInterval));
        assert_eq!(status.declared_power_mode(), None);
    }
    /// Negative controls for the two directions the rule must never take:
    /// a sleep claim from a non-battery declaration, and an unknown mode that
    /// resolves to an explicit always-on rather than to "declared nothing".
    #[test]
    fn a_sleep_claim_without_a_battery_declaration_opens_no_window() {
        let mut status = NodeStatus {
            boot_generation: 1,
            status: NodeStatusValue::Offline,
            reason: Some("sleeping".into()),
            firmware_version: None,
            protocol_version: Some(1),
            applied_config_version: None,
            uptime_ms: None,
            free_heap_bytes: None,
            rssi_dbm: None,
            applied_policy_versions: BTreeMap::new(),
            connectivity: None,
            power: Some(Box::new(PowerStatus {
                mode: PowerMode::Unknown,
                wake_interval_seconds: Some(900),
                expected_wake_ms: None,
                wake_reason: None,
                battery_mv: None,
                awake_ms: None,
                cycle: None,
            })),
            capabilities: NodeCapabilities::default(),
            limits: None,
            hardware: None,
            firmware: None,
            commands: None,
            water_usage: None,
            pump_blocks: None,
            memory: None,
            cameras: None,
            update: None,
            config_rejected: None,
        };
        assert!(status.announces_sleep());
        assert_eq!(status.announced_sleep_interval_seconds(), None);
        assert_eq!(status.declared_power_mode(), Some(PowerMode::AlwaysOn));
        assert_eq!(status.validate(), Err(StatusError::SleepWakeInterval));
        status.power.as_mut().unwrap().mode = PowerMode::AlwaysOn;
        assert_eq!(status.announced_sleep_interval_seconds(), None);
        status.reason = Some("connection_lost".into());
        assert!(!status.announces_sleep());
        assert_eq!(status.validate(), Ok(()));
    }
    /// A v1 status written before ADR-018 must still decode, declare nothing,
    /// and never look like a sleep announcement.
    #[test]
    fn a_pre_adr_018_status_declares_no_power_mode() {
        let json = r#"{"boot_generation":3,"status":"offline","reason":"connection_lost","protocol_version":1}"#;
        let status: NodeStatus = serde_json::from_str(json).unwrap();
        assert_eq!(status.declared_power_mode(), None);
        assert_eq!(status.announced_sleep_interval_seconds(), None);
        assert!(!status.announces_sleep());
        assert_eq!(status.validate(), Ok(()));
        assert!(!serde_json::to_string(&status).unwrap().contains("power"));
    }
}

#[cfg(test)]
mod power_mode {
    use super::*;
    use alloc::format;

    fn config() -> NodeConfig {
        NodeConfig {
            config_version: 9,
            telemetry_interval_seconds: 900,
            pump: PumpConfig {
                ml_per_second: 8.2,
                enabled: true,
                run_limit_seconds: None,
                cooldown_seconds: None,
            },
            tank: TankConfig { min_percent: 15.0 },
            sensors: SensorConfig::default(),
            power: None,
            peripherals: None,
        }
    }

    /// An absent block is what a pre-ADR-018 configuration carries. It declares
    /// nothing, and it must keep meaning always-on.
    #[test]
    fn an_absent_power_block_decodes_to_always_on() {
        let json = r#"{"config_version":9,"telemetry_interval_seconds":900,"pump":{"ml_per_second":8.2,"enabled":true},"tank":{"min_percent":15.0}}"#;
        let decoded: NodeConfig = serde_json::from_str(json).unwrap();
        assert_eq!(decoded.power, None);
        assert_eq!(decoded.validate(), Ok(()));
        assert!(!serde_json::to_string(&decoded).unwrap().contains("power"));
    }

    /// An unrecognised mode resolves to always-on: sleeping is the branch that
    /// makes a Node unreachable, and uncertainty must not take it.
    #[test]
    fn an_unrecognised_mode_decodes_to_always_on() {
        let json = r#"{"config_version":9,"telemetry_interval_seconds":900,"pump":{"ml_per_second":8.2,"enabled":true},"tank":{"min_percent":15.0},"power":{"mode":"solar_only","wake_interval_seconds":5}}"#;
        let decoded: NodeConfig = serde_json::from_str(json).unwrap();
        let power = decoded.power.unwrap();
        assert_eq!(power.mode, PowerMode::Unknown);
        assert_eq!(power.effective_mode(), PowerMode::AlwaysOn);
        assert_eq!(
            decoded.validate(),
            Ok(()),
            "an always-on Node has no wake interval to bound"
        );
    }

    /// Rejected, never clamped - and against the *same* bounds the status side
    /// publishes, so a Node cannot be configured to sleep for a duration it
    /// could not legally announce.
    #[test]
    fn a_wake_interval_outside_its_range_is_rejected_not_clamped() {
        for seconds in [0, 1, SLEEP_WAKE_INTERVAL_MIN_SECONDS - 1] {
            let mut candidate = config();
            candidate.power = Some(PowerConfig {
                mode: PowerMode::Battery,
                wake_interval_seconds: Some(seconds),
                ..PowerConfig::default()
            });
            assert_eq!(
                candidate.validate(),
                Err(ConfigError::WakeInterval),
                "{seconds} s"
            );
            assert_eq!(
                candidate.power.unwrap().wake_interval_seconds,
                Some(seconds),
                "validation never rewrites the value it refuses"
            );
        }
        let mut candidate = config();
        candidate.power = Some(PowerConfig {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(SLEEP_WAKE_INTERVAL_MAX_SECONDS + 1),
            ..PowerConfig::default()
        });
        assert_eq!(candidate.validate(), Err(ConfigError::WakeInterval));

        // Both bounds are inclusive, and they are the status side's constants.
        for seconds in [
            SLEEP_WAKE_INTERVAL_MIN_SECONDS,
            SLEEP_WAKE_INTERVAL_MAX_SECONDS,
        ] {
            let mut candidate = config();
            candidate.power = Some(PowerConfig {
                mode: PowerMode::Battery,
                wake_interval_seconds: Some(seconds),
                ..PowerConfig::default()
            });
            assert_eq!(candidate.validate(), Ok(()), "{seconds} s");
        }
    }

    /// The other two documented ranges, refused rather than trimmed.
    #[test]
    fn the_warmup_and_budget_ranges_are_enforced_too() {
        let bounded = |warmup: Option<u32>, budget: Option<u32>| {
            let mut candidate = config();
            candidate.power = Some(PowerConfig {
                mode: PowerMode::Battery,
                wake_interval_seconds: Some(900),
                sensor_warmup_ms: warmup,
                awake_budget_seconds: budget,
            });
            candidate.validate()
        };
        assert_eq!(bounded(Some(60_001), None), Err(ConfigError::SensorWarmup));
        assert_eq!(bounded(Some(60_000), None), Ok(()));
        assert_eq!(bounded(Some(0), None), Ok(()));
        assert_eq!(bounded(None, Some(4)), Err(ConfigError::AwakeBudget));
        assert_eq!(bounded(None, Some(301)), Err(ConfigError::AwakeBudget));
        assert_eq!(bounded(None, Some(5)), Ok(()));
        assert_eq!(bounded(None, Some(300)), Ok(()));
        assert_eq!(bounded(None, None), Ok(()), "both are optional");
    }

    #[test]
    fn an_unrecognised_wake_reason_decodes_rather_than_failing() {
        let reason: WakeReason = serde_json::from_str("\"brownout\"").unwrap();
        assert_eq!(
            reason,
            WakeReason::Unknown,
            "a diagnostic nobody acts on must never take a fleet offline"
        );
        for (wire, expected) in [
            ("timer", WakeReason::Timer),
            ("cold_boot", WakeReason::ColdBoot),
            ("external", WakeReason::External),
            ("watchdog", WakeReason::Watchdog),
        ] {
            let decoded: WakeReason = serde_json::from_str(&format!("\"{wire}\"")).unwrap();
            assert_eq!(decoded, expected);
            assert_eq!(
                serde_json::to_string(&decoded).unwrap(),
                format!("\"{wire}\"")
            );
        }
    }

    /// The power block round-trips through a status without losing a field.
    #[test]
    fn the_status_power_block_round_trips_with_a_typed_wake_reason() {
        let power = PowerStatus {
            mode: PowerMode::Battery,
            wake_interval_seconds: Some(900),
            expected_wake_ms: Some(900_000),
            wake_reason: Some(WakeReason::Timer),
            battery_mv: Some(3_940),
            awake_ms: Some(4_120),
            cycle: None,
        };
        let encoded = serde_json::to_string(&power).unwrap();
        assert!(encoded.contains("\"wake_reason\":\"timer\""), "{encoded}");
        assert_eq!(
            serde_json::from_str::<PowerStatus>(&encoded).unwrap(),
            power
        );
    }
}

#[cfg(test)]
mod scale_peripherals {
    use super::*;

    #[test]
    fn scale_parameters_and_kit_addresses_are_checked_and_merged() {
        let ok = PeripheralConfig {
            scale: Some(true),
            scale_channel_b: Some(true),
            scale_gain: Some(64),
            scale_rate: Some(10),
            scale_ldo_mv: Some(3000),
            kit0176: Some([0x64, 0x67, 0, 0]),
            ..PeripheralConfig::default()
        };
        assert!(ok.is_valid() && ok.needs_hardware_feature());
        for bad in [
            PeripheralConfig {
                scale_gain: Some(3),
                ..ok
            },
            PeripheralConfig {
                scale_gain: Some(0),
                ..ok
            },
            PeripheralConfig {
                scale_rate: Some(100),
                ..ok
            },
            PeripheralConfig {
                scale_ldo_mv: Some(3300),
                ..ok
            },
            PeripheralConfig {
                kit0176: Some([0x68, 0, 0, 0]),
                ..ok
            },
            PeripheralConfig {
                kit0176: Some([0x65, 0, 0x65, 0]),
                ..ok
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
        // An older block without the new fields keeps what the Node has.
        let older = PeripheralConfig {
            scale: Some(true),
            ..PeripheralConfig::default()
        };
        let merged = ok.merged(older);
        assert_eq!(merged.kit0176, ok.kit0176);
        assert_eq!(merged.scale_gain, Some(64));
        let json = serde_json::to_string(&older).unwrap();
        assert_eq!(json, r#"{"scale":true}"#, "absent fields stay off the wire");
    }
}

#[cfg(test)]
mod gauge_peripherals {
    use super::*;

    #[test]
    fn gauge_parameters_are_checked_per_driver_and_travel_as_json() {
        let bq = GaugeConfig {
            driver: GaugeDriver::Bq27441,
            address: 0x55,
            chem_id: 0x0128,
            design_capacity_mah: 5000,
            design_energy_mwh: 18_500,
            terminate_mv: 3200,
            taper_rate: 833,
            low_power: false,
        };
        assert!(bq.is_valid());
        let max = GaugeConfig {
            driver: GaugeDriver::Max17043,
            ..GaugeConfig::default()
        };
        assert!(max.is_valid());
        for bad in [
            GaugeConfig {
                design_capacity_mah: 9000,
                ..bq
            },
            GaugeConfig {
                terminate_mv: 2400,
                ..bq
            },
            GaugeConfig {
                taper_rate: 2001,
                ..bq
            },
            GaugeConfig {
                address: 0x36,
                ..bq
            },
            // A MAX17043 has nothing to configure: a capacity would be ignored.
            GaugeConfig {
                design_capacity_mah: 5000,
                ..max
            },
            // The HAT has no documented sleep command.
            GaugeConfig {
                driver: GaugeDriver::Dfr0528,
                low_power: true,
                ..GaugeConfig::default()
            },
        ] {
            assert!(!bad.is_valid(), "{bad:?}");
        }
        let block = PeripheralConfig {
            battery_gauge: Some(bq),
            ..PeripheralConfig::default()
        };
        assert!(block.is_valid() && block.needs_hardware_feature());
        let json = serde_json::to_value(block).unwrap();
        assert_eq!(json["battery_gauge"]["driver"], "bq27441");
        assert_eq!(json["battery_gauge"]["design_capacity_mah"], 5000);
        let back: PeripheralConfig = serde_json::from_value(json).unwrap();
        assert_eq!(back, block);
        // An older Node's block has no gauge and keeps the one it has.
        assert_eq!(
            block.merged(PeripheralConfig::default()).battery_gauge,
            Some(bq)
        );
        for d in [
            GaugeDriver::None,
            GaugeDriver::Max17043,
            GaugeDriver::Bq27441,
            GaugeDriver::Dfr0528,
        ] {
            assert_eq!(GaugeDriver::parse(d.as_str()), Some(d));
        }
    }
}
