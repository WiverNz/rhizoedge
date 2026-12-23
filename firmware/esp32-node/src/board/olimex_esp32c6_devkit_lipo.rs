//! Olimex ESP32-C6-DevKit-Lipo, revision B.
//!
//! **Pin plan from the vendor KiCad files (via the Bench Wiring catalog,
//! `esp32c6devkitlipo`). Not physically verified.** Before pump power, run the
//! pre-power checks in `docs/hardware/bring-up.md` on this exact board.
//!
//! | GPIO | Header | Use | External part |
//! |---|---|---|---|
//! | 1 | EXT1.4 | DFR0523 pump pulses | 10 kΩ pull-down |
//! | 18 | EXT2.6 | light 1 (DFR0457) | 10 kΩ pull-down |
//! | 19 | EXT2.7 | light 2 (DFR0457) | 10 kΩ pull-down |
//! | 20 | EXT2.8 | reservoir minimum contact | internal pull-up |
//! | 21 | EXT2.9 | leak contact | internal pull-up |
//! | 0 | EXT1.3 | reservoir high contact | internal pull-up |
//! | 6 / 7 | EXT1.9 / EXT1.10, UEXT SDA / SCL | I2C SDA / SCL | 2.2 kΩ pull-ups on the board |
//! | 22 / 23 | EXT2.10 / EXT2.11 | UART1 TX / RX to DFR0845 | - |
//!
//! Avoided: GPIO4, 5, 8, 9 and 15 are read at reset (UEXT's TXD/RXD are 5/4,
//! so the RS485 UART does **not** use UEXT); GPIO2/3 measure supply and
//! battery when their solder jumpers are closed; GPIO14 stays free. The
//! console is UART0 through the USB-UART1 port, as on the reference board.

use esp_idf_hal::peripherals::Peripherals;

use crate::board::common::{assemble, PinPlan, Units};
use crate::board::{Board, BoardProfile};
use crate::hal::pump::ServoPump;
use crate::hal::rail::GpioRail;

/// Olimex ESP32-C6-DevKit-Lipo.
pub struct OlimexEsp32c6DevkitLipo;

impl BoardProfile for OlimexEsp32c6DevkitLipo {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;
    const PROFILE: &'static str = "olimex-esp32c6-devkit-lipo";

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
                pump: pins.gpio1.degrade_output(),
                lights: [
                    pins.gpio18.degrade_input_output(),
                    pins.gpio19.degrade_input_output(),
                ],
                camera: None,
                tank: pins.gpio20.degrade_input(),
                leak: pins.gpio21.degrade_input(),
                tank_high: Some(pins.gpio0.degrade_input()),
                uart_tx: pins.gpio22.degrade_output(),
                uart_rx: pins.gpio23.degrade_input(),
                sda: pins.gpio6.degrade_input_output(),
                scl: pins.gpio7.degrade_input_output(),
            },
        )?;
        log::info!("olimex-esp32c6-devkit-lipo: pump GPIO1 stopped and disarmed, light pins wait for the provisioning");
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
