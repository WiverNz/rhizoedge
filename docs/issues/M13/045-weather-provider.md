# Issue M13-045 - Weather Provider and forecast

> **Execution scope, 2026-12-23:** **OPEN, designed only.** Does not gate the first supervised watering. See [ROADMAP](../../../ROADMAP.md).

**Milestone:** M13 · **PRD:** [PRD 190](../../prd/190-rain-and-weather-aware-watering.md) · **Decision:** [ADR-030](../../adr/030-rain-aware-watering.md) · **Depends on:** M13-042

## Acceptance criteria

- [x] `WeatherProvider` trait and `RainSource` (measured, station, forecast, manual)
- [ ] An Open-Meteo or DWD provider, off by default, with the owner's location only after consent
- [ ] Forecast shown apart from measurements; postponing on a forecast is a separate, bounded decision
