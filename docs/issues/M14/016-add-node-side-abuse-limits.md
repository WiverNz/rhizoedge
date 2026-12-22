# Issue M14-016 - Add Node limits against abuse

> **Execution scope, 2026-12-22:** **NEEDS APPROVAL.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-023

## Context

A Hub that is faulty or compromised can restart Nodes in a loop, change settings constantly or block later settings with a very high version.

## Goal

A Node stays usable even with a bad Hub.

## Scope

- Minimum time between restarts and between updates
- Largest accepted jump of `config_version`
- Limit for configuration writes to flash

## Non-goals

- Overriding the compiled water limits

## Dependencies

- M13-023

## Implementation notes

Fail closed: a refused configuration keeps the previous one, and a stop is always accepted, whatever its rate.

## Acceptance criteria

- [ ] A configuration with the highest version is refused.
- [ ] A stop is applied while the limits are reached.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
firmware/node-app/src/config.rs
```
