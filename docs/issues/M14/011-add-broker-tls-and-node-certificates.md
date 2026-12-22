# Issue M14-011 - Add broker TLS and a certificate for each Node

> **Execution scope, 2026-12-22:** **DEFERRED. Required before external access.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-002, M14-006

## Context

MQTT passwords and messages cross the network in the clear.

## Goal

Only known Nodes connect, and nobody can read or change the traffic.

## Scope

- TLS listener and a local CA
- Certificate name equals `device_id`, so the ACL stays
- Provisioning, rotation and revocation with disconnect
- Cost in flash and RAM on each board

## Non-goals

- A public CA

## Dependencies

- M13-002
- M14-006

## Implementation notes

A Node without a valid clock cannot check certificate dates. Decide this case explicitly. TLS takes flash that OTA slots also need.

## Acceptance criteria

- [ ] A revoked Node is disconnected and cannot return.
- [ ] A Node refuses a wrong broker.
- [ ] Rotation works without losing the Node.

## Verification

```bash
./scripts/test-broker.sh
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
deploy/mosquitto/
firmware/node-app/src/provision.rs
```
