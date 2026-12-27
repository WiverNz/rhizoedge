//! Remote diagnostics of a Node: a bounded ring of recent log lines and a
//! temporary log level (protocol §5.17).
//!
//! Bounded everywhere: [`MAX_LOG_LINES`] lines of at most [`MAX_LOG_TEXT`]
//! bytes in RAM, never in flash, sent only when asked, at most once a minute.
//! A line that may name a credential is replaced before it is stored, so no
//! answer can carry one even if a log call was careless.
use alloc::collections::VecDeque;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use rhizo_mqtt_contract::payload::{
    LogLevel, LogLevelRequest, LogLine, MAX_LOG_LINES, MAX_LOG_TEXT,
};

/// Words that hide a line. Lowercase.
const SECRET_WORDS: [&str; 7] = [
    "psk",
    "pass",
    "secret",
    "token",
    "key=",
    "bearer",
    "credential",
];

/// What stands in place of a hidden line.
pub const HIDDEN: &str = "[line hidden: it may name a credential]";

/// The newest log lines.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LogRing {
    lines: VecDeque<LogLine>,
    dropped: u32,
}

impl LogRing {
    /// Adds a line. When full, the oldest info, debug or trace line goes
    /// first, so warnings and errors outlive start-up chatter.
    pub fn push(&mut self, uptime_ms: u64, level: LogLevel, text: &str) {
        if self.lines.len() >= MAX_LOG_LINES {
            let routine = self.lines.iter().position(|l| l.level >= LogLevel::Info);
            match routine {
                Some(i) => {
                    self.lines.remove(i);
                }
                None => {
                    self.lines.pop_front();
                }
            }
            self.dropped = self.dropped.saturating_add(1);
        }
        self.lines.push_back(LogLine {
            uptime_ms,
            level,
            text: clean(text),
        });
    }

    /// The lines, oldest first, and how many were dropped since the last call.
    pub fn take(&mut self) -> (Vec<LogLine>, u32) {
        let dropped = core::mem::take(&mut self.dropped);
        (self.lines.iter().cloned().collect(), dropped)
    }

    /// The lines held, oldest first, without counting them as sent (a
    /// local console replay).
    pub fn lines(&self) -> impl Iterator<Item = &LogLine> {
        self.lines.iter()
    }

    /// How many lines are held.
    #[must_use]
    pub fn len(&self) -> usize {
        self.lines.len()
    }

    /// Whether no line is held.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lines.is_empty()
    }
}

/// A line as it may be sent: one line, bounded, without a credential.
#[must_use]
pub fn clean(text: &str) -> String {
    let lower = text.to_ascii_lowercase();
    if SECRET_WORDS.iter().any(|w| lower.contains(w)) {
        return HIDDEN.to_string();
    }
    let mut out = String::with_capacity(text.len().min(MAX_LOG_TEXT));
    for c in text.chars() {
        let c = if c.is_control() { ' ' } else { c };
        if out.len() + c.len_utf8() > MAX_LOG_TEXT {
            break;
        }
        out.push(c);
    }
    out
}

/// The log level with its end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LogLevelControl {
    default: LogLevel,
    temporary: Option<(LogLevel, u64)>,
}

impl LogLevelControl {
    /// Starts at `default`.
    #[must_use]
    pub const fn new(default: LogLevel) -> Self {
        Self {
            default,
            temporary: None,
        }
    }

    /// Applies a request from now (monotonic milliseconds).
    pub fn set(&mut self, request: LogLevelRequest, mono_ms: u64) {
        let until = mono_ms.saturating_add(u64::from(request.minutes) * 60_000);
        self.temporary = Some((request.level, until));
    }

    /// The level in force; the default again once the time is over.
    pub fn level(&mut self, mono_ms: u64) -> LogLevel {
        match self.temporary {
            Some((level, until)) if mono_ms < until => level,
            Some(_) => {
                self.temporary = None;
                self.default
            }
            None => self.default,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_is_bounded_and_counts_what_it_dropped() {
        let mut ring = LogRing::default();
        for i in 0..(MAX_LOG_LINES as u64 + 5) {
            ring.push(i, LogLevel::Info, "x");
        }
        let (lines, dropped) = ring.take();
        assert_eq!((lines.len(), dropped), (MAX_LOG_LINES, 5));
        assert_eq!(lines[0].uptime_ms, 5);
        assert_eq!(ring.take().1, 0);
    }

    #[test]
    fn warnings_outlive_routine_lines() {
        let mut ring = LogRing::default();
        ring.push(0, LogLevel::Warn, "download failed");
        for i in 1..(MAX_LOG_LINES as u64 * 2) {
            ring.push(i, LogLevel::Info, "chatter");
        }
        let (lines, _) = ring.take();
        assert_eq!(lines[0].text, "download failed");
        assert_eq!(lines.len(), MAX_LOG_LINES);
    }

    #[test]
    fn a_line_that_may_name_a_credential_is_hidden_and_long_lines_are_cut() {
        assert_eq!(clean("provision wifi ssid PSK hunter2"), HIDDEN);
        assert_eq!(clean("mqtt password set"), HIDDEN);
        assert_eq!(clean("Authorization: Bearer abc"), HIDDEN);
        let long = "é".repeat(200);
        let cut = clean(&long);
        assert!(cut.len() <= MAX_LOG_TEXT && cut.chars().all(|c| c == 'é'));
        assert_eq!(clean("a\nb"), "a b");
    }

    #[test]
    fn a_temporary_level_ends_by_itself() {
        let mut c = LogLevelControl::new(LogLevel::Info);
        c.set(
            LogLevelRequest {
                level: LogLevel::Debug,
                minutes: 2,
            },
            1000,
        );
        assert_eq!(c.level(1000 + 119_999), LogLevel::Debug);
        assert_eq!(c.level(1000 + 120_000), LogLevel::Info);
    }
}
