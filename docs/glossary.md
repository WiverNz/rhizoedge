# Glossary

The single list of product terms, approved on 2026-12-22. Living documents and
the interface use these words. If another document disagrees, this one wins.

## Product terms

| Term | Meaning | Русский | Deutsch | Español |
|---|---|---|---|---|
| **Rhizo Edge** | The whole product | Rhizo Edge | Rhizo Edge | Rhizo Edge |
| **Rhizo Hub**, Hub | The central local device. It runs the Edge Controller, the MQTT broker, the database and the management API | Хаб | Hub | Hub |
| **Rhizo Node**, Node | A connected microcontroller | Узел | Node | Nodo |
| **Component** | A sensor, pump, lamp or other hardware attached to a Node | Компонент | Komponente | Componente |
| **Rhizo Cloud**, Cloud | The optional cloud part. Never needed for local work | Rhizo Cloud, облако | Rhizo Cloud | Rhizo Cloud |

Product names are not translated. `ui/rhizo-ui/locales/` holds the exact
interface texts.

## Related terms

| Term | Meaning |
|---|---|
| Edge Controller | The main program on the Hub. It is software, the Hub is the device |
| Edge-first, offline-first | Principles: local decisions, no dependency on the Cloud |
| Technical ID | Permanent machine identifier: `edge_id`, `device_id`, `sensor_id`, `actuator_id` |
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

## Names that stay

These keep the old words, because a rename needs a migration or breaks compatibility:

| Place | Examples |
|---|---|
| MQTT | `rhizo/v1/devices/{device_id}/...`, `device.status`, `edge.time` |
| REST API | `/api/v1/devices`, `device_id`, `edge_id`, `edge_version` |
| Database | `devices`, `device_capabilities`, `component_names` |
| Environment | `RHIZO_EDGE__...` |
| Code | crates `edge-controller`, `device-simulator`; types such as `DeviceId` |

Read `device` there as Node, `edge` as Hub, and `sensor_id` or `actuator_id` as the
technical ID of a Component. "Device" is still right for something that is not a
Node, for example a USB device or a phone.

## Documents that keep the old words

Reports in `docs/reports/`, issues of the completed milestones M0-M8, the
project plan and the original planning prompts are historical and were not
rewritten. Code samples and older ASCII diagrams may also say `Edge` and `device`.
