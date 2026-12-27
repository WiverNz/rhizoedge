# ADR-036 - Battery fuel gauges and battery profiles

## Status

Accepted for the prototype - 2026-12-27. Extends [ADR-035](035-power-profiles-and-autonomy.md),
[ADR-018](018-battery-and-deep-sleep-node-mode.md) and [ADR-033](033-hardware-setup-through-the-hub.md);
changes none of them. Hardware facts: [battery gauges](../hardware/battery-gauges.md).

## Context

ADR-035 estimates a battery's state from a stated capacity and the energy counted since "full".
A fuel gauge tells the Node itself: the MAX17043 voltage and charge, the BQ27441 also current,
power, capacities, temperature and health, the DFR0528 UPS HAT voltage and charge through its own
MCU. The modularity audit of 2026-12-27 found that each new I2C part repeats the same facts in a
dozen places; a gauge family must not do that, and the next module on a known chip must need no
code at all.

## Decision

### 1. One table of gauge families, keyed by the driver-level model

`rhizo_board_resources::gauges::GAUGES` says, per family (`max17043`, `bq27441-g1a`,
`bq27441-g1b`, `dfr0528`): driver, default address, measures (a capability set), whether it takes
battery parameters, its identity (CHEM_ID, product id), how it sleeps, its cells' charge voltage,
its chip current with the source, its ROM defaults and a UPS cut-off table by firmware version.
The firmware, the Hub and the simulator read it; a test keeps the firmware's driver addresses and
the simulator's declared kinds equal to it.

A commercial module is a catalog component with `driver_model` (DFR0563 on `max17043`, SparkFun
Battery Babysitter on `bq27441-g1a`) and a `gauge` block of board facts (charge currents, charge
voltage, battery range, connector, charger termination share). The Hub resolves it to its driver
once (`components::model`), so plans, resources and remote configuration see the chip.

### 2. One interface on the Node

`firmware/node-app/src/gauge/` holds three isolated drivers behind `BatteryGauge`: `sample()`
returns a `Reading` whose fields are `Option`, and an `Event`. A field the family does not have is
never published; the Hub calls it unavailable. `EnvSensors` has one gauge slot, `gauge-0` at point
`battery`, whatever the family; the ESP32 and RP2350 images share it. The existing `BatterySensor`
(a divider) stays as it is: it is a different instrument.

### 3. What is written to a gauge

Only what makes it measure the owner's battery: BQ27441 Design Capacity, Design Energy, Terminate
Voltage and Taper Rate through CONFIG UPDATE with the checksum, unsealed with the default key and
sealed again, checked at every reading for a reset (ITPOR) and restored; the MAX17043 sleep and
alert bits. No power, charge, shutdown, hibernate or address command, and nothing for the DFR0528,
whose control commands are not documented. Another chemistry variant than configured is reported
and never configured. A MAX17043 is never quick-started or reset: both restart ModelGauge.

Moving a DFR0528 off its factory 0x10 (the VEML7700's address) is a bench procedure with the HAT
alone, never a Node command; the shared table then offers 0x11-0x13, a short list so the setup
probe stays a probe. A DFR0528 firmware value other than the documented 0x10 and 0x11 is unknown:
the earliest cut-off, and no automatic restart assumed.

### 4. MQTT stays v1, additively

New kinds `battery_current`, `battery_power`, `battery_remaining_capacity`,
`battery_full_capacity`, `battery_temperature`, `battery_health`, `battery_gauge_event` and the
unit `milliampere_hour`; `peripherals.battery_gauge` with a driver family and the BQ27441
parameters; the `commands` entry `config.gauge`, without which the Hub sends no gauge; an optional
`firmware` of a Component. All power telemetry: never a policy input (ADR-018 §7).

### 5. Batteries are profiles, not code

A battery is a `battery` block in a catalog part: chemistry, cells, voltages, capacity, energy,
protection and cut-off, connector, charge limit, status. `rhizo_domain::battery` turns a profile
and a module into findings (refusal, warning, information), BQ27441 parameters (Terminate Voltage
200 mV above the protection's cut-off, never below 3200 mV; Taper Rate 10 % above the charger's
termination current at the setting in use) and the UPS cut-off. A module states its termination per
charge setting, because it follows the programmed current, not the setting (BQ24075). A profile
may state the maker's recommended charge current; the fastest module setting at or below it is
preferred, faster ones are warned (LaskaKit 6060100: 0.2C, so 500 mA on the Babysitter). The LaskaKit 6060100 is
the first profile, planned and unverified.

### 6. The Hub uses the gauge, labelled

A source names its battery profile and its gauge Component. The gauge's own state of charge then
drives the remaining share and the energy state (quality `gauge`, an estimate); its battery power
feeds Energy History when no INA260 is on the supply. Remaining Wh is always "estimated". A UPS's
cut-off raises the critical level to 5 points above it. Alerts: `power.gauge` while a gauge is
sealed with an unknown key, of another variant or gave up updating; `power.supply_range` on the
gauge's voltage; journal entries for a configuration written, restored after a reset, and a
low-charge flag.

## Consequences

- The next module on a known chip is one catalog entry; a battery is one catalog entry.
- A new chip family is a driver file, a table row, a contract enum value and a simulator kind
  mapping, with the parity tests saying what is missing.
- No figure here is measured. The physical checks in [battery gauges](../hardware/battery-gauges.md)
  remain open.

## Alternatives rejected

- Reusing the MAX17043 driver for the DFR0528: its MCU answers with its own registers.
- Charge or power commands for the DFR0528: undocumented, so unknown behaviour on a power path.
- A commercial-model key on the wire: the Node only needs the family; the Hub keeps the product.
- Battery data in code: every new battery would touch firmware and rules.
