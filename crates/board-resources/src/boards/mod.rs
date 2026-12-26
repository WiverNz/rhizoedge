//! The resource table of every board with a firmware profile, by its catalog
//! id (`docs/hardware/catalog.json`, `boards[].board`).
//!
//! The tables are the firmware's own: each image re-exports its board's table
//! from here, so the Hub checks a plan against exactly what the Node checks
//! at boot.
use crate::{BoardResources, pins::Chip};

/// Espressif ESP32-C3-DevKitM-1.
pub mod devkitm1;
/// DFRobot FireBeetle 2 ESP32-C6.
pub mod firebeetle2_esp32c6;
/// DFRobot FireBeetle 2 ESP32-S3 (DFR0975).
pub mod firebeetle2_esp32s3;
/// Olimex ESP32-C6-DevKit-Lipo.
pub mod olimex_esp32c6_devkit_lipo;
/// Raspberry Pi Pico 2 W.
pub mod pico2w;
/// Seeed XIAO ESP32-C6.
pub mod xiao_esp32c6;
/// Seeed XIAO ESP32-S3.
pub mod xiao_esp32s3;
/// Seeed XIAO ESP32-S3 Sense.
pub mod xiao_esp32s3_sense;

/// A board with a resource table.
#[derive(Clone, Copy, Debug)]
pub struct Board {
    /// Catalog id, also the id a Node reports in its manifest.
    pub id: &'static str,
    /// The chip, for its pin facts.
    pub chip: Chip,
    /// The firmware's table.
    pub resources: &'static BoardResources,
    /// Whether the pin plan was checked on a delivered board. Everything else
    /// comes from vendor documentation.
    pub pins_verified: bool,
}

/// Every board with a firmware profile.
pub const ALL: &[Board] = &[
    Board {
        id: "devkitm1",
        chip: Chip::Esp32c3,
        resources: &devkitm1::RESOURCES,
        pins_verified: true,
    },
    Board {
        id: "firebeetle2-esp32c6",
        chip: Chip::Esp32c6,
        resources: &firebeetle2_esp32c6::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "xiao-esp32c6",
        chip: Chip::Esp32c6,
        resources: &xiao_esp32c6::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "olimex-esp32c6-devkit-lipo",
        chip: Chip::Esp32c6,
        resources: &olimex_esp32c6_devkit_lipo::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "xiao-esp32s3",
        chip: Chip::Esp32s3,
        resources: &xiao_esp32s3::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "xiao-esp32s3-sense",
        chip: Chip::Esp32s3,
        resources: &xiao_esp32s3_sense::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "firebeetle2-esp32s3",
        chip: Chip::Esp32s3,
        resources: &firebeetle2_esp32s3::RESOURCES,
        pins_verified: false,
    },
    Board {
        id: "pico2w",
        chip: Chip::Rp2350,
        resources: &pico2w::RESOURCES,
        pins_verified: false,
    },
];

/// The board with this catalog id.
#[must_use]
pub fn by_id(id: &str) -> Option<&'static Board> {
    ALL.iter().find(|b| b.id == id)
}

/// What each pin of a group does, in the order of its units. Groups the
/// wiring of a Component never touches (the radio, PSRAM) have none.
#[must_use]
pub const fn roles(group: &str) -> &'static [&'static str] {
    match group.as_bytes() {
        b"pump" => &["signal"],
        b"pump.switch" => &["enable"],
        b"light.1" | b"light.2" | b"light.3" | b"light.4" => &["pwm"],
        b"contact.tank" | b"contact.leak" | b"contact.tank_high" => &["input"],
        b"rs485" => &["tx", "rx"],
        b"i2c" => &["sda", "scl"],
        b"camera.spi" => &["sck", "mosi", "miso", "cs"],
        b"rails" => &["sensor_rail", "rs485_rail"],
        _ => &[],
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::{Unit, pins};

    #[test]
    fn every_board_is_found_by_its_id() {
        for b in ALL {
            assert_eq!(by_id(b.id).unwrap().id, b.id);
        }
        assert!(by_id("simulator").is_none());
    }

    /// The pump pin decides what the driver sees from reset: never a pin
    /// whose level at reset selects a boot mode, never USB or flash.
    #[test]
    fn no_pump_is_on_a_strapping_usb_or_flash_pin() {
        for b in ALL {
            let pump = b
                .resources
                .always
                .iter()
                .find(|g| g.name == "pump")
                .unwrap();
            let Unit::Pin(pin) = pump.units[0] else {
                panic!("{}: pump first", b.id)
            };
            let f = pins::facts(b.chip);
            for list in [f.strapping, f.usb, f.flash] {
                assert!(!list.contains(&pin), "{}: pump on GPIO{pin}", b.id);
            }
        }
    }

    #[test]
    fn roles_never_outnumber_the_pins_of_a_group() {
        for b in ALL {
            for g in b.resources.always.iter().chain(b.resources.optional) {
                let n = g.units.iter().filter(|u| matches!(u, Unit::Pin(_))).count();
                assert!(roles(g.name).len() <= n, "{} {}", b.id, g.name);
            }
        }
    }
}
