# Issue M13-054 - XIAO ESP32-S3 Sense bench bring-up

> **Execution scope, 2026-12-23:** **OPEN, needs the board.** Does not gate the first supervised watering. Nothing is bought. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-23) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-046 to M13-050

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol proposal](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [ ] Status check, flash over USB with the rollback bootloader, two slots confirmed
- [ ] Pre-power checks: pump output low through power-up, reset, brownout, watchdog and flashing on a scope; pull-down fitted
- [ ] RS485 at boot: the ROM log on D6 does not upset the SEN0601
- [ ] Provisioning, Wi-Fi, MQTT, manifest on the Hub
- [ ] Camera model detected; first picture stored on the Hub and shown on the plant page
- [ ] Current at 5 V during idle, capture and upload measured; temperature after a capture series
- [ ] Then the board is marked hardware verified in the catalog, and not before
