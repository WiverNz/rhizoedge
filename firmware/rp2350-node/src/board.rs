//! Board profiles. Exactly one per build, chosen by Cargo feature, and the only
//! place a pin number appears (ADR-007's rules, kept for this family).
//!
//! # `board-pico2w`: Raspberry Pi Pico 2 W / Pico 2 WH
//!
//! From the Raspberry Pi Pico 2 W datasheet pinout. **Not verified on a
//! physical board.** GP23, GP24, GP25 and GP29 belong to the CYW43439 radio
//! and are not available.
//!
//! | Function | GPIO | Header pin |
//! | --- | --- | --- |
//! | UART0 TX to DFR0845 | GP0 | 1 |
//! | UART0 RX from DFR0845 | GP1 | 2 |
//! | I2C0 SDA | GP4 | 6 |
//! | I2C0 SCL | GP5 | 7 |
//! | Reservoir minimum contact | GP10 | 14 |
//! | Leak contact | GP11 | 15 |
//! | Reservoir high contact | GP12 | 16 |
//! | DFR0523 pump pulse (PWM7 B) | GP15 | 20 |
//! | Light 1 (PWM0 A) | GP16 | 21 |
//! | Light 2 (PWM0 B) | GP17 | 22 |
//!
//! The pump and light outputs need **external pull-downs**: RP2350 erratum E9
//! means an internal pull-down cannot be relied on, and an output is undriven
//! while the chip is in reset. Contacts use internal pull-ups and close to
//! ground when safe, so a broken wire reads unsafe.

#[cfg(not(feature = "board-pico2w"))]
compile_error!(
    "no board profile selected: build with `--features board-pico2w` \
     (Raspberry Pi Pico 2 W / Pico 2 WH)"
);

use alloc::boxed::Box;
use alloc::rc::Rc;
use alloc::vec::Vec;

use embassy_rp::gpio::{Input, Pull};
use embassy_rp::i2c::{Config as I2cConfig, I2c};
use embassy_rp::pwm::Pwm;
use embassy_rp::uart::{Config as UartConfig, Uart};
use rhizo_node_app::inputs::{CONTACT_SENSE, Contacts};
use rhizo_node_app::ports::{I2cBus, LightOutput};
use rhizo_node_app::sensors::Exchange;

use crate::hw;

/// The profile name reported at boot.
pub const PROFILE: &str = "board-pico2w";
/// The pump output's GPIO, for the panic path.
pub const PUMP_GPIO: usize = 15;

/// Peripherals the radio does not use.
pub struct Units {
    /// PWM slice 7, channel B on GP15.
    pub pwm7: embassy_rp::Peri<'static, embassy_rp::peripherals::PWM_SLICE7>,
    /// GP15.
    pub pump: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_15>,
    /// PWM slice 0, both channels.
    pub pwm0: embassy_rp::Peri<'static, embassy_rp::peripherals::PWM_SLICE0>,
    /// GP16.
    pub light1: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_16>,
    /// GP17.
    pub light2: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_17>,
    /// GP10.
    pub tank: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_10>,
    /// GP11.
    pub leak: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_11>,
    /// GP12.
    pub tank_high: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_12>,
    /// UART0.
    pub uart0: embassy_rp::Peri<'static, embassy_rp::peripherals::UART0>,
    /// GP0.
    pub uart_tx: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_0>,
    /// GP1.
    pub uart_rx: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_1>,
    /// I2C0.
    pub i2c0: embassy_rp::Peri<'static, embassy_rp::peripherals::I2C0>,
    /// GP4.
    pub sda: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_4>,
    /// GP5.
    pub scl: embassy_rp::Peri<'static, embassy_rp::peripherals::PIN_5>,
}

/// A deferred bus: constructed only when a provisioned sensor needs it, so an
/// unused bus leaves its pins untouched.
pub type Deferred<T> = Option<Box<dyn FnOnce() -> T>>;

/// The board, in the safety order: pump at the stop pulse first, then the
/// lights at zero duty, then the inputs.
pub struct Board {
    /// The pump.
    pub pump: hw::ServoPump,
    /// Light channels 1 and 2, both off.
    pub lights: Vec<Box<dyn LightOutput>>,
    /// Debounced contacts with the provisioned inversion applied.
    pub contacts: Rc<dyn Fn() -> Contacts>,
    /// UART0 for the RS485 adapter.
    pub soil_bus: Deferred<Box<Exchange>>,
    /// I2C0.
    pub i2c: Deferred<Box<dyn I2cBus>>,
}

/// Claims the board.
#[must_use]
pub fn take(units: Units) -> Board {
    // The pump first: the slice starts with its compare at the stop pulse.
    let pwm = Pwm::new_output_b(units.pwm7, units.pump, hw::ServoPump::stop_config());

    let lights = Pwm::new_output_ab(units.pwm0, units.light1, units.light2, hw::light_config());
    let lights: Vec<Box<dyn LightOutput>> = hw::light_pair(lights).into_iter().collect();

    let tank = Input::new(units.tank, Pull::Up);
    let leak = Input::new(units.leak, Pull::Up);
    let high = Input::new(units.tank_high, Pull::Up);
    let contacts: Rc<dyn Fn() -> Contacts> = Rc::new(move || {
        CONTACT_SENSE.apply(Contacts {
            tank_closed: (0..5).all(|_| tank.is_low()),
            leak_closed: (0..5).all(|_| leak.is_low()),
            tank_high_closed: (0..5).all(|_| high.is_low()),
        })
    });
    let pump = hw::ServoPump::new(pwm, contacts.clone());

    let (uart0, tx, rx) = (units.uart0, units.uart_tx, units.uart_rx);
    let soil_bus: Deferred<Box<Exchange>> = Some(Box::new(move || {
        let mut config = UartConfig::default();
        config.baudrate = 9600;
        hw::exchange(Uart::new_blocking(uart0, tx, rx, config))
    }));
    let (i2c0, sda, scl) = (units.i2c0, units.sda, units.scl);
    let i2c: Deferred<Box<dyn I2cBus>> = Some(Box::new(move || {
        let mut config = I2cConfig::default();
        config.frequency = 100_000;
        Box::new(hw::RpI2c(I2c::new_blocking(i2c0, scl, sda, config))) as Box<dyn I2cBus>
    }));

    Board {
        pump,
        lights,
        contacts,
        soil_bus,
        i2c,
    }
}
