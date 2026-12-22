# Issue M2-001 - Create the Node-simulator binary skeleton

**Milestone:** M2 · **PRD:** [PRD 020](../../prd/020-node-simulator.md) · **Depends on:** M1-019, M0-006

## Context

PRD 020 makes the simulator the reference Node for M3-M8. It is a real
component with a real CLI, not a test helper.

## Goal

Create the binary with its CLI, configuration, and logging.

## Scope

- Binary with `clap` for the full CLI in simulator-strategy.md section 7
- Tokio runtime and task structure
- `rhizo-telemetry` logging with `node_id` on every event
- Graceful shutdown on SIGTERM/Ctrl-C

## Non-goals

- MQTT (M2-002).
- The physical model (M2-004).

## Dependencies

- M1-019
- M0-006

## Implementation notes

Every CLI flag from simulator-strategy.md section 7 is defined now, even
where the behaviour lands later - it keeps the interface stable while the
implementation fills in, and prevents flag churn across five issues.

Log `node_id` as a structured field on every event; with several simulators
running, unlabelled logs are unusable.

## Acceptance criteria

- [x] `cargo run -p node-simulator -- --help` lists every documented flag.
- [x] The binary starts and shuts down cleanly on SIGTERM.
- [x] Logs carry `node_id` as a structured field.
- [x] Invalid arguments exit non-zero with a useful message.

## Verification

```bash
cargo run -p node-simulator -- --help
cargo run -p node-simulator -- --node-id node-01 &  # then SIGTERM
```

## Tests required

- CLI parsing including invalid combinations.

## Documentation impact

- None; simulator-strategy.md section 7 already documents the CLI.

## Files likely affected

```text
crates/node-simulator/src/main.rs
crates/node-simulator/src/cli.rs
```
