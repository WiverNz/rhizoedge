//! DFRobot FireBeetle 2 ESP32-C6 (DFR1075).
//!
//! **Pin plan from the vendor schematic (via the Bench Wiring catalog,
//! `esp32c6firebeetle`). Not physically verified.** Before pump power, run the
//! pre-power checks in `docs/hardware/bring-up.md` on this exact board.
//!
//! | GPIO | Header | Use | External part |
//! |---|---|---|---|
//! | 2 | P1.9 A1 | DFR0523 pump pulses | 10 kΩ pull-down |
//! | 3 | P1.8 A2 | light 1 (DFR0457) | 10 kΩ pull-down |
//! | 14 | P2.15 D3 | light 2 (DFR0457) | 10 kΩ pull-down |
//! | 1 | P2.13 D6 | reservoir minimum contact | internal pull-up |
//! | 18 | P2.12 D7 | leak contact | internal pull-up |
//! | 21 | P2.8 MISO | reservoir high contact | internal pull-up |
//! | 19 / 20 | P2.10 / P2.9 | I2C SDA / SCL | sensor boards' pull-ups |
//! | 22 / 23 | P2.7 / P2.6 | UART1 TX / RX to DFR0845 | - |
//!
//! Avoided: GPIO4, 5, 8, 9 and 15 are read at reset; GPIO12/13 are the native
//! USB used for the console; GPIO16/17 carry the ROM boot log. GPIO6/7 stay
//! free. Console over USB Serial/JTAG: build with
//! `sdkconfig.defaults.usb-console` (`firmware/README.md`).

use esp_idf_hal::peripherals::Peripherals;

use crate::board::common::{assemble, PinPlan, Units};
use crate::board::{Board, BoardProfile};
use crate::hal::pump::ServoPump;
use crate::hal::rail::GpioRail;

/// DFRobot FireBeetle 2 ESP32-C6.
pub struct Firebeetle2Esp32c6;

impl BoardProfile for Firebeetle2Esp32c6 {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;
    const PROFILE: &'static str = "firebeetle2-esp32c6";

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
                pump: pins.gpio2.degrade_output(),
                lights: [
                    pins.gpio3.degrade_input_output(),
                    pins.gpio14.degrade_input_output(),
                ],
                camera: Some(crate::board::common::CameraPins {
                    spi2: peripherals.spi2,
                    extra: [
                        pins.gpio6.degrade_input_output(),
                        pins.gpio7.degrade_input_output(),
                    ],
                    // sck GPIO6, mosi GPIO7, miso GPIO3 (light 1), cs GPIO14 (light 2).
                    map: [2, 3, 0, 1],
                    status_led: None,
                }),
                tank: pins.gpio1.degrade_input(),
                leak: pins.gpio18.degrade_input(),
                tank_high: Some(pins.gpio21.degrade_input()),
                uart_tx: pins.gpio22.degrade_output(),
                uart_rx: pins.gpio23.degrade_input(),
                sda: pins.gpio19.degrade_input_output(),
                scl: pins.gpio20.degrade_input_output(),
            },
        )?;
        log::info!("firebeetle2-esp32c6: pump GPIO2 stopped and disarmed, light pins wait for the provisioning");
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
