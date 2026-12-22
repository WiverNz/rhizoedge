# Issue M4-003 - Implement Node auto-registration without plant attachment

**Milestone:** M4 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M4-001

## Context

ADR-012 applies SAFETY-012 to onboarding: a Node that appears on the network
is registered as a **Node**, never as a plant. With no plant, there is no
profile, no `auto_watering_enabled`, and no path to actuation.

## Goal

Register unknown Nodes safely.

## Scope

- An unknown `node_id` inserts a `nodes` row
- **No plant is created, ever**
- The Node appears in the Node list for the operator
- A `node_registered` event
- Handle a `boot_id` thrashing pattern (two Nodes claiming one id) as an event

## Non-goals

- Plant creation - that is an explicit operator action (M5-002).

## Dependencies

- M4-001

## Implementation notes

Write an explicit test asserting that after auto-registration the `plants`
table is empty. The property is easy to state and easy to break later by someone
adding a helpful 'create a default plant' convenience.

Broker ACLs prevent two Nodes sharing an id, but if `boot_id` thrashes anyway
it indicates a misconfiguration worth surfacing.

## Acceptance criteria

- [x] An unknown Node is registered on its first message.
- [x] **`plants` remains empty** after registration.
- [x] The Node appears in `GET /api/v1/nodes` with no plant.
- [x] A `node_registered` event is recorded.
- [x] Rapid `boot_id` alternation raises an event.

## Verification

```bash
cargo test -p rhizo-hub node::registration
cargo test --test integration auto_registration_creates_no_plant
```

## Tests required

- Registration.
- **The no-plant assertion.**
- boot_id thrashing detection.

## Documentation impact

- None.

## Files likely affected

```text
crates/hub/src/pipeline/status.rs
crates/storage/src/repo/node.rs
```
