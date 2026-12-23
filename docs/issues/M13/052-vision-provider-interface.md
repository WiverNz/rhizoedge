# Issue M13-052 - Plant Vision Provider interface and mock

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-19) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-051

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] `VisionProvider` trait in `crates/hub/src/vision.rs`: photos of a plant plus its sensor history in, observations with confidence and evidence out
- [ ] Mock provider deterministic from the picture metrics; default in tests and the demo; no paid service
- [ ] No handle to watering, lighting or commands (compile-time: the provider gets data only)
- [ ] External providers refused unless `external_ai_allowed`; only plant regions would be sent; listed with what they received
- [ ] Daily report stored and shown as advice, not a diagnosis (M13-040 continues from here)
