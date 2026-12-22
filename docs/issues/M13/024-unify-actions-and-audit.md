# Issue M13-024 - Show every action to its end and keep an audit log

> **Execution scope, 2026-12-22:** **DONE** for the commands that exist. It did not need M13-023. Accounts stay in M14-012. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-023

## Context

Watering commands have a stored lifecycle. Names and configuration changes leave no trace of who made them.

## Goal

One list of actions with their results, and one record of changes.

## Scope

- `Idempotency-Key`
- Common states for commands and intents
- Append-only audit table and `GET /api/v1/audit`

## Non-goals

- Accounts (M14-012). Until then the source address stands for the author

## Dependencies

- M13-023

## Implementation notes

Never write secrets to the log.

## Acceptance criteria

- [x] A repeated request creates one command.
- [x] Refused actions are recorded as well.

## Verification

```bash
cargo test -p rhizo-hub
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
crates/hub/src/api/
migrations/hub/
```

## Progress, 2026-12-22

`GET /api/v1/activity` joins the change log with Node events, plant events, commands and
rejected messages. The interface shows it with localized names, filters, search and pages.
