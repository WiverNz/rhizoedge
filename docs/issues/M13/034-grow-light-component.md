# Issue M13-034 - Grow light Component

> **Execution scope, 2026-12-23:** **DONE for the prototype** in software, with the simulator. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 170](../../prd/170-grow-lights.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-033, ADR-023

## Goal

A lamp is a standard Component: added like any hardware, set up as manual,
monitored or controlled, linked to plants and sensors, shown everywhere.

## Acceptance criteria

- [x] `grow_lights` and `grow_light_sensors` in `0001_initial.sql`; `PUT /grow-lights/{id}` checks the channel is a declared grow light and refuses dimming on a lamp not set up for it (`api::grow_lights` tests).
- [x] A controlled lamp's channel follows its mode; Monitoring only sends nothing; no path reaches a pump (tests assert no water command).
- [x] Lamps on the plant page, Node page, the lamp list, the inventory entry and the arrangement diagram with electrical, sensing and placement lines (UI build).
- [x] Catalog: COP20FS and COM20 with the maker's figures; a camera category.
- [x] Node limits in `rhizo_policy::light`, used by firmware and simulator; provisioning `light <ch> on [dim] [max-on] [max-day] [min-dark] [min-switch]`; replayed commands refused (node-app and policy tests).
- [ ] On real hardware: M13-037.

## Verification

```bash
cargo test -p rhizo-policy light
cargo test -p rhizo-hub grow_lights
(cd firmware/node-app && cargo test lights)
```
