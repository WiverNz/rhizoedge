# Issue M10-006 - Implement sensor calibration

> **SEN0601 implementation:** Configure its documented units/scaling and
> calibration provenance first, checking repeatability in intended soil. Do not
> impose an analogue raw-dry/raw-wet procedure on factory-scaled registers or
> claim laboratory VWC accuracy. Missing calibration/conversion information
> stays invalid. The analogue two-point and optional compensation work below
> is deferred, superseded for this slice by PRD 100 prototype scope.


> **Execution scope, 2026-11-22:** **Status: DONE - prototype slice, as a relative index; unticked criteria deferred.** Apply the current milestone PRD prototype scope and [testing policy](../../testing/strategy.md). Only relevant tests and a basic smoke are required; extended campaigns below are backlog reference, not mandatory local reruns. See [ROADMAP](../../../ROADMAP.md).


**Milestone:** M10 · **PRD:** [PRD 100](../../prd/100-real-soil-sensor.md) · **Depends on:** M10-004

**2026-12-20, owner decision:** the prototype uses a relative moisture index, not a
volumetric calibration. Two raw readings from the plant's own pot, "needs water" and
"watered, drained and settled", become 0 and 100. Edge stores them per plant and probe
(`POST`/`DELETE /api/v1/plants/{id}/moisture-reference`) and waters automatically only
below 10. Raw readings stay `uncalibrated` in telemetry, storage and the API, and the
index is reported apart from them as `moisture_index` with `basis: relative`. A reading
below half the "needs water" value counts as a probe out of the soil, not a dry plant.
Absolute calibration, temperature compensation and accuracy tests are deferred.

### Reference readings, raw

Comparison points only. They are not stored in Edge as calibration references, and the
sensor stays `uncalibrated`.

| Label | Window, UTC | n | Moisture | Temperature | EC |
|---|---|---|---|---|---|
| Wet soil (watered, per owner) | 2026-12-20 17:01:02-17:10:56 | 60 | **19.1 %** (19.1-19.2) | **22.8 °C** (22.8-22.8) | **184 µS/cm** (183-184) |
| Original watered area, approximately 1.5 days later | 2026-12-22 08:41:37-08:50:17 | 6 | **18.4 %** (18.4-18.4) | **21.6 °C** (21.5-21.6) | **164 µS/cm** (164-165) |
| Previously unwatered area - before watering | 2026-12-22 09:11:06-09:20:59 | 57 | **14.6 %** (14.6-14.7) | **21.9 °C** (21.8-22.0) | **105 µS/cm** (105-106) |

Median (min-max) of one reading about every 10 s. Device `plant-node-579814`, sensor and
point `soil-1`, plant `test-plant-01`, quality `uncalibrated`, no failed reads. Over the
last hour moisture stayed within 18.9-19.2 %, while EC rose from 177 to 184.

Row 2 (2026-12-22): probe not moved since row 1. The device now reports about every
2 minutes, so the 10-minute window holds 6 readings. Over the preceding 3 hours
(05:52-08:50 UTC, n = 179) moisture stayed within 18.4-18.5 %, temperature
21.4-21.6 °C and EC 164-166 µS/cm. Against row 1: moisture -0.7 points (-3.7 %),
temperature -1.2 °C, EC -20 µS/cm (-10.9 %). Slightly drier, close to stable; part of
the EC drop may come from the lower temperature. Not a dry point.

Row 3 (2026-12-22): probe moved by the owner at about 08:53 UTC to a spot in the same
container that was not watered; same depth. First reading 14.4 %, settled at 14.6-14.7 %
from about 09:01. Against row 2: moisture -3.8 points (-20.7 %), temperature +0.3 °C,
EC -59 µS/cm (-36 %). This is a difference between two locations, not drying over time:
the drying over time is rows 1-2 (-0.7 points in about 1.5 days).

## Context

PRD 100 F-100-14: **an uncalibrated sensor publishes `null`**, not a raw value
scaled to look like a percentage. A plausible wrong number is far more dangerous
than an absent one, because the lockout never fires.

## Goal

Map raw readings to physical units, or refuse.

## Scope

- Two-point calibration (`raw_dry`, `raw_wet`) to a linear VWC mapping
- Calibration stored in device config, versioned
- **Uncalibrated publishes `null`** and raises `calibration_missing`
- Out-of-calibrated-range readings clamped **and flagged**, never extrapolated
- Optional linear temperature compensation, default zero

## Non-goals

- Automatic calibration.

## Dependencies

- M10-004

## Implementation notes

The refuse-when-uncalibrated rule is the safety-relevant one. A device
shipping raw ADC counts as `moisture_vwc` would produce numbers that pass every
range check while meaning nothing, and automatic watering would act on them.

Clamp-and-flag rather than extrapolate: outside the calibrated range the linear
model has no support, and extrapolating produces confident nonsense.

## Acceptance criteria

Apply the prototype subset specified in the milestone PRD. Leave any broader
criterion unchecked and explicitly deferred; completion of this slice does not
claim the deferred full scope passed.

- [ ] Two-point calibration produces correct VWC for known raw values.
- [ ] **An uncalibrated sensor publishes `null`.**
- [ ] `calibration_missing` is raised.
- [ ] Out-of-range readings are clamped and flagged.
- [ ] Temperature compensation is optional and defaults to no effect.
- [ ] Calibration survives a reboot.

## Verification

```bash
cd firmware/esp32-node && cargo test calibration::
```

## Tests required

- Mapping accuracy.
- **Uncalibrated publishes null.**
- Clamp-and-flag at range edges.
- Persistence.

## Documentation impact

- Calibration procedure.

## Files likely affected

```text
firmware/esp32-node/src/sensors/calibration.rs
```
