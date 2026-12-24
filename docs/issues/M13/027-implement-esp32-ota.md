# Issue M13-027 - Update one ESP32 Node through the Hub

> **Execution scope, 2026-12-22:** **NEEDS APPROVAL AND HARDWARE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-023, M13-025, M13-026

## Context

Signed images and two slots exist after the previous issues.

## Goal

One Node is updated without a cable and returns by itself if the update fails.

## Scope

- `FirmwareSlot` trait and state machine in `node-app`
- ESP32 implementation
- Pump disabled for the whole update
- Progress, cancel and result in the UI
- Recovery permit
- Simulator with injected faults

## Non-goals

- More than one Node at a time

## Dependencies

- M13-023
- M13-025
- M13-026

## Implementation notes

Confirm the image before the first sleep. The old image must be able to read the state. See [failures](../../architecture/node-ota.md#failures).

## Acceptance criteria

- [x] Every failure in the design ends on a working image, shown on a real board (2026-12-24, Wi-Fi outage not shown).
- [ ] Wrong board, signature, hash and older release are refused.
- [ ] The pump output stays at stop during the whole update, measured.
- [ ] No open dose or total is lost.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Progress, 2026-12-24

Implemented: the update state machine and `FirmwareSlot` in `crates/firmware`
(shared, not in `node-app`: [ADR-026](../../adr/026-node-firmware-updates.md#implementation-2026-12-24)),
the ESP32 adapter `firmware/esp32-node/src/ota.rs`, Hub commands, history and
progress, the UI on the Firmware and Node pages, remote diagnostics, and the
simulator with the faults `ota-interrupt`, `ota-corrupt`, `ota-trial-fail` and
`ota-crash`. Operation: [firmware updates](../../operations/firmware-updates.md).
Physical test: Bench Wiring walkthrough `esp32c3-ota-experimental-node`.

| Criterion | State |
| --- | --- |
| Every failure in the design ends on a working image, on a real board | **Shown on ESP32-C3 board #1, 2026-12-24**: reset during the download, cancel, failed self-test (trial timeout), reset during the trial, requested rollback; each ended on a working image with the soil sensor reporting. A Wi-Fi outage during an update and a corrupt image on the board are not shown (corrupt and wrong images are refused before anything is written, host and simulator tests) |
| Wrong board, signature, hash and older release refused | Software-verified, also in the simulator through the Node |
| The pump output stays at stop during the whole update, measured | Logic verified, and on the board the pump stayed disabled on every trial (log). **Measurement open**: the pump is disconnected |
| No open dose or total is lost | Software-verified in the simulator; on the board the stored settings and limits survived 7 updates and 3 rollbacks |

Results and measurements: [firmware updates, board #1](../../operations/firmware-updates.md#results-on-board-1-2026-12-24).
Seven bugs found on the board are fixed there. The ESP32-C3 image is 1,693,568
bytes (13.9 % of a slot free); the ESP32-C6 image builds with the client (10.3 %
free) and has not run. Remote restart added (refused during a dose or an update,
2 minutes apart). Open: the pump measurement, a Wi-Fi outage, the recovery
permit, battery Nodes (only an awake Node is reached), ESP32-S3 (toolchain,
M13-046).
