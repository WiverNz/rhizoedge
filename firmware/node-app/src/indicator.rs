//! The status indicator: what the board's own LED shows, the same on every
//! board (docs/hardware/status-led.md).
//!
//! One place decides. The Node's loop hands it a [`Health`] snapshot, the
//! boot and the sleep path hand it an [`Event`], the console or the Hub asks
//! it to [`identify`](Indicator::identify); a board driver asks
//! [`poll`](Indicator::poll) every few tens of milliseconds and sets its LED
//! to the [`Light`] it gets. Nothing else touches the LED, and nothing waits
//! for it: a pattern cut short by a sleep or a restart is simply cut short.
//!
//! # Patterns, in priority order
//!
//! | Shown | Pattern | Colour (RGB boards) |
//! | --- | --- | --- |
//! | LED off by configuration | dark | - |
//! | Sleeping | dark | - |
//! | Critical error, safety lockout | 5 fast flashes, every 2 s | red |
//! | Identify (15 s) | fast even flashing, 5 per second | white |
//! | Pump running | steady | cyan |
//! | Cold boot | 3 short flashes, once | white |
//! | Watchdog reset (in place of cold boot) | 1 long, 2 short, once | orange |
//! | Ready (initialisation complete) | 1 long, once | green |
//! | Entering sleep | 2 long, once (cut short by the sleep) | purple |
//!
//! Short is 0.1 s, long 1.5 s.
//! | Woken from sleep | 2 short, once | green |
//! | Recoverable error | 3 slower flashes, every 3 s | yellow |
//! | Connecting | even blinking, once a second | blue |
//! | Healthy | one short flash every 10 s (2 s in debug) | green |
//!
//! Every pattern differs from every other by its rhythm alone, so a board
//! with a one-colour LED shows all of them; colour only helps.
//!
//! # Health, not a timer
//!
//! The healthy flash needs a connected Node with no error, and a snapshot
//! the loop handed over in the last [`HEALTH_FRESH_MS`]. A loop that stops
//! stops the flash, before the watchdog resets.
#[allow(unused_imports)]
use crate::prelude::*;

use serde::{Deserialize, Serialize};

/// A snapshot older than this no longer counts as health.
pub const HEALTH_FRESH_MS: u64 = 30_000;
/// How long an identify request flashes.
pub const IDENTIFY_MS: u64 = 15_000;
/// Default brightness of an RGB LED, out of 255: visible on a desk, not
/// glaring.
pub const DEFAULT_BRIGHTNESS: u8 = 16;

/// How much the LED shows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    /// Always dark.
    Off,
    /// Low power: only errors, the pump, a watchdog reset and identify.
    Quiet,
    /// Everything in the table.
    #[default]
    Normal,
    /// As normal, with the healthy flash every 2 s.
    Debug,
}

impl Mode {
    /// Parses the console word.
    #[must_use]
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "off" => Some(Self::Off),
            "quiet" => Some(Self::Quiet),
            "normal" => Some(Self::Normal),
            "debug" => Some(Self::Debug),
            _ => None,
        }
    }

    /// The console word.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Quiet => "quiet",
            Self::Normal => "normal",
            Self::Debug => "debug",
        }
    }
}

/// The owner's setting, kept with the provisioning.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IndicatorConfig {
    /// How much it shows.
    #[serde(default)]
    pub mode: Mode,
    /// Brightness of an RGB LED, 1 to 255. A one-colour LED is on or off.
    #[serde(default = "default_brightness")]
    pub brightness: u8,
}

const fn default_brightness() -> u8 {
    DEFAULT_BRIGHTNESS
}

impl Default for IndicatorConfig {
    fn default() -> Self {
        Self {
            mode: Mode::Normal,
            brightness: DEFAULT_BRIGHTNESS,
        }
    }
}

/// Something that happened once.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// The image started from power-on or a reset.
    ColdBoot,
    /// The image started after the watchdog reset it.
    WatchdogReset,
    /// Initialisation is complete.
    Ready,
    /// The Node is about to sleep.
    EnteringSleep,
    /// The Node woke from a sleep.
    Wake,
}

/// What the Node's loop knows, handed over on every pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Health {
    /// A fresh reply from the Hub in this broker session.
    pub connected: bool,
    /// Something is wrong that the Node can get past (a sensor, a failed wake).
    pub recoverable: bool,
    /// A safety lockout or a critical fault.
    pub critical: bool,
    /// The pump output is energised.
    pub pump_active: bool,
}

/// A colour of an RGB LED, at full intensity.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Color {
    /// White.
    White,
    /// Green.
    Green,
    /// Blue.
    Blue,
    /// Yellow.
    Yellow,
    /// Red.
    Red,
    /// Cyan.
    Cyan,
    /// Purple.
    Purple,
    /// Orange.
    Orange,
}

impl Color {
    const fn full(self) -> (u8, u8, u8) {
        match self {
            Self::White => (255, 255, 255),
            Self::Green => (0, 255, 0),
            Self::Blue => (0, 0, 255),
            Self::Yellow => (255, 180, 0),
            Self::Red => (255, 0, 0),
            Self::Cyan => (0, 255, 255),
            Self::Purple => (160, 0, 255),
            Self::Orange => (255, 80, 0),
        }
    }
}

/// What the LED does now.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Light {
    /// Lit.
    pub on: bool,
    /// Its colour, for an RGB LED.
    pub color: Color,
}

impl Light {
    /// Dark.
    pub const OFF: Self = Self {
        on: false,
        color: Color::White,
    };

    /// Red, green and blue for an RGB LED at `brightness` (0 is dark).
    #[must_use]
    pub fn rgb(self, brightness: u8) -> (u8, u8, u8) {
        if !self.on || brightness == 0 {
            return (0, 0, 0);
        }
        let scale = |c: u8| {
            let v = u16::from(c) * u16::from(brightness) / 255;
            // A channel that is part of the colour never rounds to dark.
            if c > 0 && v == 0 { 1 } else { v as u8 }
        };
        let (r, g, b) = self.color.full();
        (scale(r), scale(g), scale(b))
    }
}

/// What is being shown, for the log, the diagnostics and the tests.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// Dark by configuration.
    Disabled,
    /// Dark while the Node sleeps.
    Sleeping,
    /// A critical error.
    Critical,
    /// Identify.
    Identify,
    /// The pump runs.
    Pump,
    /// A one-time event.
    Event(Event),
    /// A recoverable error.
    Recoverable,
    /// Not connected yet.
    Connecting,
    /// The healthy flash.
    Healthy,
    /// Nothing to show (quiet, or no fresh health).
    Dark,
}

/// Alternating lit and dark durations in milliseconds, lit first.
struct Pattern {
    steps: &'static [u16],
    color: Color,
}

impl Pattern {
    fn length(&self) -> u64 {
        self.steps.iter().map(|s| u64::from(*s)).sum()
    }

    /// Lit at `t` milliseconds into the pattern (past the end is dark).
    fn lit(&self, t: u64) -> bool {
        let mut start = 0u64;
        for (i, step) in self.steps.iter().enumerate() {
            let end = start + u64::from(*step);
            if t < end {
                return i % 2 == 0;
            }
            start = end;
        }
        false
    }
}

const COLD_BOOT: Pattern = Pattern {
    steps: &[100, 150, 100, 150, 100, 800],
    color: Color::White,
};
const WATCHDOG_RESET: Pattern = Pattern {
    steps: &[1_500, 400, 100, 150, 100, 800],
    color: Color::Orange,
};
const READY: Pattern = Pattern {
    steps: &[1_500, 500],
    color: Color::Green,
};
const ENTERING_SLEEP: Pattern = Pattern {
    steps: &[1_500, 400, 1_500, 400],
    color: Color::Purple,
};
const WAKE: Pattern = Pattern {
    steps: &[100, 150, 100, 300],
    color: Color::Green,
};
const CRITICAL: Pattern = Pattern {
    steps: &[80, 80, 80, 80, 80, 80, 80, 80, 80, 1280],
    color: Color::Red,
};
const IDENTIFY: Pattern = Pattern {
    steps: &[100, 100],
    color: Color::White,
};
const RECOVERABLE: Pattern = Pattern {
    steps: &[250, 250, 250, 250, 250, 1750],
    color: Color::Yellow,
};
const CONNECTING: Pattern = Pattern {
    steps: &[500, 500],
    color: Color::Blue,
};
const HEALTHY: Pattern = Pattern {
    steps: &[60, 9_940],
    color: Color::Green,
};
const HEALTHY_DEBUG: Pattern = Pattern {
    steps: &[60, 1_940],
    color: Color::Green,
};

const fn event_pattern(event: Event) -> &'static Pattern {
    match event {
        Event::ColdBoot => &COLD_BOOT,
        Event::WatchdogReset => &WATCHDOG_RESET,
        Event::Ready => &READY,
        Event::EnteringSleep => &ENTERING_SLEEP,
        Event::Wake => &WAKE,
    }
}

/// Events waiting to be shown, oldest first. More are dropped: they are
/// signals for a person watching, not a record.
const QUEUE: usize = 4;

/// The indicator state.
#[derive(Debug)]
pub struct Indicator {
    config: IndicatorConfig,
    health: Health,
    health_at: Option<u64>,
    sleeping: bool,
    identify_until: Option<u64>,
    queue: Vec<Event>,
    front_since: u64,
    shown: Shown,
    shown_since: u64,
}

impl Indicator {
    /// A dark indicator with `config`, at `now` milliseconds.
    #[must_use]
    pub fn new(config: IndicatorConfig, now: u64) -> Self {
        Self {
            config,
            health: Health::default(),
            health_at: None,
            sleeping: false,
            identify_until: None,
            queue: Vec::new(),
            front_since: now,
            shown: Shown::Dark,
            shown_since: now,
        }
    }

    /// The setting in force.
    #[must_use]
    pub const fn config(&self) -> IndicatorConfig {
        self.config
    }

    /// Replaces the setting.
    pub fn set_config(&mut self, config: IndicatorConfig) {
        self.config = config;
    }

    /// Something happened once. Quiet keeps only the watchdog reset.
    pub fn event(&mut self, event: Event, now: u64) {
        if self.config.mode == Mode::Off
            || (self.config.mode == Mode::Quiet && event != Event::WatchdogReset)
        {
            return;
        }
        if event == Event::Wake {
            self.sleeping = false;
        }
        if self.queue.is_empty() {
            self.front_since = now;
        }
        if self.queue.len() < QUEUE {
            self.queue.push(event);
        }
    }

    /// The loop's newest snapshot.
    pub fn health(&mut self, health: Health, now: u64) {
        self.health = health;
        self.health_at = Some(now);
    }

    /// Flashes for [`IDENTIFY_MS`] from `now`, whatever the mode, Off
    /// included: the owner asked to see this board.
    pub fn identify(&mut self, now: u64) {
        self.identify_until = Some(now.saturating_add(IDENTIFY_MS));
    }

    /// The Node is going to sleep now: dark at once, and the queue dropped.
    /// A driver sets this before the power-down; nothing waits for a pattern.
    pub fn sleeping(&mut self) {
        self.sleeping = true;
        self.queue.clear();
        self.identify_until = None;
    }

    /// What is shown at `now`.
    #[must_use]
    pub fn shown(&self) -> Shown {
        self.shown
    }

    fn advance_queue(&mut self, now: u64) {
        while let Some(front) = self.queue.first() {
            let end = self
                .front_since
                .saturating_add(event_pattern(*front).length());
            if now < end {
                break;
            }
            self.queue.remove(0);
            // The next follows without a gap, as a sequence.
            self.front_since = end;
        }
        if self.queue.is_empty() {
            self.front_since = now;
        }
    }

    fn decide(&self, now: u64) -> Shown {
        let mode = self.config.mode;
        if self.sleeping {
            return Shown::Sleeping;
        }
        if self.identify_until.is_some_and(|until| now < until) {
            // Identify only yields to a critical error.
            if self.health.critical && mode != Mode::Off {
                return Shown::Critical;
            }
            return Shown::Identify;
        }
        if mode == Mode::Off {
            return Shown::Disabled;
        }
        if self.health.critical {
            return Shown::Critical;
        }
        if self.health.pump_active {
            return Shown::Pump;
        }
        if let Some(front) = self.queue.first() {
            return Shown::Event(*front);
        }
        if self.health.recoverable {
            return Shown::Recoverable;
        }
        if mode == Mode::Quiet {
            return Shown::Dark;
        }
        if !self.health.connected {
            return Shown::Connecting;
        }
        let fresh = self
            .health_at
            .is_some_and(|at| now.saturating_sub(at) <= HEALTH_FRESH_MS);
        if fresh { Shown::Healthy } else { Shown::Dark }
    }

    /// What the LED does at `now` milliseconds. Call often (every 20 to
    /// 50 ms); never blocks.
    pub fn poll(&mut self, now: u64) -> Light {
        self.advance_queue(now);
        let shown = self.decide(now);
        if shown != self.shown {
            self.shown = shown;
            self.shown_since = now;
        }
        let (pattern, t) = match shown {
            Shown::Disabled | Shown::Sleeping | Shown::Dark => return Light::OFF,
            Shown::Pump => {
                return Light {
                    on: true,
                    color: Color::Cyan,
                };
            }
            Shown::Event(event) => (event_pattern(event), now.saturating_sub(self.front_since)),
            Shown::Critical => (&CRITICAL, self.cycle(&CRITICAL, now)),
            Shown::Identify => (&IDENTIFY, self.cycle(&IDENTIFY, now)),
            Shown::Recoverable => (&RECOVERABLE, self.cycle(&RECOVERABLE, now)),
            Shown::Connecting => (&CONNECTING, self.cycle(&CONNECTING, now)),
            Shown::Healthy => {
                let p = if self.config.mode == Mode::Debug {
                    &HEALTHY_DEBUG
                } else {
                    &HEALTHY
                };
                (p, self.cycle(p, now))
            }
        };
        Light {
            on: pattern.lit(t),
            color: pattern.color,
        }
    }

    fn cycle(&self, pattern: &Pattern, now: u64) -> u64 {
        now.saturating_sub(self.shown_since) % pattern.length()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn healthy() -> Health {
        Health {
            connected: true,
            ..Health::default()
        }
    }

    /// The lit intervals of a pattern, sampled every 10 ms over `ms`.
    fn flashes(ind: &mut Indicator, from: u64, ms: u64) -> usize {
        let mut count = 0;
        let mut was = false;
        for t in (from..from + ms).step_by(10) {
            let on = ind.poll(t).on;
            if on && !was {
                count += 1;
            }
            was = on;
        }
        count
    }

    #[test]
    fn every_pattern_starts_lit_and_ends_dark() {
        for p in [
            &COLD_BOOT,
            &WATCHDOG_RESET,
            &READY,
            &ENTERING_SLEEP,
            &WAKE,
            &CRITICAL,
            &IDENTIFY,
            &RECOVERABLE,
            &CONNECTING,
            &HEALTHY,
            &HEALTHY_DEBUG,
        ] {
            assert_eq!(p.steps.len() % 2, 0, "pairs of lit and dark");
            assert!(p.lit(0));
            assert!(!p.lit(p.length() - 1));
            assert!(p.steps.iter().all(|s| *s >= 60), "visible steps");
        }
    }

    #[test]
    fn the_patterns_count_as_specified() {
        let count = |p: &Pattern| {
            (0..p.length())
                .filter(|t| p.lit(*t) && (*t == 0 || !p.lit(t - 1)))
                .count()
        };
        assert_eq!(count(&COLD_BOOT), 3);
        assert_eq!(count(&READY), 1);
        assert_eq!(count(&ENTERING_SLEEP), 2);
        assert_eq!(count(&WAKE), 2);
        assert_eq!(count(&RECOVERABLE), 3);
        assert_eq!(count(&CRITICAL), 5);
        assert_eq!(count(&WATCHDOG_RESET), 3);
        assert_eq!(HEALTHY.length(), 10_000);
        assert_eq!(CRITICAL.length(), 2_000);
        assert_eq!(RECOVERABLE.length(), 3_000);
    }

    #[test]
    fn short_and_long_flashes_do_not_overlap_in_length() {
        // Short at most 250 ms, long at least 1.5 s (0.9 s was not seen as
        // long on the board, 2026-12-27): an eye tells them apart.
        for p in [&COLD_BOOT, &WAKE, &CRITICAL, &RECOVERABLE, &IDENTIFY] {
            assert!(p.steps.iter().step_by(2).all(|s| *s <= 250));
        }
        for p in [&READY, &ENTERING_SLEEP] {
            assert!(p.steps.iter().step_by(2).all(|s| *s >= 1_500));
        }
        assert_eq!(WATCHDOG_RESET.steps[0], 1_500);
    }

    #[test]
    fn cold_boot_then_ready_play_in_sequence_then_the_heartbeat() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        ind.event(Event::ColdBoot, 0);
        ind.event(Event::Ready, 0);
        ind.health(healthy(), 0);
        assert_eq!(flashes(&mut ind, 0, COLD_BOOT.length()), 3);
        assert_eq!(ind.shown(), Shown::Event(Event::ColdBoot));
        let ready_at = COLD_BOOT.length();
        assert!(ind.poll(ready_at).on);
        assert_eq!(ind.shown(), Shown::Event(Event::Ready));
        ind.health(healthy(), ready_at);
        let after = ready_at + READY.length();
        ind.poll(after);
        assert_eq!(ind.shown(), Shown::Healthy);
    }

    #[test]
    fn priorities_resolve_in_the_documented_order() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        ind.health(Health::default(), 0);
        ind.poll(0);
        assert_eq!(ind.shown(), Shown::Connecting);
        ind.health(
            Health {
                recoverable: true,
                ..Health::default()
            },
            0,
        );
        ind.poll(1);
        assert_eq!(ind.shown(), Shown::Recoverable);
        ind.event(Event::Wake, 2);
        ind.poll(3);
        assert_eq!(ind.shown(), Shown::Event(Event::Wake));
        ind.health(
            Health {
                pump_active: true,
                recoverable: true,
                ..Health::default()
            },
            4,
        );
        ind.poll(5);
        assert_eq!(ind.shown(), Shown::Pump);
        assert!(ind.poll(6).on, "the pump is steady");
        ind.identify(7);
        ind.poll(8);
        assert_eq!(ind.shown(), Shown::Identify);
        ind.health(
            Health {
                critical: true,
                pump_active: true,
                ..Health::default()
            },
            9,
        );
        ind.poll(10);
        assert_eq!(ind.shown(), Shown::Critical);
        ind.sleeping();
        assert_eq!(ind.poll(11), Light::OFF);
        assert_eq!(ind.shown(), Shown::Sleeping);
    }

    #[test]
    fn the_heartbeat_needs_fresh_health() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        ind.health(healthy(), 0);
        assert_eq!(flashes(&mut ind, 0, 20_000), 2);
        // The loop stopped handing over health: no more flashes.
        assert_eq!(flashes(&mut ind, 30_010, 20_000), 0);
        assert_eq!(ind.shown(), Shown::Dark);
        ind.health(healthy(), 50_010);
        assert_eq!(flashes(&mut ind, 50_010, 10_000), 1);
    }

    #[test]
    fn debug_flashes_every_two_seconds() {
        let mut ind = Indicator::new(
            IndicatorConfig {
                mode: Mode::Debug,
                ..IndicatorConfig::default()
            },
            0,
        );
        ind.health(healthy(), 0);
        assert_eq!(flashes(&mut ind, 0, 10_000), 5);
    }

    #[test]
    fn quiet_shows_only_what_matters() {
        let mut ind = Indicator::new(
            IndicatorConfig {
                mode: Mode::Quiet,
                ..IndicatorConfig::default()
            },
            0,
        );
        ind.event(Event::ColdBoot, 0);
        ind.event(Event::Wake, 0);
        ind.health(Health::default(), 0);
        assert_eq!(flashes(&mut ind, 0, 5_000), 0, "no connecting, no boot");
        ind.health(healthy(), 5_000);
        assert_eq!(flashes(&mut ind, 5_000, 20_000), 0, "no heartbeat");
        ind.event(Event::WatchdogReset, 25_000);
        assert_eq!(flashes(&mut ind, 25_000, WATCHDOG_RESET.length()), 3);
        let after = 25_000 + WATCHDOG_RESET.length();
        ind.health(
            Health {
                critical: true,
                ..healthy()
            },
            after,
        );
        assert_eq!(flashes(&mut ind, after, 2_000), 5);
    }

    #[test]
    fn off_is_dark_except_for_identify() {
        let mut ind = Indicator::new(
            IndicatorConfig {
                mode: Mode::Off,
                ..IndicatorConfig::default()
            },
            0,
        );
        ind.event(Event::ColdBoot, 0);
        ind.health(
            Health {
                critical: true,
                pump_active: true,
                ..Health::default()
            },
            0,
        );
        assert_eq!(flashes(&mut ind, 0, 5_000), 0);
        assert_eq!(ind.shown(), Shown::Disabled);
        ind.identify(5_000);
        assert!(flashes(&mut ind, 5_000, 1_000) >= 4);
        ind.poll(5_000 + IDENTIFY_MS);
        assert_eq!(ind.shown(), Shown::Disabled);
    }

    #[test]
    fn identify_ends_by_itself() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        ind.health(healthy(), 0);
        ind.identify(0);
        ind.poll(1);
        assert_eq!(ind.shown(), Shown::Identify);
        ind.health(healthy(), IDENTIFY_MS);
        ind.poll(IDENTIFY_MS);
        assert_eq!(ind.shown(), Shown::Healthy);
    }

    #[test]
    fn sleeping_drops_pending_events_and_a_wake_ends_it() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        ind.event(Event::EnteringSleep, 0);
        assert!(ind.poll(10).on);
        ind.sleeping();
        assert_eq!(ind.poll(20), Light::OFF);
        ind.event(Event::Wake, 40_000);
        assert_eq!(flashes(&mut ind, 40_000, WAKE.length()), 2);
    }

    #[test]
    fn the_queue_is_bounded() {
        let mut ind = Indicator::new(IndicatorConfig::default(), 0);
        for _ in 0..10 {
            ind.event(Event::Wake, 0);
        }
        assert_eq!(ind.queue.len(), QUEUE);
    }

    #[test]
    fn brightness_scales_and_never_hides_a_channel() {
        let red = Light {
            on: true,
            color: Color::Red,
        };
        assert_eq!(red.rgb(255), (255, 0, 0));
        assert_eq!(red.rgb(16), (16, 0, 0));
        assert_eq!(red.rgb(0), (0, 0, 0));
        assert_eq!(
            Light {
                on: true,
                color: Color::Orange
            }
            .rgb(1),
            (1, 1, 0)
        );
        assert_eq!(Light::OFF.rgb(255), (0, 0, 0));
    }

    #[test]
    fn the_config_reads_old_and_partial_records() {
        let c: IndicatorConfig = serde_json::from_str(r#"{"mode":"quiet"}"#).unwrap();
        assert_eq!(
            c,
            IndicatorConfig {
                mode: Mode::Quiet,
                brightness: DEFAULT_BRIGHTNESS
            }
        );
        assert_eq!(Mode::parse("debug"), Some(Mode::Debug));
        assert_eq!(Mode::parse("loud"), None);
    }
}
