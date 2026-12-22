# ADR-025 - Hardware manifest and one catalog

## Status

**Accepted** - 2026-12-22, under the owner's instruction to accept it if it fits the
management UI task. It does. Implemented for the Hub, the simulator and both firmware
families; no board has been flashed with it yet. Design: [hardware manifest](../architecture/hardware-manifest.md).

## Context

Nodes already declare sensors, actuators and health
([ADR-016](016-plant-binding-and-policy-model.md)). They do not report the board,
the model of a Component, how sure they are that it is connected, or which
commands they support. Hardware facts live in three unlinked lists.

## Decision

1. Extend `node.status` with optional manifest fields. No new retained topic.
2. Add one machine-readable catalog in the repository, keyed by the firmware's
   adapter key. The inventory and Bench Wiring refer to that key.
3. Report evidence as `detected`, `responding`, `configured` or `not_verifiable`.
4. Nodes list supported commands. The Hub refuses the rest. Without a list, only
   the commands that exist in December 2026 are allowed.
5. Display is generic. Control always needs reviewed code on both sides.
6. A manifest is a claim and grants nothing. It may show the Node's local limits, such
   as the pump range set over USB, but the Hub can never set them through it.

## Alternatives considered

A separate manifest topic, JSON Schema sent by Nodes, Bench Wiring as the source,
and full plug and play. Reasons are in the design document.

## Consequences

- Additive within MQTT v1. Old firmware keeps working with less detail.
- `node.status` grows. The full example in the test corpus is about 1.8 kB. The
  ESP-IDF client has a 1 kB buffer and sends a longer message in parts, and the
  Pico client allocates what it needs. This was read in the sources, not measured
  on a board, so check it at the next flash.
- Discovery finds candidates. A person still confirms the hardware.
