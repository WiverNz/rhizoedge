# Issue M11-015 - Reset the Node's daily total safely

> **Status, 2026-12-22:** **DONE in code and host tests**, approved by the owner. The ESP32-C3 runs it without a pump. A run with a pump is open. See [ROADMAP](../../../ROADMAP.md).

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

**Built:** `DailyUsage` in `crates/mqtt-contract/src/safety.rs`, a sliding window with one
bucket per observed hour, plus a limit of 360 s of pump time in the same window. The
comparison of the options and the rules are in
[SAFETY-007](../../architecture/safety-invariants.md#safety-007---node-hard-maximum-cannot-be-bypassed).

**On the board (ESP32-C3, 2026-12-22, no pump connected):** the larger state overflowed the
10000 byte main task stack at start, so the stack is now 16384 bytes. 4940 bytes stayed
unused after the start and first readings. A dose was not run. Check the logged value after the first one.

Original note: do not use the calendar day alone: the Hub sets the clock, and a compromised Hub could move it to win a new allowance. A restart credits no time (SAFETY-015). Changes firmware behaviour, so it needs the owner's approval.

## Acceptance criteria

- [x] Watering is possible again 24 observed hours after the limit was reached.
- [x] A restart or a clock jump gives no new allowance.
- [x] Firmware and simulator agree in the conformance test.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- SAFETY-007, protocol §5.8, PRD 090

## Files likely affected

```text
crates/mqtt-contract/src/safety.rs
firmware/node-app/src/{command,budget,persist}.rs
crates/node-simulator/src/{node,state}.rs
```
