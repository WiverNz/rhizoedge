# Issue M14-014 - Enable Secure Boot on exposed Nodes

> **Execution scope, 2026-12-22:** **DEFERRED. Irreversible, needs approval and a spare board.** Does not gate the first supervised watering. **Required before any public release** ([ROADMAP](../../../ROADMAP.md#before-any-public-release-2026-12-23)). See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-027

## Context

With physical access anyone can flash a Node or read its credentials.

## Goal

A Node that others can touch runs only our firmware and keeps its secrets.

## Scope

- Key procedure with a second key
- Secure Boot v2 and flash encryption on ESP32
- Signed boot on RP2350
- What USB recovery still allows

## Non-goals

- Any board in daily use before the spare board has passed

## Dependencies

- M13-027

## Implementation notes

eFuses and OTP cannot be undone. Bootloader growth may move the partitions, so check the slot size first.

## Acceptance criteria

- [ ] An unsigned image does not start on the spare board.
- [ ] Update and rollback still work.
- [ ] Losing one key does not end updates.

## Verification

```bash
cargo run -p rhizo-docscheck
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
firmware/esp32-node/
docs/architecture/node-ota.md
```
