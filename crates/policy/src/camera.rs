//! When a Node may take a picture: **the one implementation** the firmware and
//! the simulator share (PRD 200, ADR-031 §5 and §7).
//!
//! Nothing here touches a camera. It answers "is a picture allowed now?" and
//! "which scheduled time is due?", and keeps the small ledger that makes the
//! answers survive a reboot and a clock correction:
//!
//! - **No clock, no picture.** Without a synchronised wall clock nothing is
//!   scheduled and no command is accepted, because neither the schedule nor a
//!   command's expiry can be checked.
//! - **Watering first.** No picture while a dose runs, a pump command is
//!   pending, or within [`DOSE_SETTLE_MS`] after a dose.
//! - **One budget.** Scheduled and manual pictures share
//!   [`CameraLimits::max_per_day`] in any 24 hours, and manual ones are at
//!   least [`CameraLimits::manual_gap_ms`] apart.
//! - **Each scheduled time fires once.** A slot is a UTC day and minute; the
//!   ledger keeps the last one taken, so neither a reboot nor the clock moving
//!   back can take it again. A slot found more than [`SLOT_GRACE_MS`] late is
//!   reported missed, not taken late.
//! - **Failures back off and then stop.** The pause doubles from
//!   [`CameraLimits::backoff_base_ms`] to [`CameraLimits::backoff_max_ms`];
//!   after [`CameraLimits::disable_after`] failures in a row the camera stays
//!   off until the owner or a restart enables it again.
use serde::{Deserialize, Serialize};

/// One minute.
pub const MINUTE_MS: i64 = 60_000;
/// One day.
pub const DAY_MS: i64 = 1440 * MINUTE_MS;
/// No picture this long after a dose ended.
pub const DOSE_SETTLE_MS: u64 = 30_000;
/// A scheduled time found later than this is missed, not taken.
pub const SLOT_GRACE_MS: i64 = 30 * MINUTE_MS;
/// Pictures remembered for the 24-hour budget.
pub const LEDGER_SIZE: usize = 48;

/// Compiled limits. The Hub cannot change them.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct CameraLimits {
    /// Pictures in any 24 hours, scheduled and manual together.
    pub max_per_day: u16,
    /// Between two manual pictures.
    pub manual_gap_ms: i64,
    /// First pause after a failure.
    pub backoff_base_ms: u64,
    /// Longest pause.
    pub backoff_max_ms: u64,
    /// Failures in a row before the camera is disabled.
    pub disable_after: u16,
}

impl CameraLimits {
    /// The limits every Rhizo Edge Node compiles in.
    pub const DEFAULT: Self = Self {
        max_per_day: LEDGER_SIZE as u16,
        manual_gap_ms: MINUTE_MS,
        backoff_base_ms: 60_000,
        backoff_max_ms: 6 * 3_600_000,
        disable_after: 6,
    };
}

/// A scheduled time: UTC day number and minute of that day.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
pub struct SlotKey {
    /// Days since the Unix epoch.
    pub day: i64,
    /// Minute of the UTC day.
    pub minute: u16,
}

impl SlotKey {
    /// The slot's wall time.
    pub const fn at_ms(self) -> i64 {
        self.day * DAY_MS + self.minute as i64 * MINUTE_MS
    }
}

/// What the schedule says now.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Scheduled {
    /// Nothing new.
    Nothing,
    /// Take this slot now.
    Due(SlotKey),
    /// This slot passed too long ago; record it as missed.
    Missed(SlotKey),
}

/// Why a picture is not allowed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// Cameras are switched off.
    Disabled,
    /// No synchronised clock.
    NoClock,
    /// A dose runs, is pending or ended moments ago.
    Watering,
    /// The 24-hour budget is used up.
    Budget,
    /// A manual picture came too soon after the last.
    ManualGap,
    /// Backing off after a failure.
    Faulted,
    /// Disabled after too many failures.
    TooManyFailures,
}

impl Refusal {
    /// Fixed text for a command result or the status.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Disabled => "camera_disabled",
            Self::NoClock => "clock_not_synchronised",
            Self::Watering => "watering",
            Self::Budget => "daily_limit",
            Self::ManualGap => "too_soon",
            Self::Faulted => "camera_faulted",
            Self::TooManyFailures => "camera_disabled_after_faults",
        }
    }
}

/// What the Node knows when it asks.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Context {
    /// The camera is provisioned and the settings have it on.
    pub enabled: bool,
    /// Synchronised wall time, Unix ms.
    pub wall_ms: Option<i64>,
    /// Monotonic time.
    pub mono_ms: u64,
    /// A dose is running or a pump command is pending.
    pub dose_active: bool,
    /// When the last dose ended, monotonic.
    pub dose_ended_mono_ms: Option<u64>,
}

/// Persisted across reboots. Small: one slot and 48 timestamps.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct Ledger {
    /// The last scheduled slot taken or recorded missed.
    #[serde(default)]
    pub last_slot: Option<SlotKey>,
    /// Wall times of recent pictures, newest last, at most [`LEDGER_SIZE`].
    #[serde(default)]
    pub taken: alloc::vec::Vec<i64>,
    /// Wall time of the last manual picture.
    #[serde(default)]
    pub last_manual_ms: Option<i64>,
}

impl Ledger {
    /// Pictures in the 24 hours before `wall_ms`. A time in the future (the
    /// clock moved back) still counts, so moving the clock cannot free budget.
    pub fn taken_24h(&self, wall_ms: i64) -> u16 {
        let n = self.taken.iter().filter(|t| **t > wall_ms - DAY_MS).count();
        u16::try_from(n).unwrap_or(u16::MAX)
    }

    /// Records a picture.
    pub fn record(&mut self, wall_ms: i64, manual: bool, slot: Option<SlotKey>) {
        self.taken.retain(|t| *t > wall_ms - DAY_MS);
        if self.taken.len() >= LEDGER_SIZE {
            self.taken.remove(0);
        }
        self.taken.push(wall_ms);
        if manual {
            self.last_manual_ms = Some(wall_ms);
        }
        if let Some(slot) = slot {
            self.mark_slot(slot);
        }
    }

    /// Records a slot as done (taken or missed). Never moves backwards.
    pub fn mark_slot(&mut self, slot: SlotKey) {
        if self.last_slot.is_none_or(|last| slot > last) {
            self.last_slot = Some(slot);
        }
    }
}

/// Failure counting and back-off. In memory only: a restart starts again,
/// which is also how the owner re-enables a disabled camera without a tool.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Health {
    /// Failures in a row.
    pub failures_in_row: u16,
    /// No attempt before this monotonic time.
    pub retry_at_mono_ms: Option<u64>,
    /// Stopped after too many failures.
    pub disabled: bool,
}

impl Health {
    /// After a failed capture, upload or check.
    pub fn failed(&mut self, limits: &CameraLimits, mono_ms: u64) {
        self.failures_in_row = self.failures_in_row.saturating_add(1);
        if self.failures_in_row >= limits.disable_after {
            self.disabled = true;
            self.retry_at_mono_ms = None;
            return;
        }
        let shift = u32::from(self.failures_in_row - 1).min(20);
        let pause = limits
            .backoff_base_ms
            .saturating_mul(1u64 << shift)
            .min(limits.backoff_max_ms);
        self.retry_at_mono_ms = Some(mono_ms.saturating_add(pause));
    }

    /// After a picture the Hub stored, or a good check.
    pub fn succeeded(&mut self) {
        *self = Self::default();
    }

    /// The owner enables the camera again.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

/// Which scheduled time is due at `wall_ms`, given the slots (ascending UTC
/// minutes) and the ledger. Only the most recent passed slot is considered,
/// so a long outage yields one missed slot, not a burst of pictures.
pub fn scheduled(slots: &[u16], ledger: &Ledger, wall_ms: i64) -> Scheduled {
    let day = wall_ms.div_euclid(DAY_MS);
    let mut latest: Option<SlotKey> = None;
    for d in [day - 1, day] {
        for minute in slots {
            let key = SlotKey {
                day: d,
                minute: *minute,
            };
            if key.at_ms() <= wall_ms && latest.is_none_or(|l| key > l) {
                latest = Some(key);
            }
        }
    }
    let Some(slot) = latest else {
        return Scheduled::Nothing;
    };
    if ledger.last_slot.is_some_and(|last| slot <= last) {
        return Scheduled::Nothing;
    }
    if wall_ms - slot.at_ms() <= SLOT_GRACE_MS {
        Scheduled::Due(slot)
    } else if ledger.last_slot.is_none() {
        // A camera that never took a scheduled picture missed nothing.
        Scheduled::Nothing
    } else {
        Scheduled::Missed(slot)
    }
}

/// Whether a picture may be taken now. `manual` is a command, not the
/// schedule. Checked again right before the shutter, not only when queued.
pub fn may_capture(
    limits: &CameraLimits,
    ledger: &Ledger,
    health: &Health,
    ctx: &Context,
    manual: bool,
) -> Result<(), Refusal> {
    if !ctx.enabled {
        return Err(Refusal::Disabled);
    }
    if health.disabled {
        return Err(Refusal::TooManyFailures);
    }
    let Some(wall) = ctx.wall_ms else {
        return Err(Refusal::NoClock);
    };
    if ctx.dose_active
        || ctx
            .dose_ended_mono_ms
            .is_some_and(|end| ctx.mono_ms.saturating_sub(end) < DOSE_SETTLE_MS)
    {
        return Err(Refusal::Watering);
    }
    if health.retry_at_mono_ms.is_some_and(|at| ctx.mono_ms < at) {
        return Err(Refusal::Faulted);
    }
    if ledger.taken_24h(wall) >= limits.max_per_day {
        return Err(Refusal::Budget);
    }
    if manual
        && ledger
            .last_manual_ms
            .is_some_and(|last| (wall - last).abs() < limits.manual_gap_ms)
    {
        return Err(Refusal::ManualGap);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const L: CameraLimits = CameraLimits::DEFAULT;
    const T0: i64 = 20_000 * DAY_MS; // a midnight UTC

    fn ctx(wall: i64) -> Context {
        Context {
            enabled: true,
            wall_ms: Some(wall),
            mono_ms: 1_000_000,
            ..Context::default()
        }
    }

    #[test]
    fn a_slot_fires_once_and_never_again_after_reboot_or_clock_moving_back() {
        let slots = [540];
        let mut ledger = Ledger::default();
        let at = T0 + 540 * MINUTE_MS;
        assert_eq!(scheduled(&slots, &ledger, at - 1), Scheduled::Nothing);
        let Scheduled::Due(slot) = scheduled(&slots, &ledger, at + 5_000) else {
            panic!("due")
        };
        ledger.record(at + 5_000, false, Some(slot));
        // Reboot: the ledger is persisted, so the same slot is not due again.
        let restored: Ledger =
            serde_json::from_str(&serde_json::to_string(&ledger).unwrap()).unwrap();
        assert_eq!(
            scheduled(&slots, &restored, at + 60_000),
            Scheduled::Nothing
        );
        // The clock is corrected back by ten minutes: still not again.
        assert_eq!(
            scheduled(&slots, &restored, at - 600_000),
            Scheduled::Nothing
        );
        // Tomorrow it is due again.
        assert!(matches!(
            scheduled(&slots, &restored, at + DAY_MS),
            Scheduled::Due(_)
        ));
    }

    #[test]
    fn a_late_slot_is_missed_and_an_outage_gives_one_missed_slot() {
        let slots = [480, 720, 960];
        let mut ledger = Ledger::default();
        ledger.mark_slot(SlotKey {
            day: 19_999,
            minute: 960,
        });
        let now = T0 + 1000 * MINUTE_MS; // 16:40, 40 min after 16:00
        assert_eq!(
            scheduled(&slots, &ledger, now),
            Scheduled::Missed(SlotKey {
                day: 20_000,
                minute: 960
            })
        );
    }

    #[test]
    fn a_slot_before_midnight_is_found_just_after_it() {
        let ledger = Ledger::default();
        assert_eq!(
            scheduled(&[1435], &ledger, T0 + 2 * MINUTE_MS),
            Scheduled::Due(SlotKey {
                day: 19_999,
                minute: 1435
            })
        );
    }

    #[test]
    fn no_clock_no_picture_and_watering_comes_first() {
        let h = Health::default();
        let ledger = Ledger::default();
        let mut c = ctx(T0);
        c.wall_ms = None;
        assert_eq!(
            may_capture(&L, &ledger, &h, &c, false),
            Err(Refusal::NoClock)
        );
        let mut c = ctx(T0);
        c.dose_active = true;
        assert_eq!(
            may_capture(&L, &ledger, &h, &c, false),
            Err(Refusal::Watering)
        );
        let mut c = ctx(T0);
        c.dose_ended_mono_ms = Some(c.mono_ms - DOSE_SETTLE_MS + 1);
        assert_eq!(
            may_capture(&L, &ledger, &h, &c, true),
            Err(Refusal::Watering)
        );
        c.dose_ended_mono_ms = Some(c.mono_ms - DOSE_SETTLE_MS);
        assert_eq!(may_capture(&L, &ledger, &h, &c, true), Ok(()));
        let mut c = ctx(T0);
        c.enabled = false;
        assert_eq!(
            may_capture(&L, &ledger, &h, &c, true),
            Err(Refusal::Disabled)
        );
    }

    #[test]
    fn manual_and_scheduled_share_one_budget_that_a_clock_jump_cannot_reset() {
        let h = Health::default();
        let mut ledger = Ledger::default();
        for i in 0..i64::from(L.max_per_day) {
            ledger.record(T0 + i * 20 * MINUTE_MS, i % 2 == 0, None);
        }
        let last = T0 + 47 * 20 * MINUTE_MS;
        assert_eq!(
            may_capture(&L, &ledger, &h, &ctx(last + MINUTE_MS), false),
            Err(Refusal::Budget)
        );
        // The clock jumps back an hour: the future entries still count.
        assert_eq!(
            may_capture(&L, &ledger, &h, &ctx(last - 3_600_000), false),
            Err(Refusal::Budget)
        );
        // A day after the first, room again.
        assert!(may_capture(&L, &ledger, &h, &ctx(T0 + DAY_MS + 1), false).is_ok());
    }

    #[test]
    fn manual_pictures_keep_their_gap() {
        let h = Health::default();
        let mut ledger = Ledger::default();
        ledger.record(T0, true, None);
        assert_eq!(
            may_capture(&L, &ledger, &h, &ctx(T0 + 30_000), true),
            Err(Refusal::ManualGap)
        );
        assert!(may_capture(&L, &ledger, &h, &ctx(T0 + 30_000), false).is_ok());
        assert!(may_capture(&L, &ledger, &h, &ctx(T0 + MINUTE_MS), true).is_ok());
    }

    #[test]
    fn failures_back_off_then_disable_and_success_resets() {
        let mut h = Health::default();
        let ledger = Ledger::default();
        h.failed(&L, 0);
        assert_eq!(h.retry_at_mono_ms, Some(60_000));
        let mut c = ctx(T0);
        c.mono_ms = 59_999;
        assert_eq!(
            may_capture(&L, &ledger, &h, &c, false),
            Err(Refusal::Faulted)
        );
        h.failed(&L, 0);
        assert_eq!(h.retry_at_mono_ms, Some(120_000));
        for _ in 2..L.disable_after {
            h.failed(&L, 0);
        }
        assert!(h.disabled);
        assert_eq!(
            may_capture(&L, &ledger, &h, &ctx(T0), false),
            Err(Refusal::TooManyFailures)
        );
        h.succeeded();
        assert_eq!(h, Health::default());
    }
}
