# Issue M11-016 - Add pump limits the Hub cannot loosen

> **Status, 2026-12-22:** **DONE in code and host tests**, flashed on `node-579814` on 2026-12-22. The pump range is not set there, so every dose is refused. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M11 · **PRD:** [PRD 110](../../prd/110-real-pump-and-safety-hardware.md) · **Depends on:** M11-015

## Context

The Hub alone set the pause between runs and the pump rate. The pause was kept in RAM, so a restart forgot it.

## Goal

The Hub can ask for stricter limits and never for looser ones.

## Scope

- Compiled pause of 60 s, stored and counted in observed time
- Range of the fitted pump, set only over USB

## Non-goals

- A flow sensor. Volumes stay calculated
- Limits against long sleep (M14-016)

## Dependencies

- M11-015

## Implementation notes

Rules and table: [SAFETY-007](../../architecture/safety-invariants.md#safety-007---node-hard-maximum-cannot-be-bypassed). The simulator has neither limit, so the conformance test lets the pause pass.

## Acceptance criteria

- [x] A shorter pause from the Hub has no effect, a longer one is kept.
- [x] A restart does not shorten the pause.
- [x] A rate outside the range, or no range, refuses the pump.
- [x] Offline doses obey the same limits.
- [ ] The first supervised runs on the board show the pause.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- SAFETY-007, protocol §5.8, threat model, bring-up

## Files likely affected

```text
crates/mqtt-contract/src/safety.rs
firmware/node-app/src/{command,config,inputs,offline,provision}.rs
```
