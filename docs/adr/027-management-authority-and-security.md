# ADR-027 - Management authority and security

## Status

Proposed - 2026-12-22. Analysis: [threat model](../architecture/threat-model.md).
Contracts: [proposal](../protocol/device-management-proposals.md).

## Context

Remote management adds restart, configuration and updates. Today the API has no
login and the broker no TLS, which is acceptable only on a trusted network
([ADR-011](011-configuration-and-secrets-model.md),
[ADR-012](012-device-identity-and-provisioning.md)). One stolen account or Node
must not disable a home.

## Decision

1. **Cloud can request, Hub can authorize, Node can refuse.** Each step can only
   narrow what the previous one asked for.
2. Management commands use one topic, `commands/manage`, with the existing ID,
   expiry, deduplication and stored result. None can start an actuator.
3. No queue for offline Nodes. Sleeping Nodes use intents
   ([ADR-018](018-battery-and-deep-sleep-device-mode.md)).
4. No fleet-wide action except a staged firmware rollout and "stop all pumps".
   Stop is never delayed by limits or approvals.
5. Nodes keep compiled limits for dose, day, run time and sleep. New limits for
   restarts, updates and jumps of `config_version` are added in the Node.
6. TLS, per-Node certificates, API accounts, roles and audit are required
   together before any access from outside.
7. We state openly that a compromised Hub can run every pump within its compiled
   limits. Preventing simultaneous runs then takes hardware.

## Alternatives considered

- **A second signature by the user for each command.** Protects from a
  compromised Hub, but automatic watering needs the Hub to decide alone. Useful
  only for rare acts, so it is limited to firmware and recovery permits.
- **Nodes agree among themselves.** Complex, and it fails with the network.
- **Trust the home network for good.** Phones, guests and cheap devices share it.

## Consequences

- Some convenience is given up: no "restart all" and no "water all".
- M11 is not affected. The current prototype stays on a trusted network.
