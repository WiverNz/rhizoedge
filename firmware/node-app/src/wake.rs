//! What one battery wake has done, and when it is finished (ADR-018 §5).
//!
//! [`crate::power::WakeCycle`] decides whether the Node *may* sleep. This
//! module decides whether it has *finished*, and keeps the evidence that makes
//! wake-up reliability measurable: [`WakeLog`] lives in RTC memory and counts
//! wakes across sleeps, including the ones the Hub never heard from.
//!
//! None of it is a safety input. A lost or corrupt log restarts the counters.
#[allow(unused_imports)]
use crate::prelude::*;

use rhizo_mqtt_contract::payload::{WakeFailure, WakeReason, WakeReport};

use crate::persist::crc32;

/// How long the connection must be quiet before a finished wake may end, so
/// that a retained configuration or a held command is received first.
pub const SETTLE_MS: u64 = 1_500;

/// Wake counters kept in RTC memory across deep sleep.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct WakeLog {
    /// Timer wakes since the last cold boot.
    pub wakes: u32,
    /// Those that delivered no telemetry.
    pub failed: u32,
    /// Failures directly before the current wake.
    pub streak: u32,
    /// The last failure, as [`failure_code`].
    pub last_failure: u32,
    /// CRC-32 over the fields above.
    pub checksum: u32,
}

/// The RTC form of a failure; 0 is none.
const fn failure_code(failure: WakeFailure) -> u32 {
    match failure {
        WakeFailure::Wifi => 1,
        WakeFailure::Mqtt => 2,
        WakeFailure::Publish => 3,
        WakeFailure::Unknown => 4,
    }
}

impl WakeLog {
    fn compute_checksum(&self) -> u32 {
        let mut bytes = [0u8; 16];
        bytes[0..4].copy_from_slice(&self.wakes.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.failed.to_le_bytes());
        bytes[8..12].copy_from_slice(&self.streak.to_le_bytes());
        bytes[12..16].copy_from_slice(&self.last_failure.to_le_bytes());
        crc32(&bytes)
    }

    fn sealed(mut self) -> Self {
        self.checksum = self.compute_checksum();
        self
    }

    /// The log for this boot. Only a timer wake continues the retained one;
    /// any other start, or a failed checksum, begins at zero.
    #[must_use]
    pub fn resume(self, reason: WakeReason) -> Self {
        if reason == WakeReason::Timer && self.checksum == self.compute_checksum() {
            Self {
                wakes: self.wakes.saturating_add(1),
                ..self
            }
        } else {
            Self::default()
        }
        .sealed()
    }

    /// The log to retain when this wake ends.
    #[must_use]
    pub fn finished(self, failure: Option<WakeFailure>) -> Self {
        match failure {
            None => Self { streak: 0, ..self },
            Some(failure) => Self {
                failed: self.failed.saturating_add(1),
                streak: self.streak.saturating_add(1),
                last_failure: failure_code(failure),
                ..self
            },
        }
        .sealed()
    }

    /// Three 32-bit words for retained registers: the counters as 16-bit
    /// halves (saturated) and the checksum over those values.
    #[must_use]
    pub fn to_words(&self) -> [u32; 3] {
        let half = |v: u32| v.min(0xffff);
        let clamped = Self {
            wakes: half(self.wakes),
            failed: half(self.failed),
            streak: half(self.streak),
            last_failure: half(self.last_failure),
            checksum: 0,
        }
        .sealed();
        [
            clamped.wakes | (clamped.failed << 16),
            clamped.streak | (clamped.last_failure << 16),
            clamped.checksum,
        ]
    }

    /// The log from [`Self::to_words`]. [`Self::resume`] checks it.
    #[must_use]
    pub const fn from_words(words: [u32; 3]) -> Self {
        Self {
            wakes: words[0] & 0xffff,
            failed: words[0] >> 16,
            streak: words[1] & 0xffff,
            last_failure: words[1] >> 16,
            checksum: words[2],
        }
    }

    fn last_failure(&self) -> Option<WakeFailure> {
        match self.last_failure {
            0 => None,
            1 => Some(WakeFailure::Wifi),
            2 => Some(WakeFailure::Mqtt),
            3 => Some(WakeFailure::Publish),
            _ => Some(WakeFailure::Unknown),
        }
    }
}

/// The progress of the current wake. Instants are monotonic milliseconds.
#[derive(Clone, Debug, Default)]
pub struct WakeWork {
    log: WakeLog,
    slept_ms: Option<u64>,
    wifi_ms: Option<u64>,
    mqtt_ms: Option<u64>,
    sensor_errors: Option<u32>,
    /// Telemetry was sampled and offered to the client in this session.
    sent: bool,
    /// Packets the broker has not acknowledged yet.
    unacked: Vec<u32>,
    /// All telemetry of one publication was acknowledged in this wake.
    acked: bool,
    last_activity_ms: u64,
}

impl WakeWork {
    /// Starts a wake. `slept_ms` is the measured sleep, when there was one.
    #[must_use]
    pub fn new(log: WakeLog, slept_ms: Option<u64>) -> Self {
        Self {
            log,
            slept_ms,
            ..Self::default()
        }
    }

    /// Battery mode was just switched on in a running Node: the next sleep
    /// waits for one fresh reading.
    pub fn restart(&mut self, now_ms: u64) {
        self.sent = false;
        self.acked = false;
        self.unacked.clear();
        self.last_activity_ms = now_ms;
    }

    /// Wi-Fi has an address. The first time in a wake counts.
    pub fn wifi_up(&mut self, now_ms: u64) {
        self.wifi_ms.get_or_insert(now_ms);
    }

    /// The broker accepted a session. Packets of an earlier session can no
    /// longer be acknowledged, so an undelivered reading is taken again.
    pub fn session_up(&mut self, now_ms: u64) {
        self.mqtt_ms.get_or_insert(now_ms);
        self.unacked.clear();
        self.sent = self.acked;
        self.last_activity_ms = now_ms;
    }

    /// Records the soil read errors of the newest sample.
    pub fn sampled(&mut self, errors: u32) {
        self.sensor_errors = Some(errors);
    }

    /// Records one telemetry publication: a packet id for each batch, `None`
    /// for one the client refused. No batch at all is a Node with nothing to
    /// measure (no sensor fitted): it owes the Hub no reading, so the wake is
    /// not failed for it, and it is not kept awake waiting for an
    /// acknowledgement that cannot come (seen on the Pico 2 W without
    /// sensors, 2026-12-27: every wake ran its whole budget as `publish`).
    pub fn published(&mut self, packets: &[Option<u32>], now_ms: u64) {
        self.sent = true;
        self.last_activity_ms = now_ms;
        if packets.is_empty() {
            self.acked |= self.unacked.is_empty();
            return;
        }
        if packets.iter().all(Option::is_some) {
            self.unacked.extend(packets.iter().flatten());
        }
    }

    /// The broker acknowledged a packet.
    pub fn acknowledged(&mut self, packet: u32, now_ms: u64) {
        let before = self.unacked.len();
        self.unacked.retain(|id| *id != packet);
        if self.unacked.len() < before {
            self.last_activity_ms = now_ms;
            self.acked |= self.unacked.is_empty();
        }
    }

    /// Something arrived that may be followed by more.
    pub fn activity(&mut self, now_ms: u64) {
        self.last_activity_ms = now_ms;
    }

    /// Whether this session still owes the wake a reading.
    #[must_use]
    pub const fn needs_reading(&self) -> bool {
        !self.sent
    }

    /// Whether the wake has done everything it woke for. `hub_answered` is
    /// that the Hub has synchronised the clock, so it has seen this wake and
    /// had its chance to send work; `owes_hub` that a result or buffered
    /// history still waits for its acknowledgement.
    #[must_use]
    pub fn finished(&self, now_ms: u64, hub_answered: bool, owes_hub: bool) -> bool {
        self.acked
            && self.unacked.is_empty()
            && hub_answered
            && !owes_hub
            && now_ms.saturating_sub(self.last_activity_ms) >= SETTLE_MS
    }

    /// How this wake failed, or `None` when its telemetry was acknowledged.
    #[must_use]
    pub fn failure(&self) -> Option<WakeFailure> {
        if self.acked {
            None
        } else if self.wifi_ms.is_none() {
            Some(WakeFailure::Wifi)
        } else if self.mqtt_ms.is_none() {
            Some(WakeFailure::Mqtt)
        } else {
            Some(WakeFailure::Publish)
        }
    }

    /// The log to retain across the sleep that ends this wake.
    #[must_use]
    pub fn log_at_sleep(&self) -> WakeLog {
        self.log.finished(self.failure())
    }

    /// The report a status carries.
    #[must_use]
    pub fn report(&self) -> WakeReport {
        WakeReport {
            wake_count: self.log.wakes,
            failed_wakes: self.log.failed,
            failed_streak: self.log.streak,
            last_failure: self.log.last_failure(),
            slept_ms: self.slept_ms,
            wifi_ms: self.wifi_ms,
            mqtt_ms: self.mqtt_ms,
            sensor_errors: self.sensor_errors,
            telemetry_acked: self.acked,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wake_finishes_only_after_delivery_a_hub_answer_and_quiet() {
        let mut work = WakeWork::new(WakeLog::default(), None);
        work.wifi_up(900);
        work.session_up(1_000);
        assert!(work.needs_reading());
        work.published(&[Some(7), Some(8)], 1_100);
        assert!(!work.needs_reading());
        work.acknowledged(7, 1_200);
        assert!(!work.finished(60_000, true, false), "one batch is unacked");
        work.acknowledged(8, 1_300);
        assert!(!work.finished(1_300 + SETTLE_MS - 1, true, false));
        assert!(work.finished(1_300 + SETTLE_MS, true, false));
        assert!(!work.finished(60_000, false, false), "the Hub is silent");
        assert!(!work.finished(60_000, true, true), "a result is owed");
        work.activity(5_000);
        assert!(!work.finished(5_100, true, false), "a message just arrived");
        assert_eq!(work.failure(), None);
    }

    #[test]
    fn a_dropped_session_takes_and_sends_the_reading_again() {
        let mut work = WakeWork::new(WakeLog::default(), None);
        work.wifi_up(900);
        work.session_up(1_000);
        work.published(&[Some(1)], 1_100);
        work.session_up(4_000);
        assert!(work.needs_reading());
        // A late acknowledgement from the old session proves nothing.
        work.acknowledged(1, 4_100);
        assert_eq!(work.failure(), Some(WakeFailure::Publish));
        work.published(&[Some(2)], 4_200);
        work.acknowledged(2, 4_300);
        assert!(work.report().telemetry_acked);
        assert_eq!(work.report().mqtt_ms, Some(1_000), "the first connection");
    }

    #[test]
    fn a_node_with_nothing_to_measure_finishes_its_wake() {
        let mut work = WakeWork::new(WakeLog::default(), None);
        work.wifi_up(1);
        work.session_up(2);
        work.published(&[], 3);
        assert!(!work.needs_reading());
        assert_eq!(work.failure(), None);
        assert!(work.finished(3 + SETTLE_MS, true, false));
        // A failed read is still a failed wake.
        let mut failed = WakeWork::new(WakeLog::default(), None);
        failed.wifi_up(1);
        failed.session_up(2);
        failed.published(&[None], 3);
        assert_eq!(failed.failure(), Some(WakeFailure::Publish));
    }

    #[test]
    fn a_refused_publish_is_a_failed_wake() {
        let mut work = WakeWork::new(WakeLog::default(), None);
        work.wifi_up(1);
        work.session_up(2);
        work.published(&[Some(1), None], 3);
        work.acknowledged(1, 4);
        assert_eq!(work.failure(), Some(WakeFailure::Publish));
    }

    #[test]
    fn failed_wakes_are_counted_and_reported_by_the_next_good_one() {
        let retained = WakeWork::new(WakeLog::default().resume(WakeReason::ColdBoot), None);
        let mut delivered = retained.clone();
        delivered.wifi_up(1);
        delivered.session_up(2);
        delivered.published(&[Some(1)], 3);
        delivered.acknowledged(1, 4);

        // Cycle 1: no Wi-Fi. Cycle 2: Wi-Fi, no broker. Cycle 3: works.
        let log = delivered.log_at_sleep().resume(WakeReason::Timer);
        let log = WakeWork::new(log, None).log_at_sleep();
        let mut second = WakeWork::new(log.resume(WakeReason::Timer), None);
        second.wifi_up(1);
        let third = WakeWork::new(
            second.log_at_sleep().resume(WakeReason::Timer),
            Some(30_000),
        );
        let report = third.report();
        assert_eq!(report.wake_count, 3);
        assert_eq!((report.failed_wakes, report.failed_streak), (2, 2));
        assert_eq!(report.last_failure, Some(WakeFailure::Mqtt));
        assert_eq!(report.slept_ms, Some(30_000));
    }

    #[test]
    fn only_a_timer_wake_with_a_valid_checksum_continues_the_log() {
        let log = WakeLog {
            wakes: 9,
            ..WakeLog::default()
        }
        .sealed();
        assert_eq!(log.resume(WakeReason::Timer).wakes, 10);
        for reason in [
            WakeReason::ColdBoot,
            WakeReason::Watchdog,
            WakeReason::External,
            WakeReason::Unknown,
        ] {
            assert_eq!(log.resume(reason).wakes, 0, "{reason:?}");
        }
        let corrupt = WakeLog { wakes: 500, ..log };
        assert_eq!(corrupt.resume(WakeReason::Timer).wakes, 0);
    }

    #[test]
    fn the_log_round_trips_through_three_words_and_saturates() {
        let log = WakeLog::default()
            .resume(WakeReason::Timer)
            .finished(Some(WakeFailure::Mqtt));
        let back = WakeLog::from_words(log.to_words());
        assert_eq!(back, log);
        assert_eq!(back.resume(WakeReason::Timer).wakes, log.wakes + 1);

        let huge = WakeLog {
            wakes: 70_000,
            ..log
        };
        let back = WakeLog::from_words(huge.to_words());
        assert_eq!(back.wakes, 0xffff);
        assert_eq!(back.resume(WakeReason::Timer).wakes, 0x1_0000);
        // A flipped bit is a lost log, never a different one.
        let mut words = log.to_words();
        words[0] ^= 1;
        assert_eq!(
            WakeLog::from_words(words).resume(WakeReason::Timer).wakes,
            0
        );
    }
}
