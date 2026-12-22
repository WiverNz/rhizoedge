# Issue M4-012 - Expose Node connectivity mode and isolation history

**Milestone:** M4 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M4-004, M4-011

## Context

[connectivity-modes.md](../../architecture/connectivity-modes.md) §7 requires the
operator to be told which mode a Node is in, rather than inferring it from
silence. An isolated Node that watered on its own is a very different situation
from one that simply stopped reporting.

## Goal

Make connectivity mode and isolation periods first-class, queryable state.

## Scope

- Derive mode from liveness plus the Node's self-reported `connectivity` block
- Record isolation periods with start, end, and duration
- Expose `connectivity` in the Node API: `connected` | `isolated` | `reconciling`
- Raise `node.isolated` and `node.reconciled` events
- Metric `nodes_isolated` gauge

## Non-goals

- Reconciliation itself (M6-020).

## Dependencies

- M4-004
- M4-011

## Implementation notes

`reconciling` is a real state, not a cosmetic one: it is the window in which the
Hub must not issue a dose (SAFETY-016). Modelling it here means M6-020 has
somewhere to hang that rule rather than inventing an ad-hoc flag.

Derive the mode from the Hub's own liveness data primarily. The Node's
self-report is useful context - it knows how long it was alone - but a Node
that claims to be connected while the Hub hears nothing is not connected.

## Acceptance criteria

- [x] Mode is exposed and correct in all three states.
- [x] Isolation periods are recorded with accurate start and duration.
- [x] `node.isolated` and `node.reconciled` events are raised.
- [x] The Node's self-report is treated as advisory, not authoritative.
- [x] The gauge reflects reality.

## Verification

```bash
cargo test -p rhizo-hub connectivity::
curl -s localhost:8080/api/v1/nodes/node-01 | jq .connectivity
```

## Tests required

- Mode transitions.
- Isolation period recording.
- Advisory self-report handling.

## Documentation impact

- http-api-boundaries.md Node response shape.

## Files likely affected

```text
crates/hub/src/node/connectivity.rs
```
