# Issue M13-047 - Board profiles and the resource allocator

> **Execution scope, 2026-12-23:** **Allocator DONE 2026-12-23**; S3 profiles prepared, blocked with M13-046. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-03, F-200-04, F-200-05) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046 (S3 profiles only)

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] `firmware/node-app/src/resources.rs`: groups, claims, alternative groups, I2C address checks; pump shared with nothing
- [x] Tables for 8 boards next to their profiles, host-tested (`tests/board_resources.rs`), including the five example configurations
- [x] `provision` refuses a conflict naming both claimants (ESP32 and Pico consoles); boot re-checks, drops the camera first, then the optional set
- [x] Light pins built after the provisioning is read (lights or camera bus) on the ESP32 boards; pump first, unchanged
- [x] DFR0975 recalculated: no configuration has SD, RS485 and every contact; XIAO Sense SD refuses leak and high-level contacts
- [x] S3 profile sources `board/xiao_esp32s3.rs`, `board/firebeetle2_esp32s3.rs` (not compiled)
- [ ] S3 images build and all drivers link (M13-046)
- [ ] Pin plans confirmed on delivered boards (M13-054, M13-055)
- [ ] Bench Wiring parts and diagrams: drawn separately in the Bench Wiring repository
