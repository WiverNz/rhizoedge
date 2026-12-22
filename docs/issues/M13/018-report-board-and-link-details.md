# Issue M13-018 - Report the board, link quality and uptime

> **Execution scope, 2026-12-22:** **DONE** in code, tests and the simulator. The board must be flashed before it reports its own board and revision. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M10-013

## Context

The Hub receives `rssi_dbm`, `uptime_ms` and `free_heap_bytes` but does not return them. Nodes do not say which board they run on.

## Goal

The API and the UI show what a Node is and how well it is connected.

## Scope

- Return the received values in `GET /nodes/{id}`
- Optional `hardware` and `firmware` fields of `node.status`
- Board revision as a provisioning value

## Non-goals

- Components and commands in the manifest (M13-021)

## Dependencies

- M10-013

## Implementation notes

The API part needs no firmware change and can come first. Fields: [contracts](../../protocol/node-management-proposals.md#manifest-fields).

## Acceptance criteria

- [x] Values that were not reported are shown as such, not as zero.
- [x] Old firmware and an old Hub still work with the new counterpart.

## Verification

```bash
cargo test -p rhizo-hub -p rhizo-mqtt-contract
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/mqtt-contract/src/payload/status.rs
crates/hub/src/api/nodes.rs
ui/rhizo-ui/src/
```
