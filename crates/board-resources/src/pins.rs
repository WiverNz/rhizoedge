//! What a chip's pins can do and where they are delicate, from the chip
//! datasheets. Used to explain a plan, never to permit one: the board tables
//! decide which pins a Component gets.
use alloc::vec::Vec;

/// A microcontroller family.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Chip {
    /// ESP32-C3.
    Esp32c3,
    /// ESP32-C6.
    Esp32c6,
    /// ESP32-S3.
    Esp32s3,
    /// RP2350.
    Rp2350,
}

impl Chip {
    /// The id the catalog and the manifest use.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Esp32c3 => "esp32c3",
            Self::Esp32c6 => "esp32c6",
            Self::Esp32s3 => "esp32s3",
            Self::Rp2350 => "rp2350",
        }
    }
}

/// Pin facts of one chip.
#[derive(Clone, Copy, Debug)]
pub struct PinFacts {
    /// Levels at reset select the boot mode or a boot option.
    pub strapping: &'static [u8],
    /// USB data lines of the chip's own USB.
    pub usb: &'static [u8],
    /// Connected to the SPI flash in most modules.
    pub flash: &'static [u8],
    /// Usable for the ADC while Wi-Fi runs.
    pub adc: &'static [u8],
    /// The UART of the boot console.
    pub console: &'static [u8],
    /// Where the facts come from.
    pub source: &'static str,
}

/// The facts of a chip.
#[must_use]
pub const fn facts(chip: Chip) -> PinFacts {
    match chip {
        Chip::Esp32c3 => PinFacts {
            strapping: &[2, 8, 9],
            usb: &[18, 19],
            flash: &[12, 13, 14, 15, 16, 17],
            adc: &[0, 1, 2, 3, 4],
            console: &[20, 21],
            source: "ESP32-C3 datasheet, strapping pins and IO MUX",
        },
        Chip::Esp32c6 => PinFacts {
            strapping: &[4, 5, 8, 9, 15],
            usb: &[12, 13],
            flash: &[24, 25, 26, 27, 28, 29, 30],
            adc: &[0, 1, 2, 3, 4, 5, 6],
            console: &[16, 17],
            source: "ESP32-C6 datasheet, strapping pins and IO MUX",
        },
        Chip::Esp32s3 => PinFacts {
            strapping: &[0, 3, 45, 46],
            usb: &[19, 20],
            flash: &[26, 27, 28, 29, 30, 31, 32],
            adc: &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            console: &[43, 44],
            source: "ESP32-S3 datasheet, strapping pins and IO MUX; ADC2 is not usable with Wi-Fi",
        },
        Chip::Rp2350 => PinFacts {
            strapping: &[],
            usb: &[],
            flash: &[],
            adc: &[26, 27, 28, 29],
            console: &[],
            source: "RP2350 datasheet, QFN-60 package",
        },
    }
}

/// A fact about one pin worth telling a person who wires it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PinNote {
    /// Its level at reset matters.
    Strapping,
    /// Shared with the chip's USB.
    Usb,
    /// Shared with the flash.
    Flash,
    /// The boot console.
    Console,
}

impl PinNote {
    /// Stable code for the API.
    #[must_use]
    pub const fn code(self) -> &'static str {
        match self {
            Self::Strapping => "strapping",
            Self::Usb => "usb",
            Self::Flash => "flash",
            Self::Console => "console",
        }
    }
}

/// The notes of one pin.
#[must_use]
pub fn notes(chip: Chip, pin: u8) -> Vec<PinNote> {
    let f = facts(chip);
    let mut out = Vec::new();
    for (list, note) in [
        (f.strapping, PinNote::Strapping),
        (f.usb, PinNote::Usb),
        (f.flash, PinNote::Flash),
        (f.console, PinNote::Console),
    ] {
        if list.contains(&pin) {
            out.push(note);
        }
    }
    out
}
