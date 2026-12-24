# Glossary

The single list of product terms, approved on 2026-12-22. Living documents and
the interface use these words. If another document disagrees, this one wins.

## Product terms

| Term | Meaning | Русский | Deutsch | Español |
| --- | --- | --- | --- | --- |
| **Rhizo Edge** | The whole product | Rhizo Edge | Rhizo Edge | Rhizo Edge |
| **Rhizo Hub**, Hub | The central local device. It runs the Hub program (`rhizo-hub`), the MQTT broker, the database and the management API | Хаб | Hub | Hub |
| **Rhizo Node**, Node | A connected microcontroller | Узел | Node | Nodo |
| **Component** | A sensor, pump, lamp or other hardware attached to a Node | Компонент | Komponente | Componente |
| **Rhizo Cloud**, Cloud | The optional cloud part. Never needed for local work | Rhizo Cloud, облако | Rhizo Cloud | Rhizo Cloud |

Product names are not translated. `ui/rhizo-ui/src/locales/` holds the exact
interface texts.

## Related terms

| Term | Meaning |
| --- | --- |
| Hub API | The REST API of the Hub, `/api/v1` |
| Hub-first, offline-first | Principles: local decisions, no dependency on the Cloud |
| Technical ID | Permanent machine identifier: `hub_id`, `node_id`, `sensor_id`, `actuator_id` |
| Custom name | A name the user can change at any time. It never replaces the technical ID |
| Hardware catalog | What a model of hardware is. Same for every installation |
| Registry | Which Nodes this Hub knows |
| Manifest | What one Node says it has: board, firmware, Components, supported commands |
| Runtime state | What is true now: presence, health, readings |
| Detected | The hardware answered with an identity of its own |
| Responding | Something answers as the configured model would, without proving which model it is |
| Configured | The Node is set up for it. This alone does not prove that it is connected |
| Not verifiable | No automatic check exists, for example for a pump on a PWM pin |
| Command | A request with an ID and an expiry that a Node may refuse |
| Intent | A request the Hub holds for a sleeping Node. It becomes a command only when the Node is awake |

## Names in code and on the wire

| Place | Form |
| --- | --- |
| Crates and images | `rhizo-hub`, `node-simulator`, `rhizo-node-app` |
| Types and fields | `NodeId`, `HubDb`, `node_id`, `hub_id`, `node_time_ms` |
| MQTT | `rhizo/v1/nodes/{node_id}/...`, `node.status`, `node.config`, `hub.time` |
| REST API | `/api/v1/nodes`, Cloud `/api/v1/hubs/{hub_id}` |
| Database | `nodes`, `node_events`, `node_capabilities`, Cloud `hub_instances` |
| Hub settings | `RHIZO_HUB__<SECTION>__<KEY>` |
| Broker password of a Node | `RHIZO_<NORMALIZED_NODE_ID>_PASSWORD`: the full Node ID in upper case, `-` becomes `_`. `node-01` gives `RHIZO_NODE_01_PASSWORD` |

Do not repeat a term that the context already gives: `RHIZO_NODE_01_PASSWORD`, not
`RHIZO_NODE_NODE_01_PASSWORD`, and the key `id` inside the Hub's own settings.

## When "device" and "edge" are still right

- **Device:** hardware in general or a term of another system: a USB, I2C or serial
  device, a phone, `/dev/ttyUSB0`, the `devices` list of Bench Wiring. Also the menu
  entry **Devices**, which holds the Hub, the Nodes and their Components together.
- **Edge:** the edge of a signal, a window or a range, "edge case", and the product
  name Rhizo Edge, also in the repository name and the Compose project `rhizo-edge`.

Never use "Edge" or "Edge Controller" for the Hub, or "device" for a Node.

## Historical documents

Reports in `docs/reports/`, recorded evidence and the original planning prompts keep
their old words. `edge`, `Edge Controller` and `device` there mean Hub and Node.
