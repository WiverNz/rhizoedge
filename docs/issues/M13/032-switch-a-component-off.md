# Issue M13-032 - Switch a Component off for a while

> **Execution scope, 2026-12-23:** **DONE for sensors** (Hub, API, UI). Pumps and lights cannot be taken out of service. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-021

## Context

A sensor that is being cleaned, or a probe out of the pot, reports values that mean nothing, or a
fault. Today a person removes it from the plant and assigns it again later. Its role is lost,
and an unassigned sensor still counts as a fault of its Node.

## Goal

A Component can be out of service without losing its settings.

## Scope

- A flag for each Component at the Hub, with the time and who set it
- No faults and no use for control while it is set
- A clear mark in the lists and on the charts

## Non-goals

- Changing the Node configuration or its inputs for leak and tank

## Dependencies

- M13-021

## Implementation notes

Fail closed: a required or control sensor that is out of service blocks watering, like a missing
one (SAFETY-017). A pump out of service accepts only a stop.

## Acceptance criteria

- [x] A plant whose control or required sensor is out of service is not watered. A control sensor blocks automatic watering; a manual dose ignores moisture by design, and a required leak or tank sensor blocks it (`owner_tests`).
- [x] Back in service, its role and name are as before.

## Verification

```bash
cargo test -p rhizo-hub -p rhizo-storage
```

## Tests required

- One test for each acceptance criterion.

## Documentation impact

- `docs/architecture/hardware-manifest.md`, "Everyday changes".

## Files likely affected

```text
migrations/hub/0001_initial.sql
crates/hub/src/api/hardware.rs
ui/rhizo-ui/src/manage.rs
```
