//! The status LED table of the dashboard: the firmware's own patterns
//! (`firmware/node-app/src/indicator.rs`), checked against its source by the
//! tests below. Drawn by `firmware_view::led_legend`.
#![cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]

/// What a row of the LED table looks like.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LedKind {
    /// Lit and dark durations in ms, lit first, as the firmware's pattern.
    Flashes { steps: &'static [u16], repeat: bool },
    /// Lit the whole time.
    Steady,
    /// Dark.
    Dark,
}

/// One row: the firmware's own durations and colour
/// (`firmware/node-app/src/indicator.rs`, checked by a test below).
pub struct LedRow {
    pub pattern: &'static str,
    pub meaning: &'static str,
    pub kind: LedKind,
    /// The colour of the RGB LED.
    pub color: &'static str,
    /// The firmware pattern this row shows, for the test.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    pub firmware: Option<&'static str>,
}

/// In the firmware's priority order.
pub const LED_ROWS: [LedRow; 12] = [
    LedRow {
        pattern: "led_p_critical",
        meaning: "led_m_critical",
        kind: LedKind::Flashes {
            steps: &[80, 80, 80, 80, 80, 80, 80, 80, 80, 1280],
            repeat: true,
        },
        color: "#ff0000",
        firmware: Some("CRITICAL"),
    },
    LedRow {
        pattern: "led_p_identify",
        meaning: "led_m_identify",
        kind: LedKind::Flashes {
            steps: &[100, 100],
            repeat: true,
        },
        color: "#ffffff",
        firmware: Some("IDENTIFY"),
    },
    LedRow {
        pattern: "led_p_pump",
        meaning: "led_m_pump",
        kind: LedKind::Steady,
        color: "#00ffff",
        firmware: None,
    },
    LedRow {
        pattern: "led_p_cold_boot",
        meaning: "led_m_cold_boot",
        kind: LedKind::Flashes {
            steps: &[100, 150, 100, 150, 100, 800],
            repeat: false,
        },
        color: "#ffffff",
        firmware: Some("COLD_BOOT"),
    },
    LedRow {
        pattern: "led_p_watchdog",
        meaning: "led_m_watchdog",
        kind: LedKind::Flashes {
            steps: &[1500, 400, 100, 150, 100, 800],
            repeat: false,
        },
        color: "#ff5000",
        firmware: Some("WATCHDOG_RESET"),
    },
    LedRow {
        pattern: "led_p_ready",
        meaning: "led_m_ready",
        kind: LedKind::Flashes {
            steps: &[1500, 500],
            repeat: false,
        },
        color: "#00ff00",
        firmware: Some("READY"),
    },
    LedRow {
        pattern: "led_p_sleep",
        meaning: "led_m_sleep",
        kind: LedKind::Flashes {
            steps: &[1500, 400, 1500, 400],
            repeat: false,
        },
        color: "#a000ff",
        firmware: Some("ENTERING_SLEEP"),
    },
    LedRow {
        pattern: "led_p_wake",
        meaning: "led_m_wake",
        kind: LedKind::Flashes {
            steps: &[100, 150, 100, 300],
            repeat: false,
        },
        color: "#00ff00",
        firmware: Some("WAKE"),
    },
    LedRow {
        pattern: "led_p_recoverable",
        meaning: "led_m_recoverable",
        kind: LedKind::Flashes {
            steps: &[250, 250, 250, 250, 250, 1750],
            repeat: true,
        },
        color: "#ffb400",
        firmware: Some("RECOVERABLE"),
    },
    LedRow {
        pattern: "led_p_connecting",
        meaning: "led_m_connecting",
        kind: LedKind::Flashes {
            steps: &[500, 500],
            repeat: true,
        },
        color: "#0000ff",
        firmware: Some("CONNECTING"),
    },
    LedRow {
        pattern: "led_p_healthy",
        meaning: "led_m_healthy",
        kind: LedKind::Flashes {
            steps: &[60, 9940],
            repeat: true,
        },
        color: "#00ff00",
        firmware: Some("HEALTHY"),
    },
    LedRow {
        pattern: "led_p_dark",
        meaning: "led_m_dark",
        kind: LedKind::Dark,
        color: "",
        firmware: None,
    },
];

/// The time a repeating sequence takes, for example `2 s` or `0.2 s`.
#[must_use]
pub fn period(steps: &[u16]) -> String {
    let ms: u32 = steps.iter().map(|s| u32::from(*s)).sum();
    if ms % 1000 == 0 {
        format!("{} s", ms / 1000)
    } else {
        format!("{:.1} s", f64::from(ms) / 1000.0)
    }
}

#[cfg(test)]
mod led_tests {
    use super::*;

    const FIRMWARE: &str = include_str!("../../../firmware/node-app/src/indicator.rs");

    /// The steps and colour of a firmware pattern, read from its source.
    fn pattern(name: &str) -> (Vec<u16>, String) {
        let start = FIRMWARE
            .find(&format!("const {name}: Pattern = Pattern {{"))
            .unwrap_or_else(|| panic!("{name} not in indicator.rs"));
        let body = &FIRMWARE[start..];
        let body = &body[..body.find("};").unwrap()];
        let steps = body
            .split("steps: &[")
            .nth(1)
            .unwrap()
            .split(']')
            .next()
            .unwrap();
        let steps = steps
            .split(',')
            .map(|s| s.trim().replace('_', ""))
            .filter(|s| !s.is_empty())
            .map(|s| s.parse().unwrap())
            .collect();
        let color = body.split("Color::").nth(1).unwrap();
        let color = color.split(|c: char| !c.is_alphanumeric()).next().unwrap();
        (steps, color.to_owned())
    }

    /// The firmware's colour as the table writes it (`Color::full`).
    fn hex(color: &str) -> &'static str {
        match color {
            "White" => "#ffffff",
            "Green" => "#00ff00",
            "Blue" => "#0000ff",
            "Yellow" => "#ffb400",
            "Red" => "#ff0000",
            "Cyan" => "#00ffff",
            "Purple" => "#a000ff",
            "Orange" => "#ff5000",
            other => panic!("unknown colour {other}"),
        }
    }

    #[test]
    fn every_picture_shows_the_firmwares_own_pattern() {
        for row in &LED_ROWS {
            let Some(name) = row.firmware else { continue };
            let (steps, color) = pattern(name);
            let LedKind::Flashes {
                steps: shown,
                repeat,
            } = row.kind
            else {
                panic!("{name} is a sequence");
            };
            assert_eq!(shown, steps.as_slice(), "{name}");
            assert_eq!(row.color, hex(&color), "{name}");
            // States repeat, events play once (`Indicator::poll`).
            let event = FIRMWARE.contains(&format!("=> &{name},"));
            assert_eq!(repeat, !event, "{name}");
        }
    }

    #[test]
    fn the_colours_match_the_firmwares_rgb_values() {
        for (name, rgb) in [
            ("White", "(255, 255, 255)"),
            ("Green", "(0, 255, 0)"),
            ("Blue", "(0, 0, 255)"),
            ("Yellow", "(255, 180, 0)"),
            ("Red", "(255, 0, 0)"),
            ("Cyan", "(0, 255, 255)"),
            ("Purple", "(160, 0, 255)"),
            ("Orange", "(255, 80, 0)"),
        ] {
            assert!(
                FIRMWARE.contains(&format!("Self::{name} => {rgb}")),
                "{name}"
            );
            let (r, g, b) = (&hex(name)[1..3], &hex(name)[3..5], &hex(name)[5..7]);
            let parsed = format!(
                "({}, {}, {})",
                u8::from_str_radix(r, 16).unwrap(),
                u8::from_str_radix(g, 16).unwrap(),
                u8::from_str_radix(b, 16).unwrap()
            );
            assert_eq!(parsed, rgb, "{name}");
        }
        // The pump is steady cyan (`Shown::Pump`).
        assert!(FIRMWARE.contains("Shown::Pump => {\n                return Light {\n                    on: true,\n                    color: Color::Cyan,"));
    }

    #[test]
    fn the_rows_keep_the_firmwares_priority_order() {
        let order: Vec<&str> = LED_ROWS.iter().map(|r| r.pattern).collect();
        assert_eq!(
            order,
            [
                "led_p_critical",
                "led_p_identify",
                "led_p_pump",
                "led_p_cold_boot",
                "led_p_watchdog",
                "led_p_ready",
                "led_p_sleep",
                "led_p_wake",
                "led_p_recoverable",
                "led_p_connecting",
                "led_p_healthy",
                "led_p_dark",
            ]
        );
        // `Indicator::decide`: critical, then identify... as in the doc table.
        let decide = FIRMWARE.split("fn decide(").nth(1).unwrap();
        let at = |s: &str| decide.find(s).unwrap_or_else(|| panic!("{s}"));
        assert!(at("Shown::Critical") < at("Shown::Pump"));
        assert!(at("Shown::Pump") < at("Shown::Event"));
        assert!(at("Shown::Event") < at("Shown::Recoverable"));
        assert!(at("Shown::Recoverable") < at("Shown::Connecting"));
        assert!(at("Shown::Connecting") < at("Shown::Healthy"));
    }

    #[test]
    fn periods_read_as_the_firmware_repeats() {
        assert_eq!(period(&[80, 80, 80, 80, 80, 80, 80, 80, 80, 1280]), "2 s");
        assert_eq!(period(&[100, 100]), "0.2 s");
        assert_eq!(period(&[60, 9940]), "10 s");
    }
}
