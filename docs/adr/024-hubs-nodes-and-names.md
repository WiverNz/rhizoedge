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
2. **The same words everywhere.** Code, crates, MQTT topics and kinds, API, tables,
   environment variables, images and files use `hub` and `node`. There are no
   aliases for the old names. Changed on 2026-12-22: the first version of this
   decision kept `edge` and `device` in technical names.
3. **A Hub is a role, not a machine.** It is the Hub program, a broker, a
   database and the API, on any Linux host. Nodes know only a broker address and
   their credentials, so a move needs no new firmware. A Node should be given a
   host name rather than an IP address.
4. **One Node belongs to one Hub.** Moving it is a new provisioning. Two Hubs
   never control the same Node.
5. **Several Hubs.** Each has its own `hub_id`, broker, database and
   storage. Hubs do not talk to each other. The Cloud addresses `(hub_id, node_id)`.
6. **Custom names are labels on the Hub.** `hub_settings.name`, `nodes.name` and
   `component_names`. At most 60 characters, may repeat, may be empty. They are
   never used in topics, bindings, commands or authorization, and are not sent
   to Nodes. A Component keeps its name while its technical ID stays the same.

## Alternatives considered

- **Keep the old technical names.** No migration and no flashing, but every
  reader needs a translation table, and the cost of a rename only grows. With one
  installation and no outside users it was cheapest now. The topic prefix stays
  `rhizo/v1`, because no v1 peer with the old names is left to talk to.
- **A global `hub_id` in topics.** Only useful with a shared broker, which would
  make one failure hit several homes.
- **Store names on the Node.** They would be lost with the board and need a
  command for a label.

## Consequences

- A Hub and a Node from before the rename do not understand each other, and nothing
  is migrated. The one installation starts again: new `.env` names, broker accounts
  from `scripts/mqtt/gen-mosquitto-passwd.sh`, an empty Hub database, an erased board
  and new provisioning, as in the [firmware guide](../../firmware/README.md).
- `hub_id` must be unique per Hub. A Hub restored from a backup keeps it. A
  second Hub copied from the first must get a new one.
- A Component that gets a new technical ID starts without a name.
