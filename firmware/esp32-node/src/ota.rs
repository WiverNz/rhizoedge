//! Firmware updates over Wi-Fi and remote diagnostics on ESP32 (M13-027,
//! ADR-026, protocol §5.17).
//!
//! Every decision is in `rhizo_firmware::update::Updater`, the code the host
//! tests and the simulator run. This module only moves bytes:
//!
//! - [`EspSlot`]: ESP-IDF OTA. The image is written to the inactive slot with
//!   sequential erase, so no single call blocks long enough for the 30 s task
//!   watchdog. `esp_ota_end` runs the chip's own image check.
//! - [`NvsRecord`]: the update record under its own NVS key, which the stored
//!   state of an older image never rewrites.
//! - The download: plain HTTP from the Hub's Node-facing listener on the broker
//!   host, with the command's bearer token. The signatures, not the channel,
//!   decide what is installed (prototype: no TLS yet, M14-011).
//! - The SLH-DSA check needs more stack than the main task has to spare, so the
//!   manifest is checked on a short-lived thread with its own 32 KB stack.
//! - The logger keeps the newest lines for diagnostics, without credentials.
use std::sync::Mutex;

use embedded_svc::http::Method;
use esp_idf_svc::http::client::{Configuration, EspHttpConnection};
use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};

use rhizo_firmware::diag::{LogLevelControl, LogRing};
use rhizo_firmware::update::{
    Activity, Decision, FirmwareSlot, Health, Image, OtaRecord, RecordStore, SlotError, Tick,
    Updater,
};
use rhizo_firmware::{TrustStore, LAYOUT_TWO_SLOT};
use rhizo_mqtt_contract::payload::{
    FirmwareDownload, LogLevel, ManageCommand, NodeDiagnostics, UpdateClient, UpdateReport,
};
use rhizo_mqtt_contract::UtcMillis;

/// The key of the update record.
const RECORD_KEY: &str = "ota_record";
/// The largest record.
const MAX_RECORD: usize = 2048;
/// Bytes read per HTTP call.
const CHUNK: usize = 4096;
/// Stack of the thread that checks the signatures. On an ESP32-C3 the check
/// used 40 KB (32 KB overflowed while decoding the SLH-DSA signature); the
/// thread lives only for the check. The log line after it gives the margin.
const VERIFY_STACK: usize = 48 * 1024;

/// Git commit and build time, set by `scripts/firmware/firmware-release.py`.
pub const GIT_COMMIT: Option<&str> = option_env!("RHIZO_FIRMWARE_COMMIT");
/// See [`GIT_COMMIT`].
pub const BUILT_AT: Option<&str> = option_env!("RHIZO_FIRMWARE_BUILT_AT");

/// ESP-IDF OTA slot access.
pub struct EspSlot {
    /// The open write handle, if any.
    handle: Option<esp_idf_sys::esp_ota_handle_t>,
}

impl EspSlot {
    /// Slot access for this image.
    #[must_use]
    pub const fn new() -> Self {
        Self { handle: None }
    }

    fn running() -> *const esp_idf_sys::esp_partition_t {
        // SAFETY: reads the partition table; the result lives for the program.
        unsafe { esp_idf_sys::esp_ota_get_running_partition() }
    }

    fn next() -> *const esp_idf_sys::esp_partition_t {
        // SAFETY: as above; null asks for the slot after the running one.
        unsafe { esp_idf_sys::esp_ota_get_next_update_partition(core::ptr::null()) }
    }

    fn state_of(
        p: *const esp_idf_sys::esp_partition_t,
    ) -> Option<esp_idf_sys::esp_ota_img_states_t> {
        if p.is_null() {
            return None;
        }
        let mut state: esp_idf_sys::esp_ota_img_states_t = 0;
        // SAFETY: `p` is a partition of the table; the call writes one number.
        let ok = unsafe { esp_idf_sys::esp_ota_get_state_partition(p, &mut state) };
        (ok == esp_idf_sys::ESP_OK).then_some(state)
    }

    fn check(code: esp_idf_sys::esp_err_t, what: &'static str) -> Result<(), SlotError> {
        if code == esp_idf_sys::ESP_OK {
            Ok(())
        } else {
            log::warn!("{what}: esp_err {code}");
            Err(SlotError(what))
        }
    }
}

impl FirmwareSlot for EspSlot {
    fn inactive_size(&self) -> u32 {
        let next = Self::next();
        if next.is_null() || core::ptr::eq(next, Self::running()) {
            return 0;
        }
        // SAFETY: a non-null partition of the table.
        unsafe { (*next).size }
    }

    fn begin(&mut self, size: u32) -> Result<(), SlotError> {
        self.abort();
        let next = Self::next();
        if next.is_null() || size > self.inactive_size() {
            return Err(SlotError("no_inactive_slot"));
        }
        let mut handle: esp_idf_sys::esp_ota_handle_t = 0;
        // SAFETY: a partition of the table and a caller-owned handle.
        // Sequential writes erase sector by sector, so this returns at once.
        let code = unsafe {
            esp_idf_sys::esp_ota_begin(
                next,
                esp_idf_sys::OTA_WITH_SEQUENTIAL_WRITES as usize,
                &mut handle,
            )
        };
        Self::check(code, "slot_begin_failed")?;
        self.handle = Some(handle);
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), SlotError> {
        let handle = self.handle.ok_or(SlotError("slot_not_open"))?;
        // SAFETY: the handle is open; the slice is valid for its length.
        let code =
            unsafe { esp_idf_sys::esp_ota_write(handle, bytes.as_ptr().cast(), bytes.len()) };
        Self::check(code, "slot_write_failed")
    }

    fn finish(&mut self) -> Result<(), SlotError> {
        let handle = self.handle.take().ok_or(SlotError("slot_not_open"))?;
        // SAFETY: closes the open handle; ESP-IDF checks the image here.
        let code = unsafe { esp_idf_sys::esp_ota_end(handle) };
        Self::check(code, "image_check_failed")
    }

    fn abort(&mut self) {
        if let Some(handle) = self.handle.take() {
            // SAFETY: drops an open handle; the running image is untouched.
            let _ = unsafe { esp_idf_sys::esp_ota_abort(handle) };
        }
    }

    fn activate(&mut self) -> Result<(), SlotError> {
        // SAFETY: selects a partition of the table for the next start.
        let code = unsafe { esp_idf_sys::esp_ota_set_boot_partition(Self::next()) };
        Self::check(code, "slot_select_failed")
    }

    fn confirm(&mut self) -> Result<(), SlotError> {
        // SAFETY: marks the running image valid; no other precondition.
        let code = unsafe { esp_idf_sys::esp_ota_mark_app_valid_cancel_rollback() };
        Self::check(code, "confirm_failed")
    }

    fn reject(&mut self) -> Result<(), SlotError> {
        // SAFETY: marks the running image invalid; the caller restarts.
        let code = unsafe { esp_idf_sys::esp_ota_mark_app_invalid_rollback() };
        Self::check(code, "reject_failed")
    }

    fn pending_verify(&self) -> bool {
        Self::state_of(Self::running())
            == Some(esp_idf_sys::esp_ota_img_states_t_ESP_OTA_IMG_PENDING_VERIFY)
    }

    fn other_valid(&self) -> bool {
        let next = Self::next();
        if next.is_null() || core::ptr::eq(next, Self::running()) {
            return false;
        }
        let mut description = esp_idf_sys::esp_app_desc_t::default();
        // SAFETY: reads the image description of a partition of the table.
        let readable =
            unsafe { esp_idf_sys::esp_ota_get_partition_description(next, &mut description) }
                == esp_idf_sys::ESP_OK;
        let bad = matches!(
            Self::state_of(next),
            Some(esp_idf_sys::esp_ota_img_states_t_ESP_OTA_IMG_INVALID)
                | Some(esp_idf_sys::esp_ota_img_states_t_ESP_OTA_IMG_ABORTED)
        );
        readable && !bad
    }

    fn select_other(&mut self) -> Result<(), SlotError> {
        self.activate()
    }

    fn running_slot(&self) -> String {
        let p = Self::running();
        if p.is_null() {
            return String::from("unknown");
        }
        // SAFETY: a partition of the table; its label is a terminated string.
        unsafe { core::ffi::CStr::from_ptr((*p).label.as_ptr()) }
            .to_string_lossy()
            .into_owned()
    }
}

// SAFETY: the handle is a plain number; the partition pointers are re-read
// from a table that lives for the whole program on every call.
unsafe impl Send for EspSlot {}

/// The update record in NVS, apart from the application state.
pub struct NvsRecord {
    nvs: EspNvs<NvsDefault>,
}

impl NvsRecord {
    /// Opens the same namespace as the state.
    ///
    /// # Errors
    /// If the namespace cannot be opened.
    pub fn new(partition: EspDefaultNvsPartition) -> Result<Self, esp_idf_sys::EspError> {
        Ok(Self {
            nvs: EspNvs::new(partition, crate::hal::nvs::NAMESPACE, true)?,
        })
    }
}

impl RecordStore for NvsRecord {
    fn load_record(&self) -> Option<OtaRecord> {
        let mut buffer = vec![0u8; MAX_RECORD];
        let bytes = self.nvs.get_blob(RECORD_KEY, &mut buffer).ok().flatten()?;
        let (payload, crc) = bytes.split_at(bytes.len().checked_sub(4)?);
        let stored = u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]);
        if rhizo_node_app::persist::crc32(payload) != stored {
            log::error!("update record failed its checksum; ignored");
            return None;
        }
        serde_json::from_slice(payload).ok()
    }

    fn store_record(&mut self, record: &OtaRecord) -> Result<(), SlotError> {
        let mut payload = serde_json::to_vec(record).map_err(|_| SlotError("record_not_stored"))?;
        if payload.len() + 4 > MAX_RECORD {
            return Err(SlotError("record_too_large"));
        }
        let crc = rhizo_node_app::persist::crc32(&payload);
        payload.extend_from_slice(&crc.to_le_bytes());
        self.nvs
            .set_blob(RECORD_KEY, &payload)
            .map_err(|_| SlotError("record_not_stored"))
    }
}

// SAFETY: an NVS handle is a number and an `Arc` of the partition; ESP-IDF NVS
// calls are thread-safe.
unsafe impl Send for NvsRecord {}

/// The newest log lines, for diagnostics.
static RING: Mutex<Option<LogRing>> = Mutex::new(None);

/// Forwards to the ESP-IDF logger and keeps the newest lines.
struct RingLogger;

impl log::Log for RingLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if !self.enabled(record.metadata()) {
            return;
        }
        log::Log::log(&ESP, record);
        let level = match record.level() {
            log::Level::Error => LogLevel::Error,
            log::Level::Warn => LogLevel::Warn,
            log::Level::Info => LogLevel::Info,
            log::Level::Debug => LogLevel::Debug,
            log::Level::Trace => LogLevel::Trace,
        };
        if let Ok(mut ring) = RING.try_lock() {
            let text = format!("{}", record.args());
            ring.get_or_insert_with(LogRing::default).push(
                crate::hal::clock::monotonic_ms(),
                level,
                &text,
            );
        }
    }

    fn flush(&self) {}
}

static LOGGER: RingLogger = RingLogger;
/// The ESP-IDF console output, filtered by the `log` crate's level only, so a
/// temporary level applies to the console and to the ring alike.
static ESP: esp_idf_svc::log::EspIdfLogger<()> = esp_idf_svc::log::EspIdfLogger::new(());

/// Installs the logger: console output as before, plus the ring.
pub fn install_logger() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

fn filter(level: LogLevel) -> log::LevelFilter {
    match level {
        LogLevel::Error => log::LevelFilter::Error,
        LogLevel::Warn => log::LevelFilter::Warn,
        LogLevel::Info => log::LevelFilter::Info,
        LogLevel::Debug => log::LevelFilter::Debug,
        LogLevel::Trace => log::LevelFilter::Trace,
    }
}

/// The last panic, kept in RTC memory that a reset does not clear.
#[repr(C)]
struct PanicNote {
    magic: u32,
    len: u32,
    text: [u8; rhizo_mqtt_contract::payload::MAX_LOG_TEXT],
}

const PANIC_MAGIC: u32 = 0x5250_4e43;

#[link_section = ".rtc_noinit"]
static mut PANIC_NOTE: core::mem::MaybeUninit<PanicNote> = core::mem::MaybeUninit::uninit();

static LAST_PANIC: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();

/// Keeps the message and place of a panic for the next start, then lets the
/// default handler print it and abort as before. Costs 168 bytes of RTC RAM.
pub fn install_panic_hook() {
    // Read and clear what the previous start left, before anything can panic.
    // SAFETY: called once from `main` before any other task runs; the memory
    // is plain bytes and is only trusted with its magic and a bounded length.
    let note = unsafe {
        let p = core::ptr::addr_of_mut!(PANIC_NOTE).cast::<PanicNote>();
        let magic = core::ptr::read_volatile(core::ptr::addr_of!((*p).magic));
        let len = core::ptr::read_volatile(core::ptr::addr_of!((*p).len)) as usize;
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).magic), 0);
        (magic == PANIC_MAGIC && len <= rhizo_mqtt_contract::payload::MAX_LOG_TEXT).then(|| {
            let bytes = core::ptr::read_volatile(core::ptr::addr_of!((*p).text));
            String::from_utf8_lossy(&bytes[..len]).into_owned()
        })
    };
    if let Some(text) = &note {
        log::error!("the last start ended in a panic: {text}");
    }
    let _ = LAST_PANIC.set(note);
    let previous = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let place = info
            .location()
            .map(|l| format!("{}:{}", l.file(), l.line()))
            .unwrap_or_default();
        let message = info
            .payload()
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| info.payload().downcast_ref::<String>().cloned())
            .unwrap_or_default();
        let text = rhizo_firmware::diag::clean(&format!("{place} {message}"));
        let bytes = text.as_bytes();
        let len = bytes.len().min(rhizo_mqtt_contract::payload::MAX_LOG_TEXT);
        // SAFETY: the panicking task is the only writer, and the abort follows.
        unsafe {
            let p = core::ptr::addr_of_mut!(PANIC_NOTE).cast::<PanicNote>();
            let text_ptr = core::ptr::addr_of_mut!((*p).text).cast::<u8>();
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), text_ptr, len);
            core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).len), len as u32);
            core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).magic), PANIC_MAGIC);
        }
        previous(info);
    }));
}

/// The panic that ended the previous start, if any.
#[must_use]
pub fn last_panic() -> Option<String> {
    LAST_PANIC.get().cloned().flatten()
}

/// Why the chip started.
#[must_use]
pub fn reset_reason() -> &'static str {
    // SAFETY: reads a latched register; no preconditions.
    match unsafe { esp_idf_sys::esp_reset_reason() } {
        esp_idf_sys::esp_reset_reason_t_ESP_RST_POWERON => "power_on",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_EXT => "external",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_SW => "software",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_PANIC => "panic",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_INT_WDT => "interrupt_watchdog",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_TASK_WDT => "task_watchdog",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_WDT => "watchdog",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_DEEPSLEEP => "deep_sleep",
        esp_idf_sys::esp_reset_reason_t_ESP_RST_BROWNOUT => "brownout",
        _ => "other",
    }
}

/// The update state of this Node.
pub struct Ota {
    updater: Updater,
    slot: EspSlot,
    record: NvsRecord,
    level: LogLevelControl,
    /// The stored state passed its checks at this start.
    pub state_ok: bool,
    /// Broker connections since this start.
    pub mqtt_connects: u32,
}

impl Ota {
    /// Reads the record and decides what this start means.
    ///
    /// # Errors
    /// If the NVS namespace cannot be opened.
    pub fn boot(
        partition: EspDefaultNvsPartition,
        state_ok: bool,
    ) -> Result<Self, esp_idf_sys::EspError> {
        let mut record = NvsRecord::new(partition)?;
        let slot = EspSlot::new();
        let trust = TrustStore::built_in();
        if !trust.is_usable() {
            log::warn!("no complete trust store in this image: every update is refused");
        }
        let updater = Updater::boot(
            &mut record,
            &slot,
            image(),
            trust,
            crate::hal::clock::monotonic_ms(),
        );
        log::info!(
            "firmware {} release {} in {}{}",
            rhizo_node_app::FIRMWARE_VERSION,
            rhizo_firmware::update::FIRMWARE_RELEASE,
            slot.running_slot(),
            if updater.on_trial() {
                ", on trial: pump disabled until the self-test passes"
            } else {
                ""
            }
        );
        Ok(Self {
            updater,
            slot,
            record,
            level: LogLevelControl::new(LogLevel::Info),
            state_ok,
            mqtt_connects: 0,
        })
    }

    /// From acceptance to confirmation: no watering, no offline watering, no
    /// lights, no sleep.
    #[must_use]
    pub fn blocks_pump(&self) -> bool {
        self.updater.blocks_pump()
    }

    /// The newest update.
    #[must_use]
    pub fn report(&self) -> Option<UpdateReport> {
        self.updater.report()
    }

    /// The firmware block of the status.
    pub fn fill(&self, info: &mut rhizo_mqtt_contract::payload::FirmwareInfo) {
        info.release = Some(rhizo_firmware::update::FIRMWARE_RELEASE);
        info.security_epoch = Some(self.updater.security_epoch());
        info.git_commit = GIT_COMMIT.map(str::to_owned);
        info.built_at = BUILT_AT.map(str::to_owned);
        info.update_client = Some(if self.updater.client_ready() {
            UpdateClient::SignedV1
        } else {
            UpdateClient::NoTrustStore
        });
        info.pending_verify = self.slot.pending_verify();
    }

    /// Handles a command. `publish` sends the status; `feed` the watchdog.
    /// Returns `true` when the caller must restart.
    pub fn command(
        &mut self,
        cmd: &ManageCommand,
        now: Option<UtcMillis>,
        activity: Activity,
        broker_host: &str,
        hardware: &rhizo_firmware::Running<'_>,
        hooks: &mut impl Hooks,
    ) -> bool {
        let mono = crate::hal::clock::monotonic_ms();
        let decision = self.updater.command(
            cmd,
            now,
            mono,
            activity,
            image(),
            &mut self.record,
            &mut self.slot,
        );
        // Never the download itself: it holds the bearer token.
        match &decision {
            Decision::Download(d) => log::info!(
                "manage {:?}: download {} ({} bytes) from port {}",
                cmd.action,
                d.release_id,
                d.size,
                d.port
            ),
            other => log::info!("manage {:?}: {other:?}", cmd.action),
        }
        match decision {
            Decision::Download(download) => {
                hooks.safe();
                hooks.status(self);
                self.download(&download, broker_host, hardware, hooks)
            }
            Decision::Restart => {
                hooks.safe();
                hooks.status(self);
                true
            }
            Decision::Diagnostics => {
                hooks.status(self);
                hooks.diagnostics(self, cmd);
                false
            }
            Decision::Identify => {
                crate::hal::status_led::identify();
                false
            }
            Decision::LogLevel(request) => {
                self.level.set(request, mono);
                log::set_max_level(filter(self.level.level(mono)));
                hooks.status(self);
                false
            }
            _ => {
                hooks.status(self);
                false
            }
        }
    }

    fn download(
        &mut self,
        d: &FirmwareDownload,
        host: &str,
        hardware: &rhizo_firmware::Running<'_>,
        hooks: &mut impl Hooks,
    ) -> bool {
        let base = format!("http://{host}:{}", d.port);
        let manifest = match get_all(
            &format!("{base}{}", d.manifest_path),
            &d.token,
            rhizo_firmware::MAX_SIGNED_BYTES,
            hooks,
        ) {
            Ok(bytes) => bytes,
            Err(code) => {
                log::warn!("update failed: manifest download: {code}");
                self.updater.fail(code, &mut self.record, &mut self.slot);
                hooks.status(self);
                return false;
            }
        };
        // The signature check on its own stack (see the module notes).
        let verified = {
            let (updater, record, slot) = (&mut self.updater, &mut self.record, &mut self.slot);
            std::thread::scope(|scope| {
                std::thread::Builder::new()
                    .name("ota-verify".into())
                    .stack_size(VERIFY_STACK)
                    .spawn_scoped(scope, || {
                        let started = crate::hal::clock::monotonic_ms();
                        // SAFETY: allocator counters and the calling task's own
                        // stack mark; no preconditions.
                        let heap_before = unsafe { esp_idf_sys::esp_get_free_heap_size() };
                        let result = updater.manifest(&manifest, hardware, record, slot);
                        let elapsed = crate::hal::clock::monotonic_ms().saturating_sub(started);
                        // SAFETY: as above.
                        let (heap_after, heap_min, stack_left) = unsafe {
                            (
                                esp_idf_sys::esp_get_free_heap_size(),
                                esp_idf_sys::esp_get_minimum_free_heap_size(),
                                esp_idf_sys::uxTaskGetStackHighWaterMark(core::ptr::null_mut()),
                            )
                        };
                        log::info!(
                            "manifest checked in {elapsed} ms: {result:?}; heap free {heap_before} before, {heap_after} after, lowest ever {heap_min}; verify stack {VERIFY_STACK} B, never used {stack_left} B"
                        );
                        result
                    })
                    .map(|h| h.join().unwrap_or(Err("verify_thread_failed")))
                    .unwrap_or(Err("verify_thread_failed"))
            })
        };
        if let Err(code) = verified {
            log::warn!("update refused: {code}");
            hooks.status(self);
            return false;
        }
        hooks.status(self);
        if let Err(code) = self.stream_image(&format!("{base}{}", d.image_path), &d.token, hooks) {
            log::warn!("update stopped: image download: {code}");
            // After a cancel the update is already over; `fail` does nothing then.
            self.updater.fail(code, &mut self.record, &mut self.slot);
            hooks.status(self);
            return false;
        }
        let done = self
            .updater
            .image_done(image(), &mut self.record, &mut self.slot);
        match done {
            Ok(()) => log::info!("image verified and selected; restarting into it"),
            Err(code) => log::warn!("update failed: {code}"),
        }
        hooks.status(self);
        done.is_ok()
    }

    fn stream_image(
        &mut self,
        url: &str,
        token: &str,
        hooks: &mut impl Hooks,
    ) -> Result<(), &'static str> {
        let mut connection = open(url, token)?;
        let mut buffer = vec![0u8; CHUNK];
        loop {
            hooks.feed();
            let n = embedded_svc::io::Read::read(&mut connection, &mut buffer)
                .map_err(|_| "connection_lost")?;
            if n == 0 {
                return Ok(());
            }
            match self
                .updater
                .chunk(&buffer[..n], &mut self.record, &mut self.slot)
            {
                Ok(true) => hooks.status(self),
                Ok(false) => {}
                Err(code) => return Err(code),
            }
            if let Some((cmd, now)) = hooks.cancel_requested() {
                let decision = self.updater.command(
                    &cmd,
                    now,
                    crate::hal::clock::monotonic_ms(),
                    Activity {
                        pump_on: false,
                        dose_open: false,
                    },
                    image(),
                    &mut self.record,
                    &mut self.slot,
                );
                log::warn!("download: cancel_update {decision:?}");
                if decision == Decision::Cancelled {
                    return Err("cancelled");
                }
            }
        }
    }

    /// Time passes: the self-test, the download limit and the end of a
    /// temporary log level. Returns whether the status changed and whether
    /// to restart.
    pub fn tick(
        &mut self,
        now: Option<UtcMillis>,
        mqtt_connected: bool,
        hub_time: bool,
    ) -> (bool, bool) {
        let mono = crate::hal::clock::monotonic_ms();
        log::set_max_level(filter(self.level.level(mono)));
        let health = Health {
            state_ok: self.state_ok,
            mqtt_connected,
            hub_time,
        };
        match self
            .updater
            .tick(now, mono, health, &mut self.record, &mut self.slot)
        {
            Tick::Nothing => (false, false),
            Tick::Changed => {
                log::info!("update confirmed after the self-test");
                (true, false)
            }
            Tick::Restart => {
                log::error!("self-test failed; returning to the previous image");
                (true, true)
            }
        }
    }

    /// The diagnostics answer.
    pub fn diagnostics(
        &mut self,
        cmd: &ManageCommand,
        clock_synced: bool,
        rssi: Option<i16>,
    ) -> NodeDiagnostics {
        let mono = crate::hal::clock::monotonic_ms();
        let (logs, logs_dropped) = RING
            .lock()
            .ok()
            .and_then(|mut r| r.as_mut().map(LogRing::take))
            .unwrap_or_default();
        NodeDiagnostics {
            command_id: cmd.command_id,
            firmware_version: rhizo_node_app::FIRMWARE_VERSION.to_owned(),
            release: rhizo_firmware::update::FIRMWARE_RELEASE,
            git_commit: GIT_COMMIT.map(str::to_owned),
            built_at: BUILT_AT.map(str::to_owned),
            active_slot: Some(self.slot.running_slot()),
            uptime_ms: mono,
            reset_reason: Some(reset_reason().to_owned()),
            last_panic: last_panic(),
            boot_generation: None,
            // SAFETY: allocator counters; no preconditions.
            free_heap_bytes: Some(unsafe { esp_idf_sys::esp_get_free_heap_size() }),
            // SAFETY: as above.
            min_free_heap_bytes: Some(unsafe { esp_idf_sys::esp_get_minimum_free_heap_size() }),
            rssi_dbm: rssi,
            mqtt_connects: Some(self.mqtt_connects),
            ip_address: None,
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

/// What the loop lends an update while it runs.
pub trait Hooks {
    /// Pump off, lights off.
    fn safe(&mut self);
    /// Publish the status, with this update state.
    fn status(&mut self, ota: &Ota);
    /// Publish a diagnostics answer.
    fn diagnostics(&mut self, ota: &mut Ota, cmd: &ManageCommand);
    /// Feed the watchdog.
    fn feed(&mut self);
    /// A `cancel_update` that arrived during the download, with the time now;
    /// everything else stays queued for the main loop.
    fn cancel_requested(&mut self) -> Option<(ManageCommand, Option<UtcMillis>)>;
}

/// The running image.
fn image() -> Image<'static> {
    Image {
        version: rhizo_node_app::FIRMWARE_VERSION,
        release: rhizo_firmware::update::FIRMWARE_RELEASE,
    }
}

/// What this Node is, for the install rules.
#[must_use]
pub fn running<'a>(
    board: &'a str,
    chip: &'a str,
    chip_revision: Option<&'a str>,
    slot_size: u32,
    epoch: u32,
) -> rhizo_firmware::Running<'a> {
    rhizo_firmware::Running {
        board,
        board_revision: None,
        chip,
        chip_revision,
        layout: LAYOUT_TWO_SLOT,
        slot_size,
        release: rhizo_firmware::update::FIRMWARE_RELEASE,
        security_epoch: epoch,
        state_schema: rhizo_firmware::update::STATE_SCHEMA,
        hub_protocol: rhizo_mqtt_contract::PROTOCOL_VERSION,
    }
}

impl Ota {
    /// Size of the slot an update would write.
    #[must_use]
    pub fn slot_size(&self) -> u32 {
        self.slot.inactive_size()
    }

    /// Highest confirmed security epoch.
    #[must_use]
    pub fn epoch(&self) -> u32 {
        self.updater.security_epoch()
    }
}

fn open(url: &str, token: &str) -> Result<EspHttpConnection, &'static str> {
    let mut connection = EspHttpConnection::new(&Configuration {
        buffer_size: Some(CHUNK),
        timeout: Some(core::time::Duration::from_secs(20)),
        ..Default::default()
    })
    .map_err(|_| "http_client_failed")?;
    let auth = format!("Bearer {token}");
    connection
        .initiate_request(Method::Get, url, &[("Authorization", &auth)])
        .map_err(|_| "hub_unreachable")?;
    connection
        .initiate_response()
        .map_err(|_| "hub_unreachable")?;
    match connection.status() {
        200 => Ok(connection),
        401 => Err("download_token_refused"),
        404 => Err("release_not_on_hub"),
        _ => Err("download_refused"),
    }
}

fn get_all(
    url: &str,
    token: &str,
    limit: usize,
    hooks: &mut impl Hooks,
) -> Result<Vec<u8>, &'static str> {
    let mut connection = open(url, token)?;
    let mut out = Vec::new();
    let mut buffer = vec![0u8; CHUNK];
    loop {
        hooks.feed();
        let n = embedded_svc::io::Read::read(&mut connection, &mut buffer)
            .map_err(|_| "connection_lost")?;
        if n == 0 {
            return Ok(out);
        }
        if out.len() + n > limit {
            return Err("manifest_too_large");
        }
        out.extend_from_slice(&buffer[..n]);
    }
}
