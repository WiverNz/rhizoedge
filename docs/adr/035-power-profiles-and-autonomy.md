# ADR-035 - Power profiles, power sources and autonomy

## Status

Accepted for the prototype - 2026-12-27. Extends [ADR-018](018-battery-and-deep-sleep-node-mode.md)
and [ADR-034](034-events.md); changes neither. Requirements: [PRD 210](../prd/210-power-management-and-autonomy.md).

## Context

ADR-018 gave a Node two modes, always-on and battery, a Hub-owned wake window and commands that
wait for a wake. What it did not give the owner is a way to choose between them with the power
source in view, to see what a choice costs in energy, or to get a sleeping Node to stay awake for
an update. A USB power bank adds a failure ADR-018 did not name: many switch their output off when
the load falls below some tens of milliamps, so a Node that sleeps correctly may never wake again.

## Decision

### 1. A profile is a name for settings, not a second mechanism

`rhizo_domain::energy::Profile` maps to `Settings`, and `wire()` turns those into the existing
`telemetry_interval_seconds` and ADR-018 `power` block, published retained by
`config::set_profile`. No MQTT contract changes, so every firmware already in use understands it.
A Node without a stored profile is never published to. A profile change leaves the pump disabled,
as every partial configuration already does.

### 2. Compatibility is checked before anything is sent

`check()` returns typed findings. Refusals: what the firmware cannot do (light sleep, batched
telemetry, deep sleep without declared sleep limits or past them), what safety does not allow
(sleep with a pump or lights set up, which is not physically verified), a source known to switch
off at small loads. Warnings, which the owner must accept explicitly: a power bank whose behaviour
at small loads is unknown or unchecked, a 10 s interval on stored energy. Each finding may name an
alternative profile.

### 3. Energy is Wh, ranges, and a stated basis

Every estimate is a low, typical and high value with a `Quality` (measured, datasheet, estimated,
simulated, unknown) and a list of assumption codes. Capacity in mAh becomes Wh only with a cell
voltage (3.7 V assumed for a power bank, and said so). Remaining energy is usable energy minus the
energy used since an explicit "full" time, measured where a monitor covers the time and estimated
elsewhere; without a start it is unknown. A USB output voltage is never read as a charge.

### 4. The energy state only ever lengthens an interval

`next_state()` gives normal, energy saving, low, critical, recovery, with 5 points of hysteresis,
and unknown without a basis. Only an adaptive profile acts on it, by lengthening the measurement
interval within the owner's bounds, at most once an hour. No power figure reaches
`IrrigationInputs` (ADR-018 §7 stands).

### 5. Maintenance is a bounded always-on configuration

Maintenance publishes the profile's settings as always-on, starts when the Node is next seen
connected with that configuration applied, and ends after its minutes, when the owner ends it, or
when the request lapses (two wake intervals plus 30 minutes). An update in progress postpones the
end. The profile is then published again. Nothing wakes a sleeping radio; the page says the change
applies at the next wake.

### 6. Alerts reuse ADR-034

Four rules join the engine: `power.energy_low` (from the energy state, critical when critical),
`node.wake_failures` (three or more failed wakes in a row in the Node's own report),
`power.budget` (measured 24 h energy above the owner's budget, judged on at least half a day of
readings), `power.supply_range`. Absence stays `node.offline`: it never claims a flat battery.

## Consequences

- Node 2 can be set up, put to sleep, kept awake for an update and watched from the Hub with the
  firmware already flashed.
- The first physical question is the power bank's behaviour at the sleep current of the whole
  board; until it is answered Eco needs an accepted warning.
- Batched telemetry, light sleep and switched peripheral rails per profile remain firmware work.

## Alternatives rejected

- A keep-alive load to stop a power bank switching off: wastes the energy it is meant to save and
  needs its own hardware review; never by default.
- A new MQTT field for the profile: the existing configuration already says everything the Node
  acts on.
