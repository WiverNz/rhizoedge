# Issue M11-015 - Reset the Node's daily total safely

> **Execution scope, 2026-12-22:** **DO BEFORE LONGER USE. The first supervised doses do not need it.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 110](../../prd/110-real-pump-and-safety-hardware.md) · **Depends on:** M11-002

## Context

The firmware adds every dose to `PersistedState.daily.delivered_ml` and refuses above 500 ml, but no code ever resets the total or uses `day_epoch`. After 500 ml in all, a Node refuses to water until its state is erased. This fails closed. The simulator does reset its total (`roll_day`), so the two behave differently. Found on 2026-12-22 by reading the code.

## Goal

A Node allows at most 500 ml in 24 hours, and waters again later without an erase.

## Scope

- Count elapsed time that the Node observed itself, like `BudgetWindow`
- The same rule in the firmware and the simulator
- Conformance case beyond 500 ml

## Non-goals

- Raising a limit or adding a reset command

## Dependencies

- M11-002

## Implementation notes

Do not use the calendar day alone: the Hub sets the clock, and a compromised Hub could move it to win a new allowance. A restart credits no time (SAFETY-015). Changes firmware behaviour, so it needs the owner's approval.

## Acceptance criteria

- [ ] Watering is possible again 24 observed hours after the limit was reached.
- [ ] A restart or a clock jump gives no new allowance.
- [ ] Firmware and simulator agree in the conformance test.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
firmware/node-app/src/{command,budget,persist}.rs
crates/device-simulator/src/state.rs
```
