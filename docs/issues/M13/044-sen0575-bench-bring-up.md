# Issue M13-044 - SEN0575 bench bring-up

> **Execution scope, 2026-12-23:** **OPEN, needs the gauge.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** M13-041

## Acceptance criteria

- [ ] Buy the SEN0575 (owner's decision)
- [ ] Follow [bring-up](../../hardware/bring-up.md#sen0575-rain-gauge-sen0575-planned) and the walkthrough `docs/wiring/archive/rain-gauge-sen0575.json`
- [ ] Identity 0x3343/0x100C0 and version read; counters advance with water
- [ ] Known-water test within ±5 %, calibration set if needed
- [ ] Counter behaviour across a gauge power loss recorded
- [ ] Only then mark the catalog entry hardware verified
