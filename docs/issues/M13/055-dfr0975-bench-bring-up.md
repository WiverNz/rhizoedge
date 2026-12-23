# Issue M13-055 - FireBeetle 2 ESP32-S3 (DFR0975) bench bring-up

> **Execution scope, 2026-12-23:** **OPEN, needs the board.** Does not gate the first supervised watering. Nothing is bought. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-23) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046 to M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] The same steps as M13-054
- [ ] Pin plan confirmed against the delivered board's schematic and revision (AXP313A on V1.1 or the V1.2 supplies)
- [ ] Camera power control and the shared I2C bus with the sensors and the AXP313A; addresses read
- [ ] GC2145 software JPEG time and memory, and OV2640 if one is fitted
- [ ] Then the board is marked hardware verified in the catalog, and not before
