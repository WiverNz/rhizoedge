//! `command.manage` on the Pico 2 W (protocol §5.17): restart, diagnostics
//! and a temporary log level, decided by the shared `rhizo-firmware`
//! `Updater`, the ESP image's own state machine.
//!
//! **No update over the air yet (M13-028).** The image has one slot, so this
//! is a [`FirmwareSlot`] without a second one: every write refuses, there is
//! nothing to roll back to, and the status reports `update: none` and no
//! update client, which the Hub reads as "no updates for this Node". A cable
//! (BOOTSEL) replaces the image.
//!
//! The update record (recent command ids, the last requested restart) lives
//! in its own two-slot flash region, the same crash-safe store as the state.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use rhizo_firmware::TrustStore;
use rhizo_firmware::diag::LogLevelControl;
use rhizo_firmware::update::{
    Activity, Decision, FIRMWARE_RELEASE, FirmwareSlot, Image, OtaRecord, RecordStore, SlotError,
    Updater,
};
use rhizo_mqtt_contract::UtcMillis;
use rhizo_mqtt_contract::payload::{
    FirmwareInfo, LogLevel, ManageCommand, NodeDiagnostics, UpdateReport,
};
use rhizo_node_app::flash_store::SlotStore;

use crate::hw::{RegionFlash, monotonic_ms};

/// Git commit of the build, when the release script sets it.
pub const GIT_COMMIT: Option<&str> = option_env!("RHIZO_FIRMWARE_COMMIT");
/// Build time, likewise.
pub const BUILT_AT: Option<&str> = option_env!("RHIZO_FIRMWARE_BUILT_AT");
/// What the slot is called in the status and diagnostics.
pub const SLOT_NAME: &str = "flash";

/// The one image slot.
pub struct OneSlot;

const NO_SLOT: SlotError = SlotError("single_slot");

impl FirmwareSlot for OneSlot {
    fn inactive_size(&self) -> u32 {
        0
    }
    fn begin(&mut self, _: u32) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn write(&mut self, _: &[u8]) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn finish(&mut self) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn abort(&mut self) {}
    fn activate(&mut self) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn confirm(&mut self) -> Result<(), SlotError> {
        Ok(())
    }
    fn reject(&mut self) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn pending_verify(&self) -> bool {
        false
    }
    fn other_valid(&self) -> bool {
        false
    }
    fn select_other(&mut self) -> Result<(), SlotError> {
        Err(NO_SLOT)
    }
    fn running_slot(&self) -> String {
        SLOT_NAME.to_string()
    }
}

/// The update record on flash.
pub struct Records(pub SlotStore<RegionFlash, OtaRecord>);

impl RecordStore for Records {
    fn load_record(&self) -> Option<OtaRecord> {
        self.0.load_record()
    }
    fn store_record(&mut self, record: &OtaRecord) -> Result<(), SlotError> {
        self.0
            .store_record(record)
            .map_err(|_| SlotError("record_not_stored"))
    }
}

fn image() -> Image<'static> {
    Image {
        version: rhizo_node_app::FIRMWARE_VERSION,
        release: FIRMWARE_RELEASE,
    }
}

/// Management state of this Node.
pub struct Manage {
    updater: Updater,
    slot: OneSlot,
    records: Records,
    level: LogLevelControl,
    /// Broker connections since this start.
    pub mqtt_connects: u32,
    min_free_heap: Option<usize>,
}

impl Manage {
    /// Reads the record: a requested restart is complete once this start
    /// reads it.
    pub fn boot(mut records: Records) -> Self {
        let updater = Updater::boot(
            &mut records,
            &OneSlot,
            image(),
            TrustStore::built_in(),
            monotonic_ms(),
        );
        Self {
            updater,
            slot: OneSlot,
            records,
            level: LogLevelControl::new(LogLevel::Info),
            mqtt_connects: 0,
            min_free_heap: None,
        }
    }

    /// Decides one command. The caller acts on the decision.
    pub fn command(
        &mut self,
        cmd: &ManageCommand,
        now: Option<UtcMillis>,
        activity: Activity,
    ) -> Decision {
        let mono = monotonic_ms();
        let decision = self.updater.command(
            cmd,
            now,
            mono,
            activity,
            image(),
            &mut self.records,
            &mut self.slot,
        );
        if let Decision::LogLevel(request) = decision {
            self.level.set(request, mono);
            log::set_max_level(crate::diag::filter(self.level.level(mono)));
        }
        decision
    }

    /// Time passes: the end of a temporary log level, the heap low mark.
    pub fn tick(&mut self, free_heap: usize) {
        log::set_max_level(crate::diag::filter(self.level.level(monotonic_ms())));
        self.min_free_heap = Some(self.min_free_heap.map_or(free_heap, |m| m.min(free_heap)));
    }

    /// The newest restart or refusal, for the status.
    #[must_use]
    pub fn report(&self) -> Option<UpdateReport> {
        self.updater.report()
    }

    /// The firmware block of the status: one slot, no update client.
    #[must_use]
    pub fn firmware_info(&self) -> FirmwareInfo {
        FirmwareInfo {
            update: rhizo_mqtt_contract::payload::UpdateSupport::None,
            active_slot: Some(SLOT_NAME.into()),
            slots: Vec::new(),
            release: Some(FIRMWARE_RELEASE),
            security_epoch: Some(self.updater.security_epoch()),
            git_commit: GIT_COMMIT.map(Into::into),
            built_at: BUILT_AT.map(Into::into),
            update_client: None,
            pending_verify: false,
        }
    }

    /// The diagnostics answer.
    pub fn diagnostics(
        &mut self,
        cmd: &ManageCommand,
        clock_synced: bool,
        rssi_dbm: Option<i16>,
        boot_generation: u64,
        free_heap: usize,
    ) -> NodeDiagnostics {
        let mono = monotonic_ms();
        let (logs, logs_dropped) = crate::diag::RING
            .lock(|r| {
                r.borrow_mut()
                    .as_mut()
                    .map(rhizo_firmware::diag::LogRing::take)
            })
            .unwrap_or_default();
        NodeDiagnostics {
            command_id: cmd.command_id,
            firmware_version: rhizo_node_app::FIRMWARE_VERSION.into(),
            release: FIRMWARE_RELEASE,
            git_commit: GIT_COMMIT.map(Into::into),
            built_at: BUILT_AT.map(Into::into),
            active_slot: Some(SLOT_NAME.into()),
            uptime_ms: mono,
            reset_reason: Some(crate::diag::reset_reason().into()),
            last_panic: crate::diag::last_panic(),
            boot_generation: Some(boot_generation),
            free_heap_bytes: u32::try_from(free_heap).ok(),
            min_free_heap_bytes: u32::try_from(
                self.min_free_heap.map_or(free_heap, |m| m.min(free_heap)),
            )
            .ok(),
            rssi_dbm,
            mqtt_connects: Some(self.mqtt_connects),
            clock_synced,
            log_level: self.level.level(mono),
            components: Vec::new(),
            i2c_found: None,
            update: self.updater.report(),
            logs,
            logs_dropped,
        }
    }
}
