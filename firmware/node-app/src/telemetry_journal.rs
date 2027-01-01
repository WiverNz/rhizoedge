//! Sparse history for a continuously powered Node that may lose power during
//! an outage. Separate from the dosing ledger and never an input to it.
//! One independently checked batch per key. A spare key makes replacement
//! safe even when the storage driver erases a key before writing its value.

use crate::{clock::HubClock, persist::crc32, ports::NvsError};
use alloc::vec::Vec;
use rhizo_mqtt_contract::{NodeId, payload::TelemetryBatch};
use serde::{Deserialize, Serialize};

const CAPACITY: usize = 32;
const INTERVAL_MS: u64 = 30 * 60 * 1000;
/// Upper bound per key including the checksum. Never truncate a batch.
pub const MAX_BYTES: usize = 1024;

/// Independent keys numbered 0 through 32 in a dedicated namespace.
pub trait JournalStore {
    /// Read a key. Only an absent key returns Ok(None).
    fn read(&self, slot: usize) -> Result<Option<Vec<u8>>, NvsError>;
    /// Commit a previously unused key, preserving space for safety state.
    fn write(&mut self, slot: usize, bytes: &[u8]) -> Result<(), NvsError>;
    /// Retire a single key.
    fn remove(&mut self, slot: usize) -> Result<(), NvsError>;
}

#[derive(Serialize, Deserialize)]
struct Record {
    node: NodeId,
    taken_ms: i64,
    batch: TelemetryBatch,
}

fn decode(bytes: &[u8]) -> Option<Record> {
    let (data, sum) = bytes.split_at(bytes.len().checked_sub(4)?);
    if bytes.len() > MAX_BYTES || crc32(data).to_le_bytes() != sum {
        return None;
    }
    let record: Record = serde_json::from_slice(data).ok()?;
    record.batch.validate().ok()?;
    (record.taken_ms > 0).then_some(record)
}

/// Only the timestamp index lives in RAM. The key prefix versions the format.
pub struct Journal<S> {
    store: S,
    node: NodeId,
    // Estimated UTC, key, and exact monotonic instant only for this boot.
    index: Vec<(i64, usize, Option<u64>)>,
    next_write: u64,
    pending: Option<(u32, usize)>,
    next_send: u64,
}

impl<S: JournalStore> Journal<S> {
    /// Rebuild without needing a mutable head pointer. A torn record cannot
    /// invalidate any other key. Do not mix identities after reprovisioning.
    pub fn open(store: S, node: NodeId) -> Result<Self, NvsError> {
        let mut index = Vec::new();
        for slot in 0..=CAPACITY {
            if let Some(bytes) = store.read(slot)?
                && let Some(record) = decode(&bytes)
                && record.node == node
            {
                index.push((record.taken_ms, slot, None));
            }
        }
        index.sort_unstable();
        Ok(Self {
            store,
            node,
            index,
            next_write: 0,
            pending: None,
            next_send: 0,
        })
    }

    /// Number of recoverable observations, for boot diagnostics.
    pub fn count(&self) -> usize {
        self.index.len()
    }

    /// Keep the first and newest observations, widening the spacing where
    /// points are densest. Also handles a reset between commit and removal.
    fn compact(&mut self) -> Result<(), NvsError> {
        if self.index.len() <= CAPACITY {
            return Ok(());
        }
        let i = (1..self.index.len() - 1)
            .min_by_key(|&i| self.index[i + 1].0 - self.index[i - 1].0)
            .ok_or(NvsError::Corrupt)?;
        self.store.remove(self.index[i].1)?;
        self.index.remove(i);
        Ok(())
    }

    /// Called only on an isolated reading. True transfers ownership to flash.
    /// On a failed write the caller retains the reading in the RAM ring.
    pub fn checkpoint(
        &mut self,
        clock: &HubClock,
        now: u64,
        batch: &TelemetryBatch,
    ) -> Result<bool, NvsError> {
        if now < self.next_write || !clock.hub_timed_out(now) {
            return Ok(false);
        }
        let Some(taken_ms) = clock.history_time_ms(now) else {
            // A second power cut before the first sync would leave no UTC
            // reference for this boot. Never backdate from an earlier boot.
            return Ok(false);
        };
        // Rate limit failures too. A full NVS must not cause a write storm.
        self.next_write = now.saturating_add(INTERVAL_MS);
        if self
            .index
            .last()
            .is_some_and(|&(last, ..)| taken_ms <= last)
        {
            return Ok(false);
        }
        let mut bytes = serde_json::to_vec(&Record {
            node: self.node.clone(),
            taken_ms,
            batch: batch.clone(),
        })
        .map_err(|_| NvsError::Corrupt)?;
        if bytes.len() + 4 > MAX_BYTES {
            return Err(NvsError::OutOfSpace);
        }
        bytes.extend_from_slice(&crc32(&bytes).to_le_bytes());
        self.compact()?;
        let slot = (0..=CAPACITY)
            .find(|&slot| !self.index.iter().any(|&(_, i, _)| i == slot))
            .ok_or(NvsError::OutOfSpace)?;
        self.store.write(slot, &bytes)?;
        if self.store.read(slot)?.as_deref() != Some(&bytes) {
            return Err(NvsError::Corrupt);
        }
        self.index.push((taken_ms, slot, Some(now)));
        // If trimming fails, both copies are still valid. Retry before the
        // next allocation. Nothing already indexed is overwritten in place.
        self.compact()?;
        Ok(true)
    }

    /// Packet ids are scoped to one MQTT session.
    pub fn session_started(&mut self) {
        self.pending = None;
        self.next_send = 0;
    }

    /// Send at most one outstanding batch. Recompute its age against a fresh
    /// Hub clock after a restart. A future reading must never look live.
    pub fn replay(
        &mut self,
        clock: &HubClock,
        now: u64,
        send: impl FnOnce(TelemetryBatch) -> Option<u32>,
    ) -> Result<(), NvsError> {
        if now < self.next_send || !clock.can_send_telemetry(now) {
            return Ok(());
        }
        let Some(&(taken, slot, monotonic)) = self.index.first() else {
            return Ok(());
        };
        let Some(wall) = clock.now_ms_at(now) else {
            return Ok(());
        };
        if monotonic.is_none() && wall <= taken {
            return Ok(());
        }
        self.next_send = now.saturating_add(60_000);
        let Some(mut record) = self
            .store
            .read(slot)?
            .as_deref()
            .and_then(decode)
            .filter(|r| r.node == self.node && r.taken_ms == taken)
        else {
            self.index.remove(0);
            return Err(NvsError::Corrupt);
        };
        record.batch.age_ms = Some(match monotonic {
            Some(instant) => now.saturating_sub(instant),
            None => (wall - taken) as u64,
        });
        // Keep batch_id across retries. The Hub deduplicates by Node and
        // batch_id, even if a different boot creates the new envelope.
        self.pending = send(record.batch).map(|id| (id, slot));
        Ok(())
    }

    /// A broker PUBACK retires only this telemetry record. No safety event
    /// or command result is ever acknowledged here.
    pub fn acknowledged(&mut self, id: u32) -> Result<(), NvsError> {
        if let Some((packet, slot)) = self.pending
            && packet == id
        {
            self.pending = None;
            self.store.remove(slot)?;
            self.index.retain(|&(_, i, _)| i != slot);
            self.next_send = 0;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::telemetry::bench_sample;
    use rhizo_mqtt_contract::{UtcMillis, payload::SensorConfig};
    use uuid::Uuid;

    #[derive(Default)]
    struct Flash {
        slots: alloc::collections::BTreeMap<usize, Vec<u8>>,
        writes: usize,
        torn: bool,
        full: bool,
        fail_remove: bool,
    }

    impl JournalStore for Flash {
        fn read(&self, slot: usize) -> Result<Option<Vec<u8>>, NvsError> {
            Ok(self.slots.get(&slot).cloned())
        }

        fn write(&mut self, slot: usize, bytes: &[u8]) -> Result<(), NvsError> {
            self.writes += 1;
            if self.full {
                return Err(NvsError::OutOfSpace);
            }
            let len = if self.torn {
                bytes.len() / 2
            } else {
                bytes.len()
            };
            self.slots.insert(slot, bytes[..len].to_vec());
            Ok(())
        }

        fn remove(&mut self, slot: usize) -> Result<(), NvsError> {
            if self.fail_remove {
                return Err(NvsError::WriteFailed);
            }
            self.slots.remove(&slot);
            Ok(())
        }
    }

    const BASE: i64 = 1_798_755_600_000;

    fn open(store: Flash) -> Journal<Flash> {
        Journal::open(store, NodeId::parse("test-node").unwrap()).unwrap()
    }

    fn anchored() -> HubClock {
        let mut clock = HubClock::new();
        clock.apply(UtcMillis(BASE), 0);
        clock
    }

    fn reading(now: u64) -> TelemetryBatch {
        let (mut batch, _) = bench_sample(
            Uuid::from_u64_pair(now, 17),
            SensorConfig {
                soil: true,
                ..Default::default()
            },
        );
        batch.samples.resize(3, batch.samples[0].clone());
        batch
    }

    #[test]
    fn eleven_hours_then_power_loss_replay_with_real_ages_only_after_sync() {
        let mut journal = open(Flash::default());
        let clock = anchored();
        let night = 11 * 3_600_000;
        for now in (0..night).step_by(10_000) {
            journal.checkpoint(&clock, now, &reading(now)).unwrap();
        }
        assert_eq!(journal.store.writes, 22);
        assert!(!clock.is_synced(night), "history never extends sync");
        let mut journal = open(journal.store);
        let mut reboot = HubClock::new();
        reboot.session_started(100);
        journal
            .replay(&reboot, 500, |_| panic!("no Hub yet"))
            .unwrap();
        assert!(
            !journal
                .checkpoint(&reboot, 200_000, &reading(200_000))
                .unwrap()
        );
        let elapsed = night + 600_000;
        reboot.apply(UtcMillis(BASE + elapsed as i64), 201_000);
        for n in 0..22 {
            let taken = 150_000 + n * INTERVAL_MS;
            let mut sent = false;
            journal
                .replay(&reboot, 201_000, |b| {
                    sent = true;
                    assert_eq!(b.batch_id, reading(taken).batch_id);
                    assert_eq!(b.age_ms, Some(elapsed - taken));
                    Some(42)
                })
                .unwrap();
            assert!(sent);
            journal.acknowledged(42).unwrap();
        }
        assert!(open(journal.store).index.is_empty());
    }

    #[test]
    fn a_torn_replacement_or_interrupted_compaction_preserves_the_prior_history() {
        let mut journal = open(Flash::default());
        let clock = anchored();
        for n in 1..=32 {
            let now = n * INTERVAL_MS;
            journal.checkpoint(&clock, now, &reading(now)).unwrap();
        }
        let prior = journal.index.clone();
        journal.store.torn = true;
        let now = 33 * INTERVAL_MS;
        assert_eq!(
            journal.checkpoint(&clock, now, &reading(now)),
            Err(NvsError::Corrupt)
        );
        let mut journal = open(journal.store);
        assert_eq!(journal.index.len(), prior.len());
        for (recovered, original) in journal.index.iter().zip(&prior) {
            assert_eq!(recovered, &(original.0, original.1, None));
        }
        journal.store.torn = false;
        journal.store.fail_remove = true;
        assert_eq!(
            journal.checkpoint(&clock, now, &reading(now)),
            Err(NvsError::WriteFailed)
        );
        let mut journal = open(journal.store);
        assert_eq!(journal.index.len(), 33);
        journal.store.fail_remove = false;
        for n in 34..=336 {
            let now = n * INTERVAL_MS;
            assert!(journal.checkpoint(&clock, now, &reading(now)).unwrap());
            assert_eq!(journal.index.len(), CAPACITY);
        }
        let recovered = open(journal.store);
        assert_eq!(recovered.index[0].0, prior[0].0);
        assert_eq!(recovered.index[31].0, BASE + 336 * INTERVAL_MS as i64);
    }

    #[test]
    fn a_restart_or_a_lost_ack_retries_the_same_batch_and_ignores_old_packets() {
        let mut journal = open(Flash::default());
        let clock = anchored();
        let b = reading(150_000);
        journal.checkpoint(&clock, 150_000, &b).unwrap();
        let mut journal = open(journal.store);
        let mut reboot = anchored();
        journal
            .replay(&reboot, 1, |_| panic!("future reading"))
            .unwrap();
        reboot.apply(UtcMillis(BASE + 155_000), 2);
        journal.replay(&reboot, 2, |_| Some(10)).unwrap();
        journal.acknowledged(11).unwrap();
        journal.session_started();
        journal.acknowledged(10).unwrap();
        let mut journal = open(journal.store);
        journal.replay(&reboot, 10, |_| None).unwrap();
        journal.replay(&reboot, 11, |_| panic!("backoff")).unwrap();
        journal
            .replay(&reboot, 60_010, |retry| {
                assert_eq!(retry.batch_id, b.batch_id);
                assert_eq!(retry.age_ms, Some(65_008));
                Some(12)
            })
            .unwrap();
        journal.acknowledged(12).unwrap();
        assert!(open(journal.store).index.is_empty());
    }

    #[test]
    fn a_clock_correction_in_the_same_boot_does_not_change_sample_age() {
        let mut journal = open(Flash::default());
        let mut clock = anchored();
        journal
            .checkpoint(&clock, 150_000, &reading(150_000))
            .unwrap();
        clock.apply(UtcMillis(BASE + 650_000), 600_000);
        journal
            .replay(&clock, 600_000, |b| {
                assert_eq!(b.age_ms, Some(450_000));
                Some(123)
            })
            .unwrap();
        journal.acknowledged(123).unwrap();
        assert_eq!(journal.count(), 0);
    }

    #[test]
    fn low_space_and_oversize_never_cause_a_write_storm_or_truncation() {
        let mut journal = open(Flash {
            full: true,
            ..Default::default()
        });
        let clock = anchored();
        let mut b = reading(150_000);
        assert_eq!(
            journal.checkpoint(&clock, 150_000, &b),
            Err(NvsError::OutOfSpace)
        );
        assert!(!journal.checkpoint(&clock, 160_000, &b).unwrap());
        journal.store.full = false;
        b.samples.resize(64, b.samples[0].clone());
        assert_eq!(
            journal.checkpoint(&clock, 150_000 + INTERVAL_MS, &b),
            Err(NvsError::OutOfSpace)
        );
        assert_eq!(journal.store.writes, 1);
        assert!(journal.index.is_empty());
    }
}
