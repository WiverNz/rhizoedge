# Issue M11-018 - Count the pause from every watering

> **Status, 2026-12-26:** **DONE in code, host tests, the simulator scenarios and an ESP32-C3 build** (not flashed). The Node half needs the next flash of the board, which M11-019 needs anyway. Not tried with a real pump: that is part of the first supervised pump tests (checklist below). See [ROADMAP](../../../ROADMAP.md).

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
lengthen the pause. Node clocks and the reconnect seam: see the follow-up below.

## Follow-up, 2026-12-26

- **Node clock behind the Hub.** Confirmed in principle: a replayed dose was stored at the
  Node's `node_time_ms` unchecked, and both the pause and the 24-hour total read that time.
  A Node stamps wall time only within 30 minutes of a `hub.time` (otherwise the Hub uses
  arrival), so an honest Node is off by drift only; a faulty one, or the simulator's
  `clock-skew` fault, could be off by hours. `ingest::offline_dose_time` now moves the dose
  later by the offset the batch envelope shows and never dates it after arrival (protocol
  §5.4). Tests in `repo::ingest::offline_dose_time`.
- **Reconnect before reconciliation.** Confirmed: between a reconnecting Node's `status`
  and the first replay batch the Hub commits, nothing held the plant. The Hub cannot see
  that moment (an ESP32 Node with an empty buffer sends no replay, and a Node lost without
  a Last Will still reads as online), so the Node closes it: while an autonomous dose is
  unacknowledged it refuses Hub water commands with `cooldown_active` (protocol §5.8 step
  13b, SAFETY-016), in `firmware/node-app` and the simulator. The Hub acknowledges only
  after the commit. Remaining: a command whose inputs were read before the commit and whose
  publish reaches the Node after the acknowledgement; both happen within milliseconds, and
  the Node's timed pause and daily limit still apply.
- **End times.** A Hub command's row counts from the Hub's receipt of the result, after the
  run; `interrupted` and `failed` from their result's receipt. An `expired` command now
  counts from the later of `settled_at` and `expires_at` + 5 s skew + 20 s longest run,
  because the sweep can settle it before a Node that accepted it at the edge has finished.
  The cycle exclusion matches only `automatic` commands of this plant issued since
  `cycle_started_at`; offline, detected, manual and recommended waterings never match, and
  the start is cleared when the plant leaves the cycle without completing it.

**Checks run.** `cargo test -p rhizo-domain -p rhizo-storage -p rhizo-hub`, new tests in
`machine::machine`, `repo::command::tests` and `control::irrigation::cooldown`. With the
domain change undone, four of the six Hub tests fail; with `cycle_started_at` dropped
again, the cycle test fails. `cargo test` in `firmware/node-app`. Clippy with
`-D warnings` and `cargo fmt --check`. `./scripts/ci/run-scenarios.sh --scenario
scenario_reconciliation` (11 scenarios, isolated `rhizo-e2e` topology with simulated
Nodes); the scenario now also requires that the Hub's first automatic command comes no
earlier than six virtual hours after the last replayed dose, and that it comes.

**Not checked.** Nothing ran on a real Node or pump. The ESP32-C3 image was built and
linted (`cargo clippy --locked --release`, `cargo build --locked --release`), not flashed.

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
7. After the reconnect in step 4, send a manual dose before the Hub has acknowledged the
   replay (or while the Hub is stopped); confirm `rejected` with `cooldown_active`, then that
   a dose is accepted once the acknowledgement has arrived.
8. Compare a replayed dose's `completed_at` with the Hub's log of the replay's arrival; it
   must not be later than arrival.

## Verification

```bash
cargo test -p rhizo-domain -p rhizo-hub
./scripts/ci/run-scenarios.sh --scenario scenario_reconciliation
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
