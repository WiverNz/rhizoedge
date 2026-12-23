# Issue M13-050 - Photo ingest listener and the camera_node provider

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-13 to F-200-15) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-049 (contract types)

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Contract types and validation for `camera/captured`, `camera/grant`, `commands/camera`, the `config` and `status` camera blocks
- [ ] Grants: single-use token bound to Node, Capture ID, size and hash, 120 s, only its hash stored
- [ ] Separate listener `PUT /ingest/v1/captures/{id}` and `GET /ingest/v1/health`; every answer of the proposal tested (201, 200, 401, 409, 411, 413, 415, 422, 429, 507)
- [ ] Streaming with a hard cap, temporary file removed on any failure; JPEG decoded fully, re-encoded without EXIF, cut per plant region
- [ ] Bound to 127.0.0.1 unless `ingest.trusted_lan`; plain HTTP flagged "trusted bench, not ready for use" in the log and the UI
- [ ] `camera_node` provider built: camera row with `node_id` and `component_id`, created from the manifest or by the owner
- [ ] Tables in `0001_initial.sql`, applied to the bench only with a backup and rehearsal and only at the owner's request
- [ ] TLS on the listener and MQTT TLS (M14-011) before use outside the trusted bench
