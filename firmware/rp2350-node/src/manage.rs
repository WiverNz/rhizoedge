//! `command.manage` on the Pico 2 W (protocol §5.17): updates, rollback,
//! restart, diagnostics and a temporary log level, decided by the shared
//! `rhizo-firmware` `Updater`, the ESP image's own state machine.
//!
//! The slots are embassy-boot's ACTIVE and DFU ([`crate::ota::TwoSlot`],
//! M13-028). The update record (trial, previous image, recent command ids,
//! the last requested restart) lives in its own two-slot flash region, the
//! same crash-safe store as the state.

use alloc::vec;
use alloc::vec::Vec;

use rhizo_firmware::TrustStore;
use rhizo_firmware::diag::LogLevelControl;
use rhizo_firmware::update::{
    Activity, Decision, FIRMWARE_RELEASE, FirmwareSlot, Health, Image, OtaRecord, RecordStore,
    SlotError, Tick, Updater,
};
use rhizo_mqtt_contract::UtcMillis;
use rhizo_mqtt_contract::payload::{
    FirmwareInfo, LogLevel, ManageCommand, NodeDiagnostics, UpdateClient, UpdateReport,
};
use rhizo_node_app::flash_store::SlotStore;

use crate::hw::{RegionFlash, monotonic_ms};
use crate::ota::TwoSlot;

/// Git commit of the build, when the release script sets it.
pub const GIT_COMMIT: Option<&str> = option_env!("RHIZO_FIRMWARE_COMMIT");
/// Build time, likewise.
pub const BUILT_AT: Option<&str> = option_env!("RHIZO_FIRMWARE_BUILT_AT");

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

/// The running image.
pub fn image() -> Image<'static> {
    Image {
        version: rhizo_node_app::FIRMWARE_VERSION,
        release: FIRMWARE_RELEASE,
    }
}

/// Management state of this Node.
pub struct Manage {
    updater: Updater,
    slot: TwoSlot,
    records: Records,
    /// The stored state passed its checks at this start (the self-test).
    state_ok: bool,
    level: LogLevelControl,
    /// Broker connections since this start.
    pub mqtt_connects: u32,
    min_free_heap: Option<usize>,
}

impl Manage {
    /// Reads the record: a requested restart is complete once this start
    /// reads it.
    pub fn boot(mut records: Records, slot: TwoSlot, state_ok: bool) -> Self {
        let trust = TrustStore::built_in();
        if !trust.is_usable() {
            log::warn!("no complete trust store in this image: every update is refused");
        }
        let updater = Updater::boot(&mut records, &slot, image(), trust, monotonic_ms());
        log::info!(
            "firmware release {FIRMWARE_RELEASE} in {}{}",
            slot.running_slot(),
            if updater.on_trial() {
                ", on trial: pump disabled until the self-test passes"
            } else {
                ""
            }
        );
        Self {
            updater,
            slot,
            records,
            state_ok,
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

    /// From acceptance to confirmation of an update: no sleep, no watering.
    #[must_use]
    pub const fn blocks_sleep(&self) -> bool {
        self.updater.blocks_pump()
    }

    /// The newest restart or refusal, for the status.
    #[must_use]
    pub fn report(&self) -> Option<UpdateReport> {
        self.updater.report()
    }

    /// The firmware block of the status.
    #[must_use]
    pub fn firmware_info(&self) -> FirmwareInfo {
        use rhizo_mqtt_contract::payload::FirmwareSlot as Slot;
        FirmwareInfo {
            update: rhizo_mqtt_contract::payload::UpdateSupport::TwoSlot,
            active_slot: Some(self.slot.running_slot()),
            slots: vec![
                Slot {
                    slot: "active".into(),
                    size_bytes: crate::ota::ACTIVE_SIZE,
                    has_image: true,
                },
                Slot {
                    slot: "dfu".into(),
                    size_bytes: crate::ota::ACTIVE_SIZE,
                    has_image: self.slot.dfu_has_image(),
                },
            ],
            release: Some(FIRMWARE_RELEASE),
            security_epoch: Some(self.updater.security_epoch()),
            git_commit: GIT_COMMIT.map(Into::into),
            built_at: BUILT_AT.map(Into::into),
            update_client: Some(if self.updater.client_ready() {
                UpdateClient::SignedV1
            } else {
                UpdateClient::NoTrustStore
            }),
            pending_verify: self.slot.pending_verify(),
        }
    }

    /// What this Node is, for the install rules.
    #[must_use]
    pub fn running<'a>(&self, chip_revision: &'a str) -> rhizo_firmware::Running<'a> {
        rhizo_firmware::Running {
            board: "pico2w",
            board_revision: None,
            chip: "rp2350",
            chip_revision: Some(chip_revision),
            layout: rhizo_firmware::LAYOUT_TWO_SLOT,
            slot_size: self.slot.inactive_size(),
            release: FIRMWARE_RELEASE,
            security_epoch: self.updater.security_epoch(),
            state_schema: rhizo_firmware::update::STATE_SCHEMA,
            hub_protocol: rhizo_mqtt_contract::PROTOCOL_VERSION,
        }
    }

    /// The downloaded signed manifest: hash, signatures, board, release and
    /// epoch. On success DFU is open for the image.
    ///
    /// # Errors
    /// The refusal code; the report says it.
    pub fn manifest(
        &mut self,
        bytes: &[u8],
        running: &rhizo_firmware::Running<'_>,
    ) -> Result<u32, &'static str> {
        self.updater
            .manifest(bytes, running, &mut self.records, &mut self.slot)
    }

    /// One part of the image. `Ok(true)`: progress worth a status.
    ///
    /// # Errors
    /// The failure code.
    pub fn chunk(&mut self, bytes: &[u8]) -> Result<bool, &'static str> {
        self.updater.chunk(bytes, &mut self.records, &mut self.slot)
    }

    /// The whole image arrived: its size and SHA-256, then the swap magic.
    ///
    /// # Errors
    /// The failure code; nothing is selected then.
    pub fn image_done(&mut self) -> Result<(), &'static str> {
        self.updater
            .image_done(image(), &mut self.records, &mut self.slot)
    }

    /// A download that broke off.
    pub fn fail(&mut self, code: &'static str) {
        self.updater.fail(code, &mut self.records, &mut self.slot);
    }

    /// The self-test of a new image and the download limit.
    pub fn update_tick(
        &mut self,
        now: Option<UtcMillis>,
        mqtt_connected: bool,
        hub_time: bool,
    ) -> Tick {
        let health = Health {
            state_ok: self.state_ok,
            mqtt_connected,
            hub_time,
        };
        let tick = self.updater.tick(
            now,
            monotonic_ms(),
            health,
            &mut self.records,
            &mut self.slot,
        );
        match tick {
            Tick::Changed => log::info!("update state changed (confirmed or failed)"),
            Tick::Restart => log::error!("self-test failed; returning to the previous image"),
            Tick::Nothing => {}
        }
        tick
    }

    /// The diagnostics answer.
    pub fn diagnostics(
        &mut self,
        cmd: &ManageCommand,
        clock_synced: bool,
        rssi_dbm: Option<i16>,
        boot_generation: u64,
        free_heap: usize,
        ip_address: Option<core::net::Ipv4Addr>,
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
            active_slot: Some(self.slot.running_slot()),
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
            ip_address: ip_address.map(|a| alloc::format!("{a}")),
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
