//! The USB serial console: log output, and provisioning lines into the shared
//! `node-app` console (the same commands as the ESP image).
//!
//! Four lines are handled here and never reach provisioning, at any time
//! after boot: `bootsel` restarts into the boot ROM's USB mode for a new image
//! (the recovery path without the button), `reboot` restarts, `watchdog-test`
//! stalls the loop until the hardware watchdog resets the chip, all with the
//! pump line low first, `powman` prints every POWMAN register,
//! `identify` flashes the status LED for 15 s, `ledtest` plays every LED
//! pattern once with its name in the log, `sleeptest <s>` powers the
//! core down at once for `s` seconds (the
//! diagnosis of the wake), and `log` prints the newest kept lines again (those
//! before a terminal was open included).
//!
//! Every line also goes to the diagnostics ring, which hides any line that
//! may name a credential.
//!
//! Input is not echoed. Log lines that arrive while no terminal is attached
//! are kept up to the pipe's size and then dropped, never blocking the node.

use alloc::format;
use alloc::string::String;

use embassy_futures::join::join;
use embassy_rp::peripherals::USB;
use embassy_rp::usb::Driver;
use embassy_sync::blocking_mutex::raw::CriticalSectionRawMutex;
use embassy_sync::channel::Channel;
use embassy_sync::pipe::Pipe;
use embassy_usb::UsbDevice;
use embassy_usb::class::cdc_acm::CdcAcmClass;
use rhizo_node_app::provision::LineBuffer;

/// Log bytes on their way to the terminal.
pub static LOG: Pipe<CriticalSectionRawMutex, 4096> = Pipe::new();
/// Complete console lines.
pub static LINES: Channel<CriticalSectionRawMutex, String, 4> = Channel::new();

struct UsbLogger;

impl log::Log for UsbLogger {
    fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
        metadata.level() <= log::max_level()
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let now = crate::hw::monotonic_ms();
            let text = format!("{}", record.args());
            let line = format!("{now:>8} {:5} {text}\r\n", record.level());
            write_whole(&line);
            crate::diag::keep(now, record.level(), &text);
        }
    }

    fn flush(&self) {}
}

static LOGGER: UsbLogger = UsbLogger;

/// A whole line or nothing: a full pipe drops lines, never halves of them.
fn write_whole(line: &str) {
    if LOG.free_capacity() >= line.len() {
        let _ = LOG.try_write(line.as_bytes());
    }
}

/// Installs the logger.
pub fn init_log() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// Runs the USB device.
#[embassy_executor::task]
pub async fn usb_task(mut node: UsbDevice<'static, Driver<'static, USB>>) -> ! {
    node.run().await
}

/// Moves log bytes out and console lines in.
#[embassy_executor::task]
pub async fn serial_task(class: CdcAcmClass<'static, Driver<'static, USB>>) -> ! {
    let (mut tx, mut rx, control) = class.split_with_control();
    let writer = async {
        let mut buffer = [0u8; 64];
        loop {
            tx.wait_connection().await;
            // Configured is not open: until a terminal raises DTR the host
            // does not read, and the boot lines would be lost on the bus.
            while !control.dtr() {
                control.control_changed().await;
            }
            let n = LOG.read(&mut buffer).await;
            let _ = tx.write_packet(&buffer[..n]).await;
        }
    };
    let reader = async {
        let mut packet = [0u8; 64];
        let mut line = LineBuffer::default();
        loop {
            rx.wait_connection().await;
            let Ok(n) = rx.read_packet(&mut packet).await else {
                continue;
            };
            for byte in &packet[..n] {
                if let Some(text) = line.push(*byte)
                    && !text.is_empty()
                {
                    match local_command(&text) {
                        Some(Local::Bootsel) => restart(true).await,
                        Some(Local::Reboot) => restart(false).await,
                        Some(Local::Log) => replay(),
                        Some(Local::WatchdogTest) => watchdog_test(),
                        Some(Local::Powman) => powman(),
                        Some(Local::Identify) => crate::led::identify(),
                        Some(Local::LedTest) => crate::led::demo().await,
                        Some(Local::LedShow(name)) => crate::led::show_one(&name).await,
                        Some(Local::SleepTest(seconds)) => sleep_test(seconds).await,
                        None => LINES.send(text).await,
                    }
                }
            }
        }
    };
    join(writer, reader).await;
    loop {
        embassy_time::Timer::after_secs(3600).await;
    }
}

/// A console line handled by the image itself.
#[derive(Debug, PartialEq, Eq)]
enum Local {
    Bootsel,
    Reboot,
    Log,
    WatchdogTest,
    Powman,
    Identify,
    LedTest,
    LedShow(String),
    SleepTest(u32),
}

fn local_command(line: &str) -> Option<Local> {
    match line.trim() {
        "bootsel" => Some(Local::Bootsel),
        "reboot" => Some(Local::Reboot),
        "log" => Some(Local::Log),
        "watchdog-test" => Some(Local::WatchdogTest),
        "powman" => Some(Local::Powman),
        "identify" => Some(Local::Identify),
        "ledtest" => Some(Local::LedTest),
        other if other.starts_with("ledshow") => Some(Local::LedShow(String::from(
            other.trim_start_matches("ledshow").trim(),
        ))),
        other => {
            let mut words = other.strip_prefix("sleeptest ")?.split_whitespace();
            let seconds: u32 = words
                .next()?
                .parse()
                .ok()
                .filter(|n| (1..=600).contains(n))?;
            if words.next().is_some() {
                return None;
            }
            Some(Local::SleepTest(seconds))
        }
    }
}

/// Stalls the executor with the pump line low, so the hardware watchdog must
/// reset the chip: the check that a hung loop cannot keep running.
fn watchdog_test() -> ! {
    crate::hw::pump_line_low(crate::board::PUMP_GPIO);
    log::warn!("console: watchdog-test, stalling until the watchdog resets");
    loop {
        cortex_m::asm::nop();
    }
}

/// Every POWMAN register, for comparing the state two kinds of start leave.
fn powman() {
    for line in crate::sleep::dump().lines() {
        log::info!("{line}");
    }
}

/// A deep sleep of `seconds` at once, pump line low first, outside the wake
/// machine: the diagnosis of the wake itself (sleep.rs). The Hub sees an
/// unannounced disconnect. A refusal by POWMAN restarts.
async fn sleep_test(seconds: u32) -> ! {
    crate::hw::pump_line_low(crate::board::PUMP_GPIO);
    match crate::sleep::alarm_self_test() {
        Ok(()) => {
            log::warn!("console: sleeptest {seconds} s");
            embassy_time::Timer::after_millis(300).await;
            rhizo_node_app::ports::Watchdog::feed(&mut crate::hw::HwWatchdog);
            let refused = crate::sleep::test_enter(u64::from(seconds) * 1000);
            crate::diag::note(crate::diag::Restart::Software, "sleeptest refused");
            log::error!("sleeptest refused: {refused:?}; restarting");
        }
        Err(refused) => log::error!("sleeptest refused: {refused:?}; restarting"),
    }
    embassy_time::Timer::after_millis(300).await;
    cortex_m::peripheral::SCB::sys_reset()
}

/// The kept lines, as the ring holds them (credentials already hidden).
fn replay() {
    crate::diag::RING.lock(|r| {
        if let Some(ring) = r.borrow().as_ref() {
            for l in ring.lines() {
                let line = format!("{:>8} {:?} {}\r\n", l.uptime_ms, l.level, l.text);
                write_whole(&line);
            }
        }
    });
}

/// Pump line low, a moment for the log to leave, then the restart.
async fn restart(bootsel: bool) -> ! {
    crate::hw::pump_line_low(crate::board::PUMP_GPIO);
    log::warn!(
        "console: {}",
        if bootsel {
            "restarting into BOOTSEL (USB mass storage and picotool)"
        } else {
            "restarting"
        }
    );
    if !bootsel {
        crate::diag::note(crate::diag::Restart::Software, "console reboot");
    }
    embassy_time::Timer::after_millis(300).await;
    if bootsel {
        crate::diag::clear_running();
        crate::sleep::shallow_watchdog();
        embassy_rp::rom_data::reset_to_usb_boot(0, 0);
    }
    cortex_m::peripheral::SCB::sys_reset()
}
