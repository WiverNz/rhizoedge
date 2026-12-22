//! The USB serial console: log output, and provisioning lines into the shared
//! `node-app` console (the same commands as the ESP image).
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
        metadata.level() <= log::Level::Info
    }

    fn log(&self, record: &log::Record<'_>) {
        if self.enabled(record.metadata()) {
            let line = format!(
                "{:>8} {:5} {}\r\n",
                crate::hw::monotonic_ms(),
                record.level(),
                record.args()
            );
            let _ = LOG.try_write(line.as_bytes());
        }
    }

    fn flush(&self) {}
}

static LOGGER: UsbLogger = UsbLogger;

/// Installs the logger.
pub fn init_log() {
    if log::set_logger(&LOGGER).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
}

/// Runs the USB device.
#[embassy_executor::task]
pub async fn usb_task(mut device: UsbDevice<'static, Driver<'static, USB>>) -> ! {
    device.run().await
}

/// Moves log bytes out and console lines in.
#[embassy_executor::task]
pub async fn serial_task(class: CdcAcmClass<'static, Driver<'static, USB>>) -> ! {
    let (mut tx, mut rx) = class.split();
    let writer = async {
        let mut buffer = [0u8; 64];
        loop {
            tx.wait_connection().await;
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
                    LINES.send(text).await;
                }
            }
        }
    };
    join(writer, reader).await;
    loop {
        embassy_time::Timer::after_secs(3600).await;
    }
}
