# Issue M13-041 - SEN0575 rain gauge driver and provisioning

> **Execution scope, 2026-12-23:** **DONE in software 2026-12-23; awaiting hardware.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** none

## Acceptance criteria

- [x] Shared driver in `firmware/node-app/src/rain.rs`: identity, version, counters, last-N-hours rainfall, calibration write that refuses 0 and anything outside 0.1-1.0 mm
- [x] Restart detection (smaller counter reported `suspect`), first reading after boot a baseline
- [x] `rain-0` Component with `rainfall_total` and `rain_tips`, evidence `detected`
- [x] `provision rain on [tip <mm>] [defer-offline on|off] [pause <minutes>]|off`
- [x] Images build for ESP32-C3-DevKitM-1, FireBeetle 2 ESP32-C6, XIAO ESP32-C6, Olimex ESP32-C6-DevKit-Lipo, Pico 2 W
- [x] UART Modbus frames tested; no board wires the gauge's UART
- [x] The gauge's working time published as `rain_gauge_uptime`, so a power loss is told from rain
- [x] Every real board hands up an I2C bus (`board_isolation.rs`); new ESP32-S3 profiles get SEN0575 with it (M13-038)
- [ ] Identity, register map and delays confirmed on a delivered gauge ([M13-044](044-sen0575-bench-bring-up.md))
