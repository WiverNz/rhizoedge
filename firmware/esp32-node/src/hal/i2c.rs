//! The board's I2C bus for the SHT45, VEML7700 and INA260 drivers.
//!
//! Constructed only when a sensor on it is provisioned, so an unused board
//! leaves its pins untouched. Every transaction has a bounded timeout.

use esp_idf_hal::delay::{FreeRtos, TickType};
use esp_idf_hal::i2c::I2cDriver;
use rhizo_node_app::ports::{I2cBus, SensorError};

/// Longest a transaction may take.
const TIMEOUT_MS: u64 = 50;

/// An ESP-IDF I2C master as a [`I2cBus`].
pub struct EspI2c(pub I2cDriver<'static>);

fn ticks() -> u32 {
    TickType::new_millis(TIMEOUT_MS).ticks()
}

impl I2cBus for EspI2c {
    fn write(&mut self, address: u8, bytes: &[u8]) -> Result<(), SensorError> {
        self.0
            .write(address, bytes, ticks())
            .map_err(|_| SensorError::ReadFailed)
    }
    fn write_read(&mut self, address: u8, bytes: &[u8], out: &mut [u8]) -> Result<(), SensorError> {
        self.0
            .write_read(address, bytes, out, ticks())
            .map_err(|_| SensorError::ReadFailed)
    }
    fn read(&mut self, address: u8, out: &mut [u8]) -> Result<(), SensorError> {
        self.0
            .read(address, out, ticks())
            .map_err(|_| SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, ms: u32) {
        FreeRtos::delay_ms(ms);
    }
}
