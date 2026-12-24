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

- [ ] Every failure in the design ends on a working image, shown on a real board.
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
|---|---|
| Every failure in the design ends on a working image, on a real board | Simulator and host tests: interrupted download, corrupt image, failed self-test, crash on trial, requested rollback. **Board: open** |
| Wrong board, signature, hash and older release refused | Software-verified, also in the simulator through the Node |
| The pump output stays at stop during the whole update, measured | Logic verified (watering refused with `updating`, pump disabled in the gate, no offline watering, lights off). **Measurement: open** |
| No open dose or total is lost | Software-verified in the simulator (daily record and settings survive the update) |

The ESP32-C3 image compiles with the update client: 1,685,376 bytes, 14.3 % of a slot
free. It has not run on a board. Deferred: battery Nodes (an update is refused for no
sleeping Node, but only an awake one is reached), the recovery permit, ESP32-C6 and
ESP32-S3 builds with the client.

## Files likely affected

```text
firmware/node-app/src/
firmware/esp32-node/src/
```
