# ADR-032 - Pump supply switch and single USB-C PD power

**Status:** Accepted 2026-12-24 at the owner's request. Sections 2 and 3 are the
target design; no part of them has been built or measured.
**PRD:** [PRD 110](../prd/110-real-pump-and-safety-hardware.md) ·
**Issues:** [M11-019](../issues/M11/019-switch-the-pump-driver-supply.md),
[M13-056](../issues/M13/056-usb-c-pd-power-bench.md) ·
**Relates to:** [ADR-018](018-battery-and-deep-sleep-node-mode.md) §7 (power is
never a safety input), [ADR-023](023-lighting-environment-and-power.md),
[ADR-031](031-modular-universal-node-and-esp32-s3.md) §2 (resource claims)

## Context

The DFR0523 driver takes 50 Hz servo pulses: about 1500 µs stops it, shorter runs
it. An EN reset inside a stop pulse cuts it to 531-1339 µs, a forward width,
followed by 0.76 s without pulses
([measurement](../hardware/rigol-dho814.md#gpio5-pump-signal-no-pump-connected)).
DFRobot does not say what the driver does then
([test plan](../hardware/dfr0523-signal-loss-test.md)). A stop that rests on one
pulse width is not enough.

The bench also needs a GlobTek 5.95 V adapter for the pump, a 12 V adapter for
the leak detector and a PC USB cable for the board. The target Node has one
USB-C socket.

## Decision

### 1. A switched pump supply (M11-019)

A DFRobot DFR0457 sits in the driver's supply line and is on only for a dose.
DFR0457 V1.0 schematic ([DFRobot](https://dfimg.dfrobot.com/nobody/wiki/fac8a8bc3e8dd2b74919c5ba07a7efc4.pdf)):
a P-channel MOSFET switches VIN to VOUT, R3 33 kΩ holds its gate at VIN, an
EL357N optocoupler pulls the gate down through R2 3.3 kΩ. The control input is
470 Ω into the opto LED plus a 2 kΩ indicator LED; it has no pull-down. The
opto transistor returns to the power GND terminal, which must be wired.

- Sequence ([`pump_run::drive_supplied`](../../firmware/node-app/src/pump_run.rs)):
  stop pulses, supply on, 300 ms of stop pulses, forward, stop, 60 ms of stop
  pulses, supply off. The supply goes off on every path: a refusal, a lost
  permission, an interlock, a failed stop, a failed switch-on, the run guard.
  The 60 ms hold belongs only to the planned end of a dose: an emergency stop,
  an interlock, a disarm and the run guard drive the enable low first and at
  once, then the stop pulses. 300 ms and 60 ms are preliminary, to be confirmed
  on the real driver.
- Off at boot and reset: the enable pin is not driven until the provisioning
  is read, and an external 10 kΩ pull-down holds it low. Deep sleep holds it low.
- Serial provisioning only: `provision pump-switch dfr0457|none`. Without it a
  Node behaves exactly as before. On the ESP32-C3 DevKitM-1 the switch takes
  the light 2 pin (GPIO4, group `pump.switch`); the allocator then refuses light 2
  and the SPI camera. A board without the group refuses the command; a stored
  record on such a board latches a pump fault.
- The Node declares it as `actuators[].supply_switch: "dfr0457"`, an operator's claim.
- D gets a 1 kΩ series resistor as a **candidate** against back-powering the
  unpowered driver through its input. Not proven; a measurement decides.

**What it is not.** The same MCU drives the pulses and the switch. It covers a
reset, a crash into the bootloader, deep sleep, a lost signal and a power cut.
It does not cover firmware that hangs with the enable high; only the software
run guard and the task watchdog limit that. **It is not an independent hardware
watchdog.** Unattended watering still needs a stop the firmware cannot hold on,
for example a retriggerable timer in the enable line (not in stock).

### 2. One USB-C PD supply for the Water Node (target)

```text
USB-C PD source, 15 V PDO, ≥ 30 W
  → HUSB238 sink (Adafruit 5807, jumpers fixed to 15 V)
  → 3 A blade fuse → INA260 (input monitor)
  → WAGO distribution
       → SBC-Buck02 (9-35 V → 5 V) → DFR0457 → DFR0523
       → SBC-Buck04-5V (10-40 V → 5 V) → ESP32 5V pin
       → SEN0454 (7-18 V)
```

- **15 V, not 9 V.** SBC-Buck02 starts at 9 V and SBC-Buck04 at 10 V
  ([Joy-IT](https://www.joy-it.net/en/products/SBC-Buck02)); 12 V is an optional
  PD profile. TPS63070 takes at most 16 V and stays off this rail.
- **Budget (estimate).** Pump 1.8 A continuous, 2.5 A peak at 5 V (≤ 12.5 W),
  logic, RS485 isolation and SEN0454 about 2-4 W, converter losses about 15 %:
  about 20 W in, 1.3 A at 15 V. A 30 W source with 15 V / 2 A suffices. To be
  replaced by INA260 and scope measurements.
- **5 V at the pump.** SBC-Buck02 is fixed at 5 V, the lower end of the
  DFR0523's 5-6 V. It is not adjusted; the voltage at the pump at start and while
  running is measured first.
- **Separate branches.** Pump and logic have their own converters; the pump
  return goes to its own converter and meets the logic GND only at the converter
  returns.
- **Insufficient or wrong source.** A 5 V contract should leave both converters
  below their start voltage. That is an expectation for each part, to be
  measured, not a safety claim. The 5991 can be switched to 20 V by hand, so
  SEN0454 (18 V maximum) only runs from a sink fixed to 15 V. No TVS or other part
  is added before its values are chosen.
- **PD status is telemetry.** `provision husb238 on` reads the contract over
  I2C (`pd_voltage`, `pd_current`) and never writes to the chip. Like battery
  voltage it grants and refuses nothing (ADR-018 §7). A refusal on a weak
  contract would need an amendment of that section.

### 3. Profiles are capability sets

Sense, Water, Grow and Outdoor are provisioned sets of Components on the one
firmware, protocol, Hub and UI, not separate products:

| Profile | Components | Supply |
| --- | --- | --- |
| Sense | soil, air, light; no pump | USB, or battery and solar (ADR-018) |
| Water | Sense plus DFR0523, DFR0457, tank and leak contacts | USB-C PD 15 V (section 2) |
| Grow | Sense plus lights (DFR0457, COP20FS with COM20), PAR | Each lamp on its own 24 V COM20 |
| Outdoor | Sense or Water, rain gauge, sealed connectors | Battery and solar for Sense; Water only after an energy budget is measured |

The battery Sense supply is panel → bq25185 → protected 1S cell, LOAD →
TPS63070 → Node. The 2 W panel and the bq25185 are no pump supply. No cell is
in stock and none is to be bought or charged without the owner's approval.

## Decision gates

| Gate | Evidence needed |
| --- | --- |
| First supervised cup dose | M11-019 on the bench: DFR0457 off-state, back-feed through D, one EN reset with the enable and the driver supply staying low; interlocks B2-B4; measured GlobTek voltage |
| Single USB-C Water Node | M13-056: unloaded outputs, voltage at the pump at start and running, input power, loss and return of power, weak source behaviour |
| Unattended automatic watering | An independent hardware stop, plant calibration, M11-018 |

## Consequences

- A Node with the switch loses light 2 on the DevKitM-1. The ESP32-C6 profiles
  get a `pump.switch` group when their boards are on the bench.
- Every dose takes 360 ms longer than its pumping time; the run guard covers it.
- Bench Wiring guides: `m11-pump-first-dose`, `power-usb-pd-15v`,
  `power-tps63070-logic`, `node-usb-c-unified`, `power-battery-solar`.
