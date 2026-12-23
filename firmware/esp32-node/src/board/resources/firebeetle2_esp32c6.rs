// Resource table: FireBeetle 2 ESP32-C6, documentation-derived. The camera takes the free GPIO6/7 and both light pins.
//
// Pure data, read by the allocator (`rhizo_node_app::resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the profile next to it.
use rhizo_node_app::resources::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "firebeetle2-esp32c6",
    always: &[Group {
        name: "pump",
        units: &[Pin(2), LedcTimer(0), LedcChannel(0)],
        i2c_addresses: &[],
    }],
    optional: &[
        Group {
            name: "light.1",
            units: &[Pin(3), LedcChannel(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "light.2",
            units: &[Pin(14), LedcChannel(2)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(18)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank_high",
            units: &[Pin(21)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(19), Pin(20), I2c(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rs485",
            units: &[Pin(22), Pin(23), Uart(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "camera.spi",
            units: &[Pin(6), Pin(7), Pin(3), Pin(14), Spi(2)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 0,
};
