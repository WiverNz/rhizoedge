# Issue M14-013 - Separate broker accounts and limit message rates

> **Execution scope, 2026-12-22:** **DEFERRED. Required before external access.** Does not gate the first supervised watering. **Required before any public release** ([ROADMAP](../../../ROADMAP.md#before-any-public-release-2026-12-23)). See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M14-011

## Context

One Hub account may write to every topic. A faulty Node can flood the broker.

## Goal

Smaller rights and a bounded effect of one bad client.

## Scope

- Separate accounts for control and monitoring
- Size and connection limits in the broker
- Rate limit for each Node at the Hub

## Non-goals

- Protection from a compromised Hub

## Dependencies

- M14-011

## Implementation notes

Mosquitto has no rate limit for each client, so the Hub counts and then disables the account.

## Acceptance criteria

- [ ] The monitoring account cannot publish.
- [ ] A flooding simulated Node does not delay the others.

## Verification

```bash
./scripts/mqtt/test-broker.sh
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
deploy/mosquitto/aclfile
crates/hub/src/
```
