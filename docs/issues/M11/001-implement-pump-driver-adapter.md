# Issue M11-001 - Implement the real pump driver adapter

> **Execution scope, 2026-11-22:** **Status: IN PROGRESS - software only.** Apply the current milestone PRD prototype scope and [testing policy](../../testing/strategy.md). Only relevant tests and a basic smoke are required; extended campaigns below are backlog reference, not mandatory local reruns. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 110](../../prd/110-real-pump-and-safety-hardware.md) · **Depends on:** M9-005, M9-011, M9-012

**2026-12-20:** DFR0523 servo-pulse driver implemented. No motor has been powered.

**2026-12-24:** the driver supply can be switched by a DFR0457 so that it is on only during a
dose ([M11-019](019-switch-the-pump-driver-supply.md)); this contains the truncated pulse.

**2026-12-22:** the stop pulse is measured, 1499 µs at 50 Hz. An EN reset inside a pulse cuts it to
531-1339 µs, which reads as forward ([measurement](../../hardware/rigol-dho814.md#gpio5-pump-signal-no-pump-connected)).

## Context

Use DFR0523's integrated driver. A generic MOSFET gate-low assumption does
not establish its off-state. Verify waveform, signal compatibility and loss-of-
control behavior before motor power; see PRD 110 prototype scope.

## Goal

Drive a real pump safely.

## Scope

- Real adapter behind the existing Pump interface, using verified DFR0523 control timing.
- Separate verified pump supply and safe power wiring.
- Duration from conservative calibration, clamped to firmware limits.
- Actual runtime reported; no raw/bypass actuation path.

## Non-goals

- The run guard (M11-002).

## Dependencies

- M9-005
- M9-011
- M9-012

## Implementation notes

Inspect the current board profile and actual hardware before selecting pins.
Verify the real driver's startup/reset and absent-signal behavior with motor
power disabled. Document the confirmed waveform/off-state; do not invent pulse
timing from conflicting specifications or add a generic MOSFET by default.

## Acceptance criteria

- [ ] Adapter uses the confirmed DFR0523 control interface and existing shared command gate.
- [ ] Duration is computed, measured and clamped to firmware maximum.
- [ ] Confirmed control/off-state and separate supply requirements are documented.
- [ ] Relevant host tests cover timing/clamping with a fake output.
- [ ] No water until essential physical safety checks pass. The dry test below is the only motor run before that.
- [ ] With the driver powered, the motor connected and no water in the tubes, one cut pulse followed by silence
  does not leave the output on. If it does, a hardware or timing fix comes first.
- [ ] The same after 2 s of forward pulses: signal lost, EN reset, watchdog reset, software restart and
  Node power loss. Plan: [DFR0523 without a control signal](../../hardware/dfr0523-signal-loss-test.md),
  program: [M11-017](017-write-pump-fault-bench-program.md).

After these checks add the Node ID to `control.pump_nodes` in the Hub configuration. Until then
the Hub sends no dose, no calibration and no setting that enables a pump.

## Verification

```bash
cd firmware/esp32-node && cargo test pump::real
```

## Tests required

- Duration computation and clamping.
- Measured duration reporting.

## Documentation impact

- Board-profile wiring requirements.

## Files likely affected

```text
firmware/esp32-node/src/pump/real.rs
firmware/esp32-node/src/board/devkitm1.rs
```
