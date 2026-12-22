# Issue M6-013 - Implement Node config publication

**Milestone:** M6 · **PRD:** [PRD 060](../../prd/060-irrigation-control-and-safety.md) · **Depends on:** M6-009, M4-006

## Context

ADR-011 layer L3: the Hub owns Node config and publishes it retained, so a
Node booting days later receives current desired state with no liveness
tracking.

## Goal

Publish versioned Node configuration.

## Scope

- `PUT /nodes/{id}/config` validating and bumping `config_version`
- Publish retained on the config topic, QoS 1
- Persist `desired_config_version`
- Republish all configs if the broker appears to have lost retained state
- Validate against firmware hard limits and **reject** violations

## Non-goals

- Drift detection, which landed in M4-006.

## Dependencies

- M6-009
- M4-006

## Implementation notes

Config is retained; commands are not. This is the one place the Hub sets
`retain = true`, alongside nothing else - worth a comment at the call site.

Detect lost retained state by an absent retained status on resubscribe
(protocol section 8) and republish, otherwise a broker that lost its persistence
leaves every Node on stale config indefinitely.

The config payload must contain no safety limit field (M1-007).

## Acceptance criteria

- [x] `PUT` validates, bumps the version, and publishes retained.
- [x] A late-connecting Node receives the current config.
- [x] `config_version` increases monotonically.
- [x] A config violating a firmware limit is rejected with 422.
- [x] Lost retained state triggers republication.
- [x] The published payload contains no safety limit field.

## Verification

```bash
cargo test -p rhizo-hub config::publish
cargo test --test integration retained_config_late_node
```

## Tests required

- Version monotonicity.
- Retained delivery to a late subscriber.
- Hard-limit rejection.
- Republication after retained loss.

## Documentation impact

- None.

## Files likely affected

```text
crates/hub/src/control/config.rs
crates/hub/src/api/node_config.rs
```
