# ADR-033 - Hardware setup through the Hub

**Status:** Accepted 2026-12-26 at the owner's request.
**PRD:** [PRD 132](../prd/132-owner-added-plants-and-hardware.md) ·
**Issue:** [M13-057](../issues/M13/057-hardware-setup-through-the-hub.md) ·
**Relates to:** [ADR-025](025-hardware-manifest.md) (catalog and manifest),
[ADR-031](031-modular-universal-node-and-esp32-s3.md) §2 (resource claims),
[ADR-012](012-node-identity-and-provisioning.md) (identity and provisioning)

## Context

After connecting hardware, the owner wants to add, configure, check and
calibrate it in the Hub interface, not in source code or at the serial console.
The pieces existed separately: the hardware catalog, the Component plan with
desired, applied and observed setups (PRD 132), monitoring peripherals over
`node.config`, Bench Wiring drawings, and the firmware's board resource tables.
Three gaps made a guided setup impossible: the Hub checked pins as plain
numbers while the firmware checks resource groups of its board; a Node that
refused a configuration said nothing about why; and nothing tied a calibration
to one physical part.

## Decision

1. **One board table, shared.** The resource tables and the allocator move from
   `firmware/node-app` into the `no_std` crate `crates/board-resources`. The
   ESP32 and RP2350 images re-export their board's table from it, the simulator
   checks a configuration with it, and the Hub checks a plan with it before
   anything is sent. A model table (`models::MODELS`) says which group each
   model claims and which I2C addresses it can have; a test compares the
   addresses with the drivers and another the catalog with the table. Pins stay
   compiled into the image: choosing "pins" in the interface means choosing a
   group the board offers (a light channel, the full-tank contact), an address,
   or a role. No pin is assigned at run time.
2. **Pin facts explain, never permit.** Strapping, USB, flash and console pins
   per chip come from the datasheets and are shown as notes. A board whose pin
   plan was not checked on a delivered board says so.
3. **A refusal carries a reason.** `node.status` gets the optional
   `config_rejected` (mqtt-v1 §5.5). The Hub shows a setup as `applied`,
   `pending`, `applying`, `rejected` (with the reason) or `failed` (no
   confirmation in time), and keeps every saved, sent, applied, refused,
   restored and replaced setup in `node_config_history`.
4. **Restoring is wanting.** A plan from the history becomes the wanted setup;
   it is checked and sent only by `apply`. No plan contains a pump permission,
   and every configuration built from storage leaves the pump off, so no
   restore brings back an earlier permission.
5. **Nothing changes during a dose.** `apply` and a replacement are refused with
   `watering_in_progress` while a watering command of the Node is open.
6. **A calibration belongs to one piece.** `component_units` counts the pieces in
   one place; a replacement starts a new piece, and a calibration of another
   piece or model is shown but never applied. A pump replacement also switches
   the pump off. Pump calibration measures runs of the existing
   `command.calibrate`, which goes through the Node's full gate; the rate comes
   from `rhizo_domain::calibration::pump_rate` and reaches the Node only with
   the complete pump settings a person sends, which is how a pump is enabled
   anyway. Soil references stay per plant (M10-006); one taken before a
   replacement is marked stale.
7. **Simulated is marked.** `hardware.simulated` says that a Node is the
   simulator; its calibrations are stored with `source = 'simulated'`.
8. **Registering is not trusting.** A Node can be registered by id and board
   before it connects, so its plan and wiring can be prepared. It still needs
   its own broker account and USB provisioning; registration grants nothing.
9. **The wiring guide is generated, not verified.** It combines the board table,
   the catalog's `setup.connections` and the Bench Wiring part descriptions, and
   links the permanent walkthroughs. It is never written into the bench state.

10. **Hardware through the Hub (2026-12-26).** The typed `peripherals` block
    grows fields for soil probes and calibrations, contacts, the pump supply
    switch, lights, power monitors, the PD sink and the rain gauge, applied by a
    Node that lists `config.hardware`. Firmware and simulator check them with
    the same code (`node_app::remote`), against the board table, and refuse
    during a dose. No console line travels and no command is run. Contact
    inversion, the network, identity and a new or wider pump range stay USB:
    each would let the Hub loosen what a Node enforces. The Hub may narrow the
    pump range or remove the pump, which only tightens.
11. **Diagnostics name their evidence.** Modbus exchanges are counted by
    outcome, I2C addresses the catalog knows are probed with an empty write,
    never during a dose and never all addresses. Readings are `reported`,
    actuator outputs `commanded` (a commanded output is no measured voltage),
    contacts `not_verifiable`.

## Consequences

- The Hub refuses before sending what the Node would refuse at boot.
- After the first USB setup, soil probes, contacts, lights, switches and
  monitors are set through the Hub (§10). A pump is fitted once over USB.
- A full bus scan and pin states are not available; diagnostics say so.
- The ESP32 and RP2350 images report `resources`, `watering` and `pump_limit`
  as the simulator does (since 2026-12-26).
