# Issue M14-012 - Add API accounts, roles and protected actions

> **Execution scope, 2026-12-22:** **DEFERRED. Required before external access.** Does not gate the first supervised watering. **Required before any public release** ([ROADMAP](../../../ROADMAP.md#before-any-public-release-2026-12-23)). See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-024, M14-006

## Context

Everyone who reaches the API may do everything.

## Goal

One stolen account cannot disable or flood the home.

## Scope

- TLS for the API, login, viewer, operator and admin
- Limits per account and for the whole Hub, one pump at a time by default
- Fresh login and a delay for fleet-wide actions

## Non-goals

- Accounts in the Cloud

## Dependencies

- M13-024
- M14-006

## Implementation notes

Stop must work for every operator at any time. Rules: [threat model](../../architecture/threat-model.md#compromised-user-account).

## Acceptance criteria

- [ ] An operator cannot change configuration or firmware.
- [ ] Many quick requests cannot run several pumps at once.
- [ ] Stop works while limits are reached.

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
```
