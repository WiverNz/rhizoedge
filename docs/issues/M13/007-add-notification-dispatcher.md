# Issue M13-007 - Add the notification dispatcher

Software part complete for the prototype (2026-12-26). The [coverage report](../../reports/M13-007-events.md) records rules, write-time recording, unprocessed records, delivery rules, escalation, Cloud read access, Bench Wiring history, the inbox, Telegram, SMTP, HTTP webhooks and read-only Home Assistant discovery, all verified with test transports and a throwaway broker. Open: the no-delivery rule (no flow or weight source), ntfy, browser and mobile push, a tick-duration assertion and checks against real external services. See [ADR-034](../../adr/034-events.md) and the [channel setup](../../operations/notifications.md).

**Milestone:** M13 · **PRD:** [PRD 130](../../prd/130-multi-plant-home.md) · **Depends on:** M13-001

## Context

PRD 130 F-130-34, which restates SAFETY-008's principle for a new outbound
dependency: **a notification failure must never affect control**.

## Goal

Alert the operator without adding a way for the control loop to block.

## Scope

- Dispatch on: lockout set, Node offline beyond threshold, pump fault, no-delivery, cloud sync broken beyond threshold
- Channels: ntfy, generic webhook, SMTP
- **Rate-limited and deduplicated** - one leak, one notification
- Configurable per severity
- **Fire-and-forget from a separate task**, exactly like the cloud outbox
- `notification_log` recording every attempt

## Non-goals

- Cloud-based notification services.

## Dependencies

- M13-001

## Implementation notes

The separate task is the requirement. A notification sent inline from the
control loop would let a slow SMTP server delay a watering decision - precisely
the coupling the outbox pattern exists to prevent.

`notification_log` distinguishes 'the alert was never generated' from 'it was
generated and delivery failed', which are different bugs.

## Acceptance criteria

- [ ] Each trigger dispatches a notification.
- [x] One simulated leak produces one initial inbox entry despite repeated MQTT delivery.
- [ ] All three channels work. SMTP and webhook work through test transports; ntfy is deferred.
- [x] Severity filtering works (critical-only rules and global filter, routing tests).
- [ ] **A dead channel does not delay the control loop**, asserted by tick duration.
- [x] Every attempt is recorded in `notification_log`.
- [x] A notification storm is coalesced: one episode per problem, cooldown per channel, recipient, kind and object.

## Verification

```bash
cargo test -p rhizo-hub notify::
curl localhost:8089/api/v1/journal/catalog
```

## Tests required

- Per-channel dispatch.
- Deduplication.
- **Dead channel does not affect tick duration.**
- Storm coalescing.

## Documentation impact

- Notification configuration documentation.

## Files likely affected

```text
crates/hub/src/notify.rs
crates/hub/src/notify/
migrations/hub/0001_initial.sql
ui/rhizo-ui/src/notices.rs
ui/rhizo-ui/tests/windows_notifications.py
```
