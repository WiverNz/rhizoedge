# Issue M13-036 - Adaptive Eco and plant light targets

> **Execution scope, 2026-12-23:** **DONE for the prototype** in software, with the simulator. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 170](../../prd/170-grow-lights.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-035

## Acceptance criteria

- [x] Targets suggested from the catalog only where a source states them, with sources and confidence; changed and confirmed per plant; never rewritten by the catalog.
- [x] Adaptive Eco refused without the owner's yes, confirmed targets with a DLI, and a PAR sensor or a lux sensor with a factor.
- [x] Stays off in daylight, supplements below the PPFD minimum with hysteresis, holds the switch interval against clouds, stops at the target, the period end and the daily limit, catches up late, and falls back to a bounded schedule without readings (domain and Hub tests).
- [x] Hub limits before every command; a limit ends a manual level.
- [ ] Run on a real plant for a week and compare energy against the fixed schedule.
