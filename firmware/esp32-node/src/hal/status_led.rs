//! The board's addressable RGB status LED (docs/hardware/status-led.md).
//!
//! On the ESP32-C3-DevKitM-1 it is a WS2812-type LED on GPIO8, a strapping
//! pin, and the same pin is the SPI camera's chip select: the board's
//! outputs factory hands it here only when no camera claims it.
//!
//! What it shows is decided by the shared [`Indicator`]; a thread of its own
//! moves the answer to the LED over the RMT peripheral, every 25 ms and only
//! on a change, so nothing else ever waits for it. An RGB LED of this kind
//! keeps its colour as long as it has power, deep sleep included: before a
//! sleep [`sleeping`] writes black at once, from the caller's thread.

use std::sync::Mutex;
use std::time::Duration;

use esp_idf_hal::gpio::AnyIOPin;
use esp_idf_hal::rmt::config::{TransmitConfig, TxChannelConfig};
use esp_idf_hal::rmt::encoder::CopyEncoder;
use esp_idf_hal::rmt::{PinState, Symbol, TxChannelDriver};
use esp_idf_hal::units::Hertz;
use rhizo_node_app::indicator::{Event, Health, Indicator, IndicatorConfig};

/// 0.1 us per tick.
const RESOLUTION: Hertz = Hertz(10_000_000);
const TICK: Duration = Duration::from_millis(25);

struct Led {
    tx: TxChannelDriver<'static>,
    zero: Symbol,
    one: Symbol,
    reset: Symbol,
}

impl Led {
    fn new(pin: AnyIOPin<'static>) -> Result<Self, esp_idf_sys::EspError> {
        let tx = TxChannelDriver::new(
            pin,
            &TxChannelConfig {
                resolution: RESOLUTION,
                ..Default::default()
            },
        )?;
        let symbol = |high_ns, low_ns| {
            Symbol::new_with(
                RESOLUTION,
                PinState::High,
                Duration::from_nanos(high_ns),
                PinState::Low,
                Duration::from_nanos(low_ns),
            )
        };
        Ok(Self {
            tx,
            // WS2812 timing: 0 is 0.35 us high, 1 is 0.7 us high.
            zero: symbol(350, 800)?,
            one: symbol(700, 600)?,
            reset: Symbol::new_half_split(
                RESOLUTION,
                PinState::Low,
                PinState::Low,
                Duration::from_micros(300),
            )?,
        })
    }

    /// One colour, in the LED's green, red, blue order.
    fn write(&mut self, (r, g, b): (u8, u8, u8)) -> Result<(), esp_idf_sys::EspError> {
        let mut symbols = Vec::with_capacity(25);
        for byte in [g, r, b] {
            for bit in (0..8).rev() {
                symbols.push(if byte & (1 << bit) != 0 {
                    self.one
                } else {
                    self.zero
                });
            }
        }
        symbols.push(self.reset);
        self.tx
            .send_and_wait(CopyEncoder::new()?, &symbols, &TransmitConfig::default())
    }
}

static STATE: Mutex<Option<Indicator>> = Mutex::new(None);
static LED: Mutex<Option<Led>> = Mutex::new(None);

fn now() -> u64 {
    crate::hal::clock::monotonic_ms()
}

fn with(f: impl FnOnce(&mut Indicator, u64)) {
    if let Ok(mut state) = STATE.lock() {
        if let Some(indicator) = state.as_mut() {
            f(indicator, now());
        }
    }
}

/// Takes the LED pin and starts its thread. A failure leaves the LED dark
/// and logs it; nothing else depends on it.
pub fn start(pin: AnyIOPin<'static>, config: IndicatorConfig) {
    let led = match Led::new(pin) {
        Ok(mut led) => {
            let _ = led.write((0, 0, 0));
            led
        }
        Err(error) => {
            log::warn!("status LED unavailable: {error}");
            return;
        }
    };
    if let (Ok(mut state), Ok(mut slot)) = (STATE.lock(), LED.lock()) {
        *state = Some(Indicator::new(config, now()));
        *slot = Some(led);
    }
    let spawned = std::thread::Builder::new()
        .name("status-led".into())
        .stack_size(3 * 1024)
        .spawn(run);
    if let Err(error) = spawned {
        log::warn!("status LED thread not started: {error}");
    }
}

fn run() {
    let mut last: Option<(u8, u8, u8)> = None;
    loop {
        let rgb = STATE.lock().ok().and_then(|mut s| {
            s.as_mut().map(|i| {
                let brightness = i.config().brightness;
                i.poll(now()).rgb(brightness)
            })
        });
        if let Some(rgb) = rgb.filter(|c| last != Some(*c)) {
            if let Ok(mut led) = LED.lock() {
                if led.as_mut().is_some_and(|l| l.write(rgb).is_ok()) {
                    last = Some(rgb);
                }
            }
        }
        std::thread::sleep(TICK);
    }
}

/// The LED runs (its pin was free and the driver started).
#[must_use]
pub fn running() -> bool {
    LED.lock().is_ok_and(|l| l.is_some())
}

/// Initialisation complete, the first time Wi-Fi is up.
pub fn ready_once() {
    static SHOWN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
    if !SHOWN.swap(true, std::sync::atomic::Ordering::Relaxed) {
        event(Event::Ready);
    }
}

/// Something happened once.
pub fn event(event: Event) {
    with(|i, now| i.event(event, now));
}

/// The loop's newest snapshot.
pub fn health(health: Health) {
    with(|i, now| i.health(health, now));
}

/// A dose starts (`true`) or ends: steady while it runs. The loop's next
/// snapshot decides again after it.
pub fn dose(running: bool) {
    with(|i, now| {
        i.health(
            Health {
                connected: true,
                pump_active: running,
                ..Health::default()
            },
            now,
        );
    });
}

/// Flash so a person finds the board.
pub fn identify() {
    with(|i, now| i.identify(now));
}

/// Dark now, written at once: the LED would otherwise keep its colour
/// through the sleep.
pub fn sleeping() {
    with(|i, _| i.sleeping());
    if let Ok(mut led) = LED.lock() {
        if let Some(led) = led.as_mut() {
            let _ = led.write((0, 0, 0));
        }
    }
}
