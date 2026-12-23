# Issue M13-052 - Plant Vision Provider interface and mock

> **Execution scope, 2026-12-23:** **DONE 2026-12-23**; advisory only. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-19) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-051

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] `VisionProvider` trait in `crates/hub/src/vision.rs`, data in and observations out, no handle to any action
- [x] Local deterministic mock; reports stored per day; API and card say advice, not a diagnosis
- [x] External providers refused without `external_ai_allowed`
- [ ] A daily report by itself, and a real model (M13-040)
