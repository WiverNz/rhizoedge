# Issue M13-057 - Hardware setup through the Hub

> **Execution scope, 2026-12-26:** **DONE in software, with simulated Nodes.** Hub, simulator,
> ESP32-C3 and RP2350 images built (not flashed), interface checked in a browser against an
> isolated Hub. Physical checks stay with the bring-up of each part. Does not gate the first
> supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 132](../../prd/132-owner-added-plants-and-hardware.md)
(F-132-18 to F-132-27) · **Decision:** [ADR-033](../../adr/033-hardware-setup-through-the-hub.md) ·
**Depends on:** M13-033, M13-047

## Goal

After connecting a part, the owner adds, configures, wires, calibrates and checks it in the Hub
interface; source code, configuration files and the console stay for the first USB setup and for
actuators after their safety checks.

## Acceptance criteria

- [x] One board table for firmware, simulator and Hub (`crates/board-resources`); the Hub refuses
  pin, group, I2C address and limit conflicts before sending, naming both claimants
- [x] Catalog entries carry `setup` (how applied, connections, parameters, extra parts,
  calibration, diagnostics, walkthrough) and a derived `status`; a test compares them with the
  shared model table
- [x] Automatic suggestion of ids, I2C and Modbus addresses and light channels, changeable by hand
- [x] Setup states `applied`, `pending`, `applying`, `rejected` with the Node's reason, `failed`;
  `config_rejected` in `node.status` from simulator, ESP32 and RP2350 images
- [x] History of setups and restore of any of them as the wanted one, sent only by `apply`
- [x] No setup is sent and no part replaced while a watering command is open
- [x] Nodes registered before they connect, with board, name, role and location; their plan and
  wiring guide prepared and checked, nothing sent until they connect
- [x] Wiring guide per setup: exact board pins and roles, part contacts, converters, supply from
  Bench Wiring, warnings, provisioning lines, walkthrough links, download as JSON
- [x] Pump calibration from measured cup runs of `command.calibrate`, with stability, checks
  against the contract and the Node's range, acceptance and history; the rate is sent only with
  the pump settings; a replaced pump starts uncalibrated and is switched off
- [x] Soil calibration page: raw readings and their spread, references per plant, stale after a
  replacement
- [x] Diagnostics page per Node and Component; unavailable checks are named
- [x] Simulated calibrations kept apart (`hardware.simulated`)
- [x] Simulator: board tables, `config-reject` fault; scenarios checked against a real Hub, MQTT,
  SQLite and the interface (see Verification)
- [ ] Bus scan and pin states (M13-023 scan after M14-016)
- [ ] `resources` reported by the ESP32 image itself at the `node.config` that causes it
- [ ] Each wiring guide checked on the bench with the part; pin plans of the boards other than
  the DevKitM-1 confirmed (M13-054, M13-055, ESP32-C6 profiles)
- [ ] Pump and soil calibration with real parts (M11-008, M10-006 and the cup checks of M11)

## Verification

```bash
cargo nextest run -p rhizo-board-resources -p rhizo-hub -p node-simulator -p rhizo-domain -p rhizo-mqtt-contract
cd firmware/node-app && cargo test
cd firmware/rp2350-node && cargo build --release --features board-pico2w
python scripts/esp-flash.py build      # in WSL; builds, does not flash
cd ui/rhizo-ui && cargo test && trunk build
```

End to end on 2026-12-26 with an own Mosquitto on 127.0.0.1:18890, a Hub on 127.0.0.1:18190
with its own database, simulators `sim-devkit` (`--board devkitm1`) and `sim-c6`
(`--board firebeetle2-esp32c6`) and the interface on 127.0.0.1:18192; the bench was not
touched. Checked: Node listed and registered by hand, plan with a refused camera after two lamps,
suggestion, send and confirmation, refusal with `resources` and a second delivery after the fault
was lifted, restart of the Node with the setup kept, a broker outage during apply confirmed after
reconnection, three cup runs into a simulated calibration, wiring guide and diagnostics.

## Files

```text
crates/board-resources/
crates/hub/src/api/{components,setup,setup_tests,catalog,hardware}.rs
crates/domain/src/calibration.rs
crates/mqtt-contract/src/payload/status.rs
crates/node-simulator/src/{node,cli}.rs
firmware/node-app/src/{resources,config}.rs
firmware/esp32-node/src/run.rs, firmware/rp2350-node/src/{node,main}.rs
migrations/hub/0001_initial.sql
ui/rhizo-ui/src/{setup_view,owner,manage,hardware}.rs
docs/hardware/catalog.json
```
