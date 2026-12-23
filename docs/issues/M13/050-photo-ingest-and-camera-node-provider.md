# Issue M13-050 - Photo ingest listener and the camera_node provider

> **Execution scope, 2026-12-23:** **DONE 2026-12-23** on a trusted bench; TLS open. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-13 to F-200-15) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-049

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] Contract types, topics and fixtures; `camera/config` retained and separate from `node.config`
- [x] Idempotent HMAC grants with a persisted key; rate and quota refusals
- [x] Separate listener; every answer tested (201, 200, 401, 409, 411, 413, 415, 422, 429, 507)
- [x] No temporary files; decode limits; one decode at a time; atomic storage; concurrent uploads refused
- [x] Loopback unless `ingest.trusted_lan`; the admin API is not on this listener
- [x] `camera_node` cameras created from the manifest; settings, capture and check over MQTT; daylight-saving re-send
- [x] Run end to end on an isolated stack (PRD 200 status)
- [ ] Tables applied to the bench Hub (owner's decision; nothing deployed)
- [ ] TLS on the listener and MQTT TLS (M14-011) before use outside the trusted bench
