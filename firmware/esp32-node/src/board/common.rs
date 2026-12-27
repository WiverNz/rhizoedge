//! Construction shared by the ESP32-C6 board profiles.
//!
//! A profile names its pins and calls [`assemble`]; everything else is the same
//! on every board. The order is the safety order: the pump's pulse output
//! first (zero duty, then the stop pulse), then the light outputs at zero duty,
//! then the contact inputs. UART and I2C are deferred until a provisioned
//! sensor needs them, so an unused bus leaves its pins untouched.
//!
//! Pin numbers live only in the profiles. Nothing here names one.

use std::rc::Rc;

use esp_idf_hal::gpio::{AnyIOPin, AnyInputPin, AnyOutputPin, PinDriver, Pull};
use esp_idf_hal::i2c::{I2cDriver, I2C0};
use esp_idf_hal::ledc::{
    config::TimerConfig, LedcDriver, LedcTimerDriver, Resolution, CHANNEL0, CHANNEL1, CHANNEL2,
    TIMER0, TIMER1,
};
use esp_idf_hal::spi::SPI2;
use esp_idf_hal::uart::UART1;
use esp_idf_hal::units::FromValueType;
use rhizo_node_app::inputs::{Contacts, CONTACT_SENSE};
use rhizo_node_app::ports::LightOutput;

use crate::board::{I2cFactory, OutputUse, Outputs, OutputsFactory, SoilBusFactory};
use crate::hal::light::{PwmLight, PWM_HZ};
use crate::hal::pump::{ServoPump, SwitchedSupply, PULSE_HZ};

/// The pins a profile hands to [`assemble`].
pub struct PinPlan {
    /// DFR0523 servo-pulse output. Needs an external pull-down.
    pub pump: AnyOutputPin<'static>,
    /// DFR0457 PWM outputs, channel 1 and 2. Each needs an external pull-down.
    pub lights: [AnyIOPin<'static>; 2],
    /// The camera group, on a board whose table offers one.
    pub camera: Option<CameraPins>,
    /// Reservoir minimum contact, closed to ground when safe.
    pub tank: AnyInputPin<'static>,
    /// Leak contact, closed to ground when dry.
    pub leak: AnyInputPin<'static>,
    /// Reservoir high-level contact, where the board has a pin for it.
    pub tank_high: Option<AnyInputPin<'static>>,
    /// UART1 TX to the DFR0845's T.
    pub uart_tx: AnyOutputPin<'static>,
    /// UART1 RX from the DFR0845's R.
    pub uart_rx: AnyInputPin<'static>,
    /// I2C data.
    pub sda: AnyIOPin<'static>,
    /// I2C clock.
    pub scl: AnyIOPin<'static>,
}

#[cfg_attr(not(feature = "spi-camera"), allow(dead_code))]
/// The two pins a camera adds to the light pins, and which role each light pin
/// takes. Roles follow the board's resource table.
pub struct CameraPins {
    /// SPI host.
    pub spi2: SPI2<'static>,
    /// Extra pins, in the order the board's `map` expects.
    pub extra: [AnyIOPin<'static>; 2],
    /// Orders `[light1, light2, extra0, extra1]` as `[sck, mosi, miso, cs]`.
    pub map: [usize; 4],
    /// The index in `extra` of a pin that is also the board's status LED.
    pub status_led: Option<usize>,
}

/// The status LED pin of a camera group the camera does not claim.
fn spare_led(camera: Option<CameraPins>) -> Option<AnyIOPin<'static>> {
    let camera = camera?;
    let index = camera.status_led?;
    camera.extra.into_iter().nth(index)
}

/// The peripherals [`assemble`] consumes.
pub struct Units {
    pub timer0: TIMER0<'static>,
    pub channel0: CHANNEL0<'static>,
    pub timer1: TIMER1<'static>,
    pub channel1: CHANNEL1<'static>,
    pub channel2: CHANNEL2<'static>,
    pub uart1: UART1<'static>,
    pub i2c0: I2C0<'static>,
}

/// Everything a C6 profile hands up, apart from the radio.
pub struct Assembled {
    pub pump: ServoPump,
    pub outputs: OutputsFactory,
    pub contacts: Rc<dyn Fn() -> Contacts>,
    pub soil_bus: SoilBusFactory,
    pub i2c: I2cFactory,
}

/// Builds the light outputs, both at zero duty.
///
/// # Errors
/// If a channel or the timer cannot be claimed.
pub fn lights(
    timer1: TIMER1<'static>,
    channel1: CHANNEL1<'static>,
    channel2: CHANNEL2<'static>,
    pins: [AnyIOPin<'static>; 2],
) -> Result<Vec<Box<dyn LightOutput>>, esp_idf_sys::EspError> {
    let timer = Rc::new(LedcTimerDriver::new(
        timer1,
        &TimerConfig::default()
            .frequency(PWM_HZ.Hz())
            .resolution(Resolution::Bits10),
    )?);
    let [first, second] = pins;
    let one = LedcDriver::new(channel1, timer.as_ref(), first)?;
    let two = LedcDriver::new(channel2, timer.as_ref(), second)?;
    Ok(vec![
        Box::new(PwmLight::new(one, timer.clone())?),
        Box::new(PwmLight::new(two, timer)?),
    ])
}

/// The camera's SPI device from four pins in `[sck, mosi, miso, cs]` order.
///
/// # Errors
/// If the SPI host or a pin cannot be claimed.
#[cfg(feature = "spi-camera")]
pub fn camera_spi(
    spi2: SPI2<'static>,
    [sck, mosi, miso, cs]: [AnyIOPin<'static>; 4],
) -> Result<Box<dyn rhizo_node_app::camera::arducam::SpiBus + Send>, esp_idf_sys::EspError> {
    use esp_idf_hal::spi::{config, SpiDeviceDriver};
    let device = SpiDeviceDriver::new_single(
        spi2,
        sck,
        mosi,
        Some(miso),
        None::<AnyIOPin<'static>>,
        &config::DriverConfig::new(),
        &config::Config::new()
            .baudrate(crate::hal::spi_camera::CAMERA_SPI_HZ.Hz())
            .data_mode(esp_idf_hal::spi::config::MODE_0),
    )?;
    Ok(Box::new(crate::hal::spi_camera::EspCameraSpi::new(
        device, cs,
    )?))
}

/// The deferred light pins: lights, or the camera where the board offers one.
pub fn outputs(
    timer1: TIMER1<'static>,
    channel1: CHANNEL1<'static>,
    channel2: CHANNEL2<'static>,
    pins: [AnyIOPin<'static>; 2],
    camera: Option<CameraPins>,
) -> OutputsFactory {
    Box::new(move |use_| match (use_, camera) {
        #[cfg(feature = "spi-camera")]
        (OutputUse::Camera, Some(cam)) => {
            let [l1, l2] = pins;
            let [e0, e1] = cam.extra;
            let mut all = [Some(l1), Some(l2), Some(e0), Some(e1)];
            let mut take = |i: usize| all[i].take();
            let (Some(sck), Some(mosi), Some(miso), Some(cs)) = (
                take(cam.map[0]),
                take(cam.map[1]),
                take(cam.map[2]),
                take(cam.map[3]),
            ) else {
                return Ok(Outputs {
                    lights: Vec::new(),
                    camera: None,
                    pump_switch: None,
                    status_led: None,
                });
            };
            Ok(Outputs {
                lights: Vec::new(),
                camera: Some(camera_spi(cam.spi2, [sck, mosi, miso, cs])?),
                pump_switch: None,
                status_led: None,
            })
        }
        (OutputUse::PumpSwitch, cam) => {
            // Light 1 as usual; the light 2 pin drives the DFR0457 enable of
            // the pump supply, low from here on. Channel 2 stays unused.
            let [first, second] = pins;
            let gpio = esp_idf_hal::gpio::Pin::pin(&second);
            let switch = SwitchedSupply::new(PinDriver::output(second)?, gpio)?;
            let timer = Rc::new(LedcTimerDriver::new(
                timer1,
                &TimerConfig::default()
                    .frequency(PWM_HZ.Hz())
                    .resolution(Resolution::Bits10),
            )?);
            let one = LedcDriver::new(channel1, timer.as_ref(), first)?;
            let _unused = channel2;
            Ok(Outputs {
                lights: vec![Box::new(PwmLight::new(one, timer)?)],
                #[cfg(feature = "spi-camera")]
                camera: None,
                pump_switch: Some(switch),
                status_led: spare_led(cam),
            })
        }
        (_, cam) => Ok(Outputs {
            lights: lights(timer1, channel1, channel2, pins)?,
            #[cfg(feature = "spi-camera")]
            camera: None,
            pump_switch: None,
            status_led: spare_led(cam),
        }),
    })
}

/// Debounced contacts with the provisioned inversion applied.
///
/// # Errors
/// If an input cannot be claimed.
pub fn contacts(
    tank: AnyInputPin<'static>,
    leak: AnyInputPin<'static>,
    tank_high: Option<AnyInputPin<'static>>,
) -> Result<Rc<dyn Fn() -> Contacts>, esp_idf_sys::EspError> {
    // Pulled up, so a broken wire reads open: unsafe for tank and leak.
    let tank = PinDriver::input(tank, Pull::Up)?;
    let leak = PinDriver::input(leak, Pull::Up)?;
    let high = tank_high
        .map(|p| PinDriver::input(p, Pull::Up))
        .transpose()?;
    Ok(Rc::new(move || {
        CONTACT_SENSE.apply(Contacts {
            tank_closed: (0..5).all(|_| tank.is_low()),
            leak_closed: (0..5).all(|_| leak.is_low()),
            tank_high_closed: high.as_ref().is_some_and(|h| (0..5).all(|_| h.is_low())),
        })
    }))
}

/// Deferred UART1 at 9600 8N1 for the DFR0845.
pub fn soil_bus(
    uart1: UART1<'static>,
    tx: AnyOutputPin<'static>,
    rx: AnyInputPin<'static>,
) -> SoilBusFactory {
    Box::new(move || {
        use esp_idf_hal::uart::{
            config::{Config, DataBits, StopBits},
            UartDriver,
        };
        let uart = UartDriver::new(
            uart1,
            tx,
            rx,
            None::<AnyIOPin>,
            None::<AnyIOPin>,
            &Config::default()
                .baudrate(esp_idf_hal::units::Hertz(9600))
                .data_bits(DataBits::DataBits8)
                .parity_none()
                .stop_bits(StopBits::STOP1),
        )?;
        Ok(crate::hal::soil_bus::exchange(uart))
    })
}

/// Deferred I2C0 at 100 kHz.
pub fn i2c(i2c0: I2C0<'static>, sda: AnyIOPin<'static>, scl: AnyIOPin<'static>) -> I2cFactory {
    Box::new(move || {
        let config = esp_idf_hal::i2c::config::Config::new().baudrate(100.kHz().into());
        let driver = I2cDriver::new(i2c0, sda, scl, &config)?;
        Ok(Box::new(crate::hal::i2c::EspI2c(driver)) as Box<dyn rhizo_node_app::ports::I2cBus>)
    })
}

/// Builds a C6 board in the safety order described above.
///
/// # Errors
/// If any peripheral cannot be claimed.
pub fn assemble(units: Units, pins: PinPlan) -> Result<Assembled, esp_idf_sys::EspError> {
    let timer = LedcTimerDriver::new(
        units.timer0,
        &TimerConfig::default()
            .frequency(PULSE_HZ.Hz())
            .resolution(Resolution::Bits14),
    )?;
    let pump_pin = esp_idf_hal::gpio::Pin::pin(&pins.pump);
    let pulses = LedcDriver::new(units.channel0, &timer, pins.pump)?;
    let outputs = outputs(
        units.timer1,
        units.channel1,
        units.channel2,
        pins.lights,
        pins.camera,
    );
    let contacts = contacts(pins.tank, pins.leak, pins.tank_high)?;
    let pump = ServoPump::new(pulses, pump_pin, timer, contacts.clone())?;
    Ok(Assembled {
        pump,
        outputs,
        contacts,
        soil_bus: soil_bus(units.uart1, pins.uart_tx, pins.uart_rx),
        i2c: i2c(units.i2c0, pins.sda, pins.scl),
    })
}
