# Issue M13-020 - Add one shared hardware catalog

> **Execution scope, 2026-12-22:** **DONE.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-018

## Context

The adapter table, the inventory and Bench Wiring describe the same hardware without a common key.

## Goal

One key and one description for each model.

## Scope

- `docs/hardware/catalog.json`
- A test against `ADAPTERS`
- The key in the inventory and the Bench Wiring type in the catalog

## Non-goals

- Moving stock or wiring data into the catalog

## Dependencies

- M13-018

## Implementation notes

Bench Wiring stays an external tool. Nothing in the build or on the Hub may need it. See [the design](../../architecture/hardware-manifest.md#one-source-for-each-fact).

## Acceptance criteria

- [x] A new adapter without a catalog entry fails the test.
- [x] Every model in the inventory that has firmware support has a key.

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
docs/hardware/catalog.json
firmware/node-app/src/sensors.rs
```

## Progress, 2026-12-22

The catalog now holds the whole inventory with category, support status, driver and
evidence, and has [its own pages](../../architecture/hardware-manifest.md#hardware-catalog)
in the interface. Descriptions, pins and limits stay in Bench Wiring.
