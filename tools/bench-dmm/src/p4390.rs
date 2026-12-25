//! PeakTech P 4390 serial frame decoder (not the P 4390A).
//!
//! Protocol: PeakTech "Communication Protocols" (2017-12-27), page 16, and
//! frames read from our meter. 4800 baud 8N1, DTR high powers the cable's
//! receiver. Ten bytes, `A5 A5`, then the LCD: four seven-segment digits spread
//! over bytes 2..=6 and annunciator bits. The meter sends no range code and no
//! checksum; the range is derived from the decimal point and the prefix.
//!
//! Anything the table does not explain is an error, never a reading: an
//! unknown segment pattern, two units, two prefixes, AC and DC together, a
//! mode flag without its unit. Overload ("0.L") is a state with no number.

use serde::Serialize;

/// Frame length in bytes, header included.
pub const FRAME_LEN: usize = 10;
/// The two header bytes.
pub const HEADER: [u8; 2] = [0xA5, 0xA5];

/// Why a frame is not a reading.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not ten bytes.
    Length(usize),
    /// The frame does not start with `A5 A5`.
    Header,
    /// A digit shows a segment pattern outside the table.
    Segment {
        /// Digit position 0..=3, left to right.
        digit: usize,
        /// The seven segment bits.
        code: u8,
    },
    /// The digits do not form a number or an overload.
    Display(String),
    /// Annunciators that cannot be on together, or a mode without its unit.
    Flags(String),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Length(n) => write!(f, "frame has {n} bytes, expected {FRAME_LEN}"),
            Self::Header => write!(f, "frame does not start with A5 A5"),
            Self::Segment { digit, code } => {
                write!(f, "unknown segment pattern 0x{code:02X} in digit {digit}")
            }
            Self::Display(s) => write!(f, "display is not a number: {s}"),
            Self::Flags(s) => write!(f, "contradictory annunciators: {s}"),
        }
    }
}

impl std::error::Error for DecodeError {}

/// Measuring function, from the annunciators.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Function {
    /// DC voltage.
    DcVoltage,
    /// AC voltage (TRMS).
    AcVoltage,
    /// DC current.
    DcCurrent,
    /// AC current (TRMS).
    AcCurrent,
    /// Resistance.
    Resistance,
    /// Continuity (resistance with the beeper).
    Continuity,
    /// Diode test (forward voltage).
    Diode,
    /// Capacitance.
    Capacitance,
    /// Frequency.
    Frequency,
    /// Duty cycle.
    DutyCycle,
    /// Temperature in degrees Celsius.
    TemperatureC,
    /// Temperature in degrees Fahrenheit.
    TemperatureF,
}

/// Annunciators that qualify a reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
pub struct Flags {
    /// AUTO range.
    pub auto: bool,
    /// HOLD: the display is frozen.
    pub hold: bool,
    /// REL: the display is relative to a stored value.
    pub rel: bool,
    /// MIN shown.
    pub min: bool,
    /// MAX shown.
    pub max: bool,
    /// Low battery.
    pub low_battery: bool,
    /// USB output on (set in every frame the meter sends).
    pub usb: bool,
}

/// One decoded frame.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Reading {
    /// The function shown.
    pub function: Function,
    /// The display text, e.g. "-1.523"; "OL" for overload.
    pub display: String,
    /// Displayed number in `unit` (with the prefix). `None` for overload.
    pub value: Option<f64>,
    /// Value in the base unit (V, A, Ω, F, Hz, %, °C, °F). `None` for overload.
    pub base_value: Option<f64>,
    /// "OL" shown.
    pub overload: bool,
    /// Unit as displayed, prefix included: "mV", "kΩ", "µA".
    pub unit: String,
    /// Base unit: "V", "A", "Ω", "F", "Hz", "%", "°C", "°F".
    pub base_unit: &'static str,
    /// Full scale of the range. Not sent by the meter: derived here from the
    /// decimal point and prefix, e.g. "6.000 V". `None` for overload: the
    /// point in "0.L" does not tell the range.
    pub derived_range: Option<String>,
    /// Annunciators.
    pub flags: Flags,
}

/// Segment bits (PeakTech table, confirmed by frames from our meter):
/// 0 upper right, 1 middle, 2 lower right, 3 bottom, 4 top, 5 upper left,
/// 6 lower left. Bit 7 is the sign (digit 0) or the decimal point to the left
/// of the digit (digits 1..=3).
fn glyph(code: u8) -> Option<char> {
    Some(match code {
        0x00 => ' ',
        0x7D => '0',
        0x05 => '1',
        0x5B => '2',
        0x1F => '3',
        0x27 => '4',
        0x3E => '5',
        0x7E => '6',
        0x15 => '7',
        0x7F => '8',
        0x3F => '9',
        0x68 => 'L',
        _ => return None,
    })
}

fn bit(b: u8, n: u8) -> bool {
    b & (1 << n) != 0
}

/// Decode one frame.
///
/// # Errors
/// [`DecodeError`] when the frame is not a complete, consistent reading.
pub fn decode(b: &[u8]) -> Result<Reading, DecodeError> {
    if b.len() != FRAME_LEN {
        return Err(DecodeError::Length(b.len()));
    }
    if b[..2] != HEADER {
        return Err(DecodeError::Header);
    }
    let raw = [
        (b[2] & 0xF0) | (b[3] & 0x0F),
        (b[3] & 0xF0) | (b[4] & 0x0F),
        (b[4] & 0xF0) | (b[5] & 0x0F),
        (b[5] & 0xF0) | (b[6] & 0x0F),
    ];
    let negative = bit(raw[0], 7);
    let mut chars = [' '; 4];
    let mut point = None;
    for (i, &r) in raw.iter().enumerate() {
        let code = r & 0x7F;
        chars[i] = glyph(code).ok_or(DecodeError::Segment { digit: i, code })?;
        if i > 0 && bit(r, 7) {
            if point.is_some() {
                return Err(DecodeError::Display("two decimal points".into()));
            }
            point = Some(i);
        }
    }
    let mut display = String::new();
    for (i, c) in chars.iter().enumerate() {
        if point == Some(i) {
            display.push('.');
        }
        display.push(*c);
    }
    let display = display.trim().to_string();
    let mut display = if negative {
        format!("-{display}")
    } else {
        display
    };

    let ac = bit(b[2], 3);
    let dc = bit(b[2], 2);
    let flags = Flags {
        auto: bit(b[2], 1),
        usb: bit(b[2], 0),
        rel: bit(b[6], 5),
        hold: bit(b[6], 4),
        min: bit(b[9], 2),
        max: bit(b[9], 1),
        low_battery: bit(b[8], 0),
    };
    let ohm = bit(b[6], 6);
    let units: Vec<&'static str> = [
        (ohm, "Ω"),
        (bit(b[7], 6), "%"),
        (bit(b[7], 2), "F"),
        (bit(b[8], 7), "°F"),
        (bit(b[8], 6), "°C"),
        (bit(b[8], 3), "A"),
        (bit(b[8], 2), "V"),
        (bit(b[8], 1), "Hz"),
    ]
    .into_iter()
    .filter_map(|(on, u)| on.then_some(u))
    .collect();
    let prefixes: Vec<(&'static str, i32)> = [
        (bit(b[6], 7), "n", -9),
        (bit(b[7], 3), "µ", -6),
        (bit(b[7], 7), "m", -3),
        (bit(b[7], 1), "k", 3),
        (bit(b[7], 5), "M", 6),
    ]
    .into_iter()
    .filter_map(|(on, p, e)| on.then_some((p, e)))
    .collect();
    let continuity = bit(b[7], 4);
    let diode = bit(b[7], 0);
    let flag_err = |s: &str| Err(DecodeError::Flags(s.into()));
    let [base_unit] = units[..] else {
        return flag_err(&format!("{} units shown", units.len()));
    };
    if prefixes.len() > 1 {
        return flag_err("two prefixes shown");
    }
    if ac && dc {
        return flag_err("AC and DC together");
    }
    if (ac || dc) && !matches!(base_unit, "V" | "A") {
        return flag_err("AC/DC with a unit other than V or A");
    }
    if flags.min && flags.max {
        return flag_err("MIN and MAX together");
    }
    let function = match (base_unit, ac, dc, continuity, diode) {
        (_, _, _, true, true) => return flag_err("continuity and diode together"),
        ("Ω", false, false, true, false) => Function::Continuity,
        ("V", false, false, false, true) => Function::Diode,
        (_, _, _, true, _) => return flag_err("continuity without Ω"),
        (_, _, _, _, true) => return flag_err("diode without V"),
        ("V", false, true, ..) => Function::DcVoltage,
        ("V", true, false, ..) => Function::AcVoltage,
        ("A", false, true, ..) => Function::DcCurrent,
        ("A", true, false, ..) => Function::AcCurrent,
        ("V" | "A", ..) => return flag_err("V or A without AC or DC"),
        ("Ω", ..) => Function::Resistance,
        ("F", ..) => Function::Capacitance,
        ("Hz", ..) => Function::Frequency,
        ("%", ..) => Function::DutyCycle,
        ("°C", ..) => Function::TemperatureC,
        _ => Function::TemperatureF,
    };
    let (prefix, exp) = prefixes.first().copied().unwrap_or(("", 0));

    // Digits without sign and point. Leading blanks only; "0L" is overload.
    let digits: String = chars.iter().collect::<String>();
    let trimmed = digits.trim();
    let overload = trimmed == "0L" || trimmed == "0 L";
    let (value, base_value) = if overload {
        if negative {
            return Err(DecodeError::Display("negative overload".into()));
        }
        display = "OL".into();
        (None, None)
    } else {
        let lead = digits.len() - digits.trim_start().len();
        if digits.trim_start().len() != digits.trim_start().trim_end().len()
            || !trimmed.chars().all(|c| c.is_ascii_digit())
            || trimmed.is_empty()
            || point.is_some_and(|p| p < lead)
        {
            return Err(DecodeError::Display(format!("{display:?}")));
        }
        let int: f64 = digits
            .trim()
            .parse::<u32>()
            .map_err(|e| DecodeError::Display(e.to_string()))?
            .into();
        let decimals = point.map_or(0, |p| 4 - p);
        let mut v = int / 10f64.powi(i32::try_from(decimals).unwrap_or(0));
        if negative {
            v = -v;
        }
        (Some(v), Some(v * 10f64.powi(exp)))
    };
    let unit = format!("{prefix}{base_unit}");
    let derived_range = (!overload).then(|| match point {
        Some(p) => format!("{}.{} {unit}", &"6000"[..p], &"6000"[p..]),
        None => format!("6000 {unit}"),
    });
    Ok(Reading {
        function,
        display,
        value,
        base_value,
        overload,
        unit,
        base_unit,
        derived_range,
        flags,
    })
}

/// Splits a byte stream into frames at the `A5 A5` header. Bytes that do not
/// begin a frame are dropped and counted, so a partial frame after a
/// reconnect resynchronises at the next header.
#[derive(Debug, Default)]
pub struct Framer {
    buf: Vec<u8>,
    /// Bytes discarded while looking for a header.
    pub skipped: u64,
}

impl Framer {
    /// Feed bytes; returns every complete frame found.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<[u8; FRAME_LEN]> {
        self.buf.extend_from_slice(bytes);
        let mut out = Vec::new();
        loop {
            let Some(start) = self.buf.windows(2).position(|w| w == HEADER) else {
                // Keep a trailing A5: it may be the first header byte.
                let keep = usize::from(self.buf.last() == Some(&0xA5));
                self.skipped += (self.buf.len() - keep) as u64;
                self.buf.drain(..self.buf.len() - keep);
                break;
            };
            self.skipped += start as u64;
            self.buf.drain(..start);
            if self.buf.len() < FRAME_LEN {
                break;
            }
            let mut f = [0u8; FRAME_LEN];
            f.copy_from_slice(&self.buf[..FRAME_LEN]);
            // A header inside the frame body means the frame was cut short.
            // A valid body never holds A5 A5: every such pair would need an
            // unknown glyph or contradictory annunciators.
            if let Some(cut) = f[2..].windows(2).position(|w| w == HEADER) {
                self.skipped += (cut + 2) as u64;
                self.buf.drain(..cut + 2);
                continue;
            }
            self.buf.drain(..FRAME_LEN);
            out.push(f);
        }
        out
    }
}

/// Hex text of a frame, "A5 A5 01 ...".
pub fn hex(f: &[u8]) -> String {
    f.iter()
        .map(|b| format!("{b:02X}"))
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    /// Builds a frame from four digit codes (sign/point in bit 7) and flag
    /// bytes, the inverse of the digit spreading in `decode`.
    fn frame(d: [u8; 4], b2: u8, b6: u8, b7: u8, b8: u8, b9: u8) -> [u8; 10] {
        [
            0xA5,
            0xA5,
            (d[0] & 0xF0) | (b2 & 0x0F),
            (d[1] & 0xF0) | (d[0] & 0x0F),
            (d[2] & 0xF0) | (d[1] & 0x0F),
            (d[3] & 0xF0) | (d[2] & 0x0F),
            (b6 & 0xF0) | (d[3] & 0x0F),
            b7,
            b8,
            b9,
        ]
    }
    const DC: u8 = 0b0101; // DC + USB
    const AC: u8 = 0b1001;
    const AUTO: u8 = 0b0010;
    const V: u8 = 0x04;
    const A: u8 = 0x08;
    const OHM: u8 = 0x40;
    const P: u8 = 0x80;

    fn hexframe(s: &str) -> Vec<u8> {
        s.split_whitespace()
            .map(|x| u8::from_str_radix(x, 16).unwrap())
            .collect()
    }

    #[test]
    fn real_diode_overload() {
        // Read from our meter on 2026-12-25 in the diode position, leads open.
        let r = decode(&hexframe("A5 A5 01 F0 6D 08 00 01 04 00")).unwrap();
        assert_eq!(r.function, Function::Diode);
        assert!(r.overload);
        assert_eq!(r.value, None);
        assert_eq!(r.display, "OL");
        assert_eq!(r.unit, "V");
        assert!(r.flags.usb && !r.flags.auto && !r.flags.hold);
    }

    #[test]
    fn dc_voltage_positive_and_negative() {
        let f = frame([0x05, 0x3E | P, 0x5B, 0x1F], DC | AUTO, 0, 0, V, 0);
        let r = decode(&f).unwrap();
        assert_eq!(
            (
                r.function,
                r.display.as_str(),
                r.value,
                r.derived_range.as_deref()
            ),
            (Function::DcVoltage, "1.523", Some(1.523), Some("6.000 V"))
        );
        assert!(r.flags.auto);
        let f = frame([0x05 | P, 0x3E | P, 0x5B, 0x1F], DC | AUTO, 0, 0, V, 0);
        let r = decode(&f).unwrap();
        assert_eq!((r.display.as_str(), r.value), ("-1.523", Some(-1.523)));
    }

    #[test]
    fn units_and_prefixes() {
        // 600.0 mV AC
        let r = decode(&frame([0x7E, 0x7D, 0x7D, 0x7D | P], AC, 0, 0x80, V, 0)).unwrap();
        assert_eq!(
            (
                r.function,
                r.unit.as_str(),
                r.value,
                r.derived_range.as_deref()
            ),
            (Function::AcVoltage, "mV", Some(600.0), Some("600.0 mV"))
        );
        assert!((r.base_value.unwrap() - 0.6).abs() < 1e-12);
        // 10.00 kΩ
        let r = decode(&frame(
            [0x05, 0x7D, 0x7D | P, 0x7D],
            0b0011,
            OHM,
            0x02,
            0,
            0,
        ))
        .unwrap();
        assert_eq!(
            (r.function, r.unit.as_str(), r.base_value),
            (Function::Resistance, "kΩ", Some(10_000.0))
        );
        // 2.000 MΩ, 47.0 µA DC, 1.000 nF
        let r = decode(&frame(
            [0x5B, 0x7D | P, 0x7D, 0x7D],
            0b0011,
            OHM,
            0x20,
            0,
            0,
        ))
        .unwrap();
        assert_eq!(r.unit, "MΩ");
        let r = decode(&frame([0x00, 0x27, 0x15, 0x7D | P], DC, 0, 0x08, A, 0)).unwrap();
        assert_eq!(
            (r.function, r.unit.as_str(), r.value),
            (Function::DcCurrent, "µA", Some(47.0))
        );
        let r = decode(&frame(
            [0x05, 0x7D | P, 0x7D, 0x7D],
            0b0001,
            0x80,
            0x04,
            0,
            0,
        ))
        .unwrap();
        assert_eq!((r.function, r.unit.as_str()), (Function::Capacitance, "nF"));
        let r = decode(&frame([0x00, 0x05, 0x7D, 0x7D | P], 0b0001, 0, 0, 0x02, 0)).unwrap();
        assert_eq!((r.function, r.unit.as_str()), (Function::Frequency, "Hz"));
    }

    #[test]
    fn continuity_open_and_closed() {
        let r = decode(&frame(
            [0x00, 0x7D | P, 0x68, 0x00],
            0b0001,
            OHM,
            0x10,
            0,
            0,
        ))
        .unwrap();
        assert_eq!(r.function, Function::Continuity);
        assert!(r.overload);
        let r = decode(&frame(
            [0x00, 0x7D, 0x7D, 0x1F | P],
            0b0001,
            OHM,
            0x10,
            0,
            0,
        ))
        .unwrap();
        assert_eq!(
            (r.function, r.value, r.overload),
            (Function::Continuity, Some(0.3), false)
        );
    }

    #[test]
    fn hold_rel_min_max_battery_flags() {
        let r = decode(&frame(
            [0x05, 0x3E | P, 0x5B, 0x1F],
            DC,
            0x30,
            0,
            V | 0x01,
            0x02,
        ))
        .unwrap();
        assert!(r.flags.hold && r.flags.rel && r.flags.low_battery && r.flags.max && !r.flags.min);
    }

    #[test]
    fn overload_is_not_zero() {
        let r = decode(&frame(
            [0x00, 0x7D | P, 0x68, 0x00],
            0b0011,
            OHM,
            0x20,
            0,
            0,
        ))
        .unwrap();
        assert!(r.overload);
        assert_eq!(r.value, None);
        assert_eq!(r.base_value, None);
        assert_eq!(r.derived_range, None);
    }

    #[test]
    fn damaged_frames_are_refused() {
        assert_eq!(decode(&[0xA5; 9]), Err(DecodeError::Length(9)));
        assert_eq!(
            decode(&hexframe("A5 5A 01 F0 6D 08 00 01 04 00")),
            Err(DecodeError::Header)
        );
        // Unknown segment pattern (0x6F has no glyph).
        assert!(matches!(
            decode(&frame([0x05, 0x6F, 0x5B, 0x1F], DC, 0, 0, V, 0)),
            Err(DecodeError::Segment {
                digit: 1,
                code: 0x6F
            })
        ));
        // Two units, two prefixes, AC+DC, V without AC/DC, no unit.
        for f in [
            frame([0x05, 0x3E | P, 0x5B, 0x1F], DC, 0, 0, V | A, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], DC, 0, 0x82, V, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], DC | AC, 0, 0, V, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], 0b0001, 0, 0, V, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], DC, 0, 0, 0, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], 0b0001, OHM, 0x11, 0, 0),
            frame([0x05, 0x3E | P, 0x5B, 0x1F], 0b0001, OHM, 0x01, 0, 0),
        ] {
            assert!(
                matches!(decode(&f), Err(DecodeError::Flags(_))),
                "{}",
                hex(&f)
            );
        }
        // Two decimal points, a blank inside the number, a blank display.
        assert!(matches!(
            decode(&frame([0x05, 0x3E | P, 0x5B | P, 0x1F], DC, 0, 0, V, 0)),
            Err(DecodeError::Display(_))
        ));
        assert!(matches!(
            decode(&frame([0x05, 0x00, 0x5B, 0x1F], DC, 0, 0, V, 0)),
            Err(DecodeError::Display(_))
        ));
        assert!(matches!(
            decode(&frame([0, 0, 0, 0], DC, 0, 0, V, 0)),
            Err(DecodeError::Display(_))
        ));
        // "L" in a numeric position, negative overload.
        assert!(matches!(
            decode(&frame([0x05, 0x68, 0x5B, 0x1F], DC, 0, 0, V, 0)),
            Err(DecodeError::Display(_))
        ));
        assert!(matches!(
            decode(&frame([0x80, 0x7D | P, 0x68, 0x00], DC, 0, 0, V, 0)),
            Err(DecodeError::Display(_))
        ));
    }

    #[test]
    fn framer_resynchronises() {
        let good = hexframe("A5 A5 01 F0 6D 08 00 01 04 00");
        let mut fr = Framer::default();
        // Tail of a frame, then a cut frame, then a whole one split in two reads.
        let mut stream = vec![0x08, 0x00, 0x01];
        stream.extend_from_slice(&good[..5]);
        stream.extend_from_slice(&good[..4]);
        let got = fr.push(&stream);
        assert!(got.is_empty());
        let got = fr.push(&good[4..]);
        assert_eq!(got.len(), 1);
        assert_eq!(&got[0][..], &good[..]);
        assert_eq!(fr.skipped, 3 + 5);
        let got = fr.push(&[good.clone(), good.clone()].concat());
        assert_eq!(got.len(), 2);
    }
}
