# Issue M14-016 - Add Node limits against abuse

> **Execution scope, 2026-12-22:** **DONE 2026-12-22 in code**, host tests and simulated Nodes. The ESP32-C3 runs it since 2026-12-22 and reports the limits. Sleep itself was not tried on the board. **Required before power mode can be changed remotely**. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 140](../../prd/140-field-readiness.md) · **Depends on:** none

## Context

A Hub that is faulty or compromised can restart Nodes in a loop, change settings constantly or block later settings with a very high version.
It can also keep a Node asleep for 24 hours at a time, again and again.

## Goal

A Node stays usable even with a bad Hub.

## Scope

- Largest accepted jump of `config_version`
- Limit for configuration writes to flash
- One hour as the longest sleep the Hub can set, longer only over USB
- Ten minutes awake in total in every 24 observed hours, where normal wakes count, and ten minutes after every power-on or reset
- No added awake time with a low battery, and a USB setting to switch it off

## Non-goals

- Minimum time between restarts and between updates: with those commands, in M13-023 and M13-027
- Overriding the compiled water limits
- The pause between runs, done in M11-016

## Dependencies

- None

## Implementation notes

Values and alternatives: [threat model](../../architecture/threat-model.md#keeping-a-node-switched-off). The rules are in
`crates/mqtt-contract/src/hub_limits.rs`, shared by the firmware and the simulator. The missing awake
time is added once 23 hours were observed, so that it fits into the day. The Hub refuses sleep for a Node
that does not report these limits.

No ESP32 board measures its battery yet, so the low battery rule is proven only in host tests. On
such a board use `provision service-window off` if the added time matters.

Fail closed: a refused configuration keeps the previous one, and a stop is always accepted, whatever its rate.

## Acceptance criteria

- [x] A configuration with the highest version is refused.
- [x] A stop is applied while the limits are reached.
- [x] With the longest sleep requested again after every wake, the Node is still awake for 10 minutes in 24 hours.
- [x] A battery Node with the default 15 minute interval gets no added awake time.
- [x] With a low battery no awake time is added.
- [x] The change to continuous operation is always accepted.
- [x] Restarts and a wrong clock do not shorten the service window.

## Verification

```bash
cargo test --manifest-path firmware/node-app/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- [Threat model](../../architecture/threat-model.md#keeping-a-node-switched-off), `docs/protocol/mqtt-v1.md` §5.5 and §5.7.

## Files likely affected

```text
firmware/node-app/src/{config,power,persist}.rs
```
