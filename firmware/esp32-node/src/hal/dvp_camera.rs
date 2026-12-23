//! A parallel (DVP) camera through Espressif's `esp32-camera` component, as a
//! `rhizo_node_app::camera::CameraBackend` (PRD 200, ADR-031 §4).
//!
//! **PREPARED, NOT COMPILED.** ESP32-S3 only; blocked with the ESP32-S3 itself
//! (M13-046). Not declared in `hal/mod.rs` yet. When the compiler exists:
//!
//! - `Cargo.toml`: `[[package.metadata.esp-idf-sys.extra_components]]` with
//!   `remote_component = { name = "espressif/esp32-camera", version = "2.2.0" }`
//!   and `bindings_header = "src/hal/camera_bindings.h"`, the header guarded by
//!   `#if defined(ESP_IDF_COMP_ESPRESSIF__ESP32_CAMERA_ENABLED)`, so the extra
//!   component is linked only into images with the `camera` feature.
//! - The mapping below. Each call is a C function that can block; the camera
//!   task is its own FreeRTOS task, and an overrun marks the camera disabled
//!   instead of waiting (ADR-031 §5): a stuck C call is never cancelled, only
//!   abandoned with its frame buffer.
//!
//! | `CameraBackend` | esp32-camera |
//! |---|---|
//! | `identify` | `esp_camera_init` (PSRAM frame buffer, `CAMERA_GRAB_LATEST`, XCLK 20 MHz on LEDC timer 2 / channel 3, `fb_count` 1), `esp_camera_sensor_get()->id.PID`: OV2640 0x26, OV3660 0x3660, OV5640 0x5640, GC2145 0x2145 |
//! | `configure` | `sensor->set_framesize`, `set_quality`, `set_vflip`, `set_hmirror`, `set_whitebal`, `set_exposure_ctrl`; GC2145 in RGB565 at HD |
//! | `trigger` + `done` | `esp_camera_fb_get` on the camera task; `done` returns the length once it returned |
//! | `rewind` / `read` | the frame buffer stays in PSRAM until `esp_camera_fb_return`; reads copy chunks out of it, so it can be read twice. GC2145: `frame2jpg` into a PSRAM buffer first |
//! | `sleep` | `esp_camera_fb_return`, `esp_camera_deinit`; on the DFR0975 V1.1 the AXP313A camera rails off. Deinit alone does not make the sensor's current zero |
//! | `power_control` | `DriverOnly` on the XIAO Sense (no supply switch on a GPIO), `SupplySwitched` on the DFR0975 V1.1 |
