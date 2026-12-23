# Issue M13-040 - AI plant health advice

> **Execution scope, 2026-12-23:** **OPEN, designed only.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 180](../../prd/180-plant-camera-and-vision.md) · **Decision:** [ADR-029](../../adr/029-adaptive-lighting-and-plant-camera.md) · **Depends on:** M13-039

## Acceptance criteria

- [ ] `PlantAnalyzer` trait with a local provider and one external provider behind it; Rhizo Edge runs without either.
- [ ] A daily report per plant with observations, confidence, evidence and warnings, from photos and sensor history; never a diagnosis and never an action on watering or lighting.
- [ ] An external provider only with `external_ai_allowed`, only plant regions sent, and a record of what was sent.
