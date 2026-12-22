# Issue M1-015 - Implement the offline event and replay payload types

**Milestone:** M1 · **PRD:** [PRD 010](../../prd/010-domain-and-mqtt-protocol.md) · **Depends on:** M1-008

## Context

A Node isolated from the Hub buffers what happened and replays it on
reconnection ([mqtt-v1.md](../../protocol/mqtt-v1.md) §5.4). The stability of
`event_id` across replays is what makes reconciliation idempotent (SAFETY-016).

## Goal

Implement the `node.events` payload types for buffered history replay.

## Scope

- `NodeEventBatch` with `replay`, `complete`, and `events[]`
- `BufferedEvent` with `event_id`, `node_seq`, `tier`, `kind`, `monotonic_ms`, optional `node_time_ms`, `detail`
- `EventTier`: `Audit` | `Telemetry`
- Event kinds including `watering.offline_autonomous`, `offline.refused`, `history.gap`, `policy.activated`, `lockout.set`, `lockout.cleared`
- `detail` as a typed enum per kind, not an opaque map

## Non-goals

- Buffering or replay logic (M2-018, M9-017).
- Hub-side ingestion (M3-016).

## Dependencies

- M1-008

## Implementation notes

`monotonic_ms` is always present and always meaningful; `node_time_ms` is
`Option` and is `None` whenever the clock was unsynced. Making the wall clock the
optional one - the reverse of the telemetry envelope - reflects what an isolated
Node actually knows.

Keep `detail` typed. A `serde_json::Value` would be the easy choice and would
push every consumer into runtime string matching, which is precisely what
[ADR-017](../../adr/017-extensible-measurement-model.md) rejects for
measurements; the same reasoning applies here.

`complete` is what tells the Hub it may release the plant from `Uncertain`
(SAFETY-016). Getting it wrong in either direction is a safety bug: never set,
and the plant never waters again; set too early, and the Hub doses on top of an
autonomous dose it has not yet read.

## Acceptance criteria

- [x] All event kinds round-trip with their typed detail.
- [x] `monotonic_ms` is required; `node_time_ms` is `Option` and `null` decodes to `None`.
- [x] `history.gap` detail carries `from_seq`, `to_seq`, `lost_count`, `lost_tier`.
- [x] An unrecognised event kind decodes to a conservative `Unknown` variant rather than failing.
- [x] `complete` defaults to `false` when absent.
- [x] `detail` is a typed enum, not a free-form map.

## Verification

```bash
cargo test -p rhizo-mqtt-contract events::
```

## Tests required

- Round trip per event kind.
- Optionality of `node_time_ms`.
- Unknown-kind tolerance.
- Gap detail contents.

## Documentation impact

- None.

## Files likely affected

```text
crates/mqtt-contract/src/payload/events.rs
```
