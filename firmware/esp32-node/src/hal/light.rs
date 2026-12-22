//! A light channel: a DFR0457 driven by LEDC PWM.
//!
//! The DFR0457 switches its load on while its control input is high and
//! accepts PWM up to 1 kHz (DFRobot wiki). [`PWM_HZ`] stays well inside that
//! and inside the 100 Hz-3 kHz range listed for the COP20FS in the Bench
//! Wiring catalog, which must be confirmed on the bench before dimming is
//! enabled. Each channel starts at zero duty, and its pin needs an external
//! pull-down so it is off before this code runs.

use std::rc::Rc;

use esp_idf_hal::ledc::{LedcDriver, LedcTimerDriver, LowSpeed};
use rhizo_node_app::ports::{LightOutput, PumpError};

/// PWM frequency of every light channel.
pub const PWM_HZ: u32 = 500;

/// One PWM light output. Holds its timer so PWM keeps running.
pub struct PwmLight {
    driver: LedcDriver<'static>,
    _timer: Rc<LedcTimerDriver<'static, LowSpeed>>,
}

impl PwmLight {
    /// Takes a channel already at zero duty and keeps it off.
    ///
    /// # Errors
    /// If the duty cannot be set.
    pub fn new(
        mut driver: LedcDriver<'static>,
        timer: Rc<LedcTimerDriver<'static, LowSpeed>>,
    ) -> Result<Self, esp_idf_sys::EspError> {
        driver.set_duty(0)?;
        Ok(Self {
            driver,
            _timer: timer,
        })
    }
}

impl LightOutput for PwmLight {
    fn set_permille(&mut self, permille: u16) -> Result<(), PumpError> {
        let max = self.driver.get_max_duty();
        let duty = (u64::from(max) * u64::from(permille.min(1000)) / 1000) as u32;
        self.driver
            .set_duty(duty)
            .map_err(|_| PumpError::DriveFailed)
    }
    fn off(&mut self) {
        let _ = self.driver.set_duty(0);
    }
}
