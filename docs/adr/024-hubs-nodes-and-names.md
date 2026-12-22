# ADR-024 - Hubs, Nodes and names

## Status

Accepted - 2026-12-22. The owner approved the terms. Custom names are
implemented. Several Hubs are a design rule only, with no code.

## Context

The central role runs in WSL today and should move to a separate device later.
Documents used edge, device, controller and node for overlapping things. Users
also need names they can change, while history hangs on permanent IDs.

## Decision

1. **Terms.** Rhizo Edge, Rhizo Hub, Rhizo Node, Component and Rhizo Cloud, as in
   the [glossary](../glossary.md).
2. **Technical names stay.** MQTT topics, API fields, tables, environment
   variables and code identifiers keep `device` and `edge`.
3. **A Hub is a role, not a machine.** It is the Edge Controller, a broker, a
   database and the API, on any Linux host. Nodes know only a broker address and
   their credentials, so a move needs no new firmware. A Node should be given a
   host name rather than an IP address.
4. **One Node belongs to one Hub.** Moving it is a new provisioning. Two Hubs
   never control the same Node.
5. **Several Hubs.** Each has its own `edge_id`, broker, database and
   storage. Hubs do not talk to each other. The Cloud addresses `(edge_id, device_id)`.
6. **Custom names are labels on the Hub.** `hub_settings.name`, `devices.name` and
   `component_names`. At most 60 characters, may repeat, may be empty. They are
   never used in topics, bindings, commands or authorization, and are not sent
   to Nodes. A Component keeps its name while its technical ID stays the same.

## Alternatives considered

- **Rename everything in code and on the wire.** Needs a protocol v2, a database
  migration and new firmware for no new function.
- **A global `hub_id` in topics.** Only useful with a shared broker, which would
  make one failure hit several homes.
- **Store names on the Node.** They would be lost with the board and need a
  command for a label.

## Consequences

- Code readers must know the mapping in the glossary.
- `edge_id` must be unique per Hub. A Hub restored from a backup keeps it. A
  second Hub copied from the first must get a new one.
- A Component that gets a new technical ID starts without a name.
