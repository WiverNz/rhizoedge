//! Persistent state on raw NOR flash, with the semantics of the ESP image's NVS
//! store (ADR-022 §Persistent storage).
//!
//! Two slots of equal size in a flash region reserved outside the program
//! image. A record is the state's JSON preceded by a 16-byte header: magic,
//! sequence number, payload length and CRC-32 of the payload.
//!
//! * **Atomic replacement.** A store erases the *inactive* slot, writes the
//!   payload, and writes the header last. Until the header is complete the
//!   slot has no valid magic, so a power cut at any point leaves the previous
//!   record current.
//! * **Detected corruption.** A slot whose CRC fails is never used, and when
//!   neither slot is valid [`NvsStore::load`] returns `None`, exactly what the
//!   NVS store returns - the caller reports `nvs_reset` and starts fresh.
//! * **Wear.** Slots alternate, and an unchanged state is not written at all.
//!
//! Only the slot logic is here, so it is host-tested; the board supplies the
//! flash through [`RawFlash`].
#[allow(unused_imports)]
use crate::prelude::*;

use core::cell::RefCell;

use crate::persist::{PersistedState, crc32};
use crate::ports::{NvsError, NvsStore};

/// Byte-addressed access to the reserved region, offsets relative to its start.
pub trait RawFlash {
    /// Reads `out.len()` bytes at `offset`.
    ///
    /// # Errors
    /// `WriteFailed` when the flash cannot be read.
    fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), NvsError>;
    /// Erases `[from, to)`, both multiples of the erase size, to `0xFF`.
    ///
    /// # Errors
    /// `WriteFailed` when the erase fails.
    fn erase(&mut self, from: u32, to: u32) -> Result<(), NvsError>;
    /// Programs `bytes` at `offset` in erased flash.
    ///
    /// # Errors
    /// `WriteFailed` when programming fails.
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvsError>;
}

const MAGIC: [u8; 4] = *b"RZS1";
/// Bytes before the payload.
pub const HEADER: u32 = 16;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Header {
    sequence: u32,
    len: u32,
    crc: u32,
}

/// Two-slot record storage on a [`RawFlash`] region.
pub struct SlotStore<F: RawFlash> {
    flash: RefCell<F>,
    slot_size: u32,
    /// The current slot and its header.
    current: Option<(u32, Header)>,
}

impl<F: RawFlash> SlotStore<F> {
    /// Opens the region: `slot_size` bytes per slot, a multiple of the erase
    /// size, so the region is `2 * slot_size` long.
    pub fn new(flash: F, slot_size: u32) -> Self {
        let mut store = Self {
            flash: RefCell::new(flash),
            slot_size,
            current: None,
        };
        store.current = store.newest_valid().map(|(slot, header, _)| (slot, header));
        store
    }

    /// The slot holding the current record, if any.
    #[must_use]
    pub fn active_slot(&self) -> Option<u32> {
        self.current.map(|(slot, _)| slot)
    }

    fn header(&self, slot: u32) -> Option<Header> {
        let mut bytes = [0u8; HEADER as usize];
        self.flash
            .borrow_mut()
            .read(slot * self.slot_size, &mut bytes)
            .ok()?;
        if bytes[..4] != MAGIC {
            return None;
        }
        let word =
            |i: usize| u32::from_le_bytes([bytes[i], bytes[i + 1], bytes[i + 2], bytes[i + 3]]);
        let header = Header {
            sequence: word(4),
            len: word(8),
            crc: word(12),
        };
        (header.len <= self.slot_size - HEADER).then_some(header)
    }

    fn payload(&self, slot: u32, header: Header) -> Option<Vec<u8>> {
        let mut payload = vec![0u8; header.len as usize];
        self.flash
            .borrow_mut()
            .read(slot * self.slot_size + HEADER, &mut payload)
            .ok()?;
        (crc32(&payload) == header.crc).then_some(payload)
    }

    /// The valid slots, newest first by wrapping sequence comparison.
    fn newest_valid(&self) -> Option<(u32, Header, PersistedState)> {
        let mut found: Vec<(u32, Header, PersistedState)> = (0..2)
            .filter_map(|slot| {
                let header = self.header(slot)?;
                let payload = self.payload(slot, header)?;
                let state = serde_json::from_slice(&payload).ok()?;
                Some((slot, header, state))
            })
            .collect();
        if found.len() == 2 {
            let newer_second = found[1].1.sequence.wrapping_sub(found[0].1.sequence) < u32::MAX / 2;
            if newer_second {
                found.swap(0, 1);
            }
        }
        found.into_iter().next()
    }
}

impl<F: RawFlash> NvsStore for SlotStore<F> {
    fn load(&self) -> Option<PersistedState> {
        self.newest_valid().map(|(_, _, state)| state)
    }

    /// Erased flash reads as `0xff`. The header is written last, so a first
    /// write that was cut short still counts as blank. A read error does not.
    fn is_blank(&self) -> bool {
        (0..2).all(|slot| {
            let mut bytes = [0u8; HEADER as usize];
            self.flash
                .borrow_mut()
                .read(slot * self.slot_size, &mut bytes)
                .is_ok()
                && bytes.iter().all(|byte| *byte == 0xff)
        })
    }

    fn store(&mut self, state: &PersistedState) -> Result<(), NvsError> {
        let payload = serde_json::to_vec(state).map_err(|_| NvsError::WriteFailed)?;
        let len = u32::try_from(payload.len()).map_err(|_| NvsError::OutOfSpace)?;
        if len > self.slot_size - HEADER {
            return Err(NvsError::OutOfSpace);
        }
        let crc = crc32(&payload);
        if let Some((_, current)) = self.current
            && current.len == len
            && current.crc == crc
        {
            return Ok(());
        }
        let (target, sequence) = match self.current {
            Some((slot, header)) => (1 - slot, header.sequence.wrapping_add(1)),
            None => (0, 1),
        };
        let base = target * self.slot_size;
        let flash = self.flash.get_mut();
        flash.erase(base, base + self.slot_size)?;
        flash.write(base + HEADER, &payload)?;
        let mut header = [0u8; HEADER as usize];
        header[..4].copy_from_slice(&MAGIC);
        header[4..8].copy_from_slice(&sequence.to_le_bytes());
        header[8..12].copy_from_slice(&len.to_le_bytes());
        header[12..].copy_from_slice(&crc.to_le_bytes());
        flash.write(base, &header)?;
        let written = Header { sequence, len, crc };
        if self.header(target) != Some(written) || self.payload(target, written).is_none() {
            return Err(NvsError::WriteFailed);
        }
        self.current = Some((target, written));
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SLOT: u32 = 4096;

    /// NOR semantics: erase sets bytes to 0xFF, programming can only clear
    /// bits. `budget` bytes may be programmed before a simulated power cut.
    struct Nor {
        bytes: Vec<u8>,
        budget: Option<usize>,
        erases: u32,
    }

    impl Nor {
        fn new() -> Self {
            Self {
                bytes: vec![0xFF; 2 * SLOT as usize],
                budget: None,
                erases: 0,
            }
        }
    }

    impl RawFlash for &mut Nor {
        fn read(&mut self, offset: u32, out: &mut [u8]) -> Result<(), NvsError> {
            let at = offset as usize;
            out.copy_from_slice(&self.bytes[at..at + out.len()]);
            Ok(())
        }
        fn erase(&mut self, from: u32, to: u32) -> Result<(), NvsError> {
            assert_eq!(from % SLOT, 0);
            self.erases += 1;
            self.bytes[from as usize..to as usize].fill(0xFF);
            Ok(())
        }
        fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), NvsError> {
            for (i, b) in bytes.iter().enumerate() {
                if let Some(budget) = self.budget.as_mut() {
                    if *budget == 0 {
                        return Err(NvsError::WriteFailed);
                    }
                    *budget -= 1;
                }
                self.bytes[offset as usize + i] &= b;
            }
            Ok(())
        }
    }

    fn state(generation: u64) -> PersistedState {
        PersistedState {
            boot_generation: generation,
            ..PersistedState::default()
        }
    }

    #[test]
    fn empty_flash_loads_nothing_and_records_alternate_slots() {
        let mut nor = Nor::new();
        {
            let mut store = SlotStore::new(&mut nor, SLOT);
            assert!(store.load().is_none());
            store.store(&state(1)).unwrap();
            assert_eq!(store.active_slot(), Some(0));
            store.store(&state(2)).unwrap();
            assert_eq!(store.active_slot(), Some(1));
            assert_eq!(store.load().unwrap().boot_generation, 2);
        }
        let reopened = SlotStore::new(&mut nor, SLOT);
        assert_eq!(reopened.active_slot(), Some(1));
        assert_eq!(reopened.load().unwrap().boot_generation, 2);
    }

    #[test]
    fn an_unchanged_state_is_not_rewritten() {
        let mut nor = Nor::new();
        {
            let mut store = SlotStore::new(&mut nor, SLOT);
            store.store(&state(1)).unwrap();
            store.store(&state(1)).unwrap();
        }
        assert_eq!(nor.erases, 1);
    }

    #[test]
    fn a_power_cut_at_any_byte_keeps_the_previous_record() {
        let mut probe = Nor::new();
        {
            let mut store = SlotStore::new(&mut probe, SLOT);
            store.store(&state(1)).unwrap();
        }
        let total = serde_json::to_vec(&state(2)).unwrap().len() + HEADER as usize;
        for cut in 0..total {
            let mut nor = Nor::new();
            {
                let mut store = SlotStore::new(&mut nor, SLOT);
                store.store(&state(1)).unwrap();
            }
            nor.budget = Some(cut);
            {
                let mut store = SlotStore::new(&mut nor, SLOT);
                assert!(store.store(&state(2)).is_err(), "cut at {cut}");
            }
            nor.budget = None;
            let store = SlotStore::new(&mut nor, SLOT);
            assert_eq!(store.load().unwrap().boot_generation, 1, "cut at {cut}");
        }
    }

    #[test]
    fn corruption_is_never_read_as_state() {
        let mut nor = Nor::new();
        {
            let mut store = SlotStore::new(&mut nor, SLOT);
            store.store(&state(1)).unwrap();
            store.store(&state(2)).unwrap();
        }
        // Flip a payload bit in the newer slot: the older one is used.
        nor.bytes[(SLOT + HEADER + 3) as usize] ^= 0x01;
        assert_eq!(
            SlotStore::new(&mut nor, SLOT)
                .load()
                .unwrap()
                .boot_generation,
            1
        );
        // Both corrupt: nothing, never a default that looks like state.
        nor.bytes[(HEADER + 3) as usize] ^= 0x01;
        assert!(SlotStore::new(&mut nor, SLOT).load().is_none());
    }

    #[test]
    fn sequence_wraparound_still_picks_the_newer_slot() {
        let mut nor = Nor::new();
        let mut write = |slot: u32, sequence: u32, generation: u64| {
            let payload = serde_json::to_vec(&state(generation)).unwrap();
            let base = (slot * SLOT) as usize;
            nor.bytes[base..base + SLOT as usize].fill(0xFF);
            nor.bytes[base..base + 4].copy_from_slice(&MAGIC);
            nor.bytes[base + 4..base + 8].copy_from_slice(&sequence.to_le_bytes());
            nor.bytes[base + 8..base + 12]
                .copy_from_slice(&u32::try_from(payload.len()).unwrap().to_le_bytes());
            nor.bytes[base + 12..base + 16].copy_from_slice(&crc32(&payload).to_le_bytes());
            nor.bytes[base + 16..base + 16 + payload.len()].copy_from_slice(&payload);
        };
        write(0, u32::MAX, 7);
        write(1, 0, 8);
        assert_eq!(
            SlotStore::new(&mut nor, SLOT)
                .load()
                .unwrap()
                .boot_generation,
            8
        );
    }

    #[test]
    fn an_oversized_state_is_refused_before_anything_is_erased() {
        let mut nor = Nor::new();
        {
            let mut store = SlotStore::new(&mut nor, 32);
            assert_eq!(store.store(&state(1)), Err(NvsError::OutOfSpace));
        }
        assert_eq!(nor.erases, 0);
    }
}
