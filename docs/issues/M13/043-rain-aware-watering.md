# Issue M13-043 - Rain-aware automatic watering

> **Execution scope, 2026-12-23:** **DONE 2026-12-23 with the simulator.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** M13-042

## Acceptance criteria

- [x] `rain_defer_until` makes the automatic cycle wait; checked after the gate, cooldown and limits; never for an operator request
- [x] Pause after rain, longest postponement (at most 48 h), soil re-evaluated when it ends
- [x] A missing, stale, faulty or unreadable gauge postpones nothing
- [x] Events `watering_postponed_rain`, `watering_skipped_rain`, `watering_resumed`; reason on the plant page
- [x] Node offline postponement for its own gauge, opt-in, bounded to 24 h
- [ ] M11-018 (one pause from every watering) is still open; rain changes nothing about it
