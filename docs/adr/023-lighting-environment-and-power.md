# ADR-023 - Grow lights, environment sensors and power monitoring

## Status

Accepted - 2026-12-22, for the prototype. Implemented in software on
2026-12-22; nothing in it is physically verified. Extends
[ADR-017](017-extensible-measurement-model.md) with new kinds and units and
[MQTT v1](../protocol/mqtt-v1.md) with `command.light` (§5.15). Changes no
irrigation rule.

## Context

New hardware is ordered or planned: two Secret Jardin COP20FS 24 V lamps on
COM20 supplies switched by DFRobot DFR0457 MOSFET modules, Adafruit INA260
power monitors, a DFRobot SEN0641 PAR sensor, an Adafruit VEML7700 lux sensor,
an Adafruit SHT45 air sensor and DFRobot SEN0368 level switches. See
[the hardware inventory](../hardware/inventory.md).

The irrigation path must not change, and lights must never become a way to
reach the pump.

## Decision

1. **New measurement kinds**, each with one canonical unit: `ppfd`
   (`umol_m2_s`), `load_voltage` (`volt`), `load_current` (`ampere`),
   `load_power` (`watt`), `tank_high` (`boolean`) and `light_output`
   (`percent`). An unknown unit now decodes as `unknown` and invalidates only
   its sample.
2. **No new control authority.** `ppfd`, `illuminance` and `light_output` are
   never a watering control measurement; the `load_*` kinds are advisory power
   telemetry; `tank_high` is reported only. The pump's reservoir veto is still
   `tank_level` against `tank.min_percent`.
3. **Lights are leased.** `command.light` sets one `grow_light` channel to a
   level for a lease of at most 24 h. The Node turns the channel off when the
   lease ends. The Hub renews a lit channel's 180 s lease every 60 s, so losing
   the Hub, the broker or the network turns lights off within three minutes.
   Channels are off at boot and after every reset, and pins need external
   pull-downs.
4. **On/off by default.** The COP20FS datasheet documents a 24 V supply and no
   dimming. Each channel is provisioned with dimming off; a dimming channel
   uses 500 Hz PWM, inside the DFR0457's 1 kHz limit. PWM dimming of this lamp
   is to be confirmed on the bench before it is enabled.
5. **The Hub schedules locally.** Off, a manual level (optionally for a time), or
   a daily on/off window with a fixed UTC offset, stored in `light_channels`
   and applied by a 15 s pass. No cloud is involved. DST is not followed.
6. **Derived values at the Hub.** VPD from the latest air temperature and humidity
   (FAO-56 saturation pressure, leaf temperature assumed equal to air
   temperature), DLI as the trapezoidal integral of `ppfd`, and energy as the
   integral of `load_power`. Gaps longer than three telemetry intervals (at
   least 15 min) are not bridged, and the covered time is reported. Lux is never
   converted to PPFD.
7. **Optional and off by default on the Node.** Every new sensor and light is
   absent until provisioned on the serial console. An old NVS record has none,
   so existing installations behave exactly as before.

## Consequences

- A Hub built before this ADR rejects batches with the new units; update the
  Hub with the firmware.
- Superseded in part on 2026-12-23 by [ADR-029](029-adaptive-lighting-and-plant-camera.md):
  Node-side light limits, Adaptive Eco (on/off, not intensity), lamp
  verification and statistics now exist. The maker's FAQ documents PWM
  dimming of the COP20FS at 100 Hz-3 kHz; dimming stays off until measured.
- Automatic light-intensity regulation is not built. The pieces it would use
  exist: `ppfd` feedback, per-channel levels and a scheduler that could
  adjust them. It should be added only after PWM dimming and PPFD response are
  measured on the real lamps.
- Lights add heat. The air sensor shows it, but nothing acts on it.

## Alternatives considered

- **A Node-side schedule.** It would survive a Hub outage, but it needs a
  synchronised clock, schedule storage in NVS and a second schedule model.
  The lease gives the safe failure (lights off) with much less code.
- **Reusing `actuator.state` for lights.** That payload is irrigation-specific
  (`delivered_today_ml` is required), so light levels are telemetry instead.
