//! Limits a Node keeps for itself, whatever its Hub asks (M14-016).
//!
//! **The one implementation**, used by the firmware and the simulator. Time is
//! what the Node observed itself, as for the daily water limit in
//! [`crate::safety`]; nothing here reads a wall clock, because the Hub sets that.
use serde::{Deserialize, Serialize};

use crate::payload::SleepLimits;

/// The longest sleep a message can set. More needs a person at the cable.
pub const MAX_HUB_SLEEP_SECONDS: u32 = 3_600;
/// Awake time guaranteed in 24 observed hours, and after every reset.
pub const MIN_AWAKE_MS: u64 = 600_000;
/// Observed time after which the awake time is due: a day less one longest
/// sleep, so that it is paid within the day.
const DUE_MS: u64 = 86_400_000 - MAX_HUB_SLEEP_SECONDS as u64 * 1_000;
/// Settings accepted in a row.
pub const SETTINGS_BURST: u64 = 10;
/// Then one per this much observed time.
pub const SETTING_EVERY_MS: u64 = 900_000;
/// Largest accepted step of a configuration or policy version.
pub const MAX_VERSION_JUMP: u32 = 10_000;
/// Below this a single lithium cell is nearly empty, and no awake time is added.
pub const LOW_BATTERY_MV: u32 = 3_500;

/// The counters behind the limits. Kept in NVS with the rest of the state.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct HubLimits {
    /// Observed time in the current day.
    day_ms: u64,
    /// Of that, time awake.
    awake_ms: u64,
    /// Saved-up permission to change settings, as time.
    settings_ms: u64,
    /// The last accepted setting must not reach the flash.
    #[serde(skip)]
    memory_only: bool,
}

impl Default for HubLimits {
    fn default() -> Self {
        Self {
            day_ms: 0,
            awake_ms: 0,
            settings_ms: SETTINGS_BURST * SETTING_EVERY_MS,
            memory_only: false,
        }
    }
}

impl HubLimits {
    /// Counts observed time. `awake` is false for a proven sleep.
    pub fn observe(&mut self, elapsed_ms: u64, awake: bool) {
        self.day_ms = self.day_ms.saturating_add(elapsed_ms);
        if awake {
            self.awake_ms = self.awake_ms.saturating_add(elapsed_ms);
        }
        self.settings_ms = self
            .settings_ms
            .saturating_add(elapsed_ms)
            .min(SETTINGS_BURST * SETTING_EVERY_MS);
        if self.day_ms >= DUE_MS && self.awake_ms >= MIN_AWAKE_MS {
            self.day_ms = 0;
            self.awake_ms = 0;
        }
    }

    /// How much longer the Node must stay awake: what is owed for the day that
    /// has ended or, after a power-on or a reset, for this start.
    #[must_use]
    pub fn awake_owed_ms(&self, timer_wake: bool, uptime_ms: u64) -> u64 {
        let day = if self.day_ms < DUE_MS {
            0
        } else {
            MIN_AWAKE_MS.saturating_sub(self.awake_ms)
        };
        let start = if timer_wake {
            0
        } else {
            MIN_AWAKE_MS.saturating_sub(uptime_ms)
        };
        day.max(start)
    }

    /// Whether a new setting may be applied. One that only leads to the safe
    /// side always is.
    pub fn admit(&mut self, safe_side: bool) -> bool {
        let paid = self.settings_ms >= SETTING_EVERY_MS;
        if paid {
            self.settings_ms -= SETTING_EVERY_MS;
        }
        self.memory_only = !paid;
        paid || safe_side
    }

    /// Whether the next [`Self::admit`] is paid from the budget. A change that
    /// restarts the Node, such as new peripherals, needs that even on the safe
    /// side, or a faulty Hub could restart it in a loop.
    #[must_use]
    pub const fn can_pay(&self) -> bool {
        self.settings_ms >= SETTING_EVERY_MS
    }

    /// Whether the caller should write the state after the last [`Self::admit`].
    #[must_use]
    pub const fn may_store(&self) -> bool {
        !self.memory_only
    }
}

/// Whether a version may follow the applied one. A Node without one accepts any
/// plausible start.
#[must_use]
pub fn version_step_ok(applied: Option<u32>, offered: u32) -> bool {
    match applied {
        Some(applied) => offered.saturating_sub(applied) <= MAX_VERSION_JUMP,
        None => offered <= 100 * MAX_VERSION_JUMP,
    }
}

/// The sleep limits as the manifest reports them.
#[must_use]
pub const fn sleep_limits() -> SleepLimits {
    SleepLimits {
        max_sleep_seconds: MAX_HUB_SLEEP_SECONDS,
        min_awake_seconds_per_day: (MIN_AWAKE_MS / 1000) as u32,
        awake_seconds_after_reset: (MIN_AWAKE_MS / 1000) as u32,
    }
}
