# Issue M13-046 - ESP32-S3 chip and Xtensa toolchain

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-01, F-200-02, F-200-24) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** none

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] `build.rs` accepts `MCU=esp32s3` with `xtensa-esp32s3-espidf` and refuses a mismatch; `cfg(rhizo_mcu = "esp32s3")`
- [ ] Xtensa `esp` toolchain pinned to an exact release at or above MSRV 1.100.1, installed by `espup`, used by `scripts/esp-flash.py` for S3 profiles; the RISC-V nightly pin unchanged. If no such release exists: stop and report, no MSRV change
- [ ] `sdkconfig.defaults.esp32s3`: octal PSRAM 80 MHz, 8 MB flash, USB Serial/JTAG console; `build.rs` still asserts watchdog, panic and rollback
- [ ] `partitions-8mb.csv`: two 3.5 MB slots and NVS; the rollback bootloader of the build is written at the USB flash
- [ ] ADR-007 amended (Xtensa family, second toolchain, why)
- [ ] `scripts/check.py`: S3 images at `standard` when S3 or camera files change, at `full` always; CI matrix lines per S3 profile with the toolchain cached
- [ ] The ESP32-C3 image size is compared before and after (`scripts/firmware-size.py`); no growth from this work
