# Issue M13-022 - Build the Component UI from the manifest

> **Execution scope, 2026-12-22:** **DONE** in the browser test with simulated Nodes. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 131](../../prd/131-node-management.md) · **Depends on:** M13-019, M13-021

## Context

A generic view for unfamiliar sensors exists. Actions are still tied to known kinds in the UI code.

## Goal

A new Component of a known kind appears with its readings and actions, without a UI change.

## Scope

- Component cards by class and kind
- Actions only from the supported commands
- Different marks for the four kinds of evidence

## Non-goals

- Controls that a Node describes by itself

## Dependencies

- M13-019
- M13-021

## Implementation notes

The UI has reviewed controls for known commands and picks from them. It never builds a control from data sent by a Node.

## Acceptance criteria

- [x] A second light sensor appears without a code change.
- [x] A fan is shown without a control.

## Verification

```bash
cargo test --manifest-path ui/rhizo-ui/Cargo.toml
```

## Tests required

- One test for each acceptance criterion. Criteria that name a board need that board.

## Documentation impact

- Move the accepted part of the proposal into the normative document.

## Files likely affected

```text
ui/rhizo-ui/src/dashboard.rs
```
