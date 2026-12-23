# Issue M13-047 - ESP32-S3 board profiles and the resource allocator

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-03, F-200-04, F-200-05) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Profiles `board-xiao-esp32s3`, `board-xiao-esp32s3-sense`, `board-firebeetle2-esp32s3` with the pin plans of the hardware analysis, chip guards, exclusivity checks and `available!` text
- [ ] Pump and light outputs driven off first, as on every board; every profile hands up I2C (`board_isolation.rs`)
- [ ] `firmware/node-app/src/resources.rs`: resource tables, claims for every existing Component, alternative groups (camera, SD, extra contacts), I2C and Modbus address checks, PSRAM and RAM budgets
- [ ] `provision` refuses a conflict naming both claimants; boot re-checks and disables the later Component, pump and lights off
- [ ] An absent Component claims nothing and leaves its pins at reset state; no warning for it
- [ ] Five example configurations (Minimal, Watering, Indoor, Outdoor, Full) as `docs/hardware/examples/*.provision`, each checked by a host test for every profile; the XIAO Sense refuses leak and high contacts together with SD
- [ ] Images build for the three profiles without `camera`; all existing drivers compile and link unchanged
- [ ] Bench Wiring parts and diagrams are drawn separately in the Bench Wiring repository; not part of this issue
- [ ] Pin plans confirmed on delivered boards (M13-054, M13-055)
