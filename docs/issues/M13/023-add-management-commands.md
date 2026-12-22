# Issue M13-023 - Add restart, diagnostics and scan

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-021

## Context

A restart or a diagnosis needs a cable or a power cycle.

## Goal

Restart and diagnose one Node safely.

## Scope

- Topic `commands/manage`
- Refusal rules in `node-app`
- Simulator support and scenarios for late, repeated and held commands

## Non-goals

- Fleet-wide restart
- Any action that starts an actuator

## Dependencies

- M13-021

## Implementation notes

Lifecycle and refusal rules: [contracts](../../protocol/device-management-proposals.md#management-command). The result is stored before the restart.

## Acceptance criteria

- [ ] No restart while a pump runs or a dose is open.
- [ ] A repeated or late command restarts nothing.
- [ ] A sleeping Node restarts at most once after it wakes.

## Verification

```bash
cargo test -p device-simulator -p edge-controller
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
docs/protocol/mqtt-v1.md
firmware/node-app/src/
crates/edge-controller/src/control/
```
