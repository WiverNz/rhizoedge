# Issue M13-046 - ESP32-S3 chip and Xtensa toolchain

> **Execution scope, 2026-12-23:** **BLOCKED** on the Xtensa compiler; prepared. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-01, F-200-02, F-200-24) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** none

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

**Blocker (2026-12-23, rechecked 2026-12-25 after the MSRV moved to 1.101.0):** the ESP32-S3 needs the Xtensa Rust toolchain. The newest release, `v1.100.0.0` (esp-rs/rust-build, 2026-11-10), is below the project MSRV 1.101.0 declared by the root workspace and `firmware/node-app`, which every image links. The MSRV is not lowered, `--ignore-rust-version` is not used and the RISC-V nightly pin is unchanged. Unblocked by an Xtensa release at or above 1.101.0; then start with a minimal ESP32-S3 build.

## Acceptance criteria

- [x] `build.rs` knows `esp32s3` with `xtensa-esp32s3-espidf`; every S3 profile is reserved with the blocker message
- [ ] Xtensa `esp` toolchain pinned at or above MSRV 1.101.0 and used by `scripts/firmware/esp-flash.py` for S3 profiles
- [x] `sdkconfig.defaults.esp32s3` prepared (octal PSRAM, USB Serial/JTAG console, partition table)
- [x] `partitions-8mb.csv` (2 x 3.5 MB) and `partitions-16mb.csv` (2 x 6 MB, spare 3.7 MB) prepared, documented before any flash
- [x] ADR-007 amended
- [ ] A minimal ESP32-S3 image builds; then `check.py` and CI lines per S3 profile
- [x] ESP32-C3 image size compared: 10.8 % free before, 9.6 % after this work without the camera

## Rust 1.101.0 status (2026-12-26)

**Still blocked (rechecked 2026-12-26: newest release `v1.100.0.0`).** The project MSRV is 1.101.0 since commit 748d2ef. The newest
Xtensa release is still `v1.100.0.0` (esp-rs/rust-build, 2026-11-10; checked
2026-12-26), below the MSRV. Selecting an S3 profile fails with the blocker
message in `firmware/esp32-node/src/board/mod.rs`, which was updated to the
new MSRV. The RISC-V images are not affected: ESP32-C3 and ESP32-C6 build and
pass Clippy on `nightly-2026-10-19` (2026-12-25), and the C3 runs on the bench
(see M9-001).

Conditions for lifting the restriction:

- [ ] An esp-rs/rust-build Xtensa release at or above 1.101.0 is published.
- [ ] It is pinned and used by `scripts/firmware/esp-flash.py` for S3 profiles (the open
      criterion above).
- [ ] A minimal `xtensa-esp32s3-espidf` image builds with `--locked`, without
      lowering the MSRV and without `--ignore-rust-version`.
- [ ] The `compile_error!` for the S3 profiles is removed, then the S3 lines in
      `check.py` and CI are added (the open criterion above).
