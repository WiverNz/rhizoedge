// Resource table: Raspberry Pi Pico 2 W, from the datasheet pinout. The camera
// has its own SPI0 on GP18-GP21, free with everything else fitted.
//
// Pure data, checked on the host by `firmware/node-app/tests/board_resources.rs`.
use rhizo_node_app::resources::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "board-pico2w",
    always: &[
        Group {
            name: "pump",
            units: &[Pin(15), PwmSlice(7)],
            i2c_addresses: &[],
        },
        Group {
            name: "radio",
            units: &[Pin(23), Pin(24), Pin(25), Pin(29)],
            i2c_addresses: &[],
        },
    ],
    optional: &[
        Group {
            name: "light.1",
            units: &[Pin(16)],
            i2c_addresses: &[],
        },
        Group {
            name: "light.2",
            units: &[Pin(17)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(10)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(11)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank_high",
            units: &[Pin(12)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(4), Pin(5), I2c(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rs485",
            units: &[Pin(0), Pin(1), Uart(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "camera.spi",
            units: &[Pin(18), Pin(19), Pin(20), Pin(21), Spi(0)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 0,
};
