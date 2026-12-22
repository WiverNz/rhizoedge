# Issue M13-028 - Update a Pico 2 W Node

> **Execution scope, 2026-12-22:** **NEEDS HARDWARE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-027

## Context

RP2350 has another boot mechanism, and our image has not run on a board yet.

## Goal

The Pico 2 W follows the same update rules as the ESP32 boards.

## Scope

- Compare `embassy-boot-rp` with the boot ROM on the board
- Implement `FirmwareSlot`
- Amend ADR-022 and ADR-026

## Non-goals

- Signed boot through OTP

## Dependencies

- M13-027

## Implementation notes

Two variants and open questions: [Node OTA](../../architecture/node-ota.md#raspberry-pi-pico-2-w).

## Acceptance criteria

- [ ] A power cut in each phase leaves a working image.
- [ ] The confirmation comes after the Hub answered.
- [ ] BOOTSEL recovery is tested.

## Verification

```bash
cargo build --release --manifest-path firmware/rp2350-node/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
firmware/rp2350-node/
```
