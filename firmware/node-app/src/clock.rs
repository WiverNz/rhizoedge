//! The Hub-synchronised wall clock (ADR-013).
//!
//! The `hub.time` rules themselves are **not** reimplemented here. The
//! strictly-increasing acceptance rule and the age-based validity live in
//! `rhizo_mqtt_contract::payload::TimeSyncState`, which the simulator uses too.
//! Shared by every firmware image, so no board family carries its own copy.

use rhizo_mqtt_contract::UtcMillis;
use rhizo_mqtt_contract::payload::TimeSyncState;

use crate::ports::Clock;

/// Ask the Hub via node.status (MQTT v1 section 5.12), even on a quiet Node.
const HEARTBEAT_MS: u64 = 60_000;
/// Two missed replies plus scheduling margin. Independent of wall-clock validity.
const HUB_TIMEOUT_MS: u64 = 150_000;

/// The Hub-synchronised wall clock.
#[derive(Clone, Copy, Debug, Default)]
pub struct HubClock {
    sync: TimeSyncState,
    applied_at_monotonic_ms: u64,
    session_confirmed: bool,
    last_probe_ms: u64,
    awaiting_reply: bool,
}

impl HubClock {
    /// A clock that has never been synchronised.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// A new MQTT session starts with a status request. A previous session's
    /// time is still usable as a clock, but cannot prove the Hub is here.
    pub fn session_started(&mut self, now: u64) {
        self.session_confirmed = false;
        self.last_probe_ms = now;
        self.awaiting_reply = true;
    }

    /// Request a reply before sending a reading, bounding extra status traffic
    /// on fast sensors. While waiting, only retry at the protocol cadence.
    pub fn request_status(&mut self, now: u64, reading_due: bool) -> bool {
        let elapsed = now.saturating_sub(self.last_probe_ms);
        if elapsed >= HEARTBEAT_MS
            || (reading_due && self.can_send_telemetry(now) && elapsed >= 10_000)
        {
            self.last_probe_ms = now;
            self.awaiting_reply = true;
            return true;
        }
        false
    }

    /// Only accepted, strictly newer Hub time proves application liveness.
    #[must_use]
    pub fn hub_online(&self, now: u64) -> bool {
        self.session_confirmed && !self.hub_timed_out(now)
    }

    /// Measured from boot until the first reply. Repeated broker reconnects
    /// must never extend the grace period for handing off to offline control.
    #[must_use]
    pub fn hub_timed_out(&self, now: u64) -> bool {
        now.saturating_sub(self.applied_at_monotonic_ms) >= HUB_TIMEOUT_MS
    }

    /// Hold readings during the reply window, before declaring an outage.
    #[must_use]
    pub fn can_send_telemetry(&self, now: u64) -> bool {
        self.hub_online(now) && !self.awaiting_reply
    }

    /// Applies a `hub.time`, returning whether it was accepted.
    ///
    /// An ignored message updates **nothing** - not the clock, not the last
    /// applied value, and above all not the monotonic instant the validity
    /// window is measured from.
    pub fn apply(&mut self, hub_time_ms: UtcMillis, now_monotonic_ms: u64) -> bool {
        if self.sync.apply(hub_time_ms, now_monotonic_ms) {
            self.applied_at_monotonic_ms = now_monotonic_ms;
            self.session_confirmed = true;
            self.awaiting_reply = false;
            true
        } else {
            false
        }
    }

    /// Whether synchronisation is current, by age.
    #[must_use]
    pub fn is_synced(&self, now_monotonic_ms: u64) -> bool {
        self.sync.is_synced(now_monotonic_ms)
    }

    /// Estimate when an offline sample was taken from the last Hub anchor
    /// in this boot. Only for recording history. This does not extend clock
    /// validity for commands, dosing, or any of the clock consumers.
    pub(crate) fn history_time_ms(&self, taken_ms: u64) -> Option<i64> {
        let elapsed = taken_ms.checked_sub(self.applied_at_monotonic_ms)?;
        self.sync
            .last_applied()?
            .0
            .checked_add(i64::try_from(elapsed).ok()?)
    }

    /// The wall time now, or `None` when unsynchronised or aged out.
    #[must_use]
    pub fn now_ms_at(&self, now_monotonic_ms: u64) -> Option<i64> {
        if !self.sync.is_synced(now_monotonic_ms) {
            return None;
        }
        let applied = self.sync.last_applied()?;
        let elapsed = now_monotonic_ms.saturating_sub(self.applied_at_monotonic_ms);
        Some(applied.0 + elapsed as i64)
    }
}

/// A [`Clock`] view of an [`HubClock`] at one instant.
///
/// The instant is captured rather than read inside `now_ms`, so every consumer
/// in one pass sees the same time. A gate that read the clock twice could
/// evaluate a TTL against two different instants.
#[derive(Clone, Copy, Debug)]
pub struct ClockAt {
    now_ms: Option<i64>,
}

impl ClockAt {
    /// Captures the wall time at a monotonic instant.
    #[must_use]
    pub fn capture(clock: &HubClock, now_monotonic_ms: u64) -> Self {
        Self {
            now_ms: clock.now_ms_at(now_monotonic_ms),
        }
    }
}

impl Clock for ClockAt {
    fn now_ms(&self) -> Option<i64> {
        self.now_ms
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn broker_only_sessions_cannot_suppress_isolation_or_release_history() {
        let mut clock = HubClock::new();
        clock.session_started(0);
        assert!(!clock.hub_online(0));
        assert!(!clock.request_status(59_999, true));
        assert!(clock.request_status(60_000, false));
        clock.session_started(130_000);
        assert!(!clock.hub_timed_out(149_999));
        assert!(clock.hub_timed_out(150_000));
        assert!(!clock.can_send_telemetry(150_000));
        assert!(clock.apply(UtcMillis(1_000_000), 150_001));
        assert!(clock.can_send_telemetry(150_001));
        clock.session_started(150_002);
        assert!(clock.is_synced(150_002));
        assert!(!clock.hub_online(150_002));
        assert!(!clock.apply(UtcMillis(1_000_000), 150_003));
        assert!(!clock.can_send_telemetry(150_003));
    }

    #[test]
    fn a_missed_probe_holds_telemetry_before_control_changes_hands() {
        let mut clock = HubClock::new();
        clock.session_started(0);
        assert!(clock.apply(UtcMillis(1_000_000), 1));
        assert!(!clock.request_status(9_999, true));
        assert!(clock.request_status(10_000, true));
        assert!(!clock.request_status(20_000, true));
        assert!(clock.request_status(70_000, false));
        assert!(!clock.apply(UtcMillis(999_999), 80_000));
        assert!(!clock.can_send_telemetry(80_000));
        assert!(clock.hub_online(150_000));
        assert!(!clock.hub_online(150_001));
        assert!(clock.is_synced(150_001));
        assert!(clock.apply(UtcMillis(1_150_002), 150_002));
        assert!(clock.can_send_telemetry(150_002));
    }
}
