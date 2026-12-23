//! Starts the camera thread (PRD 200, ADR-031 §5). The thread loop and the
//! main loop's [`Link`] are `rhizo_node_app::camera_link`, failure-tested on
//! the host; this file only picks the FreeRTOS priority and stack.
//!
//! Priority 1 is the main task's: never above it, and far below the ESP timer
//! task that runs the pump guard.

use rhizo_mqtt_contract::payload::{CameraTransport, SensorId};
use rhizo_node_app::camera::arducam::{mega::Mega, SpiBus};
use rhizo_node_app::camera::{CameraProvision, CameraService};
use rhizo_node_app::camera_link::{pair, StdNet};
use rhizo_node_app::camera_task::CameraTask;
use rhizo_node_app::resources::CameraKind;
use rhizo_policy::camera::Ledger;

pub use rhizo_node_app::camera_link::{In, Link, Out};

use crate::hal::clock::monotonic_ms;

fn random() -> [u8; 16] {
    let mut out = [0u8; 16];
    // SAFETY: `out` is writable for its length.
    unsafe { esp_idf_sys::esp_fill_random(out.as_mut_ptr().cast(), out.len()) };
    out
}

/// Starts the camera thread for a provisioned camera on an SPI bus.
///
/// Returns `None` for a camera this image cannot run: the Mini 2MP Plus
/// waits for its OV2640 tables (M13-048), and a DVP camera needs the ESP32-S3.
pub fn spawn(
    bus: Box<dyn SpiBus + Send>,
    provision: CameraProvision,
    ledger: Ledger,
) -> Option<Link> {
    if provision.kind != CameraKind::ArducamMega {
        log::warn!(
            "camera {} is not supported by this image; it stays off",
            provision.kind.as_str()
        );
        return None;
    }
    let (link, worker) = pair(monotonic_ms);
    let config = esp_idf_hal::task::thread::ThreadSpawnConfiguration {
        name: Some(c"camera"),
        stack_size: 12 * 1024,
        priority: 1,
        ..Default::default()
    };
    let previous = esp_idf_hal::task::thread::ThreadSpawnConfiguration::get();
    if config.set().is_err() {
        log::warn!("camera thread configuration refused; the camera stays off");
        return None;
    }
    let spawned = std::thread::Builder::new()
        .stack_size(12 * 1024)
        .spawn(move || {
            let id = SensorId::parse("camera-0").unwrap_or_else(|_| unreachable!());
            let service = CameraService::new(Mega::new(bus), provision);
            let task = CameraTask::new(id, CameraTransport::SpiFifo, service, ledger);
            worker.run(task, StdNet, monotonic_ms, random, || {
                std::thread::sleep(std::time::Duration::from_millis(100));
            });
        });
    if let Some(p) = previous {
        let _ = p.set();
    }
    match spawned {
        Ok(_) => Some(link),
        Err(e) => {
            log::warn!("camera thread not started: {e}");
            None
        }
    }
}
