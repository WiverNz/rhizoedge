# Issue M13-028 - Update a Pico 2 W Node

> **Execution scope, 2026-12-22:** **NEEDS HARDWARE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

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

## State on the first board (2026-12-27)

The image runs on one Pico 2 WH (`node-86d3d4`). `command.manage` restart,
diagnostics and log level work through the shared `Updater` with a one-slot
`FirmwareSlot` (`firmware/rp2350-node/src/manage.rs`); the status reports
`update: none` and no update client, so the Hub refuses updates
(`no_update_client`). BOOTSEL recovery is tested: a console `bootsel` and the
button both reach the boot ROM, and picotool loads a new image.

Not started, and the concrete blockers:

- **Slot layout.** Neither a boot ROM partition table nor `embassy-boot-rp` is
  on the board. Both change the flash layout: the image moves from
  `0x10000000` into a partition, and the state (last 64 KiB) and update record
  (the 8 KiB below) must stay outside every partition.
- **Reads under address translation.** With boot ROM A/B partitions the
  running image sees only its own partition through XIP, while the state store
  reads its region through XIP (`embassy-rp` `blocking_read`). The store would
  need flash reads that bypass the translation, or `embassy-boot-rp`.
- **Confirmation time.** "Try before you buy" must be bought within 16.7 s;
  Wi-Fi, MQTT and a Hub answer took 9 to 19 s on this board, so confirming
  after the Hub answered needs our own trial on top of an early buy.
- A power cut in each phase needs a controllable supply cut, which the bench
  does not have yet for this board.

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
