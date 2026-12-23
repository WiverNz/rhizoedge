//! Seeed Studio XIAO ESP32-C6 (113991254).
//!
//! **Pin plan from the vendor schematic and wiki (via the Bench Wiring catalog,
//! `esp32c6xiao`). Not physically verified.** Before pump power, run the
//! pre-power checks in `docs/hardware/bring-up.md` on this exact board.
//!
//! | GPIO | Pin | Use | External part |
//! |---|---|---|---|
//! | 2 | D2 | DFR0523 pump pulses | 10 kΩ pull-down |
//! | 0 | D0 | light 1 (DFR0457) | 10 kΩ pull-down |
//! | 1 | D1 | light 2 (DFR0457) | 10 kΩ pull-down |
//! | 18 | D10 | reservoir minimum contact | internal pull-up |
//! | 21 | D3 | leak contact | internal pull-up |
//! | 17 | D7 | reservoir high contact | internal pull-up |
//! | 22 / 23 | D4 / D5 | I2C SDA / SCL | sensor boards' pull-ups |
//! | 19 / 20 | D8 / D9 | UART1 TX / RX to DFR0845 | - |
//! | 3 | none | RF switch enable, driven low | on board |
//! | 14 | none | antenna select, driven low: built-in antenna | on board |
//!
//! GPIO3 and GPIO14 are not on any pin; Seeed's wiki says GPIO3 low enables
//! the RF switch and GPIO14 low selects the built-in antenna. **Confirm both on
//! the delivered board before relying on Wi-Fi range.** All eleven header pins
//! are used; GPIO16 (D6) stays free because it carries the ROM boot log.
//! Console over USB Serial/JTAG: build with `sdkconfig.defaults.usb-console`.

use esp_idf_hal::gpio::PinDriver;
use esp_idf_hal::peripherals::Peripherals;

use crate::board::common::{assemble, PinPlan, Units};
use crate::board::{Board, BoardProfile};
use crate::hal::pump::ServoPump;
use crate::hal::rail::GpioRail;

/// Seeed Studio XIAO ESP32-C6.
pub struct XiaoEsp32c6;

impl BoardProfile for XiaoEsp32c6 {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;
    const PROFILE: &'static str = "xiao-esp32c6";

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
                    pins.gpio0.degrade_input_output(),
                    pins.gpio1.degrade_input_output(),
                ],
                camera: None,
                tank: pins.gpio18.degrade_input(),
                leak: pins.gpio21.degrade_input(),
                tank_high: Some(pins.gpio17.degrade_input()),
                uart_tx: pins.gpio19.degrade_output(),
                uart_rx: pins.gpio20.degrade_input(),
                sda: pins.gpio22.degrade_input_output(),
                scl: pins.gpio23.degrade_input_output(),
            },
        )?;
        // The RF switch. Dropping a PinDriver resets its pin, so both drivers
        // are kept for the life of the program.
        let mut rf_enable = PinDriver::output(pins.gpio3)?;
        rf_enable.set_low()?;
        let mut antenna = PinDriver::output(pins.gpio14)?;
        antenna.set_low()?;
        core::mem::forget(rf_enable);
        core::mem::forget(antenna);
        log::info!("xiao-esp32c6: pump GPIO2 stopped and disarmed, light pins wait for the provisioning, built-in antenna");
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
