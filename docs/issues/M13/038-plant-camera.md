# Issue M13-038 - Plant camera providers

> **Execution scope, 2026-12-23:** **DONE for the prototype** for the simulated and local snapshot providers; USB and camera Node designed. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 180](../../prd/180-plant-camera-and-vision.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** PRD 132 photos

## Acceptance criteria

- [x] `cameras` and `camera_plants`; providers simulated, http_snapshot, esp32_s3; usb and camera_node refused with 501 (`api::cameras` tests).
- [x] Only local http/https addresses, no password in the address; a secret only by name from the environment.
- [x] Picture on demand, check, daily picture at a set time (once, within six hours), latest picture per plant; each plant's region is cut out and re-encoded without metadata.
- [x] Camera pictures never queued for the Cloud (test).
- [ ] The XIAO ESP32-S3 Sense as a universal Node with its camera as a Component (ADR-029 §8a): board profile, pin plan, camera driver, capture outside doses; a separate task, specified in PRD 200 as M13-046 to M13-055.
- [ ] The ESP32-S3 profile hands up its I2C bus (`board_isolation.rs`), so SEN0575 and the other I2C sensors run on it unchanged; its image builds with `provision rain on`, and the gauge sits on an always-on 3V3 pin.
- [ ] USB capture on a Linux Hub; camera Node over MQTT TLS before use outside the bench.
