# DFR0523 without a control signal: test plan

**Status:** prepared 2026-12-22, not run. The owner prefers **variant A, with the motor and without
water**, so nothing is unsoldered. Gate for the first water in
[M11-001](../issues/M11/001-implement-pump-driver-adapter.md). Wiring and steps:
`docs/wiring/archive/m11-dfr0523-signal-loss.json`, available after import in the Bench Wiring archive.
Resolve the document ID via the [library manifest](../bench-library.md).

> **2026-12-24:** the switched supply of [ADR-032](../adr/032-pump-supply-switch-and-usb-c-pd-power.md)
> §1 (M11-019) contains the reset case: outside a dose the driver has no supply. The series
> below remain useful for the case the switch does not cover, a firmware hang with the enable
> high, and for unattended watering.

## Question

An EN reset can cut the stop pulse to 0.5-1.3 ms, which reads as forward, and 0.76 s of silence
follow ([measurement](rigol-dho814.md#gpio5-pump-signal-no-pump-connected)). Does the driver
switch its output off by itself, and how fast?

## What the maker says

| Fact | Source |
| --- | --- |
| 500-1400 µs forward, 1400-1600 µs stop, 1600-2500 µs reverse, 50 Hz | [datasheet](https://www.farnell.com/datasheets/3176150.pdf), [reference](https://wiki.dfrobot.com/dfr0523/docs/19702) |
| 5-6 V, 1.8 A continuous, 2.5 A peak, below 1 mA without a signal | datasheet |
| The driver board sits on the motor terminals. No connector between them | [wiki](https://wiki.dfrobot.com/dfr0523/) pictures |
| Behaviour after the signal is lost, a timeout, a schematic | **not published** |

"Below 1 mA (No PPM Signal Input)" hints at an idle state without a signal. It does not say how the
driver gets there from a running state.

## Variant A: with the motor, without water (preferred)

The pump stays in one piece. If the driver keeps a command, the motor turns visibly and moves only air.

**Before it can start:**

- A socket for the 5.5 x 2.5 mm plug of the 5.95 V adapter with screw terminals, and wire for 2.5 A. Neither
  is in stock. No pump current through the breadboard, jumpers or a controller board.
- A photo of the driver on the owned pump, to check the labels and whether probes reach the motor tabs.
- Adapter voltage and polarity measured at the screws with the pump disconnected.
- New Bench Wiring steps. `m11-dfr0523-signal-loss` shows variant B and must not be used for this one.

**Rules:**

- Tubes empty and open, no water within reach. The pump is fixed so that it cannot roll.
- The owner has a hand on the 5.95 V plug during every series. First power-up without a signal.
- The program ends forward after 2 s. If the motor turns 3 s longer than expected, pull the plug.
  Pause between runs: long dry running wears the tube.
- Adapter minus and Node GND are joined at the driver. D comes from GPIO5 as before.
- CH1 D, CH2 driver +, CH3 and CH4 on the motor tabs, all clips on GND. If the tabs cannot be reached safely,
  the current through an INA260 or a video of the rotor shows on and off, with less precision.
- A motor that runs down gives a voltage of its own. "Off" is when the driver stops driving, not when the
  rotor stands still.

The series and the decision table below apply. Series 11 at 5.95 V is part of the test, so no repeat is needed.
In series 9 the 5.95 V plug is pulled instead of the USB cable of the spare board, which is not needed at all.

## Variant B: resistor instead of the motor

Only if the driver is taken off the motor, which needs a soldering iron.

- **1 kΩ, 1/4 W between M+ and M-** in place of the motor: 5 mA and 25 mW at 5 V. Enough to
  give both outputs a defined level, too little to heat anything if the output stays on.
- 10 kΩ from M+ to GND, so that an output that is switched off does not float.
- The motor must be off the driver. With the motor in parallel the load has no use.
- Supply: the 5V pin of the spare ESP32-C3 board on its own USB cable. It keeps the driver on while
  the Node is off, and no barrel plug adapter is needed. It gave 4.81 V before, slightly below the 5 V
  minimum. The key series are repeated at 5.95 V before the motor is connected again.

## Grounding

The four probe clips are one node: protective earth, and PC ground through USB. Both motor outputs can
be high, so a clip on M+ or M- is a short. All clips go to common GND. The load voltage is
CH3 (M+) minus CH4 (M-). The isolated RS485 GND stays free.

## Series

Output on means a 2 ms mean of |M+ - M-| above 0.3 V. 10 s records, 10 µs per sample.

| # | Case | How | Records |
| --- | --- | --- | --- |
| 1 | Driver on, no signal yet | Node unplugged | 1 |
| 2 | Stop pulses | Node running | 1 |
| 3 | EN reset | `run.py NAME reset` | 5 |
| 4 | One short pulse, Node restarts | `runt`, widths over 500-1400 µs | 5 |
| 5 | One short pulse, then silence | `hold`: EN stays low | 5 |
| 6 | Stop pulse, then silence | `stophold` | 5 |
| 7 | Software restart | `restart`: `provision commit` with nothing staged | 5 |
| 8 | Node loses power and gets it back | USB of the Node, driver stays on | 3 |
| 9 | Driver loses power and gets it back | USB of the spare board | 3 |
| 10 | D wire open | wire removed with power off | 1 |
| 11 | **Forward for 2 s, then silence, EN, watchdog, software restart** | second part | 5 each |

**Series 11 decides about a crash during watering**, and only it gives the timeout after a
valid forward command. The Node firmware sends no forward pulses while the pump is disabled, and
cannot be made to hang for a watchdog reset. It needs a small bench program on the same board,
separate from the Node firmware: [M11-017](../issues/M11/017-write-pump-fault-bench-program.md), postponed
by the owner on 2026-12-22.

Series 1-10 use the unchanged Node firmware. Scripts and records:
`local/evidence/dho814/dfr0523-failsafe/`.

## Decision

| Result | Consequence |
| --- | --- |
| The output is never on in 3-10, and goes off in 11 within 100 ms | Passed. Next is the cup test. Variant B first repeats 5 and 11 at 5.95 V |
| The output goes off later | The extra volume counts against the limits. The owner decides |
| The output stays on until the next stop pulse, or without end | No water before the power gate below |

## If the driver keeps the last command

**Smallest fix: switch the pump supply.** The owned DFR0457 goes into the 5.95 V line of the
DFR0523 and gets its own enable signal, with 10 kΩ to GND. The firmware sets it high only during a
dose. In a reset, a watchdog reset, a power loss or a failed start the pin is not driven, the
resistor pulls it low, and the driver loses power. Its last command goes with it.

- On the ESP32-C3 no GPIO is free. The enable takes the pin of the second light channel.
- D gets about 1 kΩ in series, so that it cannot feed a driver without power.
- The pin must be checked on the oscilloscope at reset in the same way as GPIO5.
- Not covered: firmware that hangs with the pin high, and a shorted MOSFET. The run guard and the 30 s
  watchdog limit the first case only in software.

For unattended watering add a **hardware time limit**: a retriggerable timer or window watchdog chip
drives the enable, and only regular edges from the firmware keep it on. A stuck pin then also ends the dose.
This part is not in stock. A float or a simple pull-down on D is no replacement: silence is exactly the
case in question.
