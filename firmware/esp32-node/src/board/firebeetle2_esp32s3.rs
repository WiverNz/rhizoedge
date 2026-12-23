//! DFRobot FireBeetle 2 ESP32-S3 N16R8 (DFR0975).
//!
//! **PREPARED, NOT COMPILED.** Refused in `board/mod.rs` until an Xtensa Rust
//! release meets MSRV 1.100.1 (M13-046). Pins from the DFRobot wiki text
//! tables; the full header list is in the V1.3 schematic, not yet read, so
//! every pin here is to be confirmed (M13-055).
//!
//! | GPIO | Use | Notes |
//! |---|---|---|
//! | 14 | DFR0523 pump pulses | 10 kΩ pull-down |
//! | 10 / 11 | light 1 / light 2 | 10 kΩ pull-downs |
//! | 12 / 13 / 18 | tank / leak / tank-high contacts | GDI pins: no GDI display with them |
//! | 1 / 2 | I2C SDA / SCL, shared with the camera SCCB and the AXP313A (0x36) | |
//! | 43 / 44 | UART1 TX / RX to the DFR0845 | ROM log on 43 at reset |
//!
//! Camera (DVP): XCLK 45, PCLK 5, VSYNC 6, HREF 42, D2-D9 39 40 41 4 7 8 46 48.
//! V1.1 and earlier switch the camera supplies through the AXP313A; V1.2 has
//! separate supplies whose control is not documented in text.

use esp_idf_hal::peripherals::Peripherals;

use crate::board::common::{assemble, PinPlan, Units};
use crate::board::{Board, BoardProfile};
use crate::hal::pump::ServoPump;
use crate::hal::rail::GpioRail;

/// DFRobot FireBeetle 2 ESP32-S3.
pub struct Firebeetle2Esp32s3;

impl BoardProfile for Firebeetle2Esp32s3 {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;
    const PROFILE: &'static str = "firebeetle2-esp32s3";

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
                pump: pins.gpio14.degrade_output(),
                lights: [pins.gpio10.degrade_input_output(), pins.gpio11.degrade_input_output()],
                camera: None,
                tank: pins.gpio12.degrade_input(),
                leak: pins.gpio13.degrade_input(),
                tank_high: Some(pins.gpio18.degrade_input()),
                uart_tx: pins.gpio43.degrade_output(),
                uart_rx: pins.gpio44.degrade_input(),
                sda: pins.gpio1.degrade_input_output(),
                scl: pins.gpio2.degrade_input_output(),
            },
        )?;
        log::info!("firebeetle2-esp32s3: pump GPIO14 stopped and disarmed");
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
