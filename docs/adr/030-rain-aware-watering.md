# ADR-030 - Rain only postpones watering

**Status:** Accepted 2026-12-23 · **PRD:** [PRD 190](../prd/190-rain-and-weather-aware-watering.md)

## Context

A tipping-bucket gauge reports counters, misses drizzle until its bucket
fills, restarts its counters on a power loss, and measures rain in the
gauge, not in a pot. A gauge that sticks or dies must not keep plants dry.

## Decision

1. Rain is a **difference** of consecutive readings of one gauge on the Hub;
   a smaller counter is a restart and counts as nothing. The Node publishes
   raw counters; its first reading after a boot is a baseline.
2. Rain is an input to **one** decision: a deadline (`rain_defer_until`)
   that makes the automatic cycle wait in `DryConfirmed`. It is checked after
   the gate, the cooldown and the daily limits, so it can only lengthen a
   wait. It is never a lockout and never consulted for an operator request.
3. The deadline is bounded: the rain gap, then the pause, never past
   `max_defer_minutes` (ceiling 48 h) from the first tip. When it expires the
   current soil reading decides.
4. **Fail open on rain:** a missing, stale, faulty or unreadable gauge gives
   no deadline. Rain postpones; it is not a safety input, so its absence is
   not a reason to refuse (contrast SAFETY-012, which governs inputs whose
   absence is dangerous).
5. Only plants the owner marked as receiving rain are postponed; the default
   is indoor and not receiving rain.
6. A Node with its own gauge may postpone its offline doses, opt-in by USB
   provisioning, bounded to 24 h, and only after a tip it saw this boot.
7. Forecasts and stations come through a `WeatherProvider` later; their
   figures carry their source and never pass as measurements.

## Consequences

No safety mechanism is weakened: every refusal stays, rain adds a wait.
A broken gauge waters as if there were none. A plant under a roof is never
affected. Rain into the gauge may not reach a pot, so the soil decides after
the wait.
