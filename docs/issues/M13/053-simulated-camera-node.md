# Issue M13-053 - Simulated camera Node

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-21) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Simulator camera group: manifest Component, generated JPEGs (drawn here, no third-party photos)
- [ ] Daily schedule at the time scale; manual capture by command
- [ ] Faults `camera_fault`, `upload_interrupted`, `storage_full`, and MQTT loss with buffered pictures
- [ ] Scenario test through a real broker and Hub: grant, upload, stored per plant region, duplicate retry, interrupted upload, quota full
- [ ] Demo screenshots from an isolated stack
