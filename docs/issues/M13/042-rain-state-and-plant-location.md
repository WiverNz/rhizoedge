# Issue M13-042 - Rain state, plant location and gauge assignment

> **Execution scope, 2026-12-23:** **DONE 2026-12-23 with the simulator.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** M13-041

## Acceptance criteria

- [x] Pure rain logic `rhizo_domain::rain`: increments, episodes, five states, intensity, periods, hourly buckets
- [x] `plant_rain` table and `GET|PUT /plants/{id}/rain`; locations indoor, outdoor, balcony exposed and protected, greenhouse, custom; explicit 'receives rain'
- [x] One gauge serves plants on any Node (`GET /rain/gauges`)
- [x] Events `rain_started`, `rain_ended`, `rain_sensor_fault`
