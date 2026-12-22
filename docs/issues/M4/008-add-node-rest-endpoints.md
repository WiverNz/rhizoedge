# Issue M4-008 - Implement the Node REST endpoints

**Milestone:** M4 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M4-004, M4-005, M4-006

## Context

http-api-boundaries section 2.3. The first operator-facing surface.

## Goal

Expose the Node registry over HTTP.

## Scope

- `GET /nodes`, `GET /nodes/{id}`, `PATCH /nodes/{id}`, `GET /nodes/{id}/events`
- `GET /quarantined-messages`
- The response shape from http-api-boundaries section 2.3
- The consistent error envelope
- **`node_id` is immutable**; PATCH changes the display name only

## Non-goals

- Config and command endpoints (M6-013, M6-016).

## Dependencies

- M4-004
- M4-005
- M4-006

## Implementation notes

There must be no endpoint that changes `node_id`. ADR-012 makes it a
one-way decision that orphans history; the API offers a rename of the *display
name* so the common need does not require the dangerous operation.

Timestamps are RFC 3339 in the API even though storage is integer millis
(ADR-013) - do the conversion in one place.

## Acceptance criteria

- [x] All endpoints return the documented shapes.
- [x] 404 for an unknown Node with the error envelope.
- [x] PATCH changes the display name.
- [x] **No endpoint changes `node_id`.**
- [x] Timestamps are RFC 3339 with `Z`.
- [x] Event listing supports `since` and `limit`.

## Verification

```bash
cargo test -p rhizo-hub api::nodes
curl -s localhost:8080/api/v1/nodes | jq
```

## Tests required

- Each endpoint's shape.
- 404 handling.
- An explicit test that node_id cannot be changed.

## Documentation impact

- http-api-boundaries.md verified accurate.

## Files likely affected

```text
crates/hub/src/api/nodes.rs
crates/hub/src/api/error.rs
```
