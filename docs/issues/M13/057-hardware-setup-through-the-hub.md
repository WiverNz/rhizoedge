# Issue M13-057 - Hardware setup through the Hub

> **Execution scope, 2026-12-26:** **Software DONE; physical verification open.** After the
> first USB setup, soil probes, contacts, lights, the pump switch and monitors are set through
> the Hub; a pump's own range stays one USB step (SAFETY-007). Hub, simulator, ESP32-C3, three
> ESP32-C6 profiles and RP2350 built (not flashed), the whole flow checked in a browser against
> an isolated Hub, Hub and dashboard on the bench. The checks only the bench can do are listed
> in [bring-up](../../hardware/bring-up.md#m13-057-what-is-still-checked-by-hand). Does not gate
> the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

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
- [x] Typed hardware fields in `peripherals` (`config.hardware`): SEN0601 addresses and
  calibrations, tank, leak and tank-full contacts, pump supply switch, light channels, INA260,
  HUSB238, rain gauge, removal or narrowing of the pump range; no console line travels
- [x] One check in `node_app::remote` for ESP32, RP2350 and the simulator's rules: board table
  (`resources`), open dose (`watering`), new or wider pump range (`pump_limit`); stored whole
  with the version or not at all, pump and lights off, restart
- [x] An older Node is shown as needing newer firmware for those changes; the USB lines remain
- [x] Simulator: arms its pump only from a configuration after a restart, as the firmware
- [x] Diagnostics: Modbus exchanges counted by outcome, known I2C addresses probed with an empty
  write outside doses, actuators marked as commanded, not measured
- [x] DFR0845 pinout from DFRobot's V1.0 schematic and the observed bench wiring: T takes the
  board's TX, R feeds its RX
- [ ] A full bus scan and pin states (not planned: a probe of every address can disturb a bus)
- [x] Simulator and firmware declare SEN0601, SEN0641, INA260 and SH1106 alike; what differs
  by hardware is documented below
- [x] Pinout audit of the catalog against Bench Wiring, maker pages and the walkthroughs;
  contradictions recorded, one list of physical checks with meter criteria
- [ ] The hardware fields on a real board (next flash of `node-579814`) and every physical
  check of the [bring-up list](../../hardware/bring-up.md#m13-057-what-is-still-checked-by-hand)
- [ ] Each wiring guide checked on the bench with the part; pin plans of the boards other than
  the DevKitM-1 confirmed (M13-054, M13-055, ESP32-C6 profiles)
- [ ] Pump and soil calibration with real parts (M11-008, M10-006 and the cup checks of M11)

## Simulator and firmware

Since the final pass of 2026-12-26 the simulator declares what the firmware declares:
one SEN0601 `soil-1` at point `soil-1` with moisture, temperature and EC (moisture
calibrated by default, as after `soil-cal`; `--uncalibrated-soil` for a fresh probe;
`--legacy-soil-ids` for data made with `soil-0`/`ec-0`), `par-<address>`,
`power-<address>`, `display-0` for a fitted SH1106, a pump disarmed after a restart
until a configuration enables it, and Modbus counters in its diagnostics.

What stays different, because the hardware differs:

| Difference | Simulator | ESP32 | RP2350 |
| --- | --- | --- | --- |
| Pot scale and `tare` | Simulated | No scale driver | No scale driver |
| Pump range and compiled pause | None, so a range change is `pump_limit` | Set over USB, 60 s compiled | Set over USB, 60 s compiled |
| Updates, rollback, diagnostics (`manage`) | Boards with two slots | Two slots | Not offered: one slot |
| Deep sleep | Battery mode | Battery mode | Always on |
| Display picture | Declared, not drawn | Drawn | Drawn |
| I2C probe | The declared parts answer | Acknowledgement on the bus | Not in diagnostics (no `manage`) |
| Modbus counters | One exchange per probe and cycle, from the simulated outcome | Counted per exchange | Counted, not reported (no `manage`) |

## Pinout audit

Checked on 2026-12-26 against Bench Wiring (`/api/catalog`), the maker pages it cites,
the board profiles and the permanent walkthroughs. The resource tables match the board
profiles (UART TX/RX and I2C SDA/SCL in the same order on every board). The catalog now
uses the printed contact names (SEN0575 `D/T`, `C/R`; SH1106 `SCK`; SEN0454 `V+`; LS03
`1`, `2`; DFR0457 `control` and its two grounds), names the small parts each part needs
(pull-downs on pump and switch pins, I2C pull-ups, supplies, fuse, a level interface for
the SEN0368) and marks each pinout `observed`, `documented`, `unverified` or
`not_described`. Where sources disagree, the catalog says so and the bring-up list holds
the check: SEN0454 wire colours and its dry contact, SEN0368 output level and pin tables,
SH1106 pin order and rating, DFR0845 T/R (resolved on the bench: T takes the board's TX).
The HUSB238 and the Arducam Mega have no Bench Wiring type; their pinouts are not checked
here.

## Verification

```bash
cargo nextest run -p rhizo-board-resources -p rhizo-hub -p node-simulator -p rhizo-domain -p rhizo-mqtt-contract
cd firmware/node-app && cargo test
cd firmware/rp2350-node && cargo build --release --features board-pico2w
python scripts/firmware/esp-flash.py build      # in WSL; builds, does not flash
cd ui/rhizo-ui && cargo test && trunk build
```

Second end-to-end run on 2026-12-26, all through the interface: a Node registered by hand,
SEN0601, leak and tank contacts and SHT45 chosen and placed, the simulator `sim-new`
(`--board devkitm1`, no sensors) connecting and taking them through the Hub, kept over a
restart, telemetry arriving; a DFR0457 light added through the Hub, the pump shown as one USB
step and, once fitted, disabled until its settings were sent; three cup runs accepted; the
pump replaced (uncalibrated, switched off); a full-tank contact refused before sending, a
`config-reject` refusal with its reason, a second delivery, and a restore from the history
that removed the pump without giving it back.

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
firmware/node-app/src/{resources,config,remote,sensors,env}.rs
firmware/esp32-node/src/run.rs, firmware/rp2350-node/src/{node,main}.rs
migrations/hub/0001_initial.sql
ui/rhizo-ui/src/{setup_view,owner,manage,hardware}.rs
docs/hardware/catalog.json
```
