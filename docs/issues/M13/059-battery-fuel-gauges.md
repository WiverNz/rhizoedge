# Issue M13-059 - Battery fuel gauges and battery profiles

> **Execution scope, 2026-12-27:** **Software DONE; physical verification open.** MAX17043,
> BQ27441-G1A/G1B and DFR0528 drivers, DFR0563 and SparkFun Battery Babysitter as catalog
> modules, LaskaKit 6060100 as a planned battery profile; Hub, dashboard, simulator, alerts and
> walkthroughs. No module or cell bought, wired, flashed or measured. Does not gate the first
> supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 210](../../prd/210-power-management-and-autonomy.md) ·
**Decision:** [ADR-036](../../adr/036-battery-fuel-gauges.md) ·
**Hardware:** [battery gauges](../../hardware/battery-gauges.md) ·
**Depends on:** M13-058, M13-057, ADR-034

## Goal

The owner chooses a battery and the gauge that watches it in the Hub; the Node reads and, where the
gauge allows, configures it; the energy pages, estimates, history and alerts use what it reports and
say what it cannot measure.

## Acceptance criteria

- [x] Shared gauge table (`rhizo_board_resources::gauges`): families, measures, identity, sleep,
  chip current with source, ROM defaults, DFR0528 cut-off by version; model entries; parity tests
  with the firmware drivers and the simulator
- [x] Firmware drivers behind `BatteryGauge` (`firmware/node-app/src/gauge/`): MAX17043 (voltage,
  charge, sleep and alert bits), BQ27441 (all readings; CONFIG UPDATE, checksum, unseal and
  re-seal, ITPOR recovery, variant refusal, bounded retries), DFR0528 (own registers, torn-read
  protection, version); one `gauge-0` slot in `EnvSensors` for ESP32 and RP2350
- [x] Register-level mock chips and tests: decoding, errors, configuration, sleep and wake, low
  charge alert, reset and restore, sealed with an unknown key, wrong variant, failed update,
  address conflict with the VEML7700
- [x] MQTT v1 additive: seven kinds, `milliampere_hour`, `peripherals.battery_gauge`,
  `config.gauge`, Component `firmware`; protocol reference updated
- [x] USB provisioning `provision gauge ...` and remote configuration through the Hub plan
- [x] Hub: `driver_model` resolution, gauge settings in the plan (battery, capacity, charge
  current, low power), compatibility findings blocking refusals, `GET /energy/batteries`, source
  `battery` and `gauge` filled from the profile, gauge block with unavailable readings, remaining
  share from the gauge, Energy History from the gauge's battery power, UPS critical level,
  `power.gauge` alert, gauge supply range, journal entries
- [x] Dashboard: battery and gauge choice on the Node's Energy page, gauge panel, batteries and
  pairings on the Energy page, gauge settings in the Component plan; four languages
- [x] Simulator: `--battery-gauge`, pack in mAh, DFR0528 cut-off and restart by version, gauge
  reset, `GET|POST /sim/gauge`, gauge set and removed by configuration
- [x] Catalog entries for the six models and the two battery profiles; eight walkthroughs without
  electrical errors in Bench Wiring (archived in `docs/wiring/archive/` until the parts arrive)
- [x] Builds: ESP32-C3, ESP32-C6 (FireBeetle 2), RP2350 (Pico 2 W), dashboard
- [ ] Physical checks of [battery gauges](../../hardware/battery-gauges.md#physical-checks-before-use)
- [x] MAX17043 driver checked against the Analog Devices datasheet Rev 7 (registers, CONFIG,
  sleep and its 500 ms VCELL update, quick start never sent, ALERT); regression tests
- [x] DFR0528 on 0x11-0x13 beside a VEML7700 (table, allocator, firmware, Hub, simulator); the
  address move documented as a bench procedure, never a Node command
- [x] Unknown DFR0528 firmware versions: earliest cut-off, no automatic restart
- [x] Babysitter termination from the BQ24075 datasheet and the schematic (151 mA, 50 mA in
  USB100); LaskaKit 6060100 confirmed, 500 mA preferred (0.2C)
- [x] USB and battery supply paths board by board: Pico diode OR; ESP32-C3-DevKitM-1 mutually
  exclusive (Espressif); FireBeetle cell on its own charger, VIN exclusive with USB
- [ ] Measured self-consumption of each module entered

## Not verified

No module, cell or wiring exists on the bench. Pull-up levels of the DFR0528, its header pin
assignment and its V1.2 and V1.3 version values are undocumented. No FireBeetle 2 ESP32-C6
schematic was found. Nothing here was flashed to a Node.
