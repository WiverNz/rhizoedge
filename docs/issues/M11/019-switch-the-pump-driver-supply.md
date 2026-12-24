# Issue M11-019 - Switch the pump driver's supply with a DFR0457

> **Status, 2026-12-24:** **IN PROGRESS.** Software done and tested on the host; the image builds
> for the ESP32-C3. Not flashed, nothing wired. Gates the first supervised dose. See
> [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 110](../../prd/110-real-pump-and-safety-hardware.md) ·
**ADR:** [ADR-032](../../adr/032-pump-supply-switch-and-usb-c-pd-power.md) §1 ·
**Depends on:** M11-001

## Context

An EN reset can cut a DFR0523 stop pulse to a forward width, and the driver's behaviour without
pulses is unknown ([test plan](../../hardware/dfr0523-signal-loss-test.md)). With a DFR0457 in the
supply line the driver has no power outside a dose, so a truncated pulse finds nothing to drive.

## Scope

- `PumpSupply` and `drive_supplied` in `firmware/node-app/src/pump_run.rs`: power on after stop
  pulses, settle, forward, stop, supply off on every path. A lost permission (emergency stop,
  interlock, disarm) and the run guard cut the supply first and at once, without the 60 ms hold of
  a planned end. `drive` keeps the old timing.
- `provision pump-switch dfr0457|none`, stored in `WaterInputs`; resource group `pump.switch`
  claimed before lights and the camera.
- ESP32-C3 DevKitM-1: GPIO4 (light 2) as the enable, low at construction, low in the run guard,
  held low in deep sleep. A provisioned switch the board cannot build latches a pump fault.
- `actuators[].supply_switch` in the status; Hub component JSON and UI show it.
- Bench Wiring: steps B5, C0-C3 and D2 of
  [`m11-pump-first-dose`](../../wiring/m11-pump-first-dose.json).

## Non-goals

- An independent hardware timer. The DFR0457 is driven by the same MCU (ADR-032 §1).
- A `pump.switch` group on the ESP32-C6 and RP2350 profiles before their boards are on the bench.

## Acceptance

- [x] Host tests: the supply is off after a dose, a refusal, a stop while settling, an interlock,
  a failed stop and a failed switch-on; a lost permission cuts the supply before the stop pulses
  and without a hold; the firmware maximum still holds; the old sequence without a switch is
  unchanged.
- [x] The allocator gives GPIO4 to the switch and refuses light 2 and the SPI camera; boards
  without the group refuse it.
- [x] ESP32-C3 image builds; clippy clean.
- [ ] DFR0457 off-state measured with the control input open (B5).
- [ ] Back-feed through D with the switch off measured, with RD 1 kΩ (C2).
- [ ] One EN reset on the scope: GPIO4 and driver + stay low (C3).
- [ ] One EN reset during a dry run with the supply on: GPIO4 and driver + fall at once, the motor
  stops and does not restart after boot (D2).
- [ ] Settle time (300 ms) and stop hold (60 ms), both preliminary, checked on the real driver.

## Physical checks (one at a time, with the owner)

1. B5: VIN from the GlobTek, VOUT and control open: VOUT below 0.2 V.
2. C0: flash and provision, with the owner's separate approval.
3. C2: disarmed, stop pulses, switch off: DFR0523 + below 0.5 V.
4. C3: one EN reset, CH3 GPIO4, CH4 driver +.
5. D2: after D1, one EN reset during a short dry run, CH3 GPIO4, CH4 driver +.
