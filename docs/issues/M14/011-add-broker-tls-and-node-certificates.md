# Issue M14-011 - Add broker TLS and a certificate for each Node

> **Execution scope, 2026-12-23:** **DEFERRED. Mandatory before any use outside the trusted local bench** ([ADR-028](../../adr/028-cryptography-and-post-quantum-readiness.md) §7): another network, a shared Wi-Fi, remote access, or a Node or Hub that others can reach. Does not gate the first supervised watering. **Required before any public release** ([ROADMAP](../../../ROADMAP.md#before-any-public-release-2026-12-23)). See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-002, M14-006

## Context

MQTT passwords and messages cross the network in the clear.

## Goal

Only known Nodes connect, and nobody can read or change the traffic.

## Scope

- TLS listener and a local CA
- Certificate name equals `node_id`, so the ACL stays
- Provisioning, rotation and revocation with disconnect
- Cost in flash and RAM on each board
- TLS 1.3 only. X25519 now; the hybrid `X25519MLKEM768` as soon as the Node's TLS library offers it (ESP-IDF mbedTLS 3.6 does not), with a switch to refuse the classical group, as `cloud.require_post_quantum` does
- A rumqttc on `rustls-webpki` 0.103.16 or later in the Hub (ADR-028 §7)
- The firmware download listener (port 8091 on the bench) behind the same TLS and
  Node certificates. Today it is plain HTTP, limited to local-network addresses,
  with a 15-minute token per command, Node and release (2026-12-24, M13-027); the
  signatures decide what is installed, TLS adds confidentiality and stops a
  stranger on the network from using a leaked token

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
- [ ] The negotiated TLS version and key-exchange group are measured on each board and on the broker, not taken from configuration.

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
deploy/mosquitto/
firmware/node-app/src/provision.rs
```
