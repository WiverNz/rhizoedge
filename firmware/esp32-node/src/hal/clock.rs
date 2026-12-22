//! The wall clock and the monotonic timer (M9-009, ADR-013).
//!
//! Two types rather than one, because they answer different questions and
//! confusing them is how SAFETY-015 gets broken. The wall clock comes from the
//! Edge over MQTT and may be absent; the monotonic timer is
//! `esp_timer_get_time` and is always available, cannot jump, and is what every
//! offline duration is measured against.
//!
//! The `edge.time` rules themselves are **not** reimplemented here. The
//! strictly-increasing acceptance rule and the age-based validity live in
//! `rhizo_mqtt_contract::payload::TimeSyncState`, which the simulator uses too.
//! A second copy on the device is exactly how a device comes to claim
//! synchronisation it does not have - and there is no way to detect that from
//! the edge.

use rhizo_node_app::ports::Monotonic;

/// The wall clock, shared with every firmware image.
pub use rhizo_node_app::clock::{ClockAt, EdgeClock};

/// Milliseconds since boot, from the ESP-IDF high-resolution timer.
///
/// 64-bit, so it wraps after roughly 292 000 years. The saturating arithmetic
/// downstream is not for this counter; it is for a corrupted RTC word, which
/// can present any value at all.
#[must_use]
pub fn monotonic_ms() -> u64 {
    // SAFETY: `esp_timer_get_time` reads a monotonic counter and has no
    // preconditions. It is `unsafe` only because it is `extern "C"`.
    let micros = unsafe { esp_idf_sys::esp_timer_get_time() };
    (micros.max(0) as u64) / 1000
}

/// The monotonic timer.
///
/// The run loop calls [`monotonic_ms`] directly; this is the `Monotonic` impl
/// the application layer takes when it is handed a timer rather than a reading,
/// which is how the offline evaluator is driven on hardware.
#[allow(
    dead_code,
    reason = "the Monotonic impl the offline path takes; the loop uses monotonic_ms directly"
)]
#[derive(Clone, Copy, Debug, Default)]
pub struct EspMonotonic;

impl Monotonic for EspMonotonic {
    fn monotonic_ms(&self) -> u64 {
        monotonic_ms()
    }
}
