//! Rhizo Edge bootloader for the Pico 2 W (M13-028, ADR-022).
//!
//! The boot ROM starts this image at the start of flash. It is embassy-boot's
//! swap and nothing else: when the running image marked a new one in DFU
//! (`mark_updated`), it swaps ACTIVE and DFU page by page, with its progress in
//! BOOTLOADER_STATE so a power cut resumes the swap; when a swapped-in image
//! restarts before confirming itself (`mark_booted`), it swaps back. Then it
//! jumps to ACTIVE.
//!
//! It drives no pin: the pump line stays undriven, held low by its external
//! pull-down, until the application constructs it at the stop pulse.

#![no_std]
#![no_main]

use core::cell::RefCell;

use cortex_m_rt::{entry, exception};
use embassy_boot_rp::{BootLoader, BootLoaderConfig, WatchdogFlash};
use embassy_sync::blocking_mutex::Mutex;
use embassy_time::Duration;

/// The boot ROM's image definition: a secure Arm executable.
#[unsafe(link_section = ".start_block")]
#[used]
pub static IMAGE_DEF: embassy_rp::block::ImageDef = embassy_rp::block::ImageDef::secure_exe();

const FLASH_SIZE: usize = 4 * 1024 * 1024;

#[entry]
fn main() -> ! {
    let p = embassy_rp::init(Default::default());
    // A swap writes up to 1.5 MiB; the watchdog is fed per page and resets a
    // swap that stalls, which then resumes from its stored progress.
    let flash = WatchdogFlash::<FLASH_SIZE>::start(p.FLASH, p.WATCHDOG, Duration::from_secs(8));
    let flash = Mutex::new(RefCell::new(flash));
    let config = BootLoaderConfig::from_linkerfile_blocking(&flash, &flash, &flash);
    let active_offset = config.active.offset();
    let bl: BootLoader = BootLoader::prepare(config);
    // SAFETY: ACTIVE holds an image linked at that address (rp2350-node).
    unsafe { bl.load(embassy_rp::flash::FLASH_BASE as u32 + active_offset) }
}

#[unsafe(no_mangle)]
#[cfg_attr(target_os = "none", unsafe(link_section = ".HardFault.user"))]
unsafe extern "C" fn HardFault() {
    cortex_m::peripheral::SCB::sys_reset();
}

#[exception]
unsafe fn DefaultHandler(_: i16) -> ! {
    cortex_m::peripheral::SCB::sys_reset();
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo<'_>) -> ! {
    cortex_m::peripheral::SCB::sys_reset();
}
