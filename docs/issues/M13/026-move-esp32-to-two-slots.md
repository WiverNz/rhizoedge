# Issue M13-026 - Move ESP32 Nodes to two firmware slots

> **Execution scope, 2026-12-22:** **DONE**, closed by the owner on 2026-12-22. The ESP32-C6 boards build with the same table and are checked when they arrive, see [bring-up](../../hardware/bring-up.md). Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M10-013

## Context

The partition table has one slot, so no update over the air and no rollback is possible.

## Goal

Every ESP32 Node has two slots and keeps its stored state.

## Scope

- New `partitions.csv`, `otadata`, bootloader rollback
- Backup and check of the stored state
- Size check in CI
- USB procedure for each board

## Non-goals

- Download code

## Dependencies

- M10-013

## Implementation notes

Layout: [Node OTA](../../architecture/node-ota.md#esp32-esp-idf-v551-esp-idf-svc-0521). The stored state stays at `0x3d0000`. Not on a Node that is in the middle of an experiment.

**On the board (ESP32-C3, 2026-12-22, no pump connected):** the stored settings had the same
checksum before and after the flash. The bootloader found both slots and started `ota_0`. Six
resets started cleanly with the same Node ID, Wi-Fi, MQTT and soil readings every 10 s. 4748 bytes of the
main stack were never used, about 170 KB of heap were free. Not checked: a power cut and a
rollback.

**GPIO5 on the oscilloscope (2026-12-22):** 25 EN resets, no pulse from the new bootloader and at most
0.09 V until the first stop pulse. A reset inside a pulse cuts it short. That comes from the reset
and not from this change, and is tracked in [M11-001](../M11/001-implement-pump-driver-adapter.md)
([measurement](../../hardware/rigol-dho814.md#gpio5-pump-signal-no-pump-connected)).

## Acceptance criteria

- [x] Identity, calibration and daily total are the same after the change.
- [x] CI fails if less than 5 % of a slot is free.
- [x] The image starts on each delivered board type: ESP32-C3-DevKitM-1.

## Verification

```bash
python3 scripts/tests/test_firmware_size.py
python3 scripts/firmware/firmware-size.py firmware/esp32-node/target/riscv32imc-esp-espidf/release/esp32-node
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
firmware/esp32-node/partitions.csv
firmware/esp32-node/sdkconfig.defaults
```
