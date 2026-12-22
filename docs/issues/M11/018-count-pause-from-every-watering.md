# Issue M11-018 - Count the pause from every watering

> **Status, 2026-12-22:** **OPEN.** Do it before automatic watering of a real plant. It does not gate the first supervised dose. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 060](../../prd/060-irrigation-control-and-safety.md) · **Depends on:** none

## Context

PRD 060 says that manual, detected and offline waterings restart the pause (`cooldown_hours`).
The recommendation does so. The automatic loop does not: it counts from `last_cycle_completed_at`,
which only its own finished cycles set. After a Node returned from work without the Hub, the page
said "cooldown active" and the Hub issued a dose 4 ms later.

The scenario `scenario_reconciliation` fails now and then for this reason. It passes when it looks
before the dose is issued.

The 24-hour limit counts the offline doses, and the Node keeps its own pause and limit, so this
adds at most the doses that these still allow.

## Goal

One pause for each plant, whoever watered it.

## Scope

- The automatic loop also waits after the last watering in `watering_events`
- The doses of one cycle still follow each other after the absorption time

## Non-goals

- Other limits

## Dependencies

- None

## Implementation notes

Only make it stricter. `plant_repo::last_watering_at` has the time. A dose of the running cycle
must not count, or a second dose of the cycle would never come.

## Acceptance criteria

- [ ] No automatic dose follows a replayed offline dose within the pause.
- [ ] The same for a manual and a detected watering.
- [ ] A cycle of several doses works as before.
- [ ] `scenario_reconciliation` checks the pause and not only the moment of the replay.

## Verification

```bash
cargo test -p rhizo-domain -p rhizo-hub
./scripts/run-scenarios.sh --scenario scenario_reconciliation
```

## Tests required

- One test for each acceptance criterion.

## Documentation impact

- PRD 060 if the rule changes

## Files likely affected

```text
crates/hub/src/control/inputs.rs
crates/domain/src/irrigation/machine.rs
crates/scenarios/src/scenarios/mod.rs
```
