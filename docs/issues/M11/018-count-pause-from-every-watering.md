# Issue M11-018 - Count the pause from every watering

> **Status, 2026-12-26:** **DONE in code, host tests and the simulator scenarios.** Not tried with a real pump: that is part of the first supervised pump tests (checklist below). See [ROADMAP](../../../ROADMAP.md).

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

- [x] No automatic dose follows a replayed offline dose within the pause.
- [x] The same for a manual and a detected watering.
- [x] A cycle of several doses works as before.
- [x] `scenario_reconciliation` checks the pause and not only the moment of the replay.

## Result, 2026-12-26

**Cause.** The automatic loop measured the pause from `last_cycle_completed_at`, which only
its own completed cycles set. A second, smaller fault hid behind it: every control pass
rewrote `irrigation_state.cycle_started_at` as empty, so the Hub could not tell the running
cycle's doses from others.

**Change.**

- `IrrigationInputs::last_watering_at` (domain): the machine waits for `cooldown_hours`
  from the later of it and `last_cycle_completed_at`. Operator requests are not held by it,
  as before (F-060-05).
- `command::last_watering_outside_cycle` (storage) derives it from rows: every
  `watering_events` row of the plant (commanded, `detected`, `offline_autonomous`) and every
  water command settled `interrupted`, `failed` or `expired`, which may have run the pump
  and have no watering row. A `rejected` command ran nothing and does not count. Left out
  are the `automatic` commands issued since `cycle_started_at`, by the Hub's `issued_at`.
- The Hub keeps `cycle_started_at` across passes and clears it when the plant falls back
  to `Normal` without a completed cycle, so the doses of an abandoned cycle count.
- The Node needed no change: its pause (`pump.cooldown_seconds`, at least 60 s) already
  runs from every pump run, commanded or autonomous, and a restart does not shorten it.

**Behaviour in the cases asked about.** A restart of the Hub reads the same rows. A
duplicate result or replay is dropped before it reaches the tables, and a second copy
could not move a maximum anyway. A reconnect or replay can only add rows, so it can only
lengthen the pause. Node times in a replay are taken as stored: a Node clock ahead makes
the pause longer; one behind would shorten it, as it already shortens the 24-hour window
(SAFETY-015 keeps the Node's own pause and limit on observed time).

**Checks run.** `cargo test -p rhizo-domain -p rhizo-storage -p rhizo-hub`, new tests in
`machine::machine`, `repo::command::tests` and `control::irrigation::cooldown`. With the
domain change undone, four of the six Hub tests fail; with `cycle_started_at` dropped
again, the cycle test fails. `cargo test` in `firmware/node-app`. Clippy with
`-D warnings` and `cargo fmt --check`. `./scripts/run-scenarios.sh --scenario
scenario_reconciliation` (11 scenarios, isolated `rhizo-e2e` topology with simulated
Nodes); the scenario now also requires that the Hub's first automatic command comes no
earlier than six virtual hours after the last replayed dose, and that it comes.

**Not checked.** Nothing ran on a real Node or pump. No firmware was built or flashed
because no firmware code changed.

## Physical check during the first supervised pump tests

1. Run a supervised manual dose; with automation on and the plant still dry, confirm in
   the plant page and `irrigation_state` that no automatic command follows within
   `cooldown_hours`.
2. Interrupt a dose (stop or leak signal); confirm the command settles `interrupted` and
   the automatic loop waits the pause.
3. Send a dose the Node must refuse (for example inside its own pause); confirm `rejected`,
   no watering row, and that it does not start a pause.
4. Disconnect the Node from the broker, let it water autonomously once, reconnect; confirm
   the replayed row and that no Hub dose follows within the pause, then one after it.
5. Restart the Hub during a pause; confirm the pause still ends at the same time.
6. With a two-dose cycle, confirm the second dose follows the absorption wait and not a
   whole pause.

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
