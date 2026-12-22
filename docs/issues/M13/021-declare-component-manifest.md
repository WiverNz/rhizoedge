# Issue M13-021 - Declare Component models, evidence and commands

> **Execution scope, 2026-12-22:** **DONE** in code, tests and the simulator. No board has been flashed with it. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-018, M13-020

## Context

The Hub cannot tell a pump that is merely configured from a sensor that answers.

## Goal

Each Node declares what it has, how it knows, and what it supports.

## Scope

- `model`, `bus`, `evidence` and `commands`
- Firmware for both families and the simulator
- Storage and API
- Refusal of unsupported commands at the Hub

## Non-goals

- Automatic use of discovered hardware

## Dependencies

- M13-018
- M13-020

## Implementation notes

Unknown values become a conservative `unknown`. Measure the size of `node.status` against the MQTT buffers.

## Acceptance criteria

- [x] Pump and lamp are `not_verifiable`, never healthy by default.
- [x] An unknown model is visible and has no controls.
- [x] Mixed old and new versions pass the contract tests.

## Verification

```bash
cargo test -p rhizo-mqtt-contract -p node-simulator
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/mqtt-contract/src/payload/status.rs
firmware/node-app/src/sensors.rs
docs/protocol/mqtt-v1.md
```
