# Issue M13-035 - Light verification and statistics

> **Execution scope, 2026-12-23:** **DONE for the prototype** in software, with the simulator. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 170](../../prd/170-grow-lights.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-034

## Acceptance criteria

- [x] Desired, reported, observed and verification kept apart; a lit lamp without its calibrated contribution is "not confirmed" with several causes; a shared sensor is ambiguous; saturation, settling, staleness and missing calibration are their own states (`rhizo_domain::lighting` tests).
- [x] One `light_not_confirmed` event per problem, `light_verified` on recovery, `light_limit` at a Hub limit (Hub tests).
- [x] Calibration by two steps, off and on; refused when the step is not clear.
- [x] Statistics per day/week/month/year: on-time, dark, switches, estimated and measured energy, cost, measured DLI, daylight and lamp shares where estimable, savings against the fixed schedule.
- [x] Lamp runs on the timeline and as bands on light and power charts.
- [x] Simulator faults `lamp-dead`, `lamp-supply-off`, `light-sensor-covered`, `stale-light-sensor` and daylight (`--daylight-ppfd`).
- [ ] Thresholds tuned on the real lamps (M13-037).
