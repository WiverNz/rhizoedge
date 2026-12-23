# Issue M13-048 - Camera driver on esp32-camera

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-06, F-200-07, F-200-08) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046, M13-047

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Cargo feature `camera` links `espressif/esp32-camera` at an exact version through `esp-idf-sys` extra components, bindings header guarded by `ESP_IDF_COMP_ESPRESSIF__ESP32_CAMERA_ENABLED`; `compile_error!` without a camera group in the profile
- [ ] Sensor ID read after init; model `ov2640`, `ov3660`, `ov5640` or `gc2145` reported as detected; an unknown ID is a fault, not a guess
- [ ] JPEG capture; frame size, quality, vflip, hmirror, white balance, exposure where the sensor supports them; UXGA default, HD on the GC2145 with software JPEG
- [ ] Frame buffers in PSRAM; every `esp_camera_fb_get` matched by `esp_camera_fb_return`; deinit and power-down after each picture; XCLK on LEDC timer 2 channel 3
- [ ] Timeouts on init, capture and conversion; back-off; disabled after a compiled number of failures; diagnostics in status
- [ ] The microphone is never initialised and its pins never claimed
- [ ] Decision logic host-tested in `node-app` with a fake camera port; the HAL is thin
- [ ] Images with `camera` build for `board-xiao-esp32s3-sense` and `board-firebeetle2-esp32s3`
- [ ] Each model checked on a real camera (M13-054, M13-055)
