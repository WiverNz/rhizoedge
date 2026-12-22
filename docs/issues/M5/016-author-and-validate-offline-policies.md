# Issue M5-016 - Author and validate offline policies

**Milestone:** M5 · **PRD:** [PRD 050](../../prd/050-plant-model-and-recommendations.md) · **Depends on:** M5-013, M5-014

## Context

The Hub authors the policy a Node may act on alone
([ADR-015](../../adr/015-node-offline-autonomy.md)). A policy the Hub cannot
evaluate is a policy it must not publish, which is why `rhizo-domain` links
`rhizo-policy`.

## Goal

Let an operator define an offline policy, and validate it before it can be published.

## Scope

- Derive a candidate `OfflinePolicy` from the plant's bindings and measurement policies
- Validate with `rhizo-policy` plus the contract's hard limits
- Reject: no actuator binding; no control binding; dose above the hard limit; incoherent hysteresis; window exceeding the Node daily cap
- Persist to `offline_policies` with a monotonic `policy_version`
- `enabled` defaults to **false**
- REST endpoints to read, update, enable, and disable

## Non-goals

- Publishing to the Node (M6-013 family).
- Node-side handling (M2-016, M9-015).

## Dependencies

- M5-013
- M5-014

## Implementation notes

Validating with the **same crate the Node will use** is the point. If the Hub
validated with its own rules, it could publish a policy the Node then rejects,
leaving a plant with autonomy that silently never activates.

A plant with no `ActuatorBinding` cannot have an offline policy at all - reject
at authoring time with a specific message rather than letting an operator
configure autonomy that can never run (SAFETY-018).

`enabled` defaults false. Creating a policy is not the same act as authorising a
Node to water unsupervised, and the two should require separate decisions.

## Acceptance criteria

- [x] A valid policy is authored, validated, versioned, and persisted.
- [x] `policy_version` increases monotonically.
- [x] A policy for a plant with no actuator is **rejected** with a specific error.
- [x] A dose above `FIRMWARE_MAX_ML_PER_RUN` is rejected, not clamped.
- [x] A newly created policy has `enabled: false`.
- [x] Validation uses `rhizo-policy`, not a second rule set.
- [x] Required measurements are derived from `required`-role bindings.

## Verification

```bash
cargo test -p rhizo-domain offline_policy::
cargo test -p rhizo-hub api::offline_policy
```

## Tests required

- Each rejection rule.
- Version monotonicity.
- Default-disabled.
- Shared-validator assertion.

## Documentation impact

- http-api-boundaries.md offline policy endpoints.

## Files likely affected

```text
crates/domain/src/offline_policy.rs
crates/hub/src/api/offline_policy.rs
```
