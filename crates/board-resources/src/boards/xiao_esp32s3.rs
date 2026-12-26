// Resource table: XIAO ESP32-S3 without the Sense board. NOT COMPILED (Xtensa compiler blocked). Documentation-derived.
//
// Pure data, read by the allocator (`rhizo_board_resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the board profile of the image.
use crate::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "xiao-esp32s3",
    always: &[
        Group {
            name: "pump",
            units: &[Pin(4), LedcTimer(0), LedcChannel(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "psram",
            units: &[Pin(33), Pin(34), Pin(35), Pin(36), Pin(37)],
            i2c_addresses: &[],
        },
    ],
    optional: &[
        Group {
            name: "light.1",
            units: &[Pin(1), LedcChannel(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "light.2",
            units: &[Pin(2), LedcChannel(2)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(3)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(7)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank_high",
            units: &[Pin(8)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(5), Pin(6), I2c(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rs485",
            units: &[Pin(43), Pin(44), Uart(1)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 0,
};
