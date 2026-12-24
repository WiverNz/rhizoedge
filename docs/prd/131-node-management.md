# PRD 131 - Node management

**Milestone:** M13 · **Status:** IN PROGRESS, management UI done 2026-12-22 · **Depends on:** M4, M12

Extends [PRD 040](040-node-registry-and-health.md) and
[PRD 130](130-multi-plant-home.md). Nothing here gates the first supervised
watering (M11). Terms: [glossary](../glossary.md).

## Summary

One place on the Hub to see every Node, what is attached to it, whether it is
healthy, and to do what that Node supports.

Designs: [hardware manifest](../architecture/hardware-manifest.md),
[management contracts](../protocol/node-management-proposals.md),
[Node OTA](../architecture/node-ota.md),
[threat model](../architecture/threat-model.md).

## Status of the functionality

### 1. Already implemented

- Many Nodes on one Hub, each with its own MQTT account and topic subtree.
- Registration on first contact. Connected, sleeping, isolated and reconciling
  are told apart. Last seen and expected wake are reported.
- Nodes declare sensors, actuators, health and compiled limits. The UI shows
  unfamiliar sensors in a generic view.
- Custom names for the Hub, Nodes and Components (2026-12-22).
- Telemetry interval and power mode change at runtime. A command waits for a
  sleeping Node as an intent.
- Bounded manual watering, pump stop, pump calibration, tare and leased lights.
- Command ID, expiry, deduplication, stored result and acknowledgement.
- Hub page, Node list, Node and Component pages, command history, change log and
  firmware list in the dashboard (2026-12-22, M13-018 to M13-022). Components and
  actions come from the manifest and the catalog.
- Local work without the Cloud. `hub_id` already keys the Cloud history.

### 2. Partially implemented

| Item | Missing |
| --- | --- |
| Node details | Boards flashed before the manifest do not report board, models, slots or commands |
| Battery | `battery_mv` is in the protocol. No current board measures it |
| Node list | No grouping by room, because rooms do not exist yet |
| Audit | Changes are recorded with their source, but without a person (M14-012) |
| Commands | Restart, diagnostics and scan (M13-023) are not built. The limits in the Node that they waited for exist (M14-016) |
| Provisioning | A script and serial commands. The tool is M13-002 |

### 3. Required for the current prototype

Nothing more. The first watering does not depend on this document.

### 4. Required before external access or production use

- TLS to the broker, per-Node certificates, separate broker accounts (M14-011, M14-013).
- API login, roles, audit and protected fleet operations (M14-012).
- Signed firmware with rollback (M13-025 to M13-028), then Secure Boot (M14-014).
- Backup with a tested restore (M13-008).

### 5. Future enhancements

- Staged rollout (M13-029), Hub self-update (M13-030).
- Several Hubs in Rhizo Cloud (M14-015).
- Plugins, zones and field radio, as already planned in M14.

## Functional requirements

| ID | Requirement | Issue |
| --- | --- | --- |
| F-131-01 | The Hub page shows Hub state, versions, services, and counts of Nodes by state and of Components by class | M13-019 |
| F-131-02 | The Node list can be searched, filtered by state, board, firmware and warning, and grouped by room, state or board | M13-019 |
| F-131-03 | Each Node shows ID, custom name, board, revision, firmware, connection, last seen, expected wake, power, link quality, Component count, update state and warnings | M13-018, M13-019 |
| F-131-04 | A value the hardware cannot give is shown as "not reported", never as zero or healthy | M13-019 |
| F-131-05 | Components and actions come from the manifest. A new Component of a known kind needs no UI change | M13-021, M13-022 |
| F-131-06 | Detected, responding, configured and not verifiable hardware look different | M13-021 |
| F-131-07 | An action the Node does not list is not offered, and the Hub refuses it if it is sent anyway | M13-023 |
| F-131-08 | Every action shows its state up to a result, including held for wake, expired and unknown | M13-024 |
| F-131-09 | Names of the Hub, Nodes and Components never change a technical ID | done |
| F-131-10 | One Node can be updated through the Hub without internet | M13-027 |
| F-131-11 | The list request returns summaries in pages. Details load only for the opened Node | M13-019 |
| F-131-12 | Plants, devices and settings are one interface at one address, the same in the browser and on the desktop | done |
| F-131-13 | Each Node has a [connection diagram](../architecture/hardware-manifest.md#connection-diagram) with its Components and their states. It needs only the manifest. Where a Bench Wiring drawing is linked, it shows parts and wires as drawn, follows a saved drawing by itself, and lists where the drawing and the Node differ | done |
| F-131-14 | All known hardware is listed with its support status, connected or not. A status needs its evidence, and missing data is named | done |
| F-131-15 | One activity log tells changes by the user, actions of the Hub, messages of Nodes and errors apart, with filters, search and pages | done |
| F-131-16 | The firmware page shows board, version and slots of each Node and why it cannot be updated. It offers no step that does not exist | done, updates in M13-025 and M13-027 to M13-030 |

### Node states in the UI

"Offline" and "faulted" are not the same thing, so they are shown separately:

- **Connection:** online, sleeping, offline (API: `isolated`), catching up (API: `reconciling`).
- **Attention:** a fault, a warning or none. A sleeping Node can also have a fault.

The Hub page counts one connection state per Node. "Faulted" is a separate
count, so the numbers may add up to more than the total.

## Scale

| Nodes | What must hold |
| --- | --- |
| 1 | The same list with one row |
| 10 | One screen, warnings first |
| 100+ | Pages of 50, filters on the Hub, counts from one query, no request per Node |

SQLite, one broker and one Hub process stay. A load test with simulated Nodes
gives the real limit before a number is promised. The browser test runs 100
simulated Nodes on one computer.

## Wireframes

Hub page:

```text
+------------------------------------------------------------------+
| Home Hub  (home-01)                     Hub v0.1.2   [Rename]     |
| Broker OK   Database OK 41 MB   Control loop OK   Cloud off       |
+-----------+-----------+-----------+-----------+------------------+
| 12 Nodes  | 8 online  | 3 asleep  | 1 offline | 1 with a fault   |
| 21 sensors, 5 actuators                | 2 firmware updates      |
+------------------------------------------------------------------+
| Search [________]  State [All]  Board [All]  Group by [Room]      |
+------------------------------------------------------------------+
| Kitchen                                                          |
| ! Basil node     ESP32-C3   v0.1.2   offline   seen 3 h ago      |
|   Window node    ESP32-C6   v0.1.2   online    -58 dBm   3 comp. |
| Bedroom                                                          |
|   Fern node      ESP32-C6   v0.1.1 ^ asleep    wakes in 7 min    |
+------------------------------------------------------------------+
```

Node page:

```text
+------------------------------------------------------------------+
| < Nodes    Window node  (node-01)                 [Rename]  |
| online, seen 8 s ago   -58 dBm   always on   up 4 d               |
| ESP32-C6, FireBeetle 2, rev 1.0     firmware 0.1.2                |
+------------------------------------------------------------------+
| Components                                                       |
|  Soil probe    soil-1    responding        34 %   21.8 C   OK    |
|  Pump          pump-0    not verifiable    off, disabled         |
|  Lamp          light-0   not verifiable    60 %, lease 2 min     |
+------------------------------------------------------------------+
| Pump:  [Water 20 ml]  [Stop]      Limits: 20 s, 80 ml, 500 ml/day |
| Node:  Interval [60 s]  Power [Always on]  [Diagnostics]          |
|        [Restart]  [Update to 0.1.3]                               |
+------------------------------------------------------------------+
| Last actions                                                     |
|  10:14  Diagnostics   completed                                  |
|  09:50  Water 20 ml   refused: tank level unknown                |
+------------------------------------------------------------------+
```

Update dialog:

```text
+------------------------------------------------------------------+
| Update Window node: 0.1.2 -> 0.1.3                               |
| Board matches   Signature valid   Pump is off and stays off       |
| [x] Download  [x] Verify  [>] Restart  [ ] Self-test  [ ] Confirm  |
| If the new version does not confirm, the Node returns to 0.1.2.   |
|                                                        [Cancel]  |
+------------------------------------------------------------------+
```

## Non-goals

- Enterprise fleet management, multi-tenancy.
- Bulk manual watering. It stays deliberately absent.
- Any setting that raises a compiled Node limit.

## Acceptance criteria

- [ ] With simulated Nodes, 1, 10 and 100 Nodes are usable and the counts match the registry.
- [ ] A Component of a known kind appears without a UI change.
- [ ] An old firmware without a manifest still works and is marked as limited.
- [ ] No action runs after its expiry, including after a reconnect or a wake.
- [ ] The failed-update cases in the [OTA design](../architecture/node-ota.md) end on a working image.
