# ADR-024 - Hubs, Nodes and names

## Status

Accepted - 2026-12-22. The owner approved the terms. Custom names are
implemented. Several Hubs are a design rule only, with no code.
The 2026-12-30 extension records an optional convention for this installation.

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

### Optional names for this installation

The owner may use any name allowed by the existing rules. These examples
guide name selection only. They reserve no names and imply no assignments.

| Subject | Naming convention | Examples |
| --- | --- | --- |
| Hub | Norse mythological realm | Asgard, Midgard, Vanaheim |
| Location (room, greenhouse or field) | Mythological place | Breidablik, Folkvangr, Himinbjorg |
| Node | Norse god | Odin, Thor, Loki, Heimdall |
| Plant | Mythological figure associated with nature, life or growth | Idunn, Freya, Sif, Eir, Jord, Embla |
| Component | Function with an optional numeric suffix | Moisture, Moisture-01, Pump-01, Light-01 |

### Current implementation

Rule 6 covers Hub, Node and Component labels. Plant creation separately
requires a nonblank name and `plant_id`. Our first plant is
[Idunn](../plants/idunn.md), species *Nephrolepis exaltata*, ID `idunn`.
The similar spelling is incidental. A rename preserves the ID and history.
A second fern of the same species can be called Sif and has its own ID.

The Hub records a plant's location category and optional note for rain
exposure. These fields do not define a directory of named places.
[Bindings](016-plant-binding-and-policy-model.md) identify the Components
serving a plant independently of names, species and physical proximity.
The suffix in `Pump-01` conveys no Node, address or binding.

### Future named locations and qualified display names

A Hub could cover several named locations. One location could host several
Nodes and plants. A plant could use a moisture probe on Odin and a pump
on Thor. Keep each association explicit. Neither Node owns the plant,
and sharing a location grants no control.

Derive a qualified display name from the current Hub, location and individual
labels when rendering a view. For example, moving Idunn within Asgard could
change `Asgard / Breidablik / Idunn` to `Asgard / Folkvangr / Idunn`.
Record the move separately. Keep the name Idunn, species, ID and history,
and review bindings independently if the serving Components change.

Omit missing context. If labels collide, show the technical ID separately.
Never persist the path as a name or key, parse it to infer relationships,
or include a Node in the plant path. Named locations and qualified views
remain design concepts.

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
