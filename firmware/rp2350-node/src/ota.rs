//! Two image slots on the Pico 2 W (M13-028): ACTIVE and DFU of the
//! `rp2350-boot` bootloader (embassy-boot-rp), as a `rhizo_firmware`
//! [`FirmwareSlot`].
//!
//! # How an update runs
//!
//! The shared `Updater` checks the signed manifest; this module writes the
//! image into DFU, sector by sector, then reads it back and compares its
//! SHA-256 with the bytes that came in. `activate` sets embassy-boot's swap
//! magic. At the restart the bootloader swaps ACTIVE and DFU page by page,
//! with its progress in BOOTLOADER_STATE, so a power cut resumes the swap. The
//! new image starts in the `Swap` state: on trial. It confirms itself
//! (`mark_booted`) only after the Hub answered (the `Updater`'s self-test); a
//! restart before that makes the bootloader swap back. After a confirmed swap
//! DFU holds the previous image, which is what a requested rollback swaps in.
//!
//! # Layout (offsets from the start of flash; rp2350-boot/memory.x)
//!
//! | Region | Offset | Size |
//! | --- | --- | --- |
//! | bootloader | 0x000000 | 64 KiB |
//! | BOOTLOADER_STATE | 0x010000 | 8 KiB |
//! | ACTIVE (this image) | 0x012000 | 1536 KiB |
//! | DFU | 0x192000 | 1540 KiB |
//! | update record | 0x3ee000 | 8 KiB |
//! | Node state | 0x3f0000 | 64 KiB |

use alloc::string::{String, ToString};

use embassy_boot::{BlockingFirmwareState, State};
use embedded_storage::nor_flash::{ErrorType, NorFlash, NorFlashErrorKind, ReadNorFlash};
use rhizo_firmware::ImageDigest;
use rhizo_firmware::update::{FirmwareSlot, SlotError};
use rhizo_node_app::ports::Watchdog as _;

use crate::hw::{HwWatchdog, SharedFlash};

/// Erase size and the bootloader's page.
pub const PAGE: u32 = 4096;
/// embassy-boot's state partition.
pub const BOOT_STATE_BASE: u32 = 0x01_0000;
/// Its size.
pub const BOOT_STATE_SIZE: u32 = 8 * 1024;
/// Where this image runs.
pub const ACTIVE_BASE: u32 = 0x01_2000;
/// The largest image.
pub const ACTIVE_SIZE: u32 = 1536 * 1024;
/// The next image, or the previous one after a swap.
pub const DFU_BASE: u32 = ACTIVE_BASE + ACTIVE_SIZE;
/// One page more than ACTIVE, as embassy-boot requires.
pub const DFU_SIZE: u32 = ACTIVE_SIZE + PAGE;

// The layout cannot overlap: bootloader, state, ACTIVE, DFU, then the update
// record and the Node state (hw.rs). Checked when the image is compiled.
const _: () = {
    assert!(BOOT_STATE_BASE >= 64 * 1024);
    assert!(ACTIVE_BASE == BOOT_STATE_BASE + BOOT_STATE_SIZE);
    assert!(DFU_BASE + DFU_SIZE <= crate::hw::RECORD_BASE);
    assert!(crate::hw::RECORD_BASE + 2 * crate::hw::RECORD_SLOT_SIZE == crate::hw::STATE_BASE);
    // embassy-boot: 2 + 4 progress words per ACTIVE page fit the state.
    assert!(2 + 4 * (ACTIVE_SIZE / PAGE) <= BOOT_STATE_SIZE);
};

/// embassy-boot's state partition on the shared flash.
struct StateRegion(SharedFlash);

impl ErrorType for StateRegion {
    type Error = NorFlashErrorKind;
}

impl ReadNorFlash for StateRegion {
    const READ_SIZE: usize = 1;
    fn read(&mut self, offset: u32, bytes: &mut [u8]) -> Result<(), Self::Error> {
        self.0
            .borrow_mut()
            .blocking_read(BOOT_STATE_BASE + offset, bytes)
            .map_err(|_| NorFlashErrorKind::Other)
    }
    fn capacity(&self) -> usize {
        BOOT_STATE_SIZE as usize
    }
}

impl NorFlash for StateRegion {
    const WRITE_SIZE: usize = 1;
    const ERASE_SIZE: usize = PAGE as usize;
    fn erase(&mut self, from: u32, to: u32) -> Result<(), Self::Error> {
        self.0
            .borrow_mut()
            .blocking_erase(BOOT_STATE_BASE + from, BOOT_STATE_BASE + to)
            .map_err(|_| NorFlashErrorKind::Other)
    }
    fn write(&mut self, offset: u32, bytes: &[u8]) -> Result<(), Self::Error> {
        self.0
            .borrow_mut()
            .blocking_write(BOOT_STATE_BASE + offset, bytes)
            .map_err(|_| NorFlashErrorKind::Other)
    }
}

/// ACTIVE and DFU.
pub struct TwoSlot {
    flash: SharedFlash,
    size: u32,
    written: u32,
    erased: u32,
    digest: Option<ImageDigest>,
}

impl TwoSlot {
    /// The slots on the shared flash.
    #[must_use]
    pub fn new(flash: SharedFlash) -> Self {
        Self {
            flash,
            size: 0,
            written: 0,
            erased: 0,
            digest: None,
        }
    }

    /// embassy-boot's state: `Swap` while a swapped-in image is on trial.
    #[must_use]
    pub fn boot_state(&self) -> State {
        let mut aligned = [0u8; 1];
        BlockingFirmwareState::new(StateRegion(self.flash.clone()), &mut aligned)
            .get_state()
            .unwrap_or(State::Boot)
    }

    fn mark(&self, updated: bool) -> Result<(), SlotError> {
        let mut aligned = [0u8; 1];
        let mut state = BlockingFirmwareState::new(StateRegion(self.flash.clone()), &mut aligned);
        let done = if updated {
            state.mark_updated()
        } else {
            state.mark_booted()
        };
        done.map_err(|_| SlotError("boot_state_write"))
    }

    /// Whether DFU starts with a plausible vector table of an image linked at
    /// ACTIVE: a stack pointer in RAM and a reset handler in ACTIVE.
    #[must_use]
    pub fn dfu_has_image(&self) -> bool {
        self.vector_table_at(DFU_BASE)
    }

    fn vector_table_at(&self, at: u32) -> bool {
        let mut head = [0u8; 8];
        if self
            .flash
            .borrow_mut()
            .blocking_read(at, &mut head)
            .is_err()
        {
            return false;
        }
        let sp = u32::from_le_bytes([head[0], head[1], head[2], head[3]]);
        let reset = u32::from_le_bytes([head[4], head[5], head[6], head[7]]);
        let active = 0x1000_0000 + ACTIVE_BASE..0x1000_0000 + ACTIVE_BASE + ACTIVE_SIZE;
        (0x2000_0000..=0x2008_2000).contains(&sp)
            && active.contains(&(reset & !1))
            && reset & 1 == 1
    }

    /// Whether DFU holds the image this one replaced, as embassy-boot's swap
    /// leaves it: page `k` of the old image in DFU page `k + 1`, and DFU page
    /// 0 still the first page of the running image (measured on the board
    /// after two updates). A downloaded image, or one the bootloader put back
    /// after a failed trial, starts at DFU page 0 and is not a previous image.
    #[must_use]
    pub fn previous_in_dfu(&self) -> bool {
        if !self.vector_table_at(DFU_BASE + PAGE) {
            return false;
        }
        let mut a = [0u8; 256];
        let mut b = [0u8; 256];
        let mut at = 0u32;
        while at < PAGE {
            let mut flash = self.flash.borrow_mut();
            if flash.blocking_read(ACTIVE_BASE + at, &mut a).is_err()
                || flash.blocking_read(DFU_BASE + at, &mut b).is_err()
                || a != b
            {
                return false;
            }
            at += 256;
        }
        true
    }

    /// Asks the bootloader to revert instead of swap: the swap magic with
    /// every swap step marked done, which is how embassy-boot finds an image
    /// that never confirmed. Its revert moves DFU page `k + 1` to ACTIVE page
    /// `k`, the exact inverse of the swap, and records each step, so a power
    /// cut resumes it. The steps go in before the magic: cut in between, the
    /// state reads `Boot` and nothing moves.
    fn request_revert(&self) -> Result<(), SlotError> {
        const SWAP_MAGIC: u8 = 0xF0;
        const STEP_DONE: u8 = 0x00;
        let steps = (2 * ACTIVE_SIZE / PAGE) as usize;
        let mut flash = self.flash.borrow_mut();
        flash
            .blocking_erase(BOOT_STATE_BASE, BOOT_STATE_BASE + BOOT_STATE_SIZE)
            .map_err(|_| SlotError("boot_state_write"))?;
        // Byte 0 the magic, byte 1 the progress validity (left erased:
        // valid), steps from byte 2 on.
        let done = [STEP_DONE; 256];
        let mut at = 0usize;
        while at < steps {
            let n = (steps - at).min(done.len());
            flash
                .blocking_write(BOOT_STATE_BASE + 2 + at as u32, &done[..n])
                .map_err(|_| SlotError("boot_state_write"))?;
            at += n;
        }
        flash
            .blocking_write(BOOT_STATE_BASE, &[SWAP_MAGIC])
            .map_err(|_| SlotError("boot_state_write"))
    }
}

impl FirmwareSlot for TwoSlot {
    fn inactive_size(&self) -> u32 {
        ACTIVE_SIZE
    }

    fn begin(&mut self, size: u32) -> Result<(), SlotError> {
        if size > ACTIVE_SIZE {
            return Err(SlotError("image_too_large"));
        }
        self.size = size;
        self.written = 0;
        self.erased = 0;
        self.digest = Some(ImageDigest::default());
        Ok(())
    }

    fn write(&mut self, bytes: &[u8]) -> Result<(), SlotError> {
        let end = self.written + u32::try_from(bytes.len()).map_err(|_| SlotError("chunk"))?;
        if end > self.size {
            return Err(SlotError("image_too_long"));
        }
        let mut flash = self.flash.borrow_mut();
        // Erase ahead, one sector at a time: never more than one sector of
        // the executor's time blocked.
        while self.erased < end {
            HwWatchdog.feed();
            flash
                .blocking_erase(DFU_BASE + self.erased, DFU_BASE + self.erased + PAGE)
                .map_err(|_| SlotError("dfu_erase"))?;
            self.erased += PAGE;
        }
        flash
            .blocking_write(DFU_BASE + self.written, bytes)
            .map_err(|_| SlotError("dfu_write"))?;
        if let Some(d) = self.digest.as_mut() {
            d.update(bytes);
        }
        self.written = end;
        Ok(())
    }

    /// Reads DFU back: the flash holds exactly the bytes that came in.
    fn finish(&mut self) -> Result<(), SlotError> {
        if self.written != self.size {
            return Err(SlotError("image_incomplete"));
        }
        let Some(want) = self.digest.take() else {
            return Err(SlotError("not_open"));
        };
        let mut back = ImageDigest::default();
        let mut buffer = [0u8; 1024];
        let mut at = 0u32;
        while at < self.size {
            HwWatchdog.feed();
            let n = (self.size - at).min(1024);
            self.flash
                .borrow_mut()
                .blocking_read(DFU_BASE + at, &mut buffer[..n as usize])
                .map_err(|_| SlotError("dfu_read"))?;
            back.update(&buffer[..n as usize]);
            at += n;
        }
        if back.finish_hex() == want.finish_hex() {
            Ok(())
        } else {
            Err(SlotError("readback_mismatch"))
        }
    }

    fn abort(&mut self) {
        self.digest = None;
        self.written = 0;
    }

    /// The swap magic: the bootloader swaps at the next restart.
    fn activate(&mut self) -> Result<(), SlotError> {
        self.mark(true)
    }

    fn confirm(&mut self) -> Result<(), SlotError> {
        match self.boot_state() {
            State::Swap | State::Revert => self.mark(false),
            _ => Ok(()),
        }
    }

    /// Nothing to write: the restart that follows, still in `Swap`, makes the
    /// bootloader swap back.
    fn reject(&mut self) -> Result<(), SlotError> {
        if self.boot_state() == State::Swap {
            Ok(())
        } else {
            Err(SlotError("not_on_trial"))
        }
    }

    fn pending_verify(&self) -> bool {
        self.boot_state() == State::Swap
    }

    fn other_valid(&self) -> bool {
        self.previous_in_dfu()
    }

    /// A requested rollback: the bootloader reverts the last swap at the next
    /// restart. A plain swap would assemble the shifted old image one page
    /// out (seen on the board: the mix never confirmed and the bootloader's
    /// own revert saved it).
    fn select_other(&mut self) -> Result<(), SlotError> {
        if !self.previous_in_dfu() {
            return Err(SlotError("no_previous_image"));
        }
        self.request_revert()
    }

    fn running_slot(&self) -> String {
        "active".to_string()
    }
}
