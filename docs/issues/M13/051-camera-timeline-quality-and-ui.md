# Issue M13-051 - Camera timeline, picture quality and UI

> **Execution scope, 2026-12-23:** **OPEN, specified 2026-12-23; implemented in one pass with M13-046 to M13-053.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-16 to F-200-18, F-200-20) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Plant page: latest picture, history, calendar of days with pictures, compare two, week/month/year, notes, timelapse, delete one photo, watering and light events (reuse the diary; add what is missing)
- [ ] Quality per stored picture: dark, overexposed, blurred, view changed against the reference (hint only above a high threshold); a missed picture after its time plus grace; each with an event
- [ ] Light context: lamp state and latest light reading stored with the picture; "light for the picture" off by default and only through the light command and the Node's limits
- [ ] Node page: camera status, last good picture, failures, buffered pictures; master switch that stops every camera
- [ ] Retention, storage limit, backup setting unchanged and applied to Node pictures (test)
- [ ] en, ru, de, es texts
