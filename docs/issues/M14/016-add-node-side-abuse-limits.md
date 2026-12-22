# Issue M14-016 - Add Node limits against abuse

> **Execution scope, 2026-12-22:** **PLANNED**, kept by the owner on 2026-12-22. **Required before power mode can be changed remotely** (M13-023, Cloud). Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** M13-023

## Context

A Hub that is faulty or compromised can restart Nodes in a loop, change settings constantly or block later settings with a very high version.
It can also keep a Node asleep for 24 hours at a time, again and again.

## Goal

A Node stays usable even with a bad Hub.

## Scope

- Minimum time between restarts and between updates
- Largest accepted jump of `config_version`
- Limit for configuration writes to flash
- One hour as the longest sleep the Hub can set, longer only over USB
- Ten minutes awake in total in every 24 observed hours, where normal wakes count, and ten minutes after every power-on or reset
- No added awake time with a low battery, and a USB setting to switch it off

## Non-goals

- Overriding the compiled water limits
- The pause between runs, done in M11-016

## Dependencies

- M13-023

## Implementation notes

Values and alternatives: [threat model](../../architecture/threat-model.md#keeping-a-node-switched-off). Fail closed: a refused configuration keeps the previous one, and a stop is always accepted, whatever its rate.

## Acceptance criteria

- [ ] A configuration with the highest version is refused.
- [ ] A stop is applied while the limits are reached.
- [ ] With the longest sleep requested again after every wake, the Node is still awake for 10 minutes in 24 hours.
- [ ] A battery Node with the default 15 minute interval gets no added awake time.
- [ ] With a low battery no awake time is added.
- [ ] The change to continuous operation is always accepted.
- [ ] Restarts and a wrong clock do not shorten the service window.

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
firmware/node-app/src/{config,power,persist}.rs
```
