# Issue M11-017 - Write a bench program for pump signal faults

> **Status, 2026-12-22:** **POSTPONED by the owner, required before the first water.** Ask the owner before writing and flashing it. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 110](../../prd/110-real-pump-and-safety-hardware.md) · **Depends on:** M11-001

## Context

A crash during watering means forward pulses and then silence. The Node firmware sends no forward pulses while the pump is disabled and cannot be made to hang, so it cannot show this case.

## Goal

Know what the DFR0523 does when the Node fails during a dose.

## Scope

- A separate program, flashed on `node-579814` only for this test, with the same pulse output as the Node: GPIO5, 50 Hz
- Forward for 2 s, then on command: silence, EN reset, watchdog reset, software restart
- Single short pulses of a chosen width
- Series 11 of the [test plan](../../hardware/dfr0523-signal-loss-test.md)

## Non-goals

- Any change to the Node firmware
- Water in the pump

## Dependencies

- M11-001

## Implementation notes

An example next to `firmware/esp32-node/examples/oled_probe.rs`, without Wi-Fi. It must not open or write NVS, so settings and the daily total stay. The wiring of series 1-10 stays as it is, the driver runs from the 5.95 V adapter. Run it after series 1-10, then flash the Node firmware back with `scripts/firmware/esp-flash.sh flash` and check the soil readings. Forward stops by itself after a fixed time.

## Acceptance criteria

- [ ] The owner approved writing the program and flashing it on `node-579814`.
- [ ] The Node firmware is back, with unchanged settings and a soil reading every 10 s.
- [ ] Five records for each case, with the motor and without water ([variant A](../../hardware/dfr0523-signal-loss-test.md#variant-a-with-the-motor-without-water-preferred)).
- [ ] The time from the last pulse to output off is in the test plan, with the decision.

## Verification

```bash
python3 -I local/evidence/dho814/dfr0523-failsafe/analyze.py <record>
```

## Tests required

- The bench series above.

## Documentation impact

- Result in the test plan and in M11-001.

## Files likely affected

```text
firmware/esp32-node/examples/
docs/hardware/dfr0523-signal-loss-test.md
```
