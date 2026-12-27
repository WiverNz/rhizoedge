# Issue M13-058 - Power profiles and the autonomous Node

> **Execution scope, 2026-12-27:** **Software DONE; physical verification open.** Profiles,
> power sources, compatibility, Wh estimates, energy accounting, Adaptive, maintenance mode,
> four alert rules, Energy pages, calculator, simulated power bank; checked against a real Hub,
> broker, SQLite and dashboard with simulated Nodes and in a browser; Hub and dashboard on the
> bench. No firmware change. Does not gate the first supervised watering. See
> [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 210](../../prd/210-power-management-and-autonomy.md) ·
**Decision:** [ADR-035](../../adr/035-power-profiles-and-autonomy.md) ·
**Depends on:** ADR-018, M14-016, M13-057, ADR-034

## Goal

A second Node runs from a USB power bank away from the computer, is set up and watched through the
Hub, sleeps between readings, recovers from lost Wi-Fi and reports problems.

## Acceptance criteria

- [x] Shared model `rhizo_domain::energy`: profiles, settings, `wire()`, `check()`, power source,
  Wh estimate with ranges and quality, integration with coverage, energy state with hysteresis,
  adaptive interval, board capability matrix; unit tests
- [x] Hub `node_power` table (in `0001_initial.sql`), `energy` worker (maintenance start, end,
  lapse, update in progress; energy state; adaptive interval at most hourly)
- [x] API `GET /energy`, `GET /energy/profiles`, `POST /energy/estimate`,
  `GET /nodes/{id}/energy`, `PUT /nodes/{id}/energy/profile`, `PUT /nodes/{id}/energy/source`,
  `POST|DELETE /nodes/{id}/maintenance`; dashboard proxy routes
- [x] Refusals: sleep with a pump or lights, power bank that switches off, missing or exceeded
  sleep limits, light sleep, separate transmission interval; warnings need acceptance
- [x] Alerts `power.energy_low`, `node.wake_failures`, `power.budget`, `power.supply_range`;
  journal events `power.profile_changed`, `power.maintenance_*`, `power.energy_state`,
  `power.adaptive_interval`
- [x] Energy page, Node energy page, calculator, matrix, in English, German, Russian and Spanish
- [x] Simulator: `--power-bank-wh`, efficiency, awake and asleep current, switch-off current and
  delay; `GET|POST /sim/power-bank` (cut, restore, recharge); the power mode set by the Hub
  survives a reboot (it fell back to the command line before)
- [x] End to end, isolated Hub on its own broker and database, 60x clock: Eco sleep and wake
  without false alerts; power bank switching off in deep sleep gives wake overdue and
  `node.offline`, restore gives a cold boot and resolution; one hour without the broker, replay
  without duplicates, readings keep their own time; maintenance on a sleeping Node; Adaptive to
  energy saving and low, `power.energy_low`, recovery; Node with a pump refuses sleeping profiles
- [x] Walkthrough `autonomous-node-2` (archived 2026-12-27 in `docs/wiring/archive/`) and measurement procedures in
  [power](../../hardware/power.md)
- [ ] Node 2 walkthrough run on the bench: supply voltage, awake and sleep current, power bank
  behaviour at the sleep current, 24 h of wakes, Wi-Fi loss, update in maintenance, notifications
- [ ] Measured sleep current of the DevKitM-1 entered; runtime figures replaced by measurement
- [ ] Firmware: readings buffered across deep sleep and sent in a batch (then the separate
  transmission interval), light sleep, peripheral rails off by profile

## Not verified

No measurement of any current, no power bank tested, no sleep on node-579814. GPIO levels during
sleep were not observed. A successful build is not evidence of physical behaviour.
