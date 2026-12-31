# Hardware discovery, manifest and capabilities

**Status:** implemented 2026-12-22 ([ADR-025](../adr/025-hardware-manifest.md)),
except a scan on request (M13-023). The ESP32-C3 sends it since 2026-12-22. Terms: [glossary](../glossary.md).

## The model

| Part | Question | Owner | Today |
| --- | --- | --- | --- |
| Hardware catalog | What is a SEN0601? | Repository file | Exists: `docs/hardware/catalog.json` |
| Node registry | Which Nodes do I know? | Hub, table `nodes` | Exists |
| Node manifest | What does this Node have? | Node | Exists in `node.status` |
| Component identity | Which one is it? | Node: `sensor_id`, `actuator_id` | Exists |
| Component capabilities | What can it measure or do? | Node, checked by the Hub | Exists for kinds and points |
| Runtime state | Is it working now? | Node | Exists: `present`, `healthy`, `errors` |
| Telemetry schema | Units and ranges | MQTT contract, `KindSpec` | Exists |
| Configuration schema | What can be set, in which range? | MQTT contract | Fixed fields of `node.config` |
| Supported commands | What may be offered? | Node | Exists: `commands` |
| Custom name | What does the user call it? | Hub | Exists since 2026-12-22 |

```mermaid
flowchart LR
  C[Hardware catalog<br/>in the repository] -->|model key| F[Firmware adapter table]
  C -->|model key| H[Hub program]
  C -->|bench_type| B[Bench Wiring drawings]
  F --> N[Node]
  N -->|manifest and state| H
  H --> R[(Registry and names)]
  H -->|API| U[UI]
```

## One source for each fact

Three lists of hardware exist: the firmware table `ADAPTERS`
(`firmware/node-app/src/sensors.rs`), [inventory.md](../hardware/inventory.md)
and the Bench Wiring part catalog. They answer different questions, so they
should be linked by one key rather than merged.

| Fact | Source |
| --- | --- |
| Model key, class, bus, kinds, how presence can be checked | `docs/hardware/catalog.json` |
| How to talk to it | Firmware adapter |
| Owned, ordered, verified | `inventory.md` |
| Pins and drawings | Bench Wiring. It is a drawing tool and never tells the Hub what is connected. The UI can show an export of a drawing |
| What is attached to this Node | The Node's manifest |

A catalog entry:

```json
{
  "model": "sen0601",
  "class": "sensor",
  "name": "DFRobot SEN0601 soil probe",
  "bus": "rs485_modbus",
  "kinds": ["soil_moisture", "soil_temperature", "soil_ec"],
  "presence": "responding",
  "bench_type": "sen0601",
  "category": "soil_sensors",
  "manufacturer": "DFRobot",
  "support": ["implemented", "simulator_tested", "hardware_verified"],
  "driver": "firmware/node-app/src/sensors.rs",
  "evidence": { "document": "docs/issues/M10/013-m10-verification.md", "date": "2026-12-20" }
}
```

`boards` and `components` have a driver or a profile. `parts` is the rest of the
[inventory](../hardware/inventory.md): modules, supplies, tools and cables.

A test compares the file with `ADAPTERS`. The Hub embeds the file when it is
built. An unknown model key is shown as text and stays monitoring-only.

Since 2026-12-26 an entry may carry `setup`: how it is applied (`node_config`,
`usb`, `firmware`), its `connections` to board roles, `parameters`, `requires`,
`via` (a converter), `calibration`, `diagnostics`, `safety`, `logic` and a
permanent `walkthrough`. The board side comes from `crates/board-resources`,
the tables the firmware runs ([ADR-033](../adr/033-hardware-setup-through-the-hub.md));
`GET /hardware/boards` lists them. The API derives one `status` per entry:
`hardware_verified`, `simulator_tested`, `implemented`, `planned` or `unsupported`.

## Hardware catalog

**Devices > Hardware catalog** shows every entry of `catalog.json`, and each has its own page.
It is the same file and the same Bench Wiring key as for the diagram, not a second catalog.

| Support | Needs |
| --- | --- |
| `known` | An entry |
| `planned` | An issue or a plan to use it |
| `implemented` | A driver or board profile, named in `driver` |
| `simulator_tested` | The simulator runs the path end to end |
| `hardware_verified` | `evidence`: a dated record of a check on the real part |

A firmware image that compiles is `implemented` and no more. A test refuses
`hardware_verified` without evidence and a driver path that does not exist.

| On the page | Source |
| --- | --- |
| Category, support, driver, evidence, known limits | `catalog.json` |
| Description, specifications, pins, limits, addresses, documents, example wiring, drawings | Bench Wiring, copied to the Hub by `rhizo-wiring-sync` into `part_details` |
| Set up, detected | Manifests of the Nodes |
| Drawn | The linked drawing. Never counted as connected |
| Works with | Shared interface. "Tried together" only with evidence that names the board |

Without a description the page says that there is none. Values that Bench Wiring marks as
unconfirmed keep that mark.

## What a Node can really know

| Evidence | Meaning | Examples |
| --- | --- | --- |
| `detected` | The part returned an identity of its own | INA260 manufacturer and die ID |
| `responding` | It answers as the configured model would | SEN0601 Modbus answer, SHT45, VEML7700 |
| `configured` | Set up, but no answer now | A probe that was unplugged |
| `not_verifiable` | No return signal exists | DFR0523 pump, DFR0457 lamp channel, simple level or leak contacts |

Consequences:

- Automatic discovery is possible only as a suggestion. A Node may scan I2C or
  Modbus addresses on request, but an address is no proof of a model. A person
  confirms before the Component is used.
- A scan never drives an output and never runs while a pump is on.
- `not_verifiable` is shown as such, never as healthy.
- An INA260 on the pump supply shows that current flows. It does not prove that
  water arrives. That stays with [ADR-020](../adr/020-verified-watering-and-delivery-evidence.md).

## Manifest on the wire

The manifest extends `node.status` instead of adding a second retained
document. One message keeps one ordering rule and one retained copy. The
optional fields are in [mqtt-v1 §5.5](../protocol/mqtt-v1.md#55-nodestatus--status-retained).

One table of names serves all layers: `model` is a key of `catalog.json`, `kind`
comes from the MQTT contract, and `sensor_id` or `actuator_id` is the same string in
the manifest, the Hub API and the UI. Tests compare the catalog with the firmware
table, and the codes of the Hub with the texts of the UI.

What cannot be known stays absent: the Pico 2 W reports no flash size, heap or stack, and the
revision of a board is never guessed.

## Everyday changes

| Change | What a person does |
| --- | --- |
| New Node | Flash and provision it over USB with its own broker account. It then appears by itself |
| New sensor | Node configuration page: add it; a Node with `config.hardware` applies it and restarts (M13-057), an older one shows the `provision` lines. On the plant page choose it and its role |
| Another model | The same. "Replace" on the plant page keeps the role and offers only sensors of the same kind |
| Several equal sensors | Each has its own ID, for example `soil-1`. Give each a name |
| One Node, several plants | Assign its sensors to different plants. A pump has one plant |
| Switch a Component off for a while | A sensor: "In service" on the Node configuration page (M13-032). Its bindings stay; watering that needs it is refused |
| Several pieces of hardware near a Node | Devices > Hardware. Placement only, until a connection is given ([PRD 132](../prd/132-owner-added-plants-and-hardware.md)) |
| A part without USB | Node configuration page, if the Node lists `config.peripherals` (monitoring) or `config.hardware` (everything but a new pump range, inversion and the network); otherwise it shows the `provision` lines |

## Versions and compatibility

| Case | Behaviour |
| --- | --- |
| Old firmware, new Hub | No manifest. The Hub uses the existing `capabilities`, shows "board not reported", offers only today's actions |
| New firmware, old Hub | The old Hub ignores the unknown fields (MQTT v1 §9) |
| Unknown model, kind or command | Shown as text, no control offered |
| Unknown enum value | A conservative `unknown`, never "healthy" or "supported" |
| Breaking change | A new `manifest_version`. The Hub reads the current and the previous one |

Two rules keep the UI dynamic without giving control away:

1. **Display is generic, control is not.** Any declared measurement can be
   shown. A new action needs its own reviewed command, limits, failure behaviour
   and tests ([extensibility](../NODE_EXTENSIBILITY.md)).
2. **A manifest is a claim, not a permission.** A Node can lie about itself.
   Bindings, roles and safety checks stay on the Hub, compiled limits on the Node.

Examples: a new light or soil sensor of a known kind appears by itself. A second
pump appears, but automatic watering needs a binding. A fan appears as
"no control available", because the protocol only reserves its kind.

## Connection diagram

**Devices > Diagram** and the page of each Node draw what is connected. There
are two levels, and the first never depends on the second.

| Level | Shows | Source |
| --- | --- | --- |
| Simple, always | The Node, its board, each Component with picture, name, ID, kinds, model, bus and state | `GET /hardware/nodes/{id}`: manifest, catalog, names, state |
| Detailed, if there is a drawing | All drawn parts with their pictures, wires in their drawn colors between the real contacts, zoom | The last drawing that the Hub got from Bench Wiring |
| Drawing and reality | Per part: drawn, set up on the Node, checked by the Node, difference | Both |

```mermaid
flowchart LR
  N[Node manifest] --> H[Hub]
  C[Hardware catalog] -->|bench_type| H
  B[Bench Wiring] -->|drawing, nets, pictures| Y[rhizo-wiring-sync, optional]
  L[docs/wiring/links/nodes.json] --> Y
  Y -->|PUT when changed| H
  H --> U[Diagram in the UI]
```

- **One key.** `bench_type` in the catalog is the part type in Bench Wiring. No second
  catalog, pin list or picture exists in the UI.
- **Bench Wiring draws and traces.** Pictures and contact positions are its own part
  drawings, and its API says which contacts are joined. Only the placement is done here,
  because the breadboard is left out.
- **The Hub never asks Bench Wiring.** An optional program
  ([`crates/wiring`](../../crates/wiring/src/main.rs)) reads the revision assigned to the physical bench and sends it.
  See the [integration and recovery guide](../bench-library.md). The Hub keeps the last one with its pictures in its database.
  Everything works with Bench Wiring and this program off.
- **A person says which drawn part is what**, in
  [`docs/wiring/links/nodes.json`](../wiring/links/nodes.json). It is never guessed.

| Case | The page |
| --- | --- |
| No drawing for the Node | Simple diagram and a note |
| Another board is drawn, or the Node does not report its board | Simple diagram, a note and the comparison, no wires |
| Another model, a Component that is not drawn, a drawn one the Node does not report | Marked on the drawing and in the comparison |
| Bench Wiring not seen for 5 minutes, or it lost the drawing | The last copy with its times and a note |
| A part without a picture | A plain box with its name |
| Unknown model, bus or board | "not reported", never a guess |

A drawing shows intended wiring. The page says so, and a state always comes from
the Node, never from the drawing.

| State | Mark |
| --- | --- |
| Works | Green |
| Fault, no answer, Node offline | Red |
| Cannot be checked, such as a pump; waiting for the first reading | Yellow, dashed line, different signs |
| Node asleep; unknown behind an offline Node | Grey, dotted line, different signs |

A part between, such as a level converter, is drawn without a state: no Node can
report it. Being on the drawing never counts as being connected.

For a new Node add its link: the Bench Wiring bench ID, the part that is its board, and the part of
each Component.

```json
{ "node-579814": { "bench": "66809d8c-8e62-4783-bc77-7dde7d037f88", "node": "esp", "components": { "soil-1": "SOIL1" } } }
```

```bash
docker compose -f deploy/docker-compose.wiring.yml up -d --build  # keep it in step
cargo run -p rhizo-wiring -- --hub http://127.0.0.1:8089 --once   # or once, by hand
```

After removing a link the Hub keeps the last drawing, and the page says since when it
was not compared.

## Alternatives considered

| Option | Why not |
| --- | --- |
| A new retained `manifest` topic | A second retained document has to be ordered against status. Reconsider if status outgrows a safe message size |
| JSON Schema sent by each Node | Large for a microcontroller, and an untrusted Node would describe its own controls |
| Bench Wiring as the source | It shows intended wiring and is an external tool that a Hub must not need |
| Full plug and play | Most Components have no identity to read |
