# Issue M14-015 - Manage several Hubs in Rhizo Cloud

> **Execution scope, 2026-12-22:** **FUTURE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M14-012

## Context

Each Hub has its own interface. The Cloud stores history by `edge_id` and cannot send anything.

## Goal

One interface for several Hubs, with each Hub still in charge.

## Scope

- List and state of Hubs
- Requests that a Hub fetches and checks itself
- A switch at the Hub that turns remote requests off

## Non-goals

- Direct connections from the Cloud to a Node

## Dependencies

- M14-012

## Implementation notes

Hubs open the connection, so no port at home is opened. Requests carry an ID and an expiry and pass the normal checks.

## Acceptance criteria

- [ ] A Hub works the same when the Cloud is gone.
- [ ] The Cloud cannot change accounts, security settings or keys.

## Verification

```bash
cargo test -p cloud-api
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/cloud-api/
crates/cloud-client/
```
