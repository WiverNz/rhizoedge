# Issue M13-033 - Own plants, hardware and Node setup

> **Execution scope, 2026-12-23:** **DONE for the prototype.** Hub, Cloud, simulator, ESP32-C3 image and UI. Consent is M14-017. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 132](../../prd/132-owner-added-plants-and-hardware.md) · **Depends on:** M13-020, M13-021, M13-032

## Goal

The owner can describe plants, photos, hardware and the physical surroundings
of a Node, and change a Node's Components through the Hub where that is safe.

## Acceptance criteria

- [x] An own plant and species with several photos, a cover photo and a description survive a Hub restart.
- [x] Uploads lose EXIF and GPS, get a thumbnail, and other formats are refused.
- [x] Own hardware models stay apart from the built-in catalog; one model has several pieces; a model in use cannot be deleted.
- [x] Hardware added by hand has no electrical line unless its connection is given.
- [x] The diagram arrangement is saved and is not written by Bench Wiring.
- [x] A plan with an address conflict is refused and nothing is published.
- [x] Monitoring peripherals are sent as `node.config` and count as applied only after the Node reports the version (simulator).
- [x] A sensor out of service reads as missing for watering and comes back with its bindings.
- [x] The ESP32-C3 image applies `peripherals`, persists them, restarts, and the Hub confirms from the reported version (real board, 2026-12-23).
- [x] Plant photos reach the Cloud once, are retried while it is away, and deletions follow (Hub, Cloud and PostgreSQL tests, smoke with both programs).
- [x] A species page with photos; a piece of hardware from a catalog entry.
- [x] The local bench runs its Cloud with a random token between Hub and Cloud; photos taken before, uploads, replacements and deletions synced, and both history and photos caught up by themselves after the Cloud API was stopped and started, while the Hub and its real Node went on (2026-12-23). The Hub page shows the Cloud state.
- [ ] Consent before any photo reaches the Cloud: moved to [M14-017](../M14/017-ask-before-photos-leave-the-hub.md), required before a public release.

## Verification

```bash
cargo nextest run -p rhizo-hub owner_tests components custom photos
cargo nextest run -p node-simulator peripherals
cargo nextest run -p rhizo-hub cloud::photos
RHIZO_REQUIRE_POSTGRES=1 RHIZO_TEST_POSTGRES_URL=... cargo nextest run -p cloud-api
cd firmware/node-app && cargo test --all-features
```

## Files

```text
migrations/hub/0001_initial.sql
crates/mqtt-contract/src/payload/status.rs
crates/hub/src/api/{photos,custom,components,owner_tests}.rs
crates/hub/src/control/inputs.rs
crates/node-simulator/src/{capabilities,node,state}.rs
firmware/node-app/src/env.rs
ui/rhizo-ui/src/owner.rs
```
