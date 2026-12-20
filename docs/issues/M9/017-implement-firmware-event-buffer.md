# Issue M9-017 - Implement the bounded event buffer with tiered retention

**Milestone:** M9 · **PRD:** [PRD 090](../../prd/090-esp32-rust-firmware.md) · **Depends on:** M9-016

## Context

[ADR-014](../../adr/014-failure-and-retry-policy.md): a bounded NVS ring where
audit events outrank telemetry and eviction is reported as an explicit gap
(SAFETY-020).

## Goal

Buffer history on the device and replay it idempotently.

## Scope

- Bounded NVS ring with `audit` and `telemetry` tiers
- Audit events never evicted to make room for telemetry
- `event_id` generated once at buffering time, never regenerated on replay
- `device_seq` monotonic within `boot_id`
- Eviction emits `history.gap` with range, count, and lost tier
- Replay in order, in batches, `complete: true` on the last, retained until acknowledged
- Buffer survives reboot

## Non-goals

- Edge-side ingestion (M3-016).

## Dependencies

- M9-016

## Implementation notes

Flash wear matters here more than for policies: telemetry buffering writes
often. Use a ring with in-place slot reuse rather than rewriting the whole region,
and consider buffering telemetry in RAM with periodic NVS flush while keeping
audit events written through immediately. Audit durability is worth the wear;
telemetry durability is not.

`event_id` stability across replay is the property SAFETY-016 depends on.
Generate at buffering time and store it - never derive it at publish time.

**This buffer's overflow policy is not reusable for the pending-result ledger.**
Evicting the oldest audit event and recording a `history.gap` is correct here:
the gap tells the edge it is missing a **record**, and the edge can see and
reason about that (SAFETY-020). The `command.result` ledger of M9-011 looks
structurally similar and is not: evicting an unacknowledged result silently
removes a **quantity the edge's rolling 24-hour budget is derived from**, and the
edge learns nothing - it simply never hears about water that reached the plant.
Under-counting is the direction that waters again too soon. Do not factor the two
rings into one policy without reading
[ADR-014](../../adr/014-failure-and-retry-policy.md) §Device-side pending-result
ledger first; sharing the *storage* mechanism is fine, sharing the *overflow
decision* is not.

## Acceptance criteria

- [ ] Events buffer while isolated and replay on reconnection.
- [x] `event_id` is identical across repeated replays.
- [x] Audit events survive a telemetry flood.
- [x] Overflow emits a gap with the correct range and count.
- [x] The buffer survives a reboot.
- [x] Unacknowledged events are replayed again.
- [ ] Audit events are durable across power loss; telemetry may be lost.
- [x] This buffer's eviction policy is **not** applied to the pending-result
      ledger (M9-011); if the two share a storage mechanism, they do not share an
      overflow decision.

## Verification

```bash
cd firmware/esp32-node && cargo test buffer::
cargo test safety_016 safety_020
```

## Tests required

- Tier retention property test.
- `event_id` stability.
- Gap emission.
- Reboot survival.

## Documentation impact

- None.

## Files likely affected

```text
firmware/esp32-node/src/app/buffer.rs
```

Frozen classification and exact remaining evidence: [M9 acceptance inventory](../../reports/M9-acceptance-freeze.md).

## Field finding and fix, 2026-12-20

On the M10 bench the node replayed its buffer on every 250 ms loop pass and was
never acknowledged: about 10,000 `device.events` messages an hour for at least
nine hours. Its buffer held sequences 1 to 4. Sequence 0 had been acknowledged
to an Edge database that was later recreated, so Edge never held a prefix from
0, and events buffered before a reboot were stored under the earlier boot.

Fixed in software: replay batches carry an optional `prefix`, Edge counts the
prefix from it, and the firmware paces replays with a 10 s to 5 min backoff
(protocol §5.13). Host tests cover lost, duplicate, delayed and reordered
acknowledgements, restored databases and reboots. The ESP32 image builds.
Verified on board #1 the same day, after flashing `d239ed8`: each boot that
buffered events while offline was acknowledged on reconnect (for example
`event.ack: Applied { through_seq: 7, removed: 1 }`), the buffer emptied and
replays stopped. Results are in
[M10-013](../M10/013-m10-verification.md#replay-loop-2026-12-20).
