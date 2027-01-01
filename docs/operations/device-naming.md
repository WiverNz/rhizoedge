# Device Naming Conventions

Use these optional conventions to find Hubs, Nodes and test benches by location and match
them to labels on enclosures. Owners can choose other display names.

| Device | Display name format | Example |
| --- | --- | --- |
| Hub | `<LocationType><LocationNumber>-HUB<HubNumber> [Alias]` | `D01-HUB01 Asgard` |
| Node | `<LocationType><LocationNumber>-N<NodeNumber> <BoardCode> [Alias]` | `D01-N01 C3 Odin` |
| Bench | `<LocationType><LocationNumber>-BENCH<BenchNumber> [Alias]` | `D01-BENCH01` |

The first part is the human-readable address. Separate the parts with a
space. Omit the brackets when writing an alias. Use Latin letters, digits,
spaces and the ASCII hyphen (`-`, U+002D). Avoid en and em dashes. Write
the location code, `HUB`, `N` and the board code in upper case.

## Device identity and display names

| Term | Meaning |
| --- | --- |
| Technical ID | Permanent identifier, such as `hub_id` = `home-01` or `node_id` = `node-579814`. |
| Display name | Editable label people see in the UI, such as `D01-HUB01 Asgard`. |
| Location | Where the Hub or Node physically sits, down to a position such as "north wall, bed 4". |
| Alias | Optional final part of a display name, such as `Asgard` or `Sleeping Bean`. |
| Hardware platform | Actual hardware running the Hub or Node, such as an ESP32-C3 for a Node. |
| Device role | What the Hub or Node does, such as coordinating local control or monitoring soil moisture. |

Use technical IDs for identity. A rename must preserve registration, bindings,
telemetry history, MQTT topics, settings, Cloud synchronisation and all other
relationships. See [ADR-024](../adr/024-hubs-nodes-and-names.md).

Business logic must never parse a display name to decide location, hardware,
role or capabilities. Use the recorded location and role, the
[hardware manifest](../architecture/hardware-manifest.md) and reported
capabilities. Check the actual installation for connected Components.
A plant name such as `Tomato` creates no
[plant binding](../adr/016-plant-binding-and-policy-model.md). Manage that
binding separately in the Hub.

## Location types and numbering

| Code | Location type |
| --- | --- |
| `D` | Development |
| `H` | House / Home |
| `G` | Greenhouse |
| `F` | Field |
| `B` | Balcony |
| `L` | Laboratory |
| `W` | Warehouse |

Use one list of locations for Hubs and Nodes. Number locations independently
for each type. A home `H01` and a greenhouse `G01` can share a Hub. `G01` and
`G20` are two different greenhouses.

Start separate Hub and Node counts in each location. Both greenhouses can
have a `HUB01` and an `N01`. Use at least two digits for every number.
Pad single digits with a leading zero and keep all digits above 99, as in
`G100-HUB102` and `G100-N103`. The convention sets no upper limit.

Keep each **Node address unique within its Hub**. Across a farm or deployment,
avoid duplicate Hub and Node addresses even when the Hubs are independent.
Assign Node numbers by physical location regardless of which Hub serves them.
For example, if two Hubs serve field 1, use `F01-N01` for the first Node and
`F01-N02` for the second, even when each is the only Node on its Hub.

## Hub naming convention

In `G20-HUB01 Harvest`, `G20` identifies greenhouse 20, `HUB01` is the first
Hub there and `Harvest` is optional. Without an alias, use `G20-HUB01`.
Omit the board code. A Hub can move to another computer and keep its role.

| Location | Example display names |
| --- | --- |
| Development | `D01-HUB01 Asgard`, `D01-HUB02 Midgard` |
| Home | `H01-HUB01 Yggdrasil` |
| Greenhouses | `G01-HUB01 Vanaheim`, `G20-HUB01 Harvest` |
| Field | `F01-HUB01 Gaia`, `F01-HUB02 Terra` |

## Node naming convention

In `G20-N03 P2 Freyr`, `G20-N03` is the third Node in greenhouse 20,
`P2` identifies the Raspberry Pi Pico 2 W and `Freyr` is optional.
Without an alias, use `G20-N03 P2`.

### Board codes

The [hardware catalog](../hardware/catalog.json) records support for each
board. A code alone gives no assurance of firmware support or physical
verification. Extend this table when adding a platform.

| Code | Platform | Current support |
| --- | --- | --- |
| `C3` | ESP32-C3 | Implemented. The catalog marks DevKitM-1 as hardware verified. |
| `C6` | ESP32-C6 | Implemented for FireBeetle 2, XIAO and Olimex DevKit-LiPo. Physical verification is pending. |
| `P2` | Raspberry Pi Pico 2 W | Implemented. The [firmware guide](../../firmware/README.md) records a running Pico 2 WH. |
| `S3` | ESP32-S3 | Reserved. The catalog lists the boards as planned. |
| `P1` | Raspberry Pi Pico W | Reserved. The catalog has no board entry for this platform. |

## Bench naming convention

A bench is a physical test setup recorded in Bench Wiring: the breadboard, the
parts on it and the instruments around it. In `D01-BENCH01`, `D01` is the
development location and `BENCH01` the first bench there. Number benches per
location like Hubs. An alias is optional, as for a Hub. Do not name a bench
after its breadboard model: the board can be replaced and the bench stays.

The Bench Wiring short name used in links is the display name address in lower
case, such as `d01-bench01` in `http://localhost:8765/d01-bench01/<document>`.
Short names allow only lower-case Latin letters, digits and hyphens. The bench
ID in Bench Wiring is the technical ID: Node bindings and documents refer to
it, so a rename keeps them.

## Optional aliases

An alias can have one or more words and can repeat. Places, worlds, trees
and large natural features suit Hubs. Characters, plants and smaller natural
objects suit Nodes. These are style suggestions only. Choose any other name
you like.

### Hub aliases

| Theme | Examples |
| --- | --- |
| Norse mythology | Asgard, Midgard, Vanaheim, Alfheim, Yggdrasil |
| Nature | Oak, Redwood, Cedar, Sequoia, Forest |
| Farming | Harvest, Orchard, Meadow, Homestead, Granary |
| Earth and plants | Gaia, Terra, Eden, Grove |

### Node aliases

| Theme | Examples |
| --- | --- |
| Norse mythology | Odin, Thor, Balder, Heimdall, Tyr, Vidar, Freyr, Loki |
| Norse names | Gunnar, Egil, Sigurd, Ragnar |
| Plants | Tomato, Cucumber, Basil, Mint, Pepper, Fern |
| Nature | Moss, Willow, Clover, Sprout, Acorn |
| Farming | Harvest, Seeder, Gardener, Bloom |
| Humour | Sleeping Bean, Lazy Tomato, Angry Pepper, Happy Root, Thirsty Fern, Lazy Potato |

## How Hubs and Nodes relate

The Hub address describes where the Hub sits. Its Nodes can be indoors and
outdoors, in several greenhouses or fields, or in different location types.
Several Hubs can serve the same physical location. Each Hub needs its own
unique `hub_id`, broker and database. Each Node belongs to one Hub at a time.

This example groups Nodes by the Hub that serves them. Rhizo Cloud is
optional. The tree illustrates the naming scheme for independent Hubs.

```text
Rhizo Cloud
|
|-- D01-HUB01 Asgard
|   |-- D01-N01 C3 Odin
|   |-- D01-N02 P2 Thor
|
|-- H01-HUB01 Yggdrasil
|   |-- H01-N01 C3 Sleeping Bean
|   |-- H01-N02 P2 Tomato
|   |-- B01-N01 C3 Basil
|
|-- G01-HUB01 Harvest
|   |-- G01-N01 C3 Cucumber
|   |-- G01-N02 P2 Angry Pepper
|   |-- G02-N01 C3 Freyr
|   |-- G02-N02 P2 Lazy Tomato
|
|-- G20-HUB01 Vanaheim
|   |-- G20-N01 C3 Mint
|   |-- G20-N02 P2 Thirsty Fern
```

### Examples at different scales

| Scenario | Example display names |
| --- | --- |
| Monitor several plants at home | `H01-N01 C3 Tomato`, `H01-N02 P2 Sleeping Bean`, `H01-N03 C3 Basil` |
| Develop and test hardware | `D01-HUB01 Asgard` serves the two bench Nodes above. |
| Monitor two greenhouses | `G01-HUB01 Harvest` serves both `G01` and `G02` in the tree. |
| Monitor open fields | `F01-HUB01 Gaia` can serve `F01-N01 P2 Harvest` and `F02-N04 C3 Lazy Potato`. |
| Compare independent Hubs | Include the Hub address alongside the Node address, for example `H01-HUB01` with `B01-N01`. |

## Finding and moving a Node

In **Nodes**, search for `G20-` to find the Nodes in greenhouse 20 or
`G20-N03` to find one. Use the same short address on the enclosure.
Record the precise position under **Guided setup > Name and role > Location**.

When a Node moves, choose a free address at the destination and update its
display name, label and location as needed. For example, `D01-N01 C3 Odin`
can become `G01-N02 C3 Odin`. The technical [Node ID](../adr/012-node-identity-and-provisioning.md)
stays the same through moves and renames.

Changing the serving Hub is a separate provisioning step. A Node that
stays in place can keep its address when its serving Hub changes. Cloud
history is scoped to the pair `(hub_id, node_id)`, so a transfer to a
different Hub starts a separate history there.

## Current UI, API and Cloud behaviour

| Device | Edit the Name field in the UI | Hub API |
| --- | --- | --- |
| Hub | Devices > Hub overview > Settings | `PATCH /api/v1/hub` |
| Node | Devices > Nodes > select a Node > Settings | `PATCH /api/v1/nodes/{node_id}` |

Both [API endpoints](../protocol/http-api-boundaries.md#23-nodes) change
only `name`. The Hub stores the full label locally, separately from
`hub_id` or `node_id`. Names can repeat. The API trims surrounding spaces,
limits names to 60 characters and rejects control and direction override
characters. An empty string or `null` clears the name. The Hub neither
generates these addresses nor checks their format or uniqueness.

Renaming leaves Cloud synchronisation under the same technical IDs.
The Hub queues no rename event. Its `node.status` payload omits the Node
name, and the sync path does not populate the Hub display name in Cloud.
Cloud name fields can therefore be empty even when sync is up to date.

## Current Rhizo Edge development setup

The table recommends labels for the development bench. Keep all technical IDs
unchanged.

| Device | Technical ID | Recommended display name |
| --- | --- | --- |
| Hub | `home-01` | `D01-HUB01 Asgard` |
| ESP32-C3 | `node-579814` | `D01-N01 C3 Odin` |
| Raspberry Pi Pico 2 W | `node-86d3d4` | `D01-N02 P2 Thor` |
| Bench | `66809d8c-8e62-4783-bc77-7dde7d037f88`, short name `d01-bench01` | `D01-BENCH01` |

## Possible future improvements

- Synchronise Hub and Node display names to Cloud as optional metadata.
- Offer a shared address list to help owners avoid duplicates across Hubs.

### Site prefix for geographically separate farms

If several farms share a directory, a future `Site` prefix could distinguish
their local numbering. The current formats omit this prefix.

| Site | Hub | Node |
| --- | --- | --- |
| `S01` | `S01-G20-HUB01 Harvest` | `S01-G20-N01 C3 Tomato` |
| `S02` | `S02-G01-HUB01 Asgard` | `S02-G01-N01 P2 Cucumber` |
