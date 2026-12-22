# Issue M4-006 - Implement configuration drift detection

**Milestone:** M4 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M4-001

## Context

ADR-011: silent configuration drift is the failure mode the versioned-config
design exists to prevent. Desired versus applied must be visible.

## Goal

Detect and surface a Node not running its intended configuration.

## Scope

- Compare `desired_config_version` with `applied_config_version`
- Raise `config_drift` after two telemetry intervals of disagreement
- Expose `drift` in the Node API
- Clear the condition when the versions match

## Non-goals

- Publishing config (M6-013).

## Dependencies

- M4-001

## Implementation notes

The two-interval grace period avoids flagging the normal window between
publishing a config and the Node applying it.

Drift is a warning, not a lockout - a Node on an older telemetry interval is
still reporting truthfully. The value is in the operator knowing.

## Acceptance criteria

- [x] Matching versions report `drift: false`.
- [x] A mismatch persisting beyond two intervals raises `config_drift`.
- [x] A brief mismatch during application does not raise it.
- [x] The condition clears when versions match.
- [x] `drift` is exposed in the Node API.

## Verification

```bash
cargo test -p rhizo-hub node::drift
```

## Tests required

- Drift detection timing.
- No false positive during normal application.
- Clearing.

## Documentation impact

- None.

## Files likely affected

```text
crates/hub/src/node/config_drift.rs
```
