# Issue M4-010 - Add Node lifecycle metrics

**Milestone:** M4 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M4-004, M3-011

## Context

ADR-010's cardinality discipline permits `node_id` as a label on
`node_restarts_total` and nowhere else, because there the fleet-size
cardinality is exactly the point.

## Goal

Export the Node metric set.

## Scope

- `nodes_online`, `nodes_offline` gauges
- `node_restarts_total{node_id}`
- Gauges updated by the liveness timer, not per message

## Non-goals

- Plant or control metrics (M5, M6).

## Dependencies

- M4-004
- M3-011

## Implementation notes

Update the gauges from the timer rather than on each message: gauges driven
by message arrival drift when a Node goes silent, which is precisely when they
matter.

`node_id` appears here and on no other metric - the M3-012 cardinality test
guards that.

## Acceptance criteria

- [x] `nodes_online` and `nodes_offline` reflect actual state.
- [x] They update when a Node goes silent, with no inbound message.
- [x] `node_restarts_total` increments on a `boot_id` change.
- [x] `node_id` appears on no other metric.
- [x] The cardinality test still passes.

## Verification

```bash
cargo test -p rhizo-hub metrics::nodes
curl -s localhost:8080/metrics | grep nodes_
```

## Tests required

- Gauge accuracy.
- Timer-driven update.
- Restart counter.

## Documentation impact

- ADR-010 catalogue verified.

## Files likely affected

```text
crates/hub/src/metrics.rs
```
