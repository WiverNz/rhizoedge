# Issue M2-015 - Declare Node capabilities in status

**Milestone:** M2 · **PRD:** [PRD 020](../../prd/020-node-simulator.md) · **Depends on:** M2-003

## Context

[ADR-016](../../adr/016-plant-binding-and-policy-model.md) forbids the Hub from
assuming what a Node can do. `node == pump controller` is exactly the
assumption that makes monitoring-only plants second-class, so capabilities are
declared, not inferred.

## Goal

Publish an accurate capability declaration in the simulator's retained status.

## Scope

- `capabilities.sensors[]` with `sensor_id`, `point`, `kinds[]`, health, `calibrated`
- `capabilities.actuators[]` with `actuator_id` and `kind`
- Derived from `--sensors` and a new `--actuators` flag, so a simulator can be configured with none
- `connectivity.mode` and `applied_policy_versions` reported in status

## Non-goals

- Hub-side ingestion (M4-011).
- Binding validation (M5-013).

## Dependencies

- M2-003

## Implementation notes

Support `--actuators ''` producing a Node with **no** actuators. That
configuration is not an edge case to tolerate - it is the shape most real plants
have, and SCEN-106 depends on being able to simulate it.

Capabilities must match what the simulator actually publishes. A Node that
declares `illuminance` and never sends it is a bug the conformance test should
catch, so derive the declaration from the same configuration that drives
sampling rather than hard-coding it.

## Acceptance criteria

- [x] Declared capabilities match the sampled kinds exactly.
- [x] `--actuators ''` produces a Node with an empty `actuators` array that still runs.
- [x] `sensor_id` values are stable across restarts.
- [x] An uncalibrated sensor declares `calibrated: false` and publishes matching `quality`.
- [x] `applied_policy_versions` is present and empty before any policy arrives.

## Verification

```bash
cargo test -p node-simulator --lib capabilities::
cargo test -p node-simulator --test capabilities
```

`connectivity.isolated_ms` is reported both ways: while isolated it is how long
the current isolation has run, and while connected it is how long the **most
recent** one lasted. The second is the only way the Hub can ever learn it - a
Node cannot publish while it is isolated - and it is kept stable rather than
reported once, so a lost status does not lose the fact that a plant ran alone
for six hours. `mode` distinguishes the two readings.

## Tests required

- Declaration matches sampling.
- Empty-actuator Node.
- Stability across restart.

## Documentation impact

- None.

## Files likely affected

```text
crates/node-simulator/src/status.rs
crates/node-simulator/src/cli.rs
```
