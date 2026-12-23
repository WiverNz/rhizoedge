//! The Node's own limits for one grow-light channel - **the one
//! implementation** the firmware and the simulator share (ADR-008, ADR-029).
//!
//! The Hub decides when a light should be on and renews a short lease
//! (ADR-023). These limits sit below that decision and the Hub cannot change
//! them: they come from compiled ceilings and from USB provisioning only. A
//! request that would cross one is refused and the channel stays off.
//!
//! - **Continuous on-time.** A channel lit for [`LightLimits::max_continuous_ms`]
//!   is turned off, whatever the lease says.
//! - **On-time per 24 hours**, counted in hourly buckets over the last 25
//!   hours, so the window is never shorter than 24 hours. A minimum dark period
//!   lowers this budget: `24 h - min_dark`. That guarantees the total dark
//!   time in any 24 hours; making it one contiguous night is the Hub's
//!   schedule.
//! - **Minimum time between switches.** An "on" is refused until
//!   [`LightLimits::min_switch_interval_ms`] has passed since the last change.
//!   A boot counts as a change, so a Node in a reset loop cannot flash a lamp.
//!   An "off" is never refused.
//!
//! Everything is monotonic time. A reset starts the counts again from zero
//! with the channel off and the switch interval running; the Hub keeps its own
//! daily accounting as the second layer.

/// One hour in milliseconds.
pub const HOUR_MS: u64 = 3_600_000;
/// One day in milliseconds.
pub const DAY_MS: u64 = 24 * HOUR_MS;
/// Hourly buckets kept: 25, so the counted window is 24-25 hours, never less.
const BUCKETS: usize = 25;

/// Limits of one channel.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LightLimits {
    /// Longest continuous on-time.
    pub max_continuous_ms: u64,
    /// Most on-time in any 24 hours.
    pub max_per_day_ms: u64,
    /// Least dark time in any 24 hours; 0 when the owner set none.
    pub min_dark_per_day_ms: u64,
    /// Least time between two changes before an "on" is accepted.
    pub min_switch_interval_ms: u64,
}

impl LightLimits {
    /// The compiled ceilings. Provisioning can only make them stricter.
    pub const COMPILED: Self = Self {
        max_continuous_ms: 18 * HOUR_MS,
        max_per_day_ms: 18 * HOUR_MS,
        min_dark_per_day_ms: 0,
        min_switch_interval_ms: 60_000,
    };

    /// These limits, never looser than [`Self::COMPILED`].
    #[must_use]
    pub fn clamped(self) -> Self {
        let c = Self::COMPILED;
        Self {
            max_continuous_ms: self.max_continuous_ms.min(c.max_continuous_ms),
            max_per_day_ms: self.max_per_day_ms.min(c.max_per_day_ms),
            min_dark_per_day_ms: self.min_dark_per_day_ms.min(DAY_MS),
            min_switch_interval_ms: self.min_switch_interval_ms.max(c.min_switch_interval_ms),
        }
    }

    /// On-time allowed in any 24 hours.
    #[must_use]
    pub fn on_budget_ms(&self) -> u64 {
        self.max_per_day_ms
            .min(DAY_MS.saturating_sub(self.min_dark_per_day_ms))
    }
}

impl Default for LightLimits {
    fn default() -> Self {
        Self::COMPILED
    }
}

/// Why an "on" was refused.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum GuardRefusal {
    /// The channel has been on for its continuous limit.
    ContinuousLimit,
    /// The 24-hour budget is spent.
    DailyLimit,
    /// The last change was too recent.
    TooSoon,
}

/// The state of one channel's limits.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LightGuard {
    limits: LightLimits,
    on: bool,
    on_since_ms: u64,
    last_change_ms: u64,
    accounted_ms: u64,
    /// On-time per hour; `buckets[h % BUCKETS]` holds absolute hour `h`.
    buckets: [u64; BUCKETS],
    hour: u64,
}

impl LightGuard {
    /// A channel that is off, at boot time `now_ms`. The boot counts as a
    /// change, so the first "on" waits for the switch interval.
    #[must_use]
    pub fn new(limits: LightLimits, now_ms: u64) -> Self {
        Self {
            limits: limits.clamped(),
            on: false,
            on_since_ms: now_ms,
            last_change_ms: now_ms,
            accounted_ms: now_ms,
            buckets: [0; BUCKETS],
            hour: now_ms / HOUR_MS,
        }
    }

    /// The limits in force, after clamping.
    #[must_use]
    pub const fn limits(&self) -> LightLimits {
        self.limits
    }

    /// Whether the guard holds the channel on.
    #[must_use]
    pub const fn is_on(&self) -> bool {
        self.on
    }

    fn rotate(&mut self, hour: u64) {
        if hour <= self.hour {
            return;
        }
        let steps = (hour - self.hour).min(BUCKETS as u64);
        for k in 1..=steps {
            self.buckets[((self.hour + k) % BUCKETS as u64) as usize] = 0;
        }
        self.hour = hour;
    }

    /// Counts on-time up to `now_ms` into its hours.
    fn account(&mut self, now_ms: u64) {
        let mut t = self.accounted_ms;
        if now_ms <= t {
            self.rotate(now_ms / HOUR_MS);
            return;
        }
        while t < now_ms {
            let hour = t / HOUR_MS;
            self.rotate(hour);
            let end = ((hour + 1) * HOUR_MS).min(now_ms);
            if self.on {
                self.buckets[(hour % BUCKETS as u64) as usize] += end - t;
            }
            t = end;
        }
        self.rotate(now_ms / HOUR_MS);
        self.accounted_ms = now_ms;
    }

    /// On-time counted over the last 24-25 hours.
    #[must_use]
    pub fn used_ms(&mut self, now_ms: u64) -> u64 {
        self.account(now_ms);
        self.buckets.iter().sum()
    }

    fn set(&mut self, on: bool, now_ms: u64) {
        if on != self.on {
            self.on = on;
            self.last_change_ms = now_ms;
            if on {
                self.on_since_ms = now_ms;
            }
        }
    }

    /// Asks for the channel on (`true`) or off. Off is always granted. On is
    /// granted, or renewed, only inside every limit.
    ///
    /// # Errors
    /// The limit that refused an "on"; the channel is then off.
    pub fn request(&mut self, on: bool, now_ms: u64) -> Result<(), GuardRefusal> {
        let used = self.used_ms(now_ms);
        if !on {
            self.set(false, now_ms);
            return Ok(());
        }
        let refusal = if used >= self.limits.on_budget_ms() {
            Some(GuardRefusal::DailyLimit)
        } else if self.on
            && now_ms.saturating_sub(self.on_since_ms) >= self.limits.max_continuous_ms
        {
            Some(GuardRefusal::ContinuousLimit)
        } else if !self.on
            && now_ms.saturating_sub(self.last_change_ms) < self.limits.min_switch_interval_ms
        {
            Some(GuardRefusal::TooSoon)
        } else {
            None
        };
        match refusal {
            Some(r) => {
                self.set(false, now_ms);
                Err(r)
            }
            None => {
                self.set(true, now_ms);
                Ok(())
            }
        }
    }

    /// Turns the channel off if a limit has been reached. Returns the limit
    /// that did it.
    pub fn tick(&mut self, now_ms: u64) -> Option<GuardRefusal> {
        let used = self.used_ms(now_ms);
        if !self.on {
            return None;
        }
        let hit = if used >= self.limits.on_budget_ms() {
            Some(GuardRefusal::DailyLimit)
        } else if now_ms.saturating_sub(self.on_since_ms) >= self.limits.max_continuous_ms {
            Some(GuardRefusal::ContinuousLimit)
        } else {
            None
        };
        if hit.is_some() {
            self.set(false, now_ms);
        }
        hit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MIN: u64 = 60_000;

    fn limits(cont_h: u64, day_h: u64, dark_h: u64) -> LightLimits {
        LightLimits {
            max_continuous_ms: cont_h * HOUR_MS,
            max_per_day_ms: day_h * HOUR_MS,
            min_dark_per_day_ms: dark_h * HOUR_MS,
            min_switch_interval_ms: MIN,
        }
    }

    #[test]
    fn provisioning_cannot_loosen_the_compiled_ceilings() {
        let loose = LightLimits {
            max_continuous_ms: 30 * HOUR_MS,
            max_per_day_ms: DAY_MS,
            min_dark_per_day_ms: 0,
            min_switch_interval_ms: 0,
        }
        .clamped();
        assert_eq!(loose, LightLimits::COMPILED);
        assert_eq!(limits(10, 16, 10).clamped().on_budget_ms(), 14 * HOUR_MS);
    }

    #[test]
    fn a_boot_and_every_change_start_the_switch_interval() {
        let mut g = LightGuard::new(LightLimits::COMPILED, 0);
        assert_eq!(g.request(true, MIN - 1), Err(GuardRefusal::TooSoon));
        assert!(!g.is_on());
        assert_eq!(g.request(true, MIN), Ok(()));
        assert_eq!(
            g.request(true, MIN + 1),
            Ok(()),
            "a renewal is not a change"
        );
        assert_eq!(g.request(false, MIN + 2), Ok(()), "off is never refused");
        assert_eq!(g.request(true, 2 * MIN + 1), Err(GuardRefusal::TooSoon));
        assert_eq!(g.request(true, 2 * MIN + 2), Ok(()));
    }

    #[test]
    fn continuous_and_daily_limits_turn_the_light_off() {
        let mut g = LightGuard::new(limits(4, 6, 0), 0);
        g.request(true, MIN).unwrap();
        assert_eq!(g.tick(MIN + 4 * HOUR_MS - 1), None);
        assert_eq!(
            g.tick(MIN + 4 * HOUR_MS),
            Some(GuardRefusal::ContinuousLimit)
        );
        assert!(!g.is_on());
        // Two more hours fit in the budget, then the day is spent.
        let t = MIN + 5 * HOUR_MS;
        g.request(true, t).unwrap();
        assert_eq!(g.tick(t + 2 * HOUR_MS), Some(GuardRefusal::DailyLimit));
        assert_eq!(
            g.request(true, t + 2 * HOUR_MS + 2 * MIN),
            Err(GuardRefusal::DailyLimit)
        );
        // A day later the budget is back.
        assert_eq!(g.request(true, t + 27 * HOUR_MS), Ok(()));
    }

    #[test]
    fn a_minimum_dark_period_lowers_the_daily_budget() {
        let mut g = LightGuard::new(limits(18, 18, 8), 0);
        g.request(true, MIN).unwrap();
        assert_eq!(g.tick(MIN + 16 * HOUR_MS), Some(GuardRefusal::DailyLimit));
    }

    #[test]
    fn the_counted_window_is_never_shorter_than_a_day() {
        // On for 10 h, off; 23.5 h after it began, the 10 h still count.
        let mut g = LightGuard::new(limits(18, 10, 0), 0);
        g.request(true, MIN).unwrap();
        g.request(false, MIN + 10 * HOUR_MS).unwrap();
        assert!(g.used_ms(MIN + 23 * HOUR_MS + 30 * MIN) >= 10 * HOUR_MS - 1);
        assert_eq!(
            g.request(true, MIN + 23 * HOUR_MS + 30 * MIN),
            Err(GuardRefusal::DailyLimit)
        );
    }

    #[test]
    fn time_going_backwards_counts_nothing() {
        let mut g = LightGuard::new(LightLimits::COMPILED, 10 * HOUR_MS);
        g.request(true, 10 * HOUR_MS + MIN).unwrap();
        assert_eq!(g.used_ms(HOUR_MS), 0);
        assert!(g.used_ms(11 * HOUR_MS) > 0);
    }
}
