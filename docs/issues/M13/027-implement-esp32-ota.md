# Issue M13-027 - Update one ESP32 Node through the Hub

> **Execution scope, 2026-12-22:** **NEEDS APPROVAL AND HARDWARE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-023, M13-025, M13-026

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

## Files likely affected

```text
firmware/node-app/src/
firmware/esp32-node/src/
```
