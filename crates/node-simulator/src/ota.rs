//! Firmware updates over the air and remote diagnostics (M13-027, protocol
//! §5.17).
//!
//! The decisions are the firmware's own: [`rhizo_firmware::update::Updater`],
//! the same code the ESP32 image runs. The simulator supplies a pair of slots
//! kept in its state file ([`SimSlots`]) whose start-up rules follow the ESP-IDF
//! bootloader with rollback, and performs the download over plain HTTP from
//! the Hub's Node-facing listener, beside the run loop like a camera upload.
//!
//! Faults: `ota-interrupt` cuts the image in half, `ota-corrupt` flips one byte,
//! `ota-trial-fail` keeps the new image from hearing the Hub (it returns after
//! five minutes), `ota-crash` restarts the new image before it can confirm (the
//! bootloader returns at once).
use rhizo_firmware::diag::{LogLevelControl, LogRing};
use rhizo_firmware::update::{
    Activity, Decision, FirmwareSlot, Health, Image, OtaRecord, RecordStore, SlotError, Tick,
    Updater,
};
use rhizo_firmware::{LAYOUT_TWO_SLOT, Running, TrustStore};
use rhizo_mqtt_contract::payload::{FirmwareDownload, LogLevel, ManageCommand, UpdateReport};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use serde::{Deserialize, Serialize};

/// Size of each simulated slot, as on a 4 MB ESP32.
pub const SLOT_BYTES: u32 = 0x1e_0000;

/// An image in a slot.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SimImage {
    /// Version it reports.
    pub version: String,
    /// Release number.
    pub release: u32,
}

/// Two slots and what the bootloader will do at the next start.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SimSlots {
    /// Images; `None` in the running slot means the image the simulator was
    /// built as.
    pub images: [Option<SimImage>; 2],
    /// Running slot.
    pub running: u8,
    /// The running image is on trial.
    pub pending: bool,
    /// Starts of the running image while on trial.
    pub trial_boots: u8,
    /// Slot selected for the next start.
    pub next: Option<u8>,
    /// Whether the selected slot starts on trial.
    pub next_trial: bool,
    /// The running image marked itself bad.
    pub rejected: bool,
    #[serde(skip)]
    written: u32,
    #[serde(skip)]
    open: bool,
}

impl SimSlots {
    /// What the bootloader does at a start: select, return after a rejection,
    /// or return because a trial image started a second time unconfirmed.
    pub fn boot(&mut self) {
        if self.rejected || (self.pending && self.trial_boots >= 1 && self.next.is_none()) {
            self.running = 1 - self.running;
            self.pending = false;
            self.rejected = false;
            self.trial_boots = 0;
        } else if let Some(n) = self.next.take() {
            self.running = n;
            self.pending = self.next_trial;
            self.trial_boots = 0;
        }
        self.next = None;
        if self.pending {
            self.trial_boots = self.trial_boots.saturating_add(1);
        }
        let running = usize::from(self.running);
        if self.images[running].is_none() {
            self.images[running] = Some(factory());
        }
    }

    fn other(&self) -> usize {
        usize::from(1 - self.running)
    }

    /// The running image.
    #[must_use]
    pub fn running_image(&self) -> SimImage {
        self.images[usize::from(self.running)]
            .clone()
            .unwrap_or_else(factory)
    }
}

/// The image the simulator was built as.
fn factory() -> SimImage {
    SimImage {
        version: String::from(crate::node::FIRMWARE_VERSION),
        release: rhizo_firmware::update::FIRMWARE_RELEASE,
    }
}

/// The keys a simulated Node trusts: the built-in ones, or the fixed test keys
/// a test installed with [`use_test_keys`].
fn trust() -> TrustStore {
    #[cfg(feature = "test-hooks")]
    if let Some(t) = TEST_TRUST.get() {
        return t.clone();
    }
    TrustStore::built_in()
}

#[cfg(feature = "test-hooks")]
static TEST_TRUST: std::sync::OnceLock<TrustStore> = std::sync::OnceLock::new();

/// Makes every simulated Node of this process trust `store` (tests only).
#[cfg(feature = "test-hooks")]
pub fn use_test_keys(store: TrustStore) {
    let _ = TEST_TRUST.set(store);
}

impl FirmwareSlot for SimSlots {
    fn inactive_size(&self) -> u32 {
        SLOT_BYTES
    }
    fn begin(&mut self, size: u32) -> Result<(), SlotError> {
        if size > SLOT_BYTES {
            return Err(SlotError("image_too_large"));
        }
        let other = self.other();
        self.images[other] = None;
        self.written = 0;
        self.open = true;
        Ok(())
    }
    fn write(&mut self, bytes: &[u8]) -> Result<(), SlotError> {
        if !self.open {
            return Err(SlotError("slot_not_open"));
        }
        self.written = self.written.saturating_add(bytes.len() as u32);
        Ok(())
    }
    fn finish(&mut self) -> Result<(), SlotError> {
        self.open = false;
        Ok(())
    }
    fn abort(&mut self) {
        self.open = false;
        let other = self.other();
        self.images[other] = None;
    }
    fn activate(&mut self) -> Result<(), SlotError> {
        self.next = Some(1 - self.running);
        self.next_trial = true;
        Ok(())
    }
    fn confirm(&mut self) -> Result<(), SlotError> {
        self.pending = false;
        self.trial_boots = 0;
        Ok(())
    }
    fn reject(&mut self) -> Result<(), SlotError> {
        self.rejected = true;
        Ok(())
    }
    fn pending_verify(&self) -> bool {
        self.pending
    }
    fn other_valid(&self) -> bool {
        self.images[self.other()].is_some()
    }
    fn select_other(&mut self) -> Result<(), SlotError> {
        self.next = Some(1 - self.running);
        self.next_trial = false;
        Ok(())
    }
    fn running_slot(&self) -> String {
        format!("ota_{}", self.running)
    }
}

/// The record, kept beside the slots.
#[derive(Debug, Default)]
struct Cell(Option<OtaRecord>);

impl RecordStore for Cell {
    fn load_record(&self) -> Option<OtaRecord> {
        self.0.clone()
    }
    fn store_record(&mut self, record: &OtaRecord) -> Result<(), SlotError> {
        self.0 = Some(record.clone());
        Ok(())
    }
}

/// One download the run loop performs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DownloadJob {
    /// The command it serves.
    pub command_id: CommandId,
    /// `host:port` of the Hub's Node-facing listener.
    pub authority: String,
    /// What the Hub named.
    pub download: FirmwareDownload,
    /// `ota-interrupt`: stop the image half way.
    pub interrupt: bool,
    /// `ota-corrupt`: flip one byte of the image.
    pub corrupt: bool,
}

/// How a download ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DownloadOutcome {
    /// Both files arrived.
    Complete {
        /// Signed manifest.
        manifest: Vec<u8>,
        /// Image bytes.
        image: Vec<u8>,
    },
    /// The manifest arrived, the image only in part.
    Interrupted {
        /// Signed manifest.
        manifest: Vec<u8>,
        /// The part of the image.
        partial: Vec<u8>,
    },
    /// Nothing usable: the code goes into the report.
    Failed(&'static str),
}

/// The update state of the simulated Node.
#[derive(Debug)]
pub struct SimOta {
    updater: Updater,
    slots: SimSlots,
    record: Cell,
    jobs: Vec<DownloadJob>,
    /// Restart at the next tick (a new image or a rollback was selected).
    pub restart_due: bool,
    /// Recent log lines for diagnostics.
    pub log: LogRing,
    /// The log level in force.
    pub level: LogLevelControl,
    /// Broker connections since this start.
    pub mqtt_connects: u32,
}

impl SimOta {
    /// Applies the bootloader's choice and reads the record.
    pub fn boot(mut slots: SimSlots, record: Option<OtaRecord>) -> Self {
        slots.boot();
        let mut cell = Cell(record);
        let image = slots.running_image();
        let updater = Updater::boot(
            &mut cell,
            &slots,
            Image {
                version: &image.version,
                release: image.release,
            },
            trust(),
            0,
        );
        let mut log = LogRing::default();
        log.push(
            0,
            LogLevel::Info,
            &format!(
                "firmware {} release {} in {}{}",
                image.version,
                image.release,
                slots.running_slot(),
                if slots.pending { ", on trial" } else { "" }
            ),
        );
        Self {
            updater,
            slots,
            record: cell,
            jobs: Vec::new(),
            restart_due: false,
            log,
            level: LogLevelControl::new(LogLevel::Info),
            mqtt_connects: 0,
        }
    }

    /// What goes into the state file.
    #[must_use]
    pub fn persisted(&self) -> (SimSlots, Option<OtaRecord>) {
        (self.slots.clone(), self.record.0.clone())
    }

    /// The running image.
    #[must_use]
    pub fn image(&self) -> SimImage {
        self.slots.running_image()
    }

    /// Running slot name.
    #[must_use]
    pub fn active_slot(&self) -> String {
        self.slots.running_slot()
    }

    /// Release of the running image.
    #[must_use]
    pub fn release(&self) -> u32 {
        self.image().release
    }

    /// Highest confirmed security epoch.
    #[must_use]
    pub fn security_epoch(&self) -> u32 {
        self.updater.security_epoch()
    }

    /// The running image is on trial.
    #[must_use]
    pub fn pending_verify(&self) -> bool {
        self.slots.pending
    }

    /// No watering, offline watering or sleep while true.
    #[must_use]
    pub fn blocks_pump(&self) -> bool {
        self.updater.blocks_pump()
    }

    /// The newest update for the status.
    #[must_use]
    pub fn report(&self) -> Option<Box<UpdateReport>> {
        self.updater.report().map(Box::new)
    }

    /// The downloads queued since the last call.
    pub fn take_jobs(&mut self) -> Vec<DownloadJob> {
        std::mem::take(&mut self.jobs)
    }

    /// Handles a `command.manage`.
    pub fn command(
        &mut self,
        cmd: &ManageCommand,
        now: Option<UtcMillis>,
        mono_ms: u64,
        activity: Activity,
        authority: String,
        faults: (bool, bool),
    ) -> Decision {
        let image = self.slots.running_image();
        let decision = self.updater.command(
            cmd,
            now,
            mono_ms,
            activity,
            Image {
                version: &image.version,
                release: image.release,
            },
            &mut self.record,
            &mut self.slots,
        );
        self.log.push(
            mono_ms,
            LogLevel::Info,
            &match &decision {
                // Not the download itself: it carries the bearer token.
                Decision::Download(d) => {
                    format!("manage {:?}: download {}", cmd.action, d.release_id)
                }
                other => format!("manage {:?}: {other:?}", cmd.action),
            },
        );
        match &decision {
            Decision::Download(download) => self.jobs.push(DownloadJob {
                command_id: cmd.command_id,
                authority,
                download: download.clone(),
                interrupt: faults.0,
                corrupt: faults.1,
            }),
            Decision::Restart => self.restart_due = true,
            Decision::LogLevel(level) => self.level.set(*level, mono_ms),
            _ => {}
        }
        decision
    }

    /// Feeds a finished download through the shared checks.
    pub fn download_done(
        &mut self,
        outcome: DownloadOutcome,
        board: &str,
        chip: &str,
        mono_ms: u64,
    ) {
        let image = self.slots.running_image();
        let hardware = Running {
            board,
            board_revision: None,
            chip,
            chip_revision: Some("1.1"),
            layout: LAYOUT_TWO_SLOT,
            slot_size: SLOT_BYTES,
            release: image.release,
            security_epoch: self.updater.security_epoch(),
            state_schema: rhizo_firmware::update::STATE_SCHEMA,
            hub_protocol: rhizo_mqtt_contract::PROTOCOL_VERSION,
        };
        let (manifest, bytes, complete) = match outcome {
            DownloadOutcome::Complete { manifest, image } => (manifest, image, true),
            DownloadOutcome::Interrupted { manifest, partial } => (manifest, partial, false),
            DownloadOutcome::Failed(code) => {
                self.updater.fail(code, &mut self.record, &mut self.slots);
                self.log
                    .push(mono_ms, LogLevel::Warn, &format!("download failed: {code}"));
                return;
            }
        };
        if let Err(code) =
            self.updater
                .manifest(&manifest, &hardware, &mut self.record, &mut self.slots)
        {
            self.log
                .push(mono_ms, LogLevel::Warn, &format!("update refused: {code}"));
            return;
        }
        for piece in bytes.chunks(4096) {
            if let Err(code) = self.updater.chunk(piece, &mut self.record, &mut self.slots) {
                self.log
                    .push(mono_ms, LogLevel::Warn, &format!("update failed: {code}"));
                return;
            }
        }
        if !complete {
            self.updater
                .fail("connection_lost", &mut self.record, &mut self.slots);
            self.log
                .push(mono_ms, LogLevel::Warn, "download interrupted");
            return;
        }
        let running = Image {
            version: &image.version,
            release: image.release,
        };
        match self
            .updater
            .image_done(running, &mut self.record, &mut self.slots)
        {
            Ok(()) => {
                if let Some(t) = self.updater.record().trial.clone() {
                    let other = self.slots.other();
                    self.slots.images[other] = Some(SimImage {
                        version: t.target_version,
                        release: t.target_release,
                    });
                }
                self.log.push(
                    mono_ms,
                    LogLevel::Info,
                    "image verified; restarting into it",
                );
                self.restart_due = true;
            }
            Err(code) => self
                .log
                .push(mono_ms, LogLevel::Warn, &format!("update failed: {code}")),
        }
    }

    /// Time passes. Returns whether the status changed and whether to restart.
    pub fn tick(&mut self, now: Option<UtcMillis>, mono_ms: u64, health: Health) -> (bool, bool) {
        match self
            .updater
            .tick(now, mono_ms, health, &mut self.record, &mut self.slots)
        {
            Tick::Nothing => (false, false),
            Tick::Changed => {
                self.log
                    .push(mono_ms, LogLevel::Info, "update state changed");
                (true, false)
            }
            Tick::Restart => {
                self.log.push(
                    mono_ms,
                    LogLevel::Warn,
                    "self-test failed; returning to the previous image",
                );
                (true, true)
            }
        }
    }

    /// Whether the running image has not confirmed itself.
    #[must_use]
    pub fn on_trial(&self) -> bool {
        self.updater.on_trial()
    }
}

/// Performs a download with plain HTTP/1.1 GETs: the simulator talks to a Hub
/// on a trusted test network.
pub async fn download(job: DownloadJob) -> DownloadOutcome {
    let auth = &job.download.token;
    let Ok(manifest) = get(&job.authority, &job.download.manifest_path, auth, 64 * 1024).await
    else {
        return DownloadOutcome::Failed("manifest_download_failed");
    };
    let Ok(mut image) = get(
        &job.authority,
        &job.download.image_path,
        auth,
        SLOT_BYTES as usize + 1,
    )
    .await
    else {
        return DownloadOutcome::Failed("image_download_failed");
    };
    if job.corrupt && !image.is_empty() {
        let middle = image.len() / 2;
        image[middle] ^= 0x01;
    }
    if job.interrupt {
        image.truncate(image.len() / 2);
        return DownloadOutcome::Interrupted {
            manifest,
            partial: image,
        };
    }
    DownloadOutcome::Complete { manifest, image }
}

async fn get(authority: &str, path: &str, token: &str, limit: usize) -> Result<Vec<u8>, ()> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::time::timeout(
        std::time::Duration::from_secs(5),
        tokio::net::TcpStream::connect(authority),
    )
    .await
    .map_err(|_| ())?
    .map_err(|_| ())?;
    let head = format!(
        "GET {path} HTTP/1.1\r\nHost: {authority}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(head.as_bytes()).await.map_err(|_| ())?;
    let mut response = Vec::new();
    tokio::time::timeout(std::time::Duration::from_secs(60), async {
        let mut buf = vec![0u8; 16 * 1024];
        loop {
            match stream.read(&mut buf).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    response.extend_from_slice(&buf[..n]);
                    if response.len() > limit + 4096 {
                        break;
                    }
                }
            }
        }
    })
    .await
    .map_err(|_| ())?;
    let split = response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or(())?;
    let head = String::from_utf8_lossy(&response[..split]);
    if head.split(' ').nth(1) != Some("200") {
        return Err(());
    }
    let body = response[split + 4..].to_vec();
    if body.len() > limit {
        return Err(());
    }
    Ok(body)
}
