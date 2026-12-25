# Issue M13-043 - Rain-aware automatic watering

> **Execution scope, 2026-12-23:** **DONE 2026-12-23 with the simulator.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** M13-042

## Acceptance criteria

- [x] `rain_defer_until` makes the automatic cycle wait; checked after the gate, cooldown and limits; never for an operator request
- [x] Pause after rain, longest postponement (at most 48 h), soil re-evaluated when it ends
- [x] A missing, stale, faulty or unreadable gauge postpones nothing
- [x] Events `watering_postponed_rain`, `watering_skipped_rain`, `watering_resumed`; reason on the plant page
- [x] Node offline postponement for its own gauge, opt-in, bounded to 24 h; its start persisted so a reboot does not restart the limit
- [x] The longest postponement counts from the first of the rains in a row; Hub, Node and gauge restarts cannot restart it (test `no_restart_starts_the_longest_postponement_again`)
- [x] Threshold `min_tips` 1-20 with false-tip protection (`max_rate_mm_h`, no pause after a single tip)
- [x] M11-018 (one pause from every watering) done 2026-12-26 in software; rain changes nothing about it
