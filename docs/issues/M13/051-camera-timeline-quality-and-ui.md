# Issue M13-051 - Camera timeline, picture quality and UI

> **Execution scope, 2026-12-23:** **DONE 2026-12-23** in software. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-16 to F-200-18, F-200-20) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] Plant page: calendar strip, quality badges, lamp badge, two-step delete, comparison, timelapse, advice card
- [x] Quality per picture (dark, overexposed, blurred, view change hint) and missed pictures, as events
- [x] Node camera editor: picture times, time zone, size, plant regions, applied or refused settings
- [x] Master switch in the photo settings; retention and limits apply to Node pictures
- [x] en, ru, de, es texts
- [ ] "Light for the picture" acted on through the light command (stored only)
