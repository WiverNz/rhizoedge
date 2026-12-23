# Issue M13-048 - Camera drivers: SPI frame memory and DVP

> **Execution scope, 2026-12-23:** **SPI DONE 2026-12-23** (Mega); Mini capture and DVP blocked. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-06, F-200-07, F-200-08) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046 for DVP

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] Generic `CameraBackend` and `CameraService` in `node-app/src/camera.rs`; `PowerControl` says what sleeping achieves
- [x] Arducam Mega backend from the MIT library's register facts (no code copied): identify, JPEG, sizes, quality, 180° rotation, standby, chunked burst
- [x] Arducam Mini 2MP Plus: ArduChip FIFO protocol, OV2640 ID check, rewind for a hash
- [ ] Mini capture: a licence-clean OV2640 register set (the ArduCAM tables are LGPL-2.1), checked on the module
- [x] Timeouts, back-off, disable after six failures, non-JPEG refused, host tests against fake buses
- [x] Feature `spi-camera` on ESP32-C3/C6 (size-optimised with LTO: C3 17.1 %, FireBeetle C6 14.9 % free)
- [ ] DVP backend on esp32-camera (mapping in `esp32-node/src/hal/dvp_camera.rs`), with M13-046
- [x] No microphone code; mic pins in no group
- [ ] Each model checked on a real camera (M13-054, M13-055)
