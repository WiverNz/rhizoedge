# Issue M13-053 - Simulated camera Node

> **Execution scope, 2026-12-23:** **DONE 2026-12-23**. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-21) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] `--camera`: manifest, drawn JPEGs, schedule, commands, settings acknowledgement, card of 8 pictures
- [x] Faults `camera-fault`, `upload-interrupted`, `camera-storage-full`; MQTT loss through `disconnect`
- [x] Run against a real broker and Hub: grants, uploads per region, interrupted upload and retry, master switch
