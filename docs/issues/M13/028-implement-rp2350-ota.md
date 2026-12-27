# Issue M13-028 - Update a Pico 2 W Node

> **Execution scope, 2026-12-22:** **NEEDS HARDWARE.** 2026-12-27: implemented and verified on one board except the power cut. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-027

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

## State on the board (2026-12-27)

Decided: `embassy-boot-rp` (`firmware/rp2350-boot`), two slots, layout and
reasons in [Node OTA](../../architecture/node-ota.md#raspberry-pi-pico-2-w);
the `FirmwareSlot` is `TwoSlot` in `firmware/rp2350-node/src/ota.rs`, the
download `src/download.rs`. The confirmation comes from the shared `Updater`
after the self-test with the Hub, without a ROM deadline. The full flash was
saved before the layout change (`local/backups/pico2w/`, verified with
`picotool verify`).

Verified on `node-86d3d4`: five signed updates over Wi-Fi, a requested
rollback, an automatic rollback after a reset on trial, a reset and a cancel
during the download, provisioning and configuration kept
([results](../../operations/firmware-updates.md#results-on-the-pico-2-w-2026-12-27)).
Fixed on the board: the rollback swap, a rollback reported although the image
stayed (now `failed (rollback_did_not_start)`, shared code, with a test), the
cancel during the download, and the reset reason after an update that
followed a sleep.

Open: a power cut in each phase (procedure in
[firmware updates](../../operations/firmware-updates.md#pico-2-w-power-cut-check));
it needs a person at the board.

## Implementation notes

Two variants and open questions: [Node OTA](../../architecture/node-ota.md#raspberry-pi-pico-2-w).

## Acceptance criteria

- [ ] A power cut in each phase leaves a working image.
- [x] The confirmation comes after the Hub answered (2026-12-27, on the board).
- [x] BOOTSEL recovery is tested (2026-12-27, console `bootsel` and the button).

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
