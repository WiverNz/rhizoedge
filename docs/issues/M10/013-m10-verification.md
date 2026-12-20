# Issue M10-013 - M10 verification and exit criteria

> **Execution scope, 2026-11-22:** **Status: DONE - prototype slice; deferred work listed below.** Apply the current milestone PRD prototype scope and [testing policy](../../testing/strategy.md). Only relevant tests and a basic smoke are required; extended campaigns below are backlog reference, not mandatory local reruns. See [ROADMAP](../../../ROADMAP.md).


**Milestone:** M10 · **PRD:** [PRD 100](../../prd/100-real-soil-sensor.md) · **Depends on:** M10-001, M10-002, M10-003, M10-004, M10-006, M10-007, M10-008, M10-009

## Context

Prototype exit for M10, governed by the current PRD scope and ROADMAP. Deferred hardening is not a passing result or an entry gate for other features.

## Goal

Demonstrate the M10 prototype slice.

## Scope

Relevant tests, a local functional smoke, a short result in this issue and accurate roadmap status. Reuse prior evidence; no full campaign report required.

## Non-goals

Deferred production hardening and full historical verification campaigns.

## Dependencies

- M10-001
- M10-002
- M10-003
- M10-004
- M10-006
- M10-007
- M10-008
- M10-009

## Implementation notes

Use actual observed behavior and report limitations. The first plant experiment is supervised with small quantities; it does not require a month-long campaign.

## Acceptance criteria

- [x] SEN0601 → ESP32-C3 → MQTT → Edge → SQLite/API works with real readings.
- [x] Configured units/scaling/calibration provenance and basic settling are documented.
- [x] Readings are plausible/repeatable in intended soil; missing/invalid/stale soil values block automatic watering.
- [x] Relevant host tests and one local sensor smoke pass.
- [x] Short outcome recorded; roadmap updated only to demonstrated status; deferred work remains open.

## Result so far, 2026-12-20

One SEN0601 (address 1) on board #1, read every 10 s. Edge stored moisture,
temperature and EC in SQLite and returned them with timestamps through
`/api/v1/plants/test-plant-01`: 15.7 %, 19.8 °C, 131-134 µS/cm, all
`uncalibrated`. The three kinds are bound through the existing API, moisture as
`control`, the others as `advisory`. No pump is bound and no command was issued;
the recommendation is blocked by `no_actuator` and `sample_invalid`.

Only `mosquitto` and `edge-controller` from `deploy/docker-compose.yml` were run,
with the cloud disabled and the API on loopback.

**Closed for the prototype, 2026-12-20.** Moisture is used as a
[relative index per pot](006-implement-calibration.md), not as a water content.

- 781 readings of each kind were stored that day, none empty. Over 2.5 hours raw
  moisture rose from 15.7 to 17.2 % while the soil warmed from 19.8 to 22.4 °C; the
  cause was not examined. So let the probe settle before recording a reference.
- Host tests start from a plant that *would* be watered, then make the moisture
  reading missing, failed, zero, 16 minutes old, or without references. No command is
  sent in any of them. This was not repeated with the real probe.
- No references exist yet. They are recorded in the plant's final pot, and automatic
  watering stays blocked until then. Manual supervised watering does not need them.

Deferred: absolute calibration, temperature compensation, stuck-sensor detection,
error metrics and events, remote sensor configuration, selectable register maps.

## Verification

Run the relevant tests for changed behavior and the prototype smoke described above using the current firmware/local development commands. Record actual commands and results; do not run an unrelated full suite.

## Tests required

Relevant unit/regression tests and the local prototype smoke; essential hardware checks where actuation is involved.

## Documentation impact

Current issue result and ROADMAP status only; retain historical reports and deferred criteria.

## Files likely affected

```text
ROADMAP.md
```

## Replay loop, 2026-12-20

The bench node replays buffered events without being acknowledged, see
[M9-017](../M9/017-implement-firmware-event-buffer.md#field-finding-and-fix-2026-12-20).
Telemetry itself is unaffected and keeps arriving. The software fix is done and
tested on the host. It needs the firmware flashed and Edge deployed, then a
check that the node receives an `event.ack`, empties its buffer and stops
replaying. Until then this criterion is open.
