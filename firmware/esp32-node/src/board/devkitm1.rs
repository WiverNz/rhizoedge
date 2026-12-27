//! Espressif ESP32-C3-DEVKITM-1-N4X - the initial development and reference
//! board (ADR-007, amended 2026-08-28; F-090-43).
//!
//! Chosen for bring-up convenience rather than for deployment: a full pin
//! header for breadboarding, an on-board USB-to-UART bridge for serial
//! provisioning and `espflash --monitor`, exposed strapping pins, and a form
//! factor that tolerates a multimeter probe on the pump driver input - which is
//! exactly what HIL-1 requires.
//!
//! # The pin plan (2026-10-23)
//!
//! This profile constructs GPIO0, 1, 5, 6 and 7 at boot; configured SEN0601 also
//! constructs UART1 on GPIO18/19. The rest of the table
//! is the permanent allocation the later adapters must use, so that every
//! peripheral below can be wired at once with no replugging and no second
//! profile. Rationale, datasheet references and wiring are in
//! `docs/hardware/home-node-hardware-guide.md` §DEVKITM-1 pin allocation.
//!
//! | GPIO | Use | Dir | State from reset until configured | External part |
//! |---|---|---|---|---|
//! | 5 | **DFR0523 pump signal**, 50 Hz servo pulses (constructed) | out | input, no pull, no glitch | **10 kΩ pull-down** |
//! | 6 | sensor rail enable (constructed) | out | input **with weak pull-up** (JTAG pad) | 10 kΩ pull-down |
//! | 7 | RS485 rail enable (constructed) | out | input, no pull | 10 kΩ pull-down |
//! | 10 | **light 1**, DFR0457 PWM (constructed, zero duty) | out | input, no pull | **10 kΩ pull-down** |
//! | 18 | UART1 TX → DFR0845 RS485 module | out | 50 µs high glitch | - |
//! | 19 | UART1 RX ← DFR0845 RS485 module | in | USB D+ pull-up | - |
//! | 3 | I2C SDA (INA260; bench OLED) | od | input, no pull | 4.7 kΩ to 3V3 |
//! | 2 | I2C SCL - strapping pin | od | floating | 4.7 kΩ to 3V3, **required** |
//! | 0 | leak contact, closed to GND = dry (constructed) | in | floating | internal pull-up |
//! | 1 | tank contact, closed to GND = water (constructed) | in | floating | internal pull-up |
//! | 4 | **light 2**, DFR0457 PWM (constructed, zero duty); **or**, with `provision pump-switch dfr0457`, the enable of the DFR0457 in the pump driver's supply (M11-019), driven low except during a dose | out | input, no pull | **10 kΩ pull-down** |
//! | 8 | on-board RGB LED, strapping pin | out | - | fitted on board |
//! | 9 | BOOT button, strapping pin | in | weak pull-up | fitted on board |
//! | 20, 21 | UART0 console via CP2102N | - | - | fitted on board |
//!
//! Hard rules this table encodes:
//!
//! - **The pump pin shares nothing.** GPIO5 has neither a reset pull-up nor a
//!   power-up glitch (ESP32-C3 datasheet v2.4, Tables 2-1 and 2-2), and its
//!   only analogue function is ADC2, which ESP-IDF refuses on the C3. GPIO18
//!   (50 µs high glitch), GPIO19 (USB pull-up) and GPIO6 (JTAG pull-up) must
//!   never drive a pump or any other active-high load whose accidental
//!   assertion matters.
//! - **SDA is never on a strapping pin**: a slave cut off mid-transfer can hold
//!   SDA low through a reset. SCL on GPIO2 is safe because only the master
//!   drives SCL, neither the INA260 nor the SH1106 stretches the clock, and the
//!   required pull-up holds GPIO2 at the level the datasheet recommends.
//! - **The pump supply switch takes light 2.** GPIO4 is not a strapping pin
//!   and the profile drives nothing on it before the provisioning is read;
//!   the 10 kΩ pull-down holds the DFR0457 off until then. Its input is a
//!   470 Ω resistor into the EL357N optocoupler LED and a 2 kΩ indicator LED,
//!   both to the control GND, with no pull-down of its own (DFR0457 V1.0
//!   schematic), so an undriven pin is off only through the external
//!   pull-down. High draws about 5 mA from the pin.
//! - **No GPIO is left**: GPIO10 and GPIO4 drive the two light channels
//!   since 2026-12-22, so this board has no reservoir high-level input. The
//!   DFR0845 RS485 module needs UART TX/RX only, with no DE or /RE pin.
//!   Further expansion goes on the I2C bus, never by doubling up a pin.
//!   GPIO 11-17 are the in-package flash and are not on the
//!   header; the micro-USB connector reaches GPIO18/19 only through unfitted
//!   R2/R3, so on this board native USB is unused and the console is UART0.
//!
//! # THE HARDWARE REQUIREMENT SOFTWARE CANNOT SATISFY
//!
//! **The pump driver input MUST have an external pull-down to ground**
//! (10 kΩ is ample), so that an un-driven pin is electrically pump-off
//! (F-090-31, SAFETY-011).
//!
//! This is not a preference. Between reset and the first statement of `main`
//! the pin floats: the ROM bootloader runs, the second-stage bootloader runs,
//! and the ESP-IDF startup code runs, and none of them knows this pin drives a
//! pump. Firmware cannot cover that window from inside it. If the driver is
//! wired so that a floating input turns the pump *on*, no amount of correct
//! firmware helps, and the failure is a plant sitting in a puddle after a
//! brownout.
//!
//! HIL-1 proves the wiring with transient capture on the driver input across
//! twenty resets, a watchdog reset, and ten mid-boot power cuts. A DMM alone
//! cannot exclude short pulses. **A board
//! profile that cannot satisfy this is not a supported board**, and every
//! future profile carries the same note against its own pump pin.
//!
//! The pump GPIO is also configured with its internal pull-down enabled. That
//! is belt-and-braces and explicitly **not** a substitute: the internal
//! pull-down is only active once the GPIO matrix has been configured, which is
//! after the window that matters.

use esp_idf_hal::gpio::{PinDriver, Pull};
use esp_idf_hal::ledc::{config::TimerConfig, LedcDriver, LedcTimerDriver, Resolution};
use esp_idf_hal::peripherals::Peripherals;
use esp_idf_hal::units::FromValueType;
use rhizo_node_app::inputs::Contacts;

use crate::board::{Board, BoardProfile};
use crate::hal::pump::{ServoPump, PULSE_HZ};
use crate::hal::rail::GpioRail;

/// The sensor supply load-switch enable.
const SENSOR_RAIL_GPIO: u8 = 6;
/// Active level of the sensor load switch.
const SENSOR_RAIL_ACTIVE_HIGH: bool = true;

/// The RS485 transceiver supply load-switch enable.
const RS485_RAIL_GPIO: u8 = 7;
/// Active level of the RS485 load switch.
///
/// Getting this backwards powers a rail through a whole sleep, which is why it
/// is a board fact and lives here rather than in the sampling code.
const RS485_RAIL_ACTIVE_HIGH: bool = true;

/// The reference development board.
pub struct Devkitm1;

impl BoardProfile for Devkitm1 {
    type Pump = ServoPump;
    type Rail = GpioRail<'static>;

    const PROFILE: &'static str = "devkitm1";

    fn take(peripherals: Peripherals) -> Result<Board<Self>, esp_idf_sys::EspError> {
        let pins = peripherals.pins;
        let modem = peripherals.modem;

        // The pump comes first, commanded to stop by construction. Its pin is a
        // servo-pulse output for the DFR0523 **and needs the external pull-down
        // described above**. The channel starts at zero duty, so no forward
        // pulse can precede the first stop pulse.
        let timer = LedcTimerDriver::new(
            peripherals.ledc.timer0,
            &TimerConfig::default()
                .frequency(PULSE_HZ.Hz())
                .resolution(Resolution::Bits14),
        )?;
        let pump_pin = esp_idf_hal::gpio::Pin::pin(&pins.gpio5);
        let pulses = LedcDriver::new(peripherals.ledc.channel0, &timer, pins.gpio5)?;

        // Tank on GPIO1, leak on GPIO0: each contact closes to ground when safe,
        // so a broken wire reads high. Any high sample out of five is unsafe.
        // The light pins (GPIO10, GPIO4) are built once the provisioning is
        // read: as lights at zero duty, or as the camera's SPI bus with GPIO9
        // (MISO, BOOT button pull-up) and GPIO8 (CS, held high) - ADR-031 §2.
        // Until then their external pull-downs keep the DFR0457s off.
        let outputs = crate::board::common::outputs(
            peripherals.ledc.timer1,
            peripherals.ledc.channel1,
            peripherals.ledc.channel2,
            [
                pins.gpio10.degrade_input_output(),
                pins.gpio4.degrade_input_output(),
            ],
            Some(crate::board::common::CameraPins {
                spi2: peripherals.spi2,
                extra: [
                    pins.gpio9.degrade_input_output(),
                    pins.gpio8.degrade_input_output(),
                ],
                // sck GPIO4 (light 2), mosi GPIO10 (light 1), miso GPIO9, cs GPIO8.
                map: [1, 0, 2, 3],
                // GPIO8 is also the on-board RGB LED.
                status_led: Some(1),
            }),
        );
        let tank = PinDriver::input(pins.gpio1, Pull::Up)?;
        let leak = PinDriver::input(pins.gpio0, Pull::Up)?;
        let contacts: std::rc::Rc<dyn Fn() -> Contacts> = std::rc::Rc::new(move || {
            rhizo_node_app::inputs::CONTACT_SENSE.apply(Contacts {
                tank_closed: (0..5).all(|_| tank.is_low()),
                leak_closed: (0..5).all(|_| leak.is_low()),
                // No pin left for a high-level switch on this board.
                tank_high_closed: false,
            })
        });
        let pump = ServoPump::new(pulses, pump_pin, timer, contacts.clone())?;
        log::info!("pump on GPIO5: DFR0523 servo pulses, stopped and disarmed");

        let sensor_rail = GpioRail::new(
            PinDriver::output(pins.gpio6)?,
            SENSOR_RAIL_ACTIVE_HIGH,
            SENSOR_RAIL_GPIO,
        )?;
        let rs485_rail = GpioRail::new(
            PinDriver::output(pins.gpio7)?,
            RS485_RAIL_ACTIVE_HIGH,
            RS485_RAIL_GPIO,
        )?;

        let soil_bus: super::SoilBusFactory = Box::new(move || {
            use esp_idf_hal::{
                gpio::AnyIOPin,
                uart::{
                    config::{Config, DataBits, StopBits},
                    UartDriver,
                },
                units::Hertz,
            };
            // Existing board allocation, NOT evidence of verified physical wiring.
            let uart = UartDriver::new(
                peripherals.uart1,
                pins.gpio18,
                pins.gpio19,
                None::<AnyIOPin>,
                None::<AnyIOPin>,
                &Config::default()
                    .baudrate(Hertz(9600))
                    .data_bits(DataBits::DataBits8)
                    .parity_none()
                    .stop_bits(StopBits::STOP1),
            )?;
            Ok(crate::hal::soil_bus::exchange(uart))
        });
        // SDA GPIO3, SCL GPIO2, as allocated in the pin plan above.
        let i2c = crate::board::common::i2c(
            peripherals.i2c0,
            pins.gpio3.degrade_input_output(),
            pins.gpio2.degrade_input_output(),
        );
        Ok(Board {
            contacts,
            soil_bus: Some(soil_bus),
            i2c: Some(i2c),
            outputs,
            pump,
            sensor_rail: Some(sensor_rail),
            rs485_rail: Some(rs485_rail),
            modem,
        })
    }
}
