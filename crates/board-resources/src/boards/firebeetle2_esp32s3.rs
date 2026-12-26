// Resource table: FireBeetle 2 ESP32-S3 (DFR0975). NOT COMPILED (Xtensa compiler blocked). Pins to be confirmed on the V1.3 schematic. The camera SCCB shares I2C0 (GPIO1/2) with the sensors and the AXP313A (0x36). microSD exists only on a GDI display board, and the GDI connector takes the contact pins: no configuration has SD, RS485 and every contact at once.
//
// Pure data, read by the allocator (`rhizo_board_resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the board profile of the image.
use crate::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "firebeetle2-esp32s3",
    always: &[
        Group {
            name: "pump",
            units: &[Pin(14), LedcTimer(0), LedcChannel(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "psram",
            units: &[Pin(35), Pin(36), Pin(37)],
            i2c_addresses: &[],
        },
    ],
    optional: &[
        Group {
            name: "light.1",
            units: &[Pin(10), LedcChannel(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "light.2",
            units: &[Pin(11), LedcChannel(2)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(12)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(13)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank_high",
            units: &[Pin(18)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(1), Pin(2), I2c(0)],
            i2c_addresses: &[0x36],
        },
        Group {
            name: "rs485",
            units: &[Pin(43), Pin(44), Uart(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "camera.dvp",
            units: &[
                Pin(45),
                Pin(6),
                Pin(42),
                Pin(5),
                Pin(39),
                Pin(40),
                Pin(41),
                Pin(4),
                Pin(7),
                Pin(8),
                Pin(46),
                Pin(48),
                CameraInterface,
                LedcTimer(2),
                LedcChannel(3),
            ],
            i2c_addresses: &[0x30, 0x3C],
        },
        Group {
            name: "sd",
            units: &[
                Pin(17),
                Pin(15),
                Pin(16),
                Pin(9),
                Pin(3),
                Pin(12),
                Pin(13),
                Pin(18),
                Pin(38),
                Spi(2),
            ],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 8192,
};
