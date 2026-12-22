# Issue M13-031 - Notice every lost connection of one boot

> **Execution scope, 2026-12-22:** **DONE 2026-12-22** in the Hub. No new firmware is needed. Found while testing the management UI. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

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

The Hub compares the Last Will with the state it stored: the same `message_id` counts again
only if a newer status of that boot made the Node online in between. So a retained copy
read after a Hub restart changes nothing, and the Node needs no change. A Node that is
"online" but has sent nothing for too long is shown as offline.

Tests: `every_loss_of_one_boot_is_noticed` in `crates/storage/tests/restart_reason.rs`,
`crates/storage/tests/m3_storage.rs`, and a killed simulator in the browser test.

## Acceptance criteria

- [x] Two unannounced losses in one boot give two "connection lost" events.
- [x] An old retained Last Will does not change the state of a connected Node.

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
