# Issue M13-049 - Camera Component on the Node

> **Execution scope, 2026-12-23:** **DONE 2026-12-23** on ESP32-C3/C6 (`spi-camera`) and the Pico 2 W (core 1). Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 200](../../prd/200-universal-esp32-s3-node-and-node-camera.md) (F-200-09 to F-200-12, F-200-18) · **Decision:** [ADR-031](../../adr/031-modular-universal-node-and-esp32-s3.md) · **Depends on:** M13-048

See the [hardware analysis](../../hardware/esp32-s3-universal-node.md) and the [protocol](../../protocol/node-camera-proposal.md).

## Acceptance criteria

- [x] `provision camera <kind> [flip v|h|vh]|off`, off by default, shown in `show`
- [x] `camera_task`: schedule from `camera/config`, commands, notice, grant, chunked HTTP PUT, sans-IO, host-tested
- [x] Shared policy `rhizo_policy::camera`: no clock no picture, one 48/24 h budget, slot once across reboot and clock correction, dose exclusion, back-off
- [x] ESP32 camera thread at the main task's priority, below the pump guard; dose flags around every dose; ledger persisted once per picture
- [x] Manifest `capabilities.cameras` and status `cameras` with the applied settings version
- [x] Lamp state recorded with each picture; the Node never switches a lamp for a picture
- [x] Pico 2 W runtime on core 1, upload over core 0's socket, camera asleep between pictures
- [x] Failure injection: a stuck camera, a stalled SPI read and a silent Hub stall the camera thread only (`tests/camera_isolation.rs`)
- [ ] microSD ring buffer (no board offers SD with every safety contact)
- [ ] Battery Nodes: a picture only on a scheduled wake
