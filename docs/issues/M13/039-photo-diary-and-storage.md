# Issue M13-039 - Photo diary and photo storage

> **Execution scope, 2026-12-23:** **DONE for the prototype** except a timelapse file. Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 180](../../prd/180-plant-camera-and-vision.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-038

## Acceptance criteria

- [x] `GET /plants/{id}/diary` merges manual and camera photos with watering, lamp runs, notes and setting changes for 1-3660 days.
- [x] The plant page shows the diary, compares two photos and plays a timelapse.
- [x] Retention in days, a storage limit (oldest camera pictures first, never a cover photo), manual photos kept unless turned off; space in use shown.
- [x] The backup procedure honours `photo_settings.in_backup` (`scripts/database/hub-backup.py`, `scripts/tests/test_hub_backup.py`).
- [ ] A timelapse file export.
