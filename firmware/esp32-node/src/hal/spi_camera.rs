//! The SPI bus of a frame-memory camera module (PRD 200): an ESP-IDF SPI
//! master with a chip select the driver controls, so a chunked burst can
//! release the bus between chunks.
//!
//! Built only when a camera is provisioned and the allocator gave it its
//! pins. The bus belongs to the camera alone; no safety input shares it.

use esp_idf_hal::delay::FreeRtos;
use esp_idf_hal::gpio::{AnyIOPin, Output, PinDriver};
use esp_idf_hal::spi::{SpiDeviceDriver, SpiDriver};
use rhizo_node_app::camera::arducam::SpiBus;
use rhizo_node_app::ports::SensorError;

/// Camera SPI clock. The Arducam Mega and Mini both take 4 MHz.
pub const CAMERA_SPI_HZ: u32 = 4_000_000;

/// The camera's SPI device and its chip select.
pub struct EspCameraSpi {
    device: SpiDeviceDriver<'static, SpiDriver<'static>>,
    cs: PinDriver<'static, Output>,
}

// SAFETY: the SPI device handle and the CS pin are moved into the camera
// thread once and used only there; nothing else holds or touches them.
unsafe impl Send for EspCameraSpi {}

impl EspCameraSpi {
    /// Wraps a device without hardware chip select and a CS pin, left high.
    ///
    /// # Errors
    /// If the CS pin cannot be driven.
    pub fn new(
        device: SpiDeviceDriver<'static, SpiDriver<'static>>,
        cs: AnyIOPin<'static>,
    ) -> Result<Self, esp_idf_sys::EspError> {
        let mut cs = PinDriver::output(cs)?;
        cs.set_high()?;
        Ok(Self { device, cs })
    }
}

impl SpiBus for EspCameraSpi {
    fn select(&mut self) {
        let _ = self.cs.set_low();
    }
    fn deselect(&mut self) {
        let _ = self.cs.set_high();
    }
    fn transfer(&mut self, buf: &mut [u8]) -> Result<(), SensorError> {
        self.device
            .transfer_in_place(buf)
            .map_err(|_| SensorError::ReadFailed)
    }
    fn delay_ms(&mut self, ms: u32) {
        FreeRtos::delay_ms(ms);
    }
}
