# Issue M13-046 - ESP32-S3 chip and Xtensa toolchain

> **Execution scope, 2026-12-23:** **BLOCKED** on the Xtensa compiler; prepared. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-01, F-200-02, F-200-24) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** none

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

**Blocker (2026-12-23, rechecked 2026-12-25 after the MSRV moved to 1.101.0):** the ESP32-S3 needs the Xtensa Rust toolchain. The newest release, `v1.100.0.0` (esp-rs/rust-build, 2026-11-10), is below the project MSRV 1.101.0 declared by the root workspace and `firmware/node-app`, which every image links. The MSRV is not lowered, `--ignore-rust-version` is not used and the RISC-V nightly pin is unchanged. Unblocked by an Xtensa release at or above 1.101.0; then start with a minimal ESP32-S3 build.

## Acceptance criteria

- [x] `build.rs` knows `esp32s3` with `xtensa-esp32s3-espidf`; every S3 profile is reserved with the blocker message
- [ ] Xtensa `esp` toolchain pinned at or above MSRV 1.101.0 and used by `scripts/esp-flash.py` for S3 profiles
- [x] `sdkconfig.defaults.esp32s3` prepared (octal PSRAM, USB Serial/JTAG console, partition table)
- [x] `partitions-8mb.csv` (2 x 3.5 MB) and `partitions-16mb.csv` (2 x 6 MB, spare 3.7 MB) prepared, documented before any flash
- [x] ADR-007 amended
- [ ] A minimal ESP32-S3 image builds; then `check.py` and CI lines per S3 profile
- [x] ESP32-C3 image size compared: 10.8 % free before, 9.6 % after this work without the camera
