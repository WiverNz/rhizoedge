//! Seeed Studio XIAO ESP32-S3 and XIAO ESP32-S3 Sense (113991115).
//!
//! **PREPARED, NOT COMPILED.** No Xtensa Rust release meets MSRV 1.100.1 yet
//! (M13-046), so `board/mod.rs` refuses both features before this file is
//! reached. Pin plan from the Seeed wiki, not physically verified; the
//! resource table is `resources/xiao_esp32s3*.rs` and is checked on the host.
//!
//! | GPIO | Pin | Use | External part |
//! |---|---|---|---|
//! | 4 | D3 | DFR0523 pump pulses | 10 kΩ pull-down |
//! | 1 / 2 | D0 / D1 | light 1 / light 2 (DFR0457) | 10 kΩ pull-downs |
//! | 3 | D2 | reservoir minimum contact (strapping pin, input only) | internal pull-up |
//! | 7 / 8 | D8 / D9 | leak / reservoir high contact | internal pull-ups |
//! | 5 / 6 | D4 / D5 | I2C SDA / SCL | sensor boards' pull-ups |
//! | 43 / 44 | D6 / D7 | UART1 TX / RX to the DFR0845 (ROM log on 43 at reset) | - |
//!
//! Sense only: the DVP camera on the expansion board (XCLK 10, SIOD 40, SIOC
//! 39, Y2-Y9 15 17 18 16 14 12 11 48, VSYNC 38, HREF 47, PCLK 13), its own
//! SCCB on I2C1. The microphone (41/42) is never touched.

use esp_idf_hal::peripherals::Peripherals;

use crate::board::common::{assemble, PinPlan, Units};
use crate::board::{Board, BoardProfile};
use crate::hal::pump::ServoPump;
use crate::hal::rail::GpioRail;

/// Seeed XIAO ESP32-S3, with or without the Sense board.
pub struct XiaoEsp32s3;

impl BoardProfile for XiaoEsp32s3 {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;
    #[cfg(feature = "board-xiao-esp32s3-sense")]
    const PROFILE: &'static str = "xiao-esp32s3-sense";
    #[cfg(not(feature = "board-xiao-esp32s3-sense"))]
    const PROFILE: &'static str = "xiao-esp32s3";

    fn take(peripherals: Peripherals) -> Result<Board<Self>, esp_idf_sys::EspError> {
        let pins = peripherals.pins;
        let ledc = peripherals.ledc;
        let built = assemble(
            Units {
                timer0: ledc.timer0,
                channel0: ledc.channel0,
                timer1: ledc.timer1,
                channel1: ledc.channel1,
                channel2: ledc.channel2,
                uart1: peripherals.uart1,
                i2c0: peripherals.i2c0,
            },
            PinPlan {
                pump: pins.gpio4.degrade_output(),
                lights: [pins.gpio1.degrade_input_output(), pins.gpio2.degrade_input_output()],
                camera: None,
                tank: pins.gpio3.degrade_input(),
                leak: pins.gpio7.degrade_input(),
                tank_high: Some(pins.gpio8.degrade_input()),
                uart_tx: pins.gpio43.degrade_output(),
                uart_rx: pins.gpio44.degrade_input(),
                sda: pins.gpio5.degrade_input_output(),
                scl: pins.gpio6.degrade_input_output(),
            },
        )?;
        log::info!("{}: pump GPIO4 stopped and disarmed", Self::PROFILE);
        Ok(Board {
            contacts: built.contacts,
            soil_bus: Some(built.soil_bus),
            i2c: Some(built.i2c),
            outputs: built.outputs,
            pump: built.pump,
            sensor_rail: None,
            rs485_rail: None,
            modem: peripherals.modem,
        })
    }
}
