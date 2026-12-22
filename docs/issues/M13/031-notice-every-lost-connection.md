# Issue M13-031 - Notice every lost connection of one boot

> **Execution scope, 2026-12-22:** **PLANNED.** Found while testing the management UI. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 040](../../prd/040-node-registry-and-health.md) · **Depends on:** M13-018

## Context

A Last Will has one `message_id` for as long as the MQTT client lives. The Hub accepts it once
for each boot. If a Node loses its connection, returns without a restart and is lost
again, the Hub ignores the second Last Will as a duplicate.

The Node then stays "online" until its readings are too old. The pages show it as faulted
with "no data" from then on. Watering does not depend on this state, because stale readings
are refused separately (SAFETY-005). Reproduced with simulated Nodes only.

## Goal

A Node that is gone is shown as gone, also the second time.

## Scope

- Accept a Last Will that follows a newer status of the same boot
- Keep refusing an old retained Last Will
- Protocol text §5.6 and the simulator

## Non-goals

- Shorter keep-alive times

## Dependencies

- M13-018

## Implementation notes

The retained copy that a Hub reads after its own restart must not count as a new loss. A
new `message_id` at each connect would help, but the ESP32 client fixes the Last Will when
it is created. First check on the board whether its library can change it.

## Acceptance criteria

- [ ] Two unannounced losses in one boot give two "connection lost" events.
- [ ] An old retained Last Will does not change the state of a connected Node.

## Verification

```bash
cargo test -p rhizo-hub -p rhizo-storage
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- `docs/protocol/mqtt-v1.md` §5.5 and §5.6.

## Files likely affected

```text
crates/storage/src/repo/ingest.rs
crates/node-simulator/src/node.rs
firmware/esp32-node/src/net/mqtt.rs
```
