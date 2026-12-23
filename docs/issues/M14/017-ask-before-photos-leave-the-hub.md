# Issue M14-017 - Ask before photos leave the Hub

> **Execution scope, 2026-12-23:** **PLANNED. Required before any public release.** Not needed for the owner's own prototype, which sends plant photos to its own Cloud without asking. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M14 · **PRD:** [PRD 132](../../prd/132-owner-added-plants-and-hardware.md) · **Depends on:** M13-033, M14-012

## Context

Since 2026-12-23 a Hub with the Cloud switched on sends every photo of a plant
there by itself (`crates/hub/src/cloud/photos.rs`). That is right for the owner's
own prototype and wrong for anybody else: a photo can show a home and the people
in it.

## Goal

No photo leaves a Hub unless its owner agreed, and the owner can take it back.

## Scope

- A privacy setting on the Hub: photos to the Cloud off by default.
- A clear question before the first photo is sent, with what is sent and where.
- Per photo or per plant opt-out; `photos.cloud_allowed` records the answer.
- Withdrawing consent deletes the copies in the Cloud through the existing
  deletion sync.
- The change log records each decision.

## Acceptance criteria

- [ ] With the setting off, `photo_sync` stays empty and the Cloud receives nothing.
- [ ] Switching it on queues only the photos the owner agreed to.
- [ ] Withdrawing deletes every copy in the Cloud.

## Files likely affected

```text
crates/hub/src/cloud/photos.rs
crates/hub/src/api/photos.rs
ui/rhizo-ui/src/owner.rs
```
