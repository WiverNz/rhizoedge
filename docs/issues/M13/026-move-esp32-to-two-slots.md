# Issue M13-026 - Move ESP32 Nodes to two firmware slots

> **Execution scope, 2026-12-22:** **NEEDS APPROVAL AND HARDWARE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M10-013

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

## Acceptance criteria

- [ ] Identity, calibration and daily total are the same after the change.
- [ ] CI fails if less than 5 % of a slot is free.
- [ ] The image starts on each delivered board.

## Verification

```bash
cat firmware/esp32-node/partitions.csv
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
