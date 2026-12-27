//! Why this start happened, the last panic, and the newest log lines: what
//! `node.diagnostics` reports (protocol §5.17), the same fields as the ESP
//! image's.
//!
//! The reset reason comes from the RP2350's own latches (POWMAN `CHIP_RESET`
//! and the watchdog's `REASON`), and from a note this image leaves in RAM
//! that a reset does not clear: a panic, a requested restart, a console
//! restart. The note is trusted only with its magic and a bounded length, and
//! read once at boot, before anything can write a new one.

use alloc::string::String;
use core::fmt::Write as _;
use core::mem::MaybeUninit;

use embassy_sync::blocking_mutex::Mutex;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::once_lock::OnceLock;
use rhizo_firmware::diag::LogRing;
use rhizo_mqtt_contract::payload::{LogLevel, MAX_LOG_TEXT};

/// Why this image restarted the chip itself.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum Restart {
    /// A panic, an allocation failure included.
    Panic = 1,
    /// A `restart` from the Hub (`command.manage`).
    Requested = 2,
    /// The image restarted to apply hardware or provisioning, or a console
    /// `reboot`.
    Software = 3,
}

#[repr(C)]
struct Note {
    magic: u32,
    kind: u32,
    len: u32,
    text: [u8; MAX_LOG_TEXT],
}

const MAGIC: u32 = 0x525a_4e54; // "RZNT"

#[unsafe(link_section = ".uninit.rhizo_note")]
static mut NOTE: MaybeUninit<Note> = MaybeUninit::uninit();

/// Leaves the note for the next start. Register and RAM writes only, so the
/// panic handler can call it.
pub fn note(kind: Restart, text: &str) {
    let bytes = text.as_bytes();
    let len = bytes.len().min(MAX_LOG_TEXT);
    // SAFETY: plain bytes in RAM no other code uses; called right before a
    // reset, or from the panic handler, so nothing else writes it meanwhile.
    unsafe {
        let p = core::ptr::addr_of_mut!(NOTE).cast::<Note>();
        let text_ptr = core::ptr::addr_of_mut!((*p).text).cast::<u8>();
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), text_ptr, len);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).len), len as u32);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).kind), kind as u32);
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).magic), MAGIC);
    }
}

fn take_note() -> Option<(u32, String)> {
    // SAFETY: read once at boot before any writer runs; trusted only with the
    // magic and a bounded length, then cleared.
    unsafe {
        let p = core::ptr::addr_of_mut!(NOTE).cast::<Note>();
        let magic = core::ptr::read_volatile(core::ptr::addr_of!((*p).magic));
        let kind = core::ptr::read_volatile(core::ptr::addr_of!((*p).kind));
        let len = core::ptr::read_volatile(core::ptr::addr_of!((*p).len)) as usize;
        core::ptr::write_volatile(core::ptr::addr_of_mut!((*p).magic), 0);
        (magic == MAGIC && len <= MAX_LOG_TEXT).then(|| {
            let bytes = core::ptr::read_volatile(core::ptr::addr_of!((*p).text));
            (kind, String::from_utf8_lossy(&bytes[..len]).into_owned())
        })
    }
}

/// What the latches say, with this image's own note first.
fn read_reason(note: Option<u32>) -> &'static str {
    use embassy_rp::pac;
    // A requested restart is `software`, as on the ESP image; the Hub reads
    // that word as a deliberate start.
    match note {
        Some(1) => return "panic",
        Some(2 | 3) => return "software",
        _ => {}
    }
    let ours = pac::WATCHDOG.scratch0().read() == RUNNING_MAGIC;
    let chip = pac::POWMAN.chip_reset().read();
    let watchdog = pac::WATCHDOG.reason().read();
    // `CHIP_RESET.HAD_POR` stays set through every reset that does not reset
    // POWMAN (measured on the board), so it decides only when nothing later
    // did. The watchdog latch is cleared by each reset.
    if watchdog.timer() || watchdog.force() {
        // The boot ROM restarts through the watchdog too, after loading an
        // image (measured: the same latch). Only a timeout while this image
        // ran, with its marker still set, is a watchdog reset.
        if ours { "watchdog" } else { "software" }
    } else if chip.had_swcore_pd() && crate::sleep::retained_pending() {
        // POWMAN powered the core down and the AON timer woke it (sleep.rs).
        // The latch stays set through later resets that do not reset POWMAN
        // (measured: an OTA restart after a wake read as deep_sleep), so the
        // sealed scratch words decide; a wake clears them when it reads them.
        "deep_sleep"
    } else if chip.had_watchdog_reset_powman_async() {
        // Only the clean start after a restart through the boot ROM resets
        // POWMAN asynchronously (sleep.rs): a deliberate start.
        "software"
    } else if chip.had_watchdog_reset_rsm()
        || chip.had_watchdog_reset_swcore()
        || chip.had_watchdog_reset_powman()
    {
        // While this image runs a timeout resets POWMAN (sleep.rs).
        "watchdog"
    } else if chip.had_rescue() || chip.had_dp_reset_req() || chip.had_hzd_sys_reset_req() {
        "debugger"
    } else if chip.had_glitch_detect() {
        "glitch"
    } else if chip.had_bor() {
        "brownout"
    } else if chip.had_run_low() {
        "external"
    } else if chip.had_por() {
        "power_on"
    } else {
        "other"
    }
}

/// The raw latches, for the boot log: POWMAN `CHIP_RESET` and the watchdog's
/// `REASON`.
#[must_use]
pub fn raw_latches() -> (u32, u32) {
    use embassy_rp::pac;
    (
        pac::POWMAN.chip_reset().read().0,
        pac::WATCHDOG.reason().read().0,
    )
}

/// Set in `WATCHDOG.SCRATCH0` while this image runs. The watchdog block keeps
/// it through a watchdog reset; power-on clears it, and the image clears it
/// before it hands over to BOOTSEL.
const RUNNING_MAGIC: u32 = 0x525a_5255; // "RZRU"

/// Marks this image as running (after the reason is read).
pub fn mark_running() {
    embassy_rp::pac::WATCHDOG
        .scratch0()
        .write_value(RUNNING_MAGIC);
}

/// Clears the mark before a hand-over to the boot ROM.
pub fn clear_running() {
    embassy_rp::pac::WATCHDOG.scratch0().write_value(0);
}

struct Boot {
    reason: &'static str,
    last_panic: Option<String>,
}

static BOOT: OnceLock<Boot> = OnceLock::new();

/// Reads the note and the latches once, at boot.
pub fn init() {
    let note = take_note();
    let reason = read_reason(note.as_ref().map(|(k, _)| *k));
    let last_panic = note
        .filter(|(k, _)| *k == Restart::Panic as u32)
        .map(|(_, t)| t);
    let _ = BOOT.init(Boot { reason, last_panic });
    mark_running();
}

/// Why the chip started, for example `power_on`, `watchdog` or `panic`.
#[must_use]
pub fn reset_reason() -> &'static str {
    BOOT.try_get().map_or("other", |b| b.reason)
}

/// The message and place of the panic that ended the previous start.
#[must_use]
pub fn last_panic() -> Option<String> {
    BOOT.try_get().and_then(|b| b.last_panic.clone())
}

/// A panic as one bounded line, without allocating.
pub fn panic_line(info: &core::panic::PanicInfo<'_>) -> heapless_line::Line {
    let mut line = heapless_line::Line::new();
    if let Some(at) = info.location() {
        let _ = write!(line, "{}:{} ", at.file(), at.line());
    }
    let _ = write!(line, "{}", info.message());
    line
}

/// A fixed buffer for the panic path.
pub mod heapless_line {
    use rhizo_mqtt_contract::payload::MAX_LOG_TEXT;

    /// At most [`MAX_LOG_TEXT`] bytes, cut at a character boundary.
    pub struct Line {
        bytes: [u8; MAX_LOG_TEXT],
        len: usize,
    }

    impl Line {
        /// Empty.
        #[must_use]
        pub const fn new() -> Self {
            Self {
                bytes: [0; MAX_LOG_TEXT],
                len: 0,
            }
        }

        /// The text.
        #[must_use]
        pub fn as_str(&self) -> &str {
            core::str::from_utf8(&self.bytes[..self.len]).unwrap_or("")
        }
    }

    impl core::fmt::Write for Line {
        fn write_str(&mut self, s: &str) -> core::fmt::Result {
            for c in s.chars() {
                let mut buf = [0u8; 4];
                let c = c.encode_utf8(&mut buf);
                if self.len + c.len() > MAX_LOG_TEXT {
                    return Err(core::fmt::Error);
                }
                self.bytes[self.len..self.len + c.len()].copy_from_slice(c.as_bytes());
                self.len += c.len();
            }
            Ok(())
        }
    }
}

/// The newest log lines.
pub static RING: Mutex<CriticalSectionRawMutex, core::cell::RefCell<Option<LogRing>>> =
    Mutex::new(core::cell::RefCell::new(None));

/// Keeps a line for diagnostics and the console's `log`.
pub fn keep(uptime_ms: u64, level: log::Level, text: &str) {
    let level = match level {
        log::Level::Error => LogLevel::Error,
        log::Level::Warn => LogLevel::Warn,
        log::Level::Info => LogLevel::Info,
        log::Level::Debug => LogLevel::Debug,
        log::Level::Trace => LogLevel::Trace,
    };
    RING.lock(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            r.get_or_insert_with(LogRing::default)
                .push(uptime_ms, level, text);
        }
    });
}

/// The `log` filter for a protocol level.
#[must_use]
pub const fn filter(level: LogLevel) -> log::LevelFilter {
    match level {
        LogLevel::Error => log::LevelFilter::Error,
        LogLevel::Warn => log::LevelFilter::Warn,
        LogLevel::Info => log::LevelFilter::Info,
        LogLevel::Debug => log::LevelFilter::Debug,
        LogLevel::Trace => log::LevelFilter::Trace,
    }
}

/// The silicon stepping from `SYSINFO.CHIP_ID`, as picotool names it ("A2"
/// on the first board, checked against `picotool info -a`).
#[must_use]
pub fn chip_revision() -> String {
    let revision = embassy_rp::pac::SYSINFO.chip_id().read().revision();
    alloc::format!("A{revision}")
}
