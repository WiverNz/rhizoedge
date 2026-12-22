# Issue M13-019 - Add the Hub page and Node list

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-018, M12-005

## Context

The dashboard shows one Node at a time. The state of the Hub is spread over several answers.

## Goal

See all Nodes and the Hub at a glance.

## Scope

- `GET /api/v1/hub/status`
- Pages, search, filters and groups for Nodes
- Hub page and Node page from the PRD wireframes, in all four languages
- Load test with simulated Nodes

## Non-goals

- Fleet-wide actions

## Dependencies

- M13-018
- M12-005

## Implementation notes

Counts and filters run in SQL, not in the browser. Use one connection state per Node and a separate fault mark. Reuse the Node view of M12-005.

## Acceptance criteria

- [ ] Usable with 1, 10 and 100 simulated Nodes.
- [ ] A sleeping Node is not counted as offline.
- [ ] A failed service on the Hub is visible.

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
crates/edge-controller/src/api/
ui/rhizo-ui/src/
```
