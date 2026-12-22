//! The DFR0523 peristaltic pump driver (M11-001, M11-002).
//!
//! The DFR0523 is not switched by a level. Its driver board takes servo pulses:
//! about 1500 µs means stop, shorter means forward. DFRobot's own library sends
//! them at 50 Hz and keeps sending the stop pulse while idle, so this does too.
//!
//! What the board does when the pulses are *missing* - before this code runs,
//! during a reset, with a broken wire - is not documented and must be measured
//! before motor power is connected.
//!
//! The pin arrives from the board profile. This file names none.

use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use esp_idf_hal::ledc::{LedcDriver, LedcTimerDriver, LowSpeed};
use esp_idf_svc::timer::{EspTaskTimerService, EspTimer};
use rhizo_node_app::inputs::Contacts;
use rhizo_node_app::ports::{Pump, PumpError};
use rhizo_node_app::pump_run::{drive, PumpArming, PumpOutput};

/// Pulse repetition, as DFRobot's library uses.
pub const PULSE_HZ: u32 = 50;
/// Middle of the documented 1400-1600 µs stop window.
const STOP_US: u32 = 1500;
/// Near full forward speed, inside the documented 500-1400 µs window.
const FORWARD_US: u32 = 600;
/// How late the main task may be before the independent guard takes over.
const GUARD_MARGIN_MS: u32 = 250;
/// Consecutive unsafe polls (10 ms each) that end a dose, so that one contact
/// bounce does not.
const UNSAFE_POLLS: u8 = 3;

/// Whether the pump may run. Disarmed at every boot; see [`PumpArming`].
pub static ARMING: PumpArming = PumpArming::new();

/// The duty that gives `pulse_us`; `max_duty` spans one whole period.
fn duty(max_duty: u32, pulse_us: u32) -> u32 {
    (u64::from(max_duty) * u64::from(pulse_us) * u64::from(PULSE_HZ) / 1_000_000) as u32
}

/// The pulse output alone.
struct ServoOutput {
    driver: LedcDriver<'static>,
    /// Where the pulses go, for holding the output low through deep sleep.
    pin: i32,
}

impl ServoOutput {
    fn pulse(&mut self, pulse_us: u32) -> Result<(), PumpError> {
        let value = duty(self.driver.get_max_duty(), pulse_us);
        self.driver
            .set_duty(value)
            .map_err(|_| PumpError::DriveFailed)
    }
}

impl PumpOutput for ServoOutput {
    fn forward(&mut self) -> Result<(), PumpError> {
        self.pulse(FORWARD_US)
    }
    fn stop(&mut self) -> Result<(), PumpError> {
        self.pulse(STOP_US)
    }
}

/// A DFR0523 on one servo-pulse output, with a run guard on another task.
pub struct ServoPump {
    output: ServoOutput,
    contacts: Rc<dyn Fn() -> Contacts>,
    /// Fires on the ESP timer task, which keeps running if the main task hangs.
    guard: EspTimer<'static>,
    faulted: Arc<AtomicBool>,
    _timer: LedcTimerDriver<'static, LowSpeed>,
}

impl ServoPump {
    /// Takes the pulse output and **commands a stop before returning**.
    ///
    /// # Errors
    ///
    /// If the output or the guard timer cannot be set up.
    pub fn new(
        driver: LedcDriver<'static>,
        pin: u8,
        timer: LedcTimerDriver<'static, LowSpeed>,
        contacts: Rc<dyn Fn() -> Contacts>,
    ) -> Result<Self, esp_idf_sys::EspError> {
        let mut output = ServoOutput {
            driver,
            pin: i32::from(pin),
        };
        // Released while the channel is still at zero duty, so the held low
        // level continues and no partial pulse can precede the first stop.
        // SAFETY: the pin belongs to the driver above; releasing an output that
        // is not held does nothing.
        esp_idf_sys::esp!(unsafe { esp_idf_sys::gpio_hold_dis(output.pin) })?;
        let stop = duty(output.driver.get_max_duty(), STOP_US);
        output.driver.set_duty(stop)?;

        let faulted = Arc::new(AtomicBool::new(false));
        let overrun = faulted.clone();
        let channel = output.driver.channel();
        let guard = EspTaskTimerService::new()?.timer(move || {
            // The main task should have stopped the pump already. Latch first:
            // whatever the output does next, nothing may start another run.
            overrun.store(true, Ordering::SeqCst);
            let mode = esp_idf_sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
            // SAFETY: duty updates on a channel configured above and never
            // released. A racing main-task update can only be the same stop.
            unsafe {
                esp_idf_sys::ledc_set_duty(mode, channel, stop);
                esp_idf_sys::ledc_update_duty(mode, channel);
            }
        })?;
        Ok(Self {
            output,
            contacts,
            guard,
            faulted,
            _timer: timer,
        })
    }
}

impl Pump for ServoPump {
    fn run_for(&mut self, ms: u32) -> Result<u32, PumpError> {
        if self.is_faulted() {
            return Err(PumpError::Faulted);
        }
        let hard = rhizo_mqtt_contract::safety::FIRMWARE_MAX_RUN_SECONDS * 1000;
        // No guard, no run.
        self.guard
            .after(Duration::from_millis(u64::from(
                ms.min(hard) + GUARD_MARGIN_MS,
            )))
            .map_err(|_| PumpError::DriveFailed)?;
        let contacts = self.contacts.clone();
        let faulted = self.faulted.clone();
        let mut unsafe_polls = 0u8;
        let outcome = drive(
            &mut self.output,
            ms,
            crate::hal::clock::monotonic_ms,
            esp_idf_hal::delay::FreeRtos::delay_ms,
            || {
                let now = contacts();
                unsafe_polls = if now.tank_closed && now.leak_closed {
                    0
                } else {
                    unsafe_polls.saturating_add(1)
                };
                ARMING.is_armed() && !faulted.load(Ordering::SeqCst) && unsafe_polls < UNSAFE_POLLS
            },
        );
        let _ = self.guard.cancel();
        if outcome.is_err() {
            self.faulted.store(true, Ordering::SeqCst);
        }
        // An overrun is a fault even if the output then obeyed.
        if self.is_faulted() {
            return Err(PumpError::Faulted);
        }
        outcome
    }

    fn off(&mut self) {
        if self.output.stop().is_err() {
            log::error!("the pump output would not accept a stop");
            self.faulted.store(true, Ordering::SeqCst);
        }
    }

    /// Stops the pulses and holds the output low. The LEDC peripheral loses
    /// power in deep sleep, which would leave the pin floating.
    fn park(&mut self) {
        self.off();
        let mode = esp_idf_sys::ledc_mode_t_LEDC_LOW_SPEED_MODE;
        // SAFETY: a channel and a pin this driver owns, on the main task, with
        // no dose running.
        let result = unsafe {
            esp_idf_sys::ledc_stop(mode, self.output.driver.channel(), 0);
            esp_idf_hal::delay::FreeRtos::delay_ms(1000 / PULSE_HZ + 1);
            esp_idf_sys::gpio_hold_en(self.output.pin)
        };
        if result != esp_idf_sys::ESP_OK {
            log::error!("the pump output could not be held for sleep ({result})");
        }
    }

    fn is_faulted(&self) -> bool {
        self.faulted.load(Ordering::SeqCst)
    }
}
