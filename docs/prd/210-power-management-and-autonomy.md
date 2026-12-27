# PRD 210 - Power management and autonomous operation

**Milestone:** M13 · **Status:** 2026-12-27: software implemented and tested with simulated
Nodes against a real Hub, broker, SQLite and dashboard; deployed on the bench; **no physical
measurement yet** · **Depends on:** PRD 090, PRD 131, PRD 132, ADR-018, ADR-034
**Decision:** [ADR-035](../adr/035-power-profiles-and-autonomy.md), fuel gauges [ADR-036](../adr/036-battery-fuel-gauges.md) ·
**Hardware:** [power data and measurement procedures](../hardware/power.md) ·
**Issue:** [M13-058](../issues/M13/058-power-profiles-and-autonomous-node.md) ·
**Walkthrough:** `docs/wiring/archive/autonomous-node-2.json` (archived)

## Goal

The owner takes a second Node, connects sensors and a USB power bank, sets it up through the Hub,
leaves it away from the computer and checks plant, energy and availability from the Hub. The same
model later carries batteries and solar power. Monitoring first; pumps and lights stay on
always-on profiles.

## What existed before

| Part | Already there (reused) |
| --- | --- |
| Sleep | ADR-018 battery mode: announced sleep, Hub-computed wake window, `sleeping` / `isolated`, one deep-sleep call site, awake holds, RTC-retained state (`node-app/src/power.rs`) |
| Limits | M14-016: longest sleep 1 h by message, 10 min awake per day and after reset, low-battery cut-off of that window |
| Commands to a sleeping Node | Intents minted at delivery (ADR-018 §3); retained configuration taken at the next wake |
| Network | Bounded wake when the Hub is unreachable (at least 30 s), unannounced sleep, offline buffer and replay with deduplication |
| Monitoring | INA260 and HUSB238 drivers and telemetry; lamp energy statistics (`environment::energy_wh`) |
| Alerts | ADR-034 episodes, debounce, cooldown, acknowledgement, automatic resolution |
| Simulator | Battery wake cycle on virtual time, offline ring buffer, fault injection |

## Requirements

| Id | Requirement | State 2026-12-27 |
| --- | --- | --- |
| F-210-01 | Profiles Performance, Balanced, Eco, Ultra Low Power, Adaptive, Custom with measurement and transmission interval, network window, sleep kind, actuator permission, adaptive bounds | Implemented (`rhizo_domain::energy`) |
| F-210-02 | A profile becomes the existing `node.config` fields; no new topic, no contract change; a Node without a chosen profile is not touched | Implemented, tested |
| F-210-03 | Profiles are checked against the Node (battery mode, sleep limits), its actuators and its power source; refusals and warnings with a suggested alternative; warnings need an explicit acceptance | Implemented, tested |
| F-210-04 | Sleeping profiles refused while a pump or lights are set up | Implemented, tested |
| F-210-05 | Separate transmission interval refused until a firmware batches readings across sleep | Implemented (refusal); batching **not implemented** |
| F-210-06 | Light sleep refused: no firmware implements it | Implemented (refusal) |
| F-210-07 | Power source model: USB supply, power bank, USB PD, battery, DC, solar, hybrid, unknown; capacity, cell voltage, Wh, measured usable Wh, efficiency, behaviour at small loads and whether it was checked, switch-off current, monitor, thresholds, budget, voltage range, shared system name | Implemented |
| F-210-08 | A power bank that switches off at small loads refuses deep sleep; unknown or unchecked behaviour is a warning; the alternative is Balanced | Implemented, tested |
| F-210-09 | Availability online, sleeping, wake late, wake overdue, offline, unknown, derived from the existing Hub state; an absence never names a cause | Implemented |
| F-210-10 | No `node.offline` alert for an announced sleep; one when the wake is overdue | Existing behaviour, re-checked end to end |
| F-210-11 | Maintenance mode: bounded (5-240 min), starts at the Node's next contact, keeps it always-on, ends by timeout, by the owner or when the request lapses, waits for an update in progress, restores the profile; no pump, no safety change | Implemented, tested |
| F-210-12 | Energy in Wh; estimate as a range with its basis and assumptions; runtime from full and remaining runtime only from a stated energy and a stated start; no state of charge from a USB voltage | Implemented, tested |
| F-210-13 | Energy integration of INA260 power with gaps and coverage, per day; missing readings shown as missing | Implemented (reuses `environment::energy_wh`) |
| F-210-14 | Adaptive energy states normal, energy saving, low, critical, recovery, with hysteresis; unknown when there is no basis; interval only longer, within the owner's bounds, at most one change per hour | Implemented, tested |
| F-210-15 | Alerts `power.energy_low`, `node.wake_failures`, `power.budget`, `power.supply_range` on the ADR-034 engine; journal events for profile, maintenance, energy state and adaptive interval | Implemented, tested |
| F-210-16 | Energy page, Node energy page, calculator on the Hub's model, board capability matrix, four languages | Implemented, checked in a browser |
| F-210-17 | Simulator: virtual power bank in Wh with efficiency, awake and asleep current, depletion, switch-off at small loads, cut, restore, recharge; power mode kept across a reboot | Implemented, tested |
| F-210-18 | Power and switch-off data of the components in the hardware catalog, with quality | Implemented for the parts with documented figures; the rest marked unknown |
| F-210-19 | Physical walkthrough and measurement procedures for Node 2 | Written, **not run** |
| F-210-20 | Measured profile characteristics stored per configuration (awake, sleep current, energy per wake) | Through `measured_usable_wh` and the calculator's measured currents; a per-profile measurement table is open |
| F-210-21 | Battery fuel gauges MAX17043, BQ27441-G1A/G1B and DFRobot DFR0528 behind one Node interface, with DFR0563 and SparkFun Battery Babysitter as modules on known chips ([M13-059](../issues/M13/059-battery-fuel-gauges.md)) | Implemented, register-level tests; no module bought |
| F-210-22 | Readings a gauge does not measure are unavailable, never 0; a remaining energy from a gauge is an estimate | Implemented, tested |
| F-210-23 | BQ27441 configured with Design Capacity, Design Energy, Terminate Voltage and Taper Rate (CONFIG UPDATE, checksum, seal), restored after a gauge reset, never configured on another variant | Implemented, tested on a register model |
| F-210-24 | Battery profiles declared in the catalog (LaskaKit 6060100 planned), chosen on the Energy page, capacity editable, compatibility with each gauge module | Implemented, tested |
| F-210-25 | DFR0528 cut-off and restart by firmware version: critical level above the cut-off; simulator cuts and restarts | Implemented, tested |
| F-210-26 | Gauge state of charge drives the remaining share and Adaptive; gauge battery power feeds Energy History; `power.gauge` alert | Implemented, tested |
| F-210-27 | Wiring and walkthroughs for the three modules on ESP32-C3, ESP32-C6 and Pico 2 W | Written, **not run** |

## Not in scope, or later

- Batched telemetry across deep sleep, light sleep, GPIO wake, Wi-Fi power-save settings set by the
  firmware (the SDK default is used), peripheral power switching by profile.
- Charge control, solar MPPT, battery chemistry; artificial keep-alive loads (never by default).
- Autonomous watering on a sleeping Node: needs its own physical verification of the whole wake,
  pump, monitoring and cut-off chain.
- A remaining-charge percentage of a USB power bank: not available.

## Acceptance

Software: the requirements above marked implemented, the scenarios in M13-058 run against a real
Hub, broker and SQLite with simulated Nodes, the pages checked in a browser, the bench updated
without changing node-579814. Physical: the Node 2 walkthrough, separately.
