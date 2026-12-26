// Resource table: XIAO ESP32-S3 Sense. NOT COMPILED (Xtensa compiler blocked). The DVP camera uses only expansion-board pins and its own SCCB bus (I2C1); the microphone pins 41/42 are never claimed. The SD card shares D8-D10 with the leak and high-level contacts: the allocator refuses that combination.
//
// Pure data, read by the allocator (`rhizo_board_resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the board profile of the image.
use crate::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "xiao-esp32s3-sense",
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
        Group {
            name: "camera.dvp",
            units: &[
                Pin(10),
                Pin(11),
                Pin(12),
                Pin(13),
                Pin(14),
                Pin(15),
                Pin(16),
                Pin(17),
                Pin(18),
                Pin(38),
                Pin(39),
                Pin(40),
                Pin(47),
                Pin(48),
                CameraInterface,
                I2c(1),
                LedcTimer(2),
                LedcChannel(3),
            ],
            i2c_addresses: &[],
        },
        Group {
            name: "sd",
            units: &[Pin(7), Pin(8), Pin(9), Pin(21), Spi(2)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 8192,
};
