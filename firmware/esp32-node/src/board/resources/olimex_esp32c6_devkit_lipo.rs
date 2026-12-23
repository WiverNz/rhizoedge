// Resource table: Olimex ESP32-C6-DevKit-Lipo, documentation-derived. No camera: it would need the high-level contact pin, which is built at boot with the pump interlocks; not built in this pass.
//
// Pure data, read by the allocator (`rhizo_node_app::resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the profile next to it.
use rhizo_node_app::resources::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "olimex-esp32c6-devkit-lipo",
    always: &[Group {
        name: "pump",
        units: &[Pin(1), LedcTimer(0), LedcChannel(0)],
        i2c_addresses: &[],
    }],
    optional: &[
        Group {
            name: "light.1",
            units: &[Pin(18), LedcChannel(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "light.2",
            units: &[Pin(19), LedcChannel(2)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(20)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(21)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank_high",
            units: &[Pin(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(6), Pin(7), I2c(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rs485",
            units: &[Pin(22), Pin(23), Uart(1)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 0,
};
