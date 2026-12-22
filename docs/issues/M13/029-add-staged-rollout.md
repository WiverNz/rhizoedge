# Issue M13-029 - Roll out firmware in stages

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-027, M14-012

## Context

Updating many Nodes one by one is slow. All at once is dangerous.

## Goal

A bad release stops after a few Nodes.

## Scope

- Stages, at most two at a time
- Automatic stop at the first failure
- Separate approval to start and to continue

## Non-goals

- Rollouts started from the Cloud

## Dependencies

- M13-027
- M14-012

## Implementation notes

Never update two Nodes of the same plant together. The state of a rollout survives a Hub restart, and a restarted Hub waits for a person.

## Acceptance criteria

- [ ] One failed Node stops all that have not begun.
- [ ] A stop works with one action.

## Verification

```bash
cargo test -p edge-controller
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/edge-controller/src/
```
