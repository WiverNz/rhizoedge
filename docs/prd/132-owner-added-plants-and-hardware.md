# PRD 132 - Own plants, hardware and Node configuration

**Milestone:** M13 · **Status:** DONE for the prototype 2026-12-23, hardware setup through the Hub 2026-12-26 (M13-057); consent before release in M14-017 · **Depends on:** PRD 131, M12

What the owner adds by hand: plants and species that are not in the catalog,
photos, the hardware that stands near a Node or plant, own hardware models,
where things are on the diagram, and the Component setup of a Node. Nothing
here gates the first supervised watering (M11). Terms: [glossary](../glossary.md).
Issue: [M13-033](../issues/M13/033-own-plants-hardware-and-node-setup.md).

## Principles

- **Apart from the built-in catalogs.** Own species, models, hardware and
  pictures live in their own tables. An update replaces the catalogs that come
  with the program, never these tables, and they never change a catalog entry.
- **Placement is not wiring.** A piece of hardware next to a Node has no
  electrical connection until the owner says how it is connected. The diagram
  draws a solid line only then.
- **A model brings no driver.** An own model may link to a built-in model or
  board that has a driver. Linking changes nothing a Node can do.
- **Nothing counts as applied before the Node confirms it.** Desired, applied
  and observed stay three things.
- **No remote GPIO, no bypass.** Only monitoring-only peripherals travel over
  MQTT. Pumps, lights, soil probes and tank or leak inputs stay USB
  provisioning after their safety checks. Compiled limits stay in the Node.

## Functional requirements

| ID | Requirement | State |
| --- | --- | --- |
| F-132-01 | Own species with name, scientific name and description, offered next to the built-in plant catalog | done |
| F-132-02 | A plant has a description, an own species and a cover photo that replaces the catalog picture | done |
| F-132-03 | Photos are uploaded, replaced, deleted, dated and listed by date per plant, species, own model and piece of hardware | done |
| F-132-04 | Every upload is decoded and encoded again as JPEG: JPEG, PNG and WebP only, at most 15 MB and 12000 px a side, scaled to 2048 px, a 400 px thumbnail, EXIF and GPS removed, turned upright | done |
| F-132-05 | Photos are stored in the Hub database, so they work offline and a database backup contains them | done |
| F-132-15 | With the Cloud on, plant photos are copied there by themselves: retried while the Cloud is away, never twice, deleted there when deleted here. HTTPS, or HTTP only inside the local network; an optional bearer token; the Cloud checks the checksum and the JPEG | done 2026-12-23; asking first is [M14-017](../issues/M14/017-ask-before-photos-leave-the-hub.md), required before a public release |
| F-132-17 | The Hub page shows the Cloud connection (off, in step, sending, not reachable), the last delivery and what waits or was refused, from `GET /sync/status` | done 2026-12-23 |
| F-132-16 | A piece of hardware can be added from a built-in catalog entry; an own species has its page with photos and its plants | done 2026-12-23 |
| F-132-06 | Pieces of hardware with name, category, maker and model, built-in catalog entry or own model, characteristics by category plus own ones, notes, location, Hub, Node, plants, connection if known, installed or planned, photo; edit and delete | done |
| F-132-07 | Own hardware models with characteristics, interfaces, documentation link, picture, an optional link to a built-in driver, and several pieces of one model | done |
| F-132-08 | The diagram of a Node shows detected and configured Components, hardware added by hand, planned hardware, extra Bench Wiring parts and plants. Boxes can be moved with the mouse or the arrow keys, the arrangement is saved, categories hidden, actual and planned views switched, details opened by a click | done |
| F-132-09 | Saved arrangements are the owner's own and a Bench Wiring drawing never writes them | done |
| F-132-10 | A Node's Component setup can be edited: add, change model, address, pins and point (advanced mode), several of one model, take out of service, remove; current and pending setup shown | done |
| F-132-11 | Before sending, the plan is checked for board interfaces, driver support, GPIO, I2C and Modbus conflicts, interface limits, known supply needs and plants whose watering would be refused | done |
| F-132-12 | Each change says how it is applied: on the Hub, through the Hub without USB, over USB with the `provision` lines, or only with new firmware | done |
| F-132-13 | The last confirmed setup is kept, and one action restores it. A Node that refuses a configuration keeps its previous one (mqtt-v1 §5.7), and the plan says so | done |
| F-132-14 | Taking a sensor out of service (M13-032) keeps its name and bindings, raises no fault and reads as missing for every watering decision | done |
| F-132-18 | The plan is checked against the board's own resource table, the one the firmware checks at boot ([ADR-033](../adr/033-hardware-setup-through-the-hub.md)): groups, shared units, I2C addresses, limits; strapping, USB and console pins are named | done 2026-12-26 ([M13-057](../issues/M13/057-hardware-setup-through-the-hub.md)) |
| F-132-19 | An automatic suggestion fills in ids, I2C and Modbus addresses and light channels of new Components; the owner may change them (advanced mode: channel, role, address) | done 2026-12-26 |
| F-132-20 | A setup is `applied`, `pending`, `applying`, `rejected` with the Node's reason (`config_rejected`) or `failed`; every saved, sent, applied, refused, restored and replaced setup is in a history, and any of them can be wanted again | done 2026-12-26 |
| F-132-21 | No setup is sent and no part replaced while a watering command of the Node is open | done 2026-12-26 |
| F-132-22 | A Node can be registered with id, board, name, role and location before it connects; its plan and wiring are prepared, nothing is sent, and registering grants no access | done 2026-12-26 |
| F-132-23 | A guided setup: board, name and role, hardware, wiring, send and check, plants | done 2026-12-26 |
| F-132-24 | A wiring guide per setup: board pins with roles, part contacts, converters, supply and warnings from Bench Wiring, console lines, walkthrough links, JSON download; marked as generated and not verified | done 2026-12-26 |
| F-132-25 | Pump calibration from measured cup runs of `command.calibrate`, with spread and checks against the contract and the Node's range; the rate goes out only with the pump settings | done 2026-12-26 with the simulator |
| F-132-26 | A calibration belongs to one physical piece: a replacement starts uncalibrated, a pump is switched off, soil references from before are marked stale; simulated calibrations are kept apart | done 2026-12-26 |
| F-132-27 | Diagnostics of a Node and each Component: state, readings and spread, errors, pump refusals, signal, uptime, memory, versions, events; what is not available is named | done 2026-12-26 |

## Applying a setup without USB

`node.config` carries an optional `peripherals` block
([mqtt-v1 §5.7](../protocol/mqtt-v1.md#57-nodeconfig--config-retained-hub--node)).
It switches only the SHT45, VEML7700, a SEN0641 on the RS485 bus and the
SH1106 display. A Node applies it only if its manifest lists
`config.peripherals` in `commands`; any other Node ignores it, and the plan
offers USB lines instead.

| Where | State |
| --- | --- |
| Contract (`PeripheralConfig`) | Done, validated, Copy, optional |
| Hub | Sends it with the pump off, like every configuration built from storage. Applied when the Node reports that `config_version` |
| Simulator | Applies it, persists it, and declares `config.peripherals`. Tested |
| `firmware/node-app` | `config::apply_with_peripherals` checks it as `provision` would, stores it in the provisioning with the version, and counts a change against the settings budget even with the pump off, so restarts cannot loop |
| ESP32 image | Done 2026-12-23. Stores to NVS, switches pump and lights off, restarts to build the buses again, and lists `config.peripherals`. On the ESP32-C3 (`node-579814`): SH1106 on and off through the Hub, each confirmed by the reported version and manifest; settings and Node ID kept over two USB flashes |
| RP2350 image | Ignores the block and does not list the feature |

## Limits of the prototype

- Plant photos go to the Cloud without asking (owner's decision for the
  prototype). M14-017 must be done before any public release.
- On the bench the SH1106 was configured remotely but did not answer: its
  wiring is unverified, so the display path itself stays unproven.
- Photos of species and hardware stay on the Hub.
- Pumps and lights cannot be taken out of service: they would need their own
  stop rules. A manual dose ignores the control moisture reading, so a control
  sensor out of service blocks automatic watering, and a required leak or tank
  sensor out of service blocks every dose.
- Addresses are the owner's statement, and an address is no proof of a model.
  Pins come from the board table (ADR-033); on a board without one they stay
  the owner's statement. Nothing reads them back from a Node.
- Sending peripherals switches the pump off until its setup is sent again, as
  for an interval or power change.
