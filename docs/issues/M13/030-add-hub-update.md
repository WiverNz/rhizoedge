# Issue M13-030 - Update the Hub with a way back

> **Execution scope, 2026-12-22:** **DEFERRED.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-device-management.md) · **Depends on:** M13-008, M13-009, M13-013

## Context

The Hub is updated by rebuilding containers. A new database schema prevents a simple return.

## Goal

Update the Hub software and return if it does not start healthy.

## Scope

- Signed release images
- Backup before, health check after
- Return to the old images and the backup

## Non-goals

- Updating Nodes
- Operating system updates

## Dependencies

- M13-008
- M13-009
- M13-013

## Implementation notes

See [Updating the Hub](../../architecture/node-ota.md#updating-the-hub). Doses between the backup and the return must not be forgotten.

## Acceptance criteria

- [ ] A release that fails its health check is undone.
- [ ] Nodes stay safe while the Hub is down.

## Verification

```bash
cargo test -p rhizo-scenarios
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
deploy/
```
