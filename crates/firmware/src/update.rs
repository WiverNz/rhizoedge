//! The update of one Node, from the command to the confirmed image or the
//! return to the old one ([Node OTA], ADR-026).
//!
//! Every decision is here, host-tested, and shared by the firmware and the
//! simulator. A chip family implements only [`FirmwareSlot`] (slot access) and
//! [`RecordStore`] (one small record that the stored state of older images
//! never touches), and moves the bytes.
//!
//! Order that matters:
//!
//! - The record is stored **before** the slot is selected, and before a
//!   rollback restart, so the next start knows what it is looking at.
//! - From acceptance to confirmation [`Updater::blocks_pump`] is true: the
//!   caller refuses every watering with `updating` and keeps the pump off.
//! - The new image confirms itself only after the self-test: stored state
//!   readable, broker connected, time from the Hub. A missing sensor does not
//!   fail it. Five minutes without that, or a restart, returns to the old image.
//!
//! [Node OTA]: ../../../docs/architecture/node-ota.md
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use rhizo_mqtt_contract::payload::{
    FirmwareDownload, LogLevelRequest, ManageAction, ManageCommand, UpdateReport, UpdateState,
};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use serde::{Deserialize, Serialize};

use crate::{ImageDigest, Running, TrustStore};

/// Version of the stored-state format this code writes. An image with a lower
/// one is refused, because it might not read what this one stored.
pub const STATE_SCHEMA: u16 = 1;
/// Security epoch of images built from this source.
pub const SECURITY_EPOCH: u32 = 1;
/// The release number baked in by `scripts/firmware/firmware-release.py`; 0 for a build
/// without it, which any signed release replaces.
pub const FIRMWARE_RELEASE: u32 = parse_release(option_env!("RHIZO_FIRMWARE_RELEASE"));
/// How long the new image may take to pass its self-test.
pub const TRIAL_LIMIT_MS: u64 = 5 * 60_000;
/// How long a download may take, from acceptance to the selected slot.
pub const DOWNLOAD_LIMIT_MS: u64 = 10 * 60_000;
/// Command ids kept to answer a repeat without acting again.
pub const RECENT_COMMANDS: usize = 8;
/// Diagnostics are answered at most this often.
pub const DIAGNOSTICS_INTERVAL_MS: u64 = 60_000;
/// Requested restarts are at least this far apart, by the Hub's clock.
pub const RESTART_INTERVAL_MS: i64 = 120_000;

pub(crate) const fn parse_release(text: Option<&str>) -> u32 {
    let Some(text) = text else { return 0 };
    let bytes = text.as_bytes();
    let mut value: u32 = 0;
    let mut i = 0;
    while i < bytes.len() {
        let d = bytes[i];
        if d < b'0' || d > b'9' {
            return 0;
        }
        value = value.saturating_mul(10).saturating_add((d - b'0') as u32);
        i += 1;
    }
    value
}

/// A slot operation failed; the text is a short code for the report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotError(pub &'static str);

/// Access to the two application slots of one chip family.
pub trait FirmwareSlot {
    /// Size of the slot an update would write.
    fn inactive_size(&self) -> u32;
    /// Opens the inactive slot for an image of `size` bytes.
    ///
    /// # Errors
    /// When the slot cannot be prepared.
    fn begin(&mut self, size: u32) -> Result<(), SlotError>;
    /// Appends bytes.
    ///
    /// # Errors
    /// On a flash error.
    fn write(&mut self, bytes: &[u8]) -> Result<(), SlotError>;
    /// Closes the slot; the chip's own image check runs here.
    ///
    /// # Errors
    /// When the chip refuses the image.
    fn finish(&mut self) -> Result<(), SlotError>;
    /// Drops a slot that was begun. The running image is untouched.
    fn abort(&mut self);
    /// Selects the written slot for the next start, on trial.
    ///
    /// # Errors
    /// When the slot cannot be selected.
    fn activate(&mut self) -> Result<(), SlotError>;
    /// Marks the running image good: no automatic return any more.
    ///
    /// # Errors
    /// On a flash error.
    fn confirm(&mut self) -> Result<(), SlotError>;
    /// Marks the running image bad. The caller restarts, and the bootloader
    /// starts the other image.
    ///
    /// # Errors
    /// On a flash error.
    fn reject(&mut self) -> Result<(), SlotError>;
    /// Whether the running image is on trial.
    fn pending_verify(&self) -> bool;
    /// Whether the other slot holds an image the bootloader accepts.
    fn other_valid(&self) -> bool;
    /// Selects the other, already confirmed image for the next start.
    ///
    /// # Errors
    /// When the slot cannot be selected.
    fn select_other(&mut self) -> Result<(), SlotError>;
    /// Name of the running slot, for example `ota_0`.
    fn running_slot(&self) -> String;
}

/// Where the [`OtaRecord`] is kept. Not inside the stored state of the
/// application, so an older image that rewrites its state cannot drop it.
pub trait RecordStore {
    /// The stored record, or `None`.
    fn load_record(&self) -> Option<OtaRecord>;
    /// Stores the record durably.
    ///
    /// # Errors
    /// On a flash error.
    fn store_record(&mut self, record: &OtaRecord) -> Result<(), SlotError>;
}

/// The update on its way to its first start.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Trial {
    /// The command that started it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command_id: Option<CommandId>,
    /// Version of the new image.
    pub target_version: String,
    /// Release of the new image.
    pub target_release: u32,
    /// Security epoch of the new image.
    pub security_epoch: u32,
    /// Version that ran before.
    pub from_version: String,
    /// Release that ran before.
    pub from_release: u32,
}

/// The confirmed image in the other slot, the one a rollback returns to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousImage {
    /// Its version.
    pub version: String,
    /// Its release.
    pub release: u32,
}

/// Everything an update keeps across restarts. Small, and only written on a
/// change of state, never per block.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct OtaRecord {
    /// Highest security epoch confirmed on this Node. Never lowered.
    #[serde(default)]
    pub security_epoch: u32,
    /// The newest update or rollback.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report: Option<UpdateReport>,
    /// Set from the selection of a new slot to its confirmation or return.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trial: Option<Trial>,
    /// The image a rollback may return to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub previous: Option<PreviousImage>,
    /// Recent management commands, newest last.
    #[serde(default)]
    pub recent: Vec<CommandId>,
    /// When the last requested restart was accepted, by the Hub's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_restart_at: Option<UtcMillis>,
}

/// The running image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Image<'a> {
    /// Version string.
    pub version: &'a str,
    /// Release number.
    pub release: u32,
}

/// What the Node is doing about safety when a command arrives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Activity {
    /// The pump output is on.
    pub pump_on: bool,
    /// A dose is recorded as started and not yet finished.
    pub dose_open: bool,
}

/// What the self-test of a new image has seen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Health {
    /// The stored state was read and passed its checks.
    pub state_ok: bool,
    /// The broker session is up.
    pub mqtt_connected: bool,
    /// Time came from the Hub, so the Hub answers.
    pub hub_time: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Phase {
    Idle,
    /// The command is accepted; the manifest is next.
    Accepted {
        download: FirmwareDownload,
        command_id: CommandId,
        since_ms: u64,
    },
    /// The image is being written.
    Writing {
        download: FirmwareDownload,
        command_id: CommandId,
        since_ms: u64,
        manifest: alloc::boxed::Box<crate::Manifest>,
        digest: ImageDigest,
        written: u32,
        reported_tenths: u32,
    },
    /// The new image runs and has not confirmed itself.
    Trial {
        since_ms: u64,
    },
}

impl PartialEq for ImageDigest {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}
impl Eq for ImageDigest {}
impl core::fmt::Debug for ImageDigest {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("ImageDigest")
    }
}

/// What the caller does after a command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Decision {
    /// A repeat of a command already handled: publish the status again, do nothing.
    Repeat,
    /// Refused; the report says why. Publish the status.
    Refused(&'static str),
    /// Download the signed manifest and then the image. Turn the pump and
    /// lights off; publish the status.
    Download(FirmwareDownload),
    /// The download stops: drop the connection. Publish the status.
    Cancelled,
    /// Restart now: the other image was selected. The status is stored.
    Restart,
    /// Send diagnostics once.
    Diagnostics,
    /// Diagnostics were sent less than a minute ago.
    DiagnosticsLater,
    /// Change the log level for a while.
    LogLevel(LogLevelRequest),
    /// Flash the status LED for a while (`rhizo_node_app::indicator`).
    Identify,
}

/// What the caller does after [`Updater::tick`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tick {
    /// Nothing changed.
    Nothing,
    /// The status changed: publish it.
    Changed,
    /// Restart now: the image was rejected and the bootloader returns.
    Restart,
}

/// The update state of one Node.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Updater {
    record: OtaRecord,
    phase: Phase,
    trust: TrustStore,
    now: Option<UtcMillis>,
    last_diagnostics_ms: Option<u64>,
}

impl Updater {
    /// Reads the record after a start and decides what the start means: a
    /// new image on trial, a return the bootloader made, or nothing.
    pub fn boot(
        store: &mut impl RecordStore,
        slot: &impl FirmwareSlot,
        running: Image<'_>,
        trust: TrustStore,
        mono_ms: u64,
    ) -> Self {
        let mut record = store.load_record().unwrap_or_default();
        let before = record.clone();
        let mut phase = Phase::Idle;
        let pending = slot.pending_verify();
        match record.trial.clone() {
            Some(t) if t.target_release == running.release => {
                if pending {
                    phase = Phase::Trial { since_ms: mono_ms };
                    record.report = Some(report_for(&t, UpdateState::Trial, None));
                } else {
                    // Confirmed, and the record was not written before power was lost.
                    confirmed(&mut record, &t);
                }
            }
            Some(t) => {
                // The new image did not stay: the bootloader went back.
                let reason = record
                    .report
                    .as_ref()
                    .filter(|r| r.state == UpdateState::RolledBack)
                    .and_then(|r| r.reason.clone())
                    .unwrap_or_else(|| "new_image_did_not_start".to_string());
                record.report = Some(report_for(&t, UpdateState::RolledBack, Some(&reason)));
                record.trial = None;
            }
            None if pending => {
                // On trial without a record of ours: confirm or return alike.
                let t = Trial {
                    command_id: None,
                    target_version: running.version.to_string(),
                    target_release: running.release,
                    security_epoch: SECURITY_EPOCH,
                    from_version: String::new(),
                    from_release: 0,
                };
                record.report = Some(report_for(&t, UpdateState::Trial, None));
                record.trial = Some(t);
                phase = Phase::Trial { since_ms: mono_ms };
            }
            None => {}
        }
        // A download that a reset, a crash or a power cut stopped has no
        // trial: it ends here, and the running image stays.
        if record.trial.is_none()
            && let Some(r) = record.report.as_mut()
            && r.action == ManageAction::Update
            && matches!(
                r.state,
                UpdateState::Accepted
                    | UpdateState::Downloading
                    | UpdateState::Verified
                    | UpdateState::Restarting
            )
        {
            r.state = UpdateState::Failed;
            r.reason = Some("interrupted".to_string());
        }
        // A requested rollback that came back on the same image did not take:
        // the bootloader refused it or put the image back. Report that, never
        // a return that did not happen.
        if let Some(r) = record.report.as_mut()
            && r.action == ManageAction::Rollback
            && r.state == UpdateState::RolledBack
            && r.target_release.is_some_and(|t| t != running.release)
            && r.from_version.as_deref() == Some(running.version)
        {
            r.state = UpdateState::Failed;
            r.reason = Some("rollback_did_not_start".to_string());
        }
        // A requested restart is complete once this start reads its record.
        if let Some(r) = record.report.as_mut()
            && r.action == ManageAction::Restart
            && r.state == UpdateState::Restarting
        {
            r.state = UpdateState::Completed;
        }
        if record != before {
            let _ = store.store_record(&record);
        }
        Self {
            record,
            phase,
            trust,
            now: None,
            last_diagnostics_ms: None,
        }
    }

    /// The record, for a status or a test.
    #[must_use]
    pub const fn record(&self) -> &OtaRecord {
        &self.record
    }

    /// The newest update, for `node.status`.
    #[must_use]
    pub fn report(&self) -> Option<UpdateReport> {
        self.record.report.clone()
    }

    /// From acceptance to confirmation: no watering, pump off and disabled,
    /// no offline watering, no sleep.
    #[must_use]
    pub const fn blocks_pump(&self) -> bool {
        !matches!(self.phase, Phase::Idle)
    }

    /// The running image has not confirmed itself.
    #[must_use]
    pub const fn on_trial(&self) -> bool {
        matches!(self.phase, Phase::Trial { .. })
    }

    /// Whether this image can install updates at all.
    #[must_use]
    pub fn client_ready(&self) -> bool {
        self.trust.is_usable()
    }

    /// The highest confirmed security epoch, at least this image's.
    #[must_use]
    pub fn security_epoch(&self) -> u32 {
        self.record.security_epoch.max(SECURITY_EPOCH)
    }

    /// Handles one `command.manage`.
    #[allow(clippy::too_many_arguments)]
    pub fn command(
        &mut self,
        cmd: &ManageCommand,
        now: Option<UtcMillis>,
        mono_ms: u64,
        activity: Activity,
        running: Image<'_>,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) -> Decision {
        self.now = now.or(self.now);
        if self.record.recent.contains(&cmd.command_id) {
            return Decision::Repeat;
        }
        if cmd.action == ManageAction::Unknown {
            return self.refusal(cmd, running, store, "unsupported");
        }
        if cmd.validate().is_err() {
            return self.refusal(cmd, running, store, "malformed_command");
        }
        let Some(now) = now else {
            return self.refusal(cmd, running, store, "clock_unsynced");
        };
        if now > cmd.expires_at_ms {
            return self.refusal(cmd, running, store, "expired");
        }
        match cmd.action {
            ManageAction::Restart => {
                if self.blocks_pump() {
                    return self.refusal(cmd, running, store, "update_running");
                }
                if activity.pump_on {
                    return self.refusal(cmd, running, store, "pump_running");
                }
                if activity.dose_open {
                    return self.refusal(cmd, running, store, "dose_open");
                }
                if self
                    .record
                    .last_restart_at
                    .is_some_and(|t| now.0.saturating_sub(t.0) < RESTART_INTERVAL_MS && now >= t)
                {
                    return self.refusal(cmd, running, store, "restart_too_soon");
                }
                self.record.report = Some(UpdateReport {
                    command_id: Some(cmd.command_id),
                    action: ManageAction::Restart,
                    state: UpdateState::Restarting,
                    target_version: Some(running.version.to_string()),
                    target_release: Some(running.release),
                    from_version: Some(running.version.to_string()),
                    bytes_done: None,
                    bytes_total: None,
                    reason: Some("requested".to_string()),
                    at_ms: self.now,
                });
                self.record.last_restart_at = Some(now);
                self.remember(cmd.command_id);
                // Stored before the restart: the next start reports it done.
                if store.store_record(&self.record).is_err() {
                    return self.refusal(cmd, running, store, "record_not_stored");
                }
                Decision::Restart
            }
            ManageAction::Diagnostics => {
                if self
                    .last_diagnostics_ms
                    .is_some_and(|t| mono_ms.saturating_sub(t) < DIAGNOSTICS_INTERVAL_MS)
                {
                    return Decision::DiagnosticsLater;
                }
                self.last_diagnostics_ms = Some(mono_ms);
                self.remember(cmd.command_id);
                Decision::Diagnostics
            }
            ManageAction::Identify => {
                self.remember(cmd.command_id);
                Decision::Identify
            }
            ManageAction::LogLevel => match cmd.log_level {
                Some(level) => {
                    self.remember(cmd.command_id);
                    Decision::LogLevel(level)
                }
                None => self.refusal(cmd, running, store, "malformed_command"),
            },
            ManageAction::CancelUpdate => match self.phase {
                Phase::Accepted { command_id, .. } | Phase::Writing { command_id, .. } => {
                    slot.abort();
                    self.finish_download(command_id, UpdateState::Cancelled, Some("requested"));
                    self.remember(cmd.command_id);
                    let _ = store.store_record(&self.record);
                    Decision::Cancelled
                }
                Phase::Trial { .. } => self.refusal(cmd, running, store, "already_selected"),
                Phase::Idle => self.refusal(cmd, running, store, "no_update"),
            },
            ManageAction::Rollback => {
                if self.blocks_pump() {
                    return self.refusal(cmd, running, store, "update_running");
                }
                if activity.pump_on {
                    return self.refusal(cmd, running, store, "pump_running");
                }
                if activity.dose_open {
                    return self.refusal(cmd, running, store, "dose_open");
                }
                let Some(previous) = self.record.previous.clone() else {
                    return self.refusal(cmd, running, store, "no_previous_image");
                };
                if !slot.other_valid() {
                    return self.refusal(cmd, running, store, "no_previous_image");
                }
                self.record.report = Some(UpdateReport {
                    command_id: Some(cmd.command_id),
                    action: ManageAction::Rollback,
                    state: UpdateState::RolledBack,
                    target_version: Some(previous.version.clone()),
                    target_release: Some(previous.release),
                    from_version: Some(running.version.to_string()),
                    bytes_done: None,
                    bytes_total: None,
                    reason: Some("requested".to_string()),
                    at_ms: self.now,
                });
                // Forward again only with a new signed release.
                self.record.previous = None;
                self.remember(cmd.command_id);
                if store.store_record(&self.record).is_err() {
                    return self.refusal(cmd, running, store, "record_not_stored");
                }
                if let Err(e) = slot.select_other() {
                    return self.refusal(cmd, running, store, e.0);
                }
                Decision::Restart
            }
            ManageAction::Update => {
                if self.blocks_pump() {
                    return self.refusal(cmd, running, store, "update_running");
                }
                if !self.client_ready() {
                    return self.refusal(cmd, running, store, "trust_store_empty");
                }
                if activity.pump_on {
                    return self.refusal(cmd, running, store, "pump_running");
                }
                if activity.dose_open {
                    return self.refusal(cmd, running, store, "dose_open");
                }
                let Some(download) = cmd.update.clone() else {
                    return self.refusal(cmd, running, store, "malformed_command");
                };
                if download.release <= running.release {
                    return self.refusal(cmd, running, store, "not_newer");
                }
                if download.size > slot.inactive_size() {
                    return self.refusal(cmd, running, store, "image_too_large");
                }
                self.remember(cmd.command_id);
                self.record.report = Some(UpdateReport {
                    command_id: Some(cmd.command_id),
                    action: ManageAction::Update,
                    state: UpdateState::Accepted,
                    target_version: Some(download.version.clone()),
                    target_release: Some(download.release),
                    from_version: Some(running.version.to_string()),
                    bytes_done: Some(0),
                    bytes_total: Some(download.size),
                    reason: None,
                    at_ms: self.now,
                });
                self.phase = Phase::Accepted {
                    download: download.clone(),
                    command_id: cmd.command_id,
                    since_ms: mono_ms,
                };
                let _ = store.store_record(&self.record);
                Decision::Download(download)
            }
            ManageAction::Unknown => self.refusal(cmd, running, store, "unsupported"),
        }
    }

    /// The downloaded signed manifest: its hash, signatures and fit. On
    /// success the slot is open for the image.
    ///
    /// # Errors
    /// The refusal code; the report is stored and nothing was written.
    pub fn manifest(
        &mut self,
        bytes: &[u8],
        hardware: &Running<'_>,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) -> Result<u32, &'static str> {
        let Phase::Accepted {
            download,
            command_id,
            since_ms,
        } = self.phase.clone()
        else {
            return Err("no_update");
        };
        if crate::sha256_hex(bytes) != download.manifest_sha256 {
            return self.end(
                command_id,
                UpdateState::Refused,
                store,
                "manifest_hash_mismatch",
            );
        }
        let manifest = match crate::verify(bytes, &self.trust) {
            Ok(m) => m,
            Err(e) => return self.end(command_id, UpdateState::Refused, store, e.code()),
        };
        let mut running = *hardware;
        running.security_epoch = self.security_epoch().max(running.security_epoch);
        if let Err(e) = crate::check_install(&manifest, &running) {
            return self.end(command_id, UpdateState::Refused, store, e.code());
        }
        if manifest.size != download.size
            || manifest.release != download.release
            || manifest.version != download.version
        {
            return self.end(
                command_id,
                UpdateState::Refused,
                store,
                "manifest_does_not_match_command",
            );
        }
        if let Err(e) = slot.begin(manifest.size) {
            return self.end(command_id, UpdateState::Refused, store, e.0);
        }
        // The inactive slot is being overwritten: no rollback to it any more.
        self.record.previous = None;
        let size = manifest.size;
        self.phase = Phase::Writing {
            download,
            command_id,
            since_ms,
            manifest: alloc::boxed::Box::new(manifest),
            digest: ImageDigest::default(),
            written: 0,
            reported_tenths: 0,
        };
        self.set_state(UpdateState::Downloading, Some(0));
        let _ = store.store_record(&self.record);
        Ok(size)
    }

    /// One piece of the image. Returns whether the progress is worth a status
    /// (each tenth). Progress is not stored, to spare the flash.
    ///
    /// # Errors
    /// The failure code; the slot is dropped and the report stored.
    pub fn chunk(
        &mut self,
        bytes: &[u8],
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) -> Result<bool, &'static str> {
        let Phase::Writing {
            manifest,
            digest,
            written,
            reported_tenths,
            command_id,
            ..
        } = &mut self.phase
        else {
            return Err("no_update");
        };
        let command_id = *command_id;
        let total = manifest.size;
        let next = written.saturating_add(bytes.len() as u32);
        if next > total {
            slot.abort();
            self.finish_download(command_id, UpdateState::Failed, Some("image_too_long"));
            let _ = store.store_record(&self.record);
            return Err("image_too_long");
        }
        if let Err(e) = slot.write(bytes) {
            slot.abort();
            self.finish_download(command_id, UpdateState::Failed, Some(e.0));
            let _ = store.store_record(&self.record);
            return Err(e.0);
        }
        digest.update(bytes);
        *written = next;
        let tenths = (u64::from(next) * 10 / u64::from(total.max(1))) as u32;
        let due = tenths > *reported_tenths;
        if due {
            *reported_tenths = tenths;
        }
        self.set_state(UpdateState::Downloading, Some(next));
        Ok(due)
    }

    /// The whole image arrived: size and hash, the chip's own check, then the
    /// record, then the slot. On success the caller restarts.
    ///
    /// # Errors
    /// The failure code; the running image stays selected.
    pub fn image_done(
        &mut self,
        running: Image<'_>,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) -> Result<(), &'static str> {
        let Phase::Writing {
            manifest,
            digest,
            written,
            command_id,
            ..
        } = core::mem::replace(&mut self.phase, Phase::Idle)
        else {
            return Err("no_update");
        };
        if written != manifest.size {
            slot.abort();
            return self.end(
                command_id,
                UpdateState::Failed,
                store,
                "image_size_mismatch",
            );
        }
        if digest.finish_hex() != manifest.sha256 {
            slot.abort();
            return self.end(
                command_id,
                UpdateState::Failed,
                store,
                "image_hash_mismatch",
            );
        }
        if let Err(e) = slot.finish() {
            return self.end(command_id, UpdateState::Failed, store, e.0);
        }
        self.record.trial = Some(Trial {
            command_id: Some(command_id),
            target_version: manifest.version.clone(),
            target_release: manifest.release,
            security_epoch: manifest.security_epoch,
            from_version: running.version.to_string(),
            from_release: running.release,
        });
        if let Some(r) = self.record.report.as_mut() {
            r.state = UpdateState::Verified;
            r.bytes_done = Some(written);
        }
        if store.store_record(&self.record).is_err() {
            self.record.trial = None;
            return self.end(command_id, UpdateState::Failed, store, "record_not_stored");
        }
        if let Err(e) = slot.activate() {
            self.record.trial = None;
            return self.end(command_id, UpdateState::Failed, store, e.0);
        }
        if let Some(r) = self.record.report.as_mut() {
            r.state = UpdateState::Restarting;
            r.at_ms = self.now;
        }
        let _ = store.store_record(&self.record);
        Ok(())
    }

    /// A download fault outside the bytes: connection, HTTP status, timeout.
    pub fn fail(
        &mut self,
        code: &'static str,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) {
        let command_id = match &self.phase {
            Phase::Accepted { command_id, .. } | Phase::Writing { command_id, .. } => *command_id,
            _ => return,
        };
        slot.abort();
        self.finish_download(command_id, UpdateState::Failed, Some(code));
        let _ = store.store_record(&self.record);
    }

    /// Time passes: the trial confirms or gives up, a download times out.
    pub fn tick(
        &mut self,
        now: Option<UtcMillis>,
        mono_ms: u64,
        health: Health,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
    ) -> Tick {
        self.now = now.or(self.now);
        match self.phase.clone() {
            Phase::Trial { since_ms } => {
                if !health.state_ok {
                    return self.give_up(store, slot, "state_unreadable");
                }
                if health.mqtt_connected && health.hub_time {
                    if let Err(e) = slot.confirm() {
                        return self.give_up(store, slot, e.0);
                    }
                    if let Some(t) = self.record.trial.clone() {
                        confirmed(&mut self.record, &t);
                    }
                    if let Some(r) = self.record.report.as_mut() {
                        r.at_ms = self.now;
                    }
                    let _ = store.store_record(&self.record);
                    self.phase = Phase::Idle;
                    return Tick::Changed;
                }
                if mono_ms.saturating_sub(since_ms) > TRIAL_LIMIT_MS {
                    return self.give_up(store, slot, "trial_timeout");
                }
                Tick::Nothing
            }
            Phase::Accepted { since_ms, .. } | Phase::Writing { since_ms, .. }
                if mono_ms.saturating_sub(since_ms) > DOWNLOAD_LIMIT_MS =>
            {
                self.fail("download_timeout", store, slot);
                Tick::Changed
            }
            _ => Tick::Nothing,
        }
    }

    fn refusal(
        &mut self,
        cmd: &ManageCommand,
        running: Image<'_>,
        store: &mut impl RecordStore,
        code: &'static str,
    ) -> Decision {
        let about_an_update = matches!(
            cmd.action,
            ManageAction::Update
                | ManageAction::Rollback
                | ManageAction::CancelUpdate
                | ManageAction::Restart
        );
        // A refusal while an update runs must not hide that update's report.
        if about_an_update && !self.blocks_pump() {
            self.record.report = Some(UpdateReport {
                command_id: Some(cmd.command_id),
                action: cmd.action,
                state: UpdateState::Refused,
                target_version: cmd.update.as_ref().map(|d| d.version.clone()),
                target_release: cmd.update.as_ref().map(|d| d.release),
                from_version: Some(running.version.to_string()),
                bytes_done: None,
                bytes_total: None,
                reason: Some(code.to_string()),
                at_ms: self.now,
            });
        }
        self.remember(cmd.command_id);
        let _ = store.store_record(&self.record);
        Decision::Refused(code)
    }

    fn end<T>(
        &mut self,
        command_id: CommandId,
        state: UpdateState,
        store: &mut impl RecordStore,
        code: &'static str,
    ) -> Result<T, &'static str> {
        self.finish_download(command_id, state, Some(code));
        let _ = store.store_record(&self.record);
        Err(code)
    }

    fn give_up(
        &mut self,
        store: &mut impl RecordStore,
        slot: &mut impl FirmwareSlot,
        reason: &str,
    ) -> Tick {
        if let Some(r) = self.record.report.as_mut() {
            r.state = UpdateState::RolledBack;
            r.reason = Some(reason.to_string());
            r.at_ms = self.now;
        }
        let _ = store.store_record(&self.record);
        let _ = slot.reject();
        Tick::Restart
    }

    fn remember(&mut self, id: CommandId) {
        self.record.recent.push(id);
        let extra = self.record.recent.len().saturating_sub(RECENT_COMMANDS);
        self.record.recent.drain(..extra);
    }

    fn set_state(&mut self, state: UpdateState, bytes: Option<u32>) {
        if let Some(r) = self.record.report.as_mut() {
            r.state = state;
            if bytes.is_some() {
                r.bytes_done = bytes;
            }
            r.at_ms = self.now;
        }
    }

    fn finish_download(&mut self, command_id: CommandId, state: UpdateState, reason: Option<&str>) {
        self.phase = Phase::Idle;
        match self.record.report.as_mut() {
            Some(r) if r.command_id == Some(command_id) => {
                r.state = state;
                r.reason = reason.map(ToString::to_string);
                r.at_ms = self.now;
            }
            _ => {}
        }
    }
}

fn report_for(t: &Trial, state: UpdateState, reason: Option<&str>) -> UpdateReport {
    UpdateReport {
        command_id: t.command_id,
        action: ManageAction::Update,
        state,
        target_version: Some(t.target_version.clone()),
        target_release: Some(t.target_release),
        from_version: (!t.from_version.is_empty()).then(|| t.from_version.clone()),
        bytes_done: None,
        bytes_total: None,
        reason: reason.map(ToString::to_string),
        at_ms: None,
    }
}

fn confirmed(record: &mut OtaRecord, t: &Trial) {
    record.security_epoch = record.security_epoch.max(t.security_epoch);
    record.previous = (!t.from_version.is_empty()).then(|| PreviousImage {
        version: t.from_version.clone(),
        release: t.from_release,
    });
    let mut report = report_for(t, UpdateState::Confirmed, None);
    if let Some(old) = &record.report {
        report.at_ms = old.at_ms;
    }
    record.report = Some(report);
    record.trial = None;
}
