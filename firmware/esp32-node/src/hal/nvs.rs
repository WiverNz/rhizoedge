//! Persistent state on ESP-IDF NVS (M9-004).
//!
//! # Two slots and a checksum, not one blob
//!
//! The state is written to whichever of two slots is not currently active, and
//! the active slot is then switched. A power cut during a write therefore
//! leaves the *previous* complete state intact - the same shape the policy
//! store uses for the same reason (SAFETY-019). Each slot carries a CRC-32 of
//! its own bytes.
//!
//! # A corrupt store loads nothing
//!
//! `load()` returns `None` rather than a partially decoded state. The caller
//! starts fresh, logs, and publishes `nvs_reset` - and treats an empty dedup
//! ring as *no evidence about past commands*, never as a clean slate.
//!
//! # Flash wear
//!
//! The dedup ring is written on every dose and the pending-result ledger on
//! every result. Doses are infrequent, so this is acceptable, and it is noted
//! rather than hidden. What is **not** acceptable is writing the per-wake
//! accounting here: at roughly 96 wakes a day the NVS write budget becomes the
//! limiting component of the Node, which is why that lives in RTC memory
//! (ADR-018 §6, F-090-60).

use esp_idf_svc::nvs::{EspDefaultNvsPartition, EspNvs, NvsDefault};
use rhizo_node_app::persist::{crc32, PersistedState};
use rhizo_node_app::ports::{NvsError, NvsStore};
use rhizo_node_app::telemetry_journal::{Journal, JournalStore, MAX_BYTES};

/// The namespace every key lives under.
pub const NAMESPACE: &str = "rhizo";

/// The two state slots, written alternately.
const SLOTS: [&str; 2] = ["state_a", "state_b"];
/// Which slot is current.
const ACTIVE_KEY: &str = "state_active";

/// The largest state blob a slot will hold.
///
/// Sized for a full dedup ring, a full pending-result ledger, a policy set, and
/// a full event buffer with room to spare. A state that does not fit is a bug
/// in those bounds, not a reason to truncate: `store` returns
/// [`NvsError::OutOfSpace`] and the caller aborts whatever it was about to do.
const MAX_BLOB: usize = 32 * 1024;

/// Telemetry never participates in the state slot flip or a dose commit.
pub struct History(EspNvs<NvsDefault>);

impl History {
    pub fn open(
        partition: EspDefaultNvsPartition,
        node: rhizo_mqtt_contract::NodeId,
    ) -> Result<Journal<Self>, NvsError> {
        let nvs = EspNvs::new(partition, "telemetry", true).map_err(|_| NvsError::WriteFailed)?;
        Journal::open(Self(nvs), node)
    }
}

impl JournalStore for History {
    fn read(&self, slot: usize) -> Result<Option<Vec<u8>>, NvsError> {
        let mut bytes = vec![0; MAX_BYTES];
        let len = match self.0.get_blob(&format!("v1_{slot}"), &mut bytes) {
            Ok(Some(value)) => value.len(),
            Ok(None) => return Ok(None),
            Err(_) => return Err(NvsError::Corrupt),
        };
        bytes.truncate(len);
        Ok(Some(bytes))
    }

    fn write(&mut self, slot: usize, bytes: &[u8]) -> Result<(), NvsError> {
        // Reserve three full state blobs plus 16 KiB for metadata, OTA and
        // page turnover. NVS entries carry at most 32 bytes each.
        const RESERVE: usize = (3 * MAX_BLOB + 16 * 1024) / 32;
        let mut stats = esp_idf_sys::nvs_stats_t::default();
        // SAFETY: null selects the default partition, stats is a live output.
        let result = unsafe { esp_idf_sys::nvs_get_stats(core::ptr::null(), &mut stats) };
        if result != 0 || stats.available_entries < RESERVE + MAX_BYTES / 32 + 4 {
            return Err(NvsError::OutOfSpace);
        }
        self.0
            .set_blob(&format!("v1_{slot}"), bytes)
            .map_err(|_| NvsError::WriteFailed)
    }

    fn remove(&mut self, slot: usize) -> Result<(), NvsError> {
        self.0
            .remove(&format!("v1_{slot}"))
            .map(|_| ())
            .map_err(|_| NvsError::WriteFailed)
    }
}

/// ESP-IDF NVS with two CRC-protected slots.
pub struct EspNvsStore {
    nvs: EspNvs<NvsDefault>,
    active: u8,
}

impl EspNvsStore {
    /// Opens the namespace read-write.
    ///
    /// # Errors
    ///
    /// If the partition or the namespace cannot be opened.
    pub fn new(partition: EspDefaultNvsPartition) -> Result<Self, esp_idf_sys::EspError> {
        let nvs = EspNvs::new(partition, NAMESPACE, true)?;
        let active = nvs.get_u8(ACTIVE_KEY).ok().flatten().unwrap_or(0) % 2;
        Ok(Self { nvs, active })
    }

    /// Which slot is current, for logging.
    #[must_use]
    pub const fn active_slot(&self) -> u8 {
        self.active
    }

    fn active_slot_holds(&self, bytes: &[u8]) -> bool {
        let slot = SLOTS[usize::from(self.active % 2)];
        if self.nvs.blob_len(slot).ok().flatten() != Some(bytes.len()) {
            return false;
        }
        let mut stored = vec![0u8; bytes.len()];
        matches!(self.nvs.get_blob(slot, &mut stored), Ok(Some(found)) if found == bytes)
    }

    fn read_slot(&self, slot: u8) -> Option<PersistedState> {
        let mut buffer = vec![0u8; MAX_BLOB];
        let bytes = self
            .nvs
            .get_blob(SLOTS[usize::from(slot % 2)], &mut buffer)
            .ok()
            .flatten()?;
        if bytes.len() < 4 {
            return None;
        }
        let split = bytes.len() - 4;
        let (payload, stored) = bytes.split_at(split);
        let expected = u32::from_le_bytes([stored[0], stored[1], stored[2], stored[3]]);
        if crc32(payload) != expected {
            // The bytes still *look* like state, which is the more alarming of
            // the two failures: without the checksum the damage would have been
            // applied silently.
            log::error!("nvs slot {slot} failed its checksum; refusing to use it");
            return None;
        }
        serde_json::from_slice(payload).ok()
    }
}

impl NvsStore for EspNvsStore {
    fn load(&self) -> Option<PersistedState> {
        // The active slot first, then the other one: a crash between the write
        // and the pointer flip leaves the older slot current and complete, and
        // an active slot that fails its checksum is a reason to fall back to
        // the previous *complete* state rather than to nothing.
        self.read_slot(self.active)
            .or_else(|| self.read_slot(1 - self.active))
    }

    fn is_blank(&self) -> bool {
        // A read error is not proof of an empty store.
        SLOTS
            .iter()
            .all(|slot| matches!(self.nvs.blob_len(slot), Ok(None)))
    }

    fn store(&mut self, state: &PersistedState) -> Result<(), NvsError> {
        let mut payload = serde_json::to_vec(state).map_err(|error| {
            log::error!("NVS write failed: {error}");
            NvsError::WriteFailed
        })?;
        if payload.len() + 4 > MAX_BLOB {
            return Err(NvsError::OutOfSpace);
        }
        let checksum = crc32(&payload);
        payload.extend_from_slice(&checksum.to_le_bytes());

        // Identical bytes are already durable. The retained configuration comes
        // back on every connection, and a wake must not cost flash for it.
        if self.active_slot_holds(&payload) {
            return Ok(());
        }

        let target = 1 - self.active;
        self.nvs
            .set_blob(SLOTS[usize::from(target)], &payload)
            .map_err(|error| {
                log::error!("NVS write failed: {error}");
                NvsError::WriteFailed
            })?;
        // The one operation that makes the new state current. Everything before
        // it wrote only to the inactive slot.
        self.nvs.set_u8(ACTIVE_KEY, target).map_err(|error| {
            log::error!("NVS write failed: {error}");
            NvsError::WriteFailed
        })?;
        self.active = target;
        #[cfg(feature = "bench-virtual-actuator")]
        crate::bench::snapshot("committed", state);
        Ok(())
    }
}
