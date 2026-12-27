//! Management of one Node: firmware updates, rollback and remote diagnostics
//! (protocol §5.17, ADR-026, M13-023, M13-027).
//!
//! One Hub-to-Node topic, `commands/manage`, carries every action, so a new
//! action is not a new subscription. No action can start an actuator. Progress
//! and the result of an update travel in the retained `node.status`
//! ([`UpdateReport`]), so a Hub that restarts reads the newest state from the
//! broker. Diagnostics answer on `diagnostics` ([`NodeDiagnostics`]).
use crate::{CommandId, UtcMillis};
use alloc::string::String;
use alloc::vec::Vec;
use serde::{Deserialize, Serialize};

/// What a management command asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ManageAction {
    /// Download, check and install a signed release, then restart into it.
    Update,
    /// Stop a download. Refused once the new image is selected.
    CancelUpdate,
    /// Restart into the image in the other slot, if the Node confirmed it before.
    Rollback,
    /// Answer once on `diagnostics`.
    Diagnostics,
    /// Change how much the Node logs, for a bounded time.
    LogLevel,
    /// Restart now, with the pump off. Refused during a dose, an update, or
    /// within two minutes of the last requested restart.
    Restart,
    /// Flash the board's LED for a few seconds, so a person finds it. Changes
    /// nothing else.
    Identify,
    /// An action this Node does not know: refused as `unsupported`.
    #[serde(other)]
    Unknown,
}

/// Where and what a Node downloads for an update.
///
/// The Node connects to the host of its own broker on `port`, the Hub's
/// Node-facing listener, and sends `token` as a bearer token. The token is
/// bound to this Node, this release and this command, and expires.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FirmwareDownload {
    /// Release id in the Hub's registry.
    pub release_id: String,
    /// The version the image reports.
    pub version: String,
    /// The release number, strictly increasing.
    pub release: u32,
    /// Image size in bytes, from the signed manifest.
    pub size: u32,
    /// SHA-256 of the signed manifest file, hex.
    pub manifest_sha256: String,
    /// TCP port of the Hub's download listener on the broker's host.
    pub port: u16,
    /// Path of the signed manifest.
    pub manifest_path: String,
    /// Path of the image.
    pub image_path: String,
    /// Bearer token for both paths.
    pub token: String,
}

/// The longest a temporary log level lasts.
pub const MAX_LOG_LEVEL_MINUTES: u16 = 120;

/// Verbosity of the Node's log.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogLevel {
    /// Errors only.
    Error,
    /// And warnings.
    Warn,
    /// The default.
    Info,
    /// More detail.
    Debug,
    /// Everything.
    Trace,
}

/// A temporary log level.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLevelRequest {
    /// The level.
    pub level: LogLevel,
    /// After this many minutes the default returns, 1 to
    /// [`MAX_LOG_LEVEL_MINUTES`].
    pub minutes: u16,
}

/// `command.manage` (Hub to Node, `commands/manage`, never retained).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManageCommand {
    /// Idempotency key. A repeat gets the stored answer and does nothing again.
    pub command_id: CommandId,
    /// What to do.
    pub action: ManageAction,
    /// For `update`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<FirmwareDownload>,
    /// For `log_level`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub log_level: Option<LogLevelRequest>,
    /// Hub issue time.
    pub issued_at_ms: UtcMillis,
    /// The Node refuses it after this, and while its clock is unsynchronised.
    pub expires_at_ms: UtcMillis,
}

/// Why a management command is malformed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ManageError {
    /// Expiry not after issue.
    Expiry,
    /// `update` without a download, or a download that is not plausible.
    Download,
    /// `log_level` without a level, or minutes out of range.
    LogLevel,
}

impl ManageCommand {
    /// Checks the fields an action needs.
    ///
    /// # Errors
    /// The first missing or implausible field.
    pub fn validate(&self) -> Result<(), ManageError> {
        if self.expires_at_ms <= self.issued_at_ms {
            return Err(ManageError::Expiry);
        }
        match self.action {
            ManageAction::Update => {
                let d = self.update.as_ref().ok_or(ManageError::Download)?;
                let path_ok = |p: &str| p.starts_with('/') && p.len() <= 200 && !p.contains("..");
                if d.size == 0
                    || d.port == 0
                    || d.token.is_empty()
                    || d.token.len() > 128
                    || !path_ok(&d.manifest_path)
                    || !path_ok(&d.image_path)
                {
                    return Err(ManageError::Download);
                }
            }
            ManageAction::LogLevel => {
                let l = self.log_level.ok_or(ManageError::LogLevel)?;
                if l.minutes == 0 || l.minutes > MAX_LOG_LEVEL_MINUTES {
                    return Err(ManageError::LogLevel);
                }
            }
            _ => {}
        }
        Ok(())
    }
}

/// Where an update is.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpdateState {
    /// The command arrived and passed its checks; the download starts.
    Accepted,
    /// The image is being written to the inactive slot.
    Downloading,
    /// Size and SHA-256 match; the slot is being selected.
    Verified,
    /// The Node restarts into the new image.
    Restarting,
    /// The new image runs and checks itself; the pump stays disabled.
    Trial,
    /// The new image confirmed itself. Final.
    Confirmed,
    /// The Node returned to the previous image. Final.
    RolledBack,
    /// Refused before anything was written. Final.
    Refused,
    /// Stopped by a fault while the running image was untouched. Final.
    Failed,
    /// Stopped on request. Final.
    Cancelled,
    /// A requested restart happened. Final.
    Completed,
    /// A state this Hub does not know.
    #[serde(other)]
    Unknown,
}

impl UpdateState {
    /// Whether nothing more happens for this command.
    #[must_use]
    pub const fn is_final(self) -> bool {
        matches!(
            self,
            Self::Confirmed
                | Self::RolledBack
                | Self::Refused
                | Self::Failed
                | Self::Cancelled
                | Self::Completed
        )
    }

    /// The wire name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Accepted => "accepted",
            Self::Downloading => "downloading",
            Self::Verified => "verified",
            Self::Restarting => "restarting",
            Self::Trial => "trial",
            Self::Confirmed => "confirmed",
            Self::RolledBack => "rolled_back",
            Self::Refused => "refused",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Completed => "completed",
            Self::Unknown => "unknown",
        }
    }
}

/// The newest update of a Node, in its `node.status`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpdateReport {
    /// The command, when one caused it. Absent for a rollback the bootloader
    /// did by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<CommandId>,
    /// `update`, `rollback` or `restart`.
    pub action: ManageAction,
    /// Where it is.
    pub state: UpdateState,
    /// Version the update installs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_version: Option<String>,
    /// Release the update installs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_release: Option<u32>,
    /// The version that ran before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from_version: Option<String>,
    /// Bytes written so far.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_done: Option<u32>,
    /// Image size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_total: Option<u32>,
    /// Why it was refused, failed or rolled back: a code such as
    /// `signature_invalid`, `pump_running` or `trial_timeout`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// Node time of the last change, when synchronised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub at_ms: Option<UtcMillis>,
}

/// The most log lines one answer carries.
pub const MAX_LOG_LINES: usize = 40;
/// The longest log line, in bytes.
pub const MAX_LOG_TEXT: usize = 160;

/// One line of the Node's recent log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LogLine {
    /// Milliseconds since this start.
    pub uptime_ms: u64,
    /// Level.
    pub level: LogLevel,
    /// The text, at most [`MAX_LOG_TEXT`] bytes. Never holds a credential:
    /// lines that name one are dropped before they are stored.
    pub text: String,
}

/// Health of one Component, as the Node sees it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ComponentHealth {
    /// Component id.
    pub id: String,
    /// Whether it answers.
    pub healthy: bool,
    /// Errors since this start.
    pub errors: u32,
    /// For a Modbus part: what its exchanges ended in since this start
    /// (M13-057). Counted by the Node, not measured on the wire.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bus: Option<BusCounters>,
}

/// The exchanges of one Modbus part.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BusCounters {
    /// Valid answers.
    pub ok: u32,
    /// No answer in time.
    pub no_answer: u32,
    /// An answer with a wrong checksum.
    pub crc: u32,
    /// An answer of the wrong address, function, length or range.
    pub frame: u32,
}

/// `node.diagnostics` (Node to Hub, `diagnostics`, never retained). Sent only
/// in answer to a `diagnostics` command, at most once a minute.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeDiagnostics {
    /// The command it answers.
    pub command_id: CommandId,
    /// Firmware version.
    pub firmware_version: String,
    /// Release number of the image.
    pub release: u32,
    /// Git commit the image was built from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git_commit: Option<String>,
    /// Build time.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub built_at: Option<String>,
    /// Running slot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_slot: Option<String>,
    /// Time since this start.
    pub uptime_ms: u64,
    /// Why the chip last started, for example `power_on`, `panic`, `task_watchdog`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reset_reason: Option<String>,
    /// The message and place of the last panic, kept across the restart it
    /// caused; at most [`MAX_LOG_TEXT`] bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_panic: Option<String>,
    /// Stored start counter of the Node, to spot a restart loop.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot_generation: Option<u64>,
    /// Free heap now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub free_heap_bytes: Option<u32>,
    /// Least free heap since this start.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_free_heap_bytes: Option<u32>,
    /// Wi-Fi signal.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rssi_dbm: Option<i16>,
    /// Broker connections since this start, the first included.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mqtt_connects: Option<u32>,
    /// The IPv4 address the Node has on its network, as text, when it knows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ip_address: Option<String>,
    /// Whether the clock is synchronised from the Hub.
    pub clock_synced: bool,
    /// The log level in force.
    pub log_level: LogLevel,
    /// Components with errors or without an answer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub components: Vec<ComponentHealth>,
    /// I2C addresses that acknowledged when probed, of those the catalog
    /// knows (M13-057); absent when no bus is built or a dose was in flight.
    /// An acknowledgement is no proof of a model.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub i2c_found: Option<Vec<u8>>,
    /// The newest update, with its failure or rollback reason.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<UpdateReport>,
    /// The newest log lines, oldest first.
    #[serde(default)]
    pub logs: Vec<LogLine>,
    /// Lines that did not fit since the last answer.
    #[serde(default)]
    pub logs_dropped: u32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    fn command(action: ManageAction) -> ManageCommand {
        ManageCommand {
            command_id: CommandId::from_uuid(Uuid::nil()),
            action,
            update: None,
            log_level: None,
            issued_at_ms: UtcMillis(1),
            expires_at_ms: UtcMillis(2),
        }
    }

    #[test]
    fn an_unknown_action_parses_as_unknown() {
        let json = r#"{"command_id":"00000000-0000-0000-0000-000000000000","action":"format_flash","issued_at_ms":1,"expires_at_ms":2}"#;
        let c: ManageCommand = serde_json::from_str(json).unwrap();
        assert_eq!(c.action, ManageAction::Unknown);
        let s: UpdateState = serde_json::from_str("\"later\"").unwrap();
        assert_eq!(s, UpdateState::Unknown);
    }

    #[test]
    fn an_update_needs_a_plausible_download() {
        let mut c = command(ManageAction::Update);
        assert_eq!(c.validate(), Err(ManageError::Download));
        c.update = Some(FirmwareDownload {
            release_id: "r".into(),
            version: "v".into(),
            release: 1,
            size: 10,
            manifest_sha256: "00".into(),
            port: 8091,
            manifest_path: "/ingest/v1/firmware/r/manifest".into(),
            image_path: "/ingest/v1/firmware/r/image".into(),
            token: "t".into(),
        });
        assert_eq!(c.validate(), Ok(()));
        if let Some(d) = c.update.as_mut() {
            d.image_path = "/../etc".into();
        }
        assert_eq!(c.validate(), Err(ManageError::Download));
        c.expires_at_ms = UtcMillis(1);
        assert_eq!(c.validate(), Err(ManageError::Expiry));
    }

    #[test]
    fn a_log_level_is_bounded() {
        let mut c = command(ManageAction::LogLevel);
        assert_eq!(c.validate(), Err(ManageError::LogLevel));
        c.log_level = Some(LogLevelRequest {
            level: LogLevel::Debug,
            minutes: MAX_LOG_LEVEL_MINUTES + 1,
        });
        assert_eq!(c.validate(), Err(ManageError::LogLevel));
        c.log_level = Some(LogLevelRequest {
            level: LogLevel::Debug,
            minutes: 10,
        });
        assert_eq!(c.validate(), Ok(()));
    }
}
