// Resource table: ESP32-C3-DevKitM-1. Verified: pump GPIO5 and the rails on the reference board. The camera can only replace both light channels (SCK GPIO4, MOSI GPIO10, MISO GPIO9, CS GPIO8): no four pins are free with everything fitted.
//
// Pure data, read by the allocator (`rhizo_node_app::resources`) and checked
// on the host by `firmware/node-app/tests/board_resources.rs`. Pins appear
// only here and in the profile next to it.
use rhizo_node_app::resources::{BoardResources, Group, Unit::*};

/// This board's resources.
pub const RESOURCES: BoardResources = BoardResources {
    board: "devkitm1",
    always: &[
        Group {
            name: "pump",
            units: &[Pin(5), LedcTimer(0), LedcChannel(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rails",
            units: &[Pin(6), Pin(7)],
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
            units: &[Pin(4), LedcChannel(2)],
            i2c_addresses: &[],
        },
        // The DFR0457 in the pump driver's supply line (M11-019). Takes the
        // pin of light 2, so light 2 and the SPI camera are then refused.
        Group {
            name: "pump.switch",
            units: &[Pin(4)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.tank",
            units: &[Pin(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "contact.leak",
            units: &[Pin(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "rs485",
            units: &[Pin(18), Pin(19), Uart(1)],
            i2c_addresses: &[],
        },
        Group {
            name: "i2c",
            units: &[Pin(3), Pin(2), I2c(0)],
            i2c_addresses: &[],
        },
        Group {
            name: "camera.spi",
            units: &[Pin(4), Pin(10), Pin(9), Pin(8), Spi(2)],
            i2c_addresses: &[],
        },
    ],
    psram_kib: 0,
};
