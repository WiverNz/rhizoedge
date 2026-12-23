# ADR-029 - Grow light Components, Adaptive Eco and plant cameras

## Status

Accepted - 2026-12-23, for the prototype. Implemented in software and
tested with the simulator; nothing in it is physically verified. Extends
[ADR-023](023-lighting-environment-and-power.md) and
[MQTT v1 §5.15](../protocol/mqtt-v1.md#515-commandlight--commandslight-hub--node-never-retained).
Changes no irrigation rule. Requirements: [PRD 170](../prd/170-grow-lights.md),
[PRD 180](../prd/180-plant-camera-and-vision.md).

## Context

Two COP20FS lamps with COM20 supplies are ordered (2026-12-23), and DFR0457
switches, INA260 monitors, a SEN0641 PAR and a VEML7700 lux sensor are on
hand or ordered. ADR-023 gave leased channels with manual and schedule modes.
The owner asked for lamps as Components that may be switched by a person,
watched by sensors or switched by a Node; verification of the light they
give; statistics; an energy-saving mode; and plant cameras with a photo
diary and, later, optional AI advice. "Cloud can request, Hub can authorize,
Node can refuse" stays.

## Decision

1. **A lamp is a piece of the owner's hardware** (category `grow_light`) with
   a `grow_lights` row: integration (`manual`, `monitored`, `controlled`),
   lamp type, control methods, supply and switching module, the Node channel
   when controlled, the lighting mode, the Hub limits and the linked sensors.
   No vendor is assumed; a lamp without dimming is driven on/off.
2. **Four states apart**: desired (the Hub's switch log), reported
   (`light_output`), observed (linked light and power sensors) and the
   verification. Verification is pure (`rhizo_domain::lighting::verify`): a
   lit lamp must add at least half its **calibrated** contribution, whatever
   the daylight; the step at a switch is compared after a settle time; a
   saturated sensor or a switch of another lamp on the same sensor makes it
   inconclusive; without a calibration nothing is judged. A failure lists the
   causes the data leaves open, narrowed only by a power monitor, and a
   shared sensor marks it ambiguous. One warning event per problem, again
   after six hours.
3. **Node limits in the shared `rhizo_policy::light` guard**, used by the
   firmware and the simulator: continuous and 24-hour on-time (ceilings 18 h,
   counted in hourly buckets over 25 h), a minimum dark time that lowers the
   budget, and a minimum time between switches (at least 60 s, a boot counts
   as a switch). Only USB provisioning sets them; a command never does. A
   replayed or older command is refused per channel. **The Hub has its own
   limits** (default 15 min between automatic switches) applied before every
   command, so neither layer depends on the other. A limit ends a manual
   level.
4. **Adaptive Eco** is a fourth channel mode, decided by the Hub every 15 s
   (`rhizo_domain::lighting::adaptive`): off outside the light period, at the
   daily limit and when the target DLI is reached after the minimum
   photoperiod; on below the PPFD minimum with hysteresis; on early when the
   rest of the period cannot reach the target. Changes wait for the switch
   interval. Missing or stale readings, or a lit lamp without calibration,
   fall back to a bounded schedule with a warning. It needs a controlled
   lamp, a PAR sensor (or a lux sensor with the owner's PPFD factor, marked
   as an estimate), a plant with **confirmed** targets, and the owner's yes;
   leaving the mode withdraws the yes.
5. **Plant light targets** are a per-plant copy (`plant_lighting`) of what
   the catalog supports: DLI only from a source's chart (Purdue's "good"
   band, greenhouse), PPFD only from a source's own scale, the longest light
   period where a scale's source states it. Nothing is converted from
   foot-candles or derived from a category. The owner changes and confirms;
   catalog updates never rewrite it.
6. **Statistics** from the switch log: on-time, light and dark periods,
   switches, estimated energy (nominal power x level x time), measured energy
   (power monitor), cost at the owner's tariff, measured DLI (PAR only),
   the lamp's share where calibrated, and savings against the lamp's own
   fixed schedule. Lamp runs are timeline items and show as bands on the
   light and power charts.
7. **Energy saving of the Node**: a Node turns its lights off before it
   sleeps, and a lamp needs the 60 s lease renewal, so lights need an
   always-on Node during the light period. The Hub shows a warning for a
   lamp on a battery Node. No schedule runs on the Node (ADR-023 §5 kept).
8. **Cameras** are providers behind one interface (`crate::camera`):
   `simulated`, `http_snapshot` and `esp32_s3` (a GET to a **local** address
   that returns a JPEG), `usb` and `camera_node` (designed, refused as not
   built). A picture passes the photo pipeline (decode, re-encode, no EXIF),
   is cut to each plant's region and stored on the Hub with `source =
   camera`. **Camera pictures never go to the Cloud or any service.** No
   video, no sound. Retention, a storage limit and backup inclusion are
   settings; manual photos are kept unless the owner says otherwise.
8a. **A camera is a Component of a Node, not a separate device by rule**
   (amended 2026-12-23). The planned universal Node is a Seeed Studio XIAO
   ESP32-S3 Sense: camera, sensors, pump and grow-light channels on one
   board, so a plant needs no extra camera board. Its camera is declared in
   the Node's manifest like any Component, the Hub asks the Node for a still
   (`esp32_s3`, later `camera_node` over MQTT TLS) and stores it as above.
   A separate camera board, a USB camera on the Hub or an IP camera stay
   possible, never required. Capture must not disturb the Node's safety work:
   no picture while a dose runs, lights and pump state unchanged by a
   capture, and the camera's power and PSRAM use counted in the Node's
   budget. Full ESP32-S3 support (board profile, pin plan, camera driver) is a
   separate task, specified in [ADR-031](031-modular-universal-node-and-esp32-s3.md)
   and [PRD 200](../prd/200-universal-esp32-s3-node-and-node-camera.md): the
   picture goes to a separate ingest listener over HTTP with an MQTT grant,
   not as a pull of `esp32_s3` and not over MQTT.
9. **AI advice is advisory only and not built.** A future `PlantAnalyzer`
   interface takes a photo series plus sensor history and returns
   observations with confidence; local and external providers are equal
   implementations; an external one needs `photo_settings.external_ai_allowed`
   set by the owner. It never changes watering or lighting and never states a
   diagnosis.

## Consequences

- Calibration needs a few minutes of steady daylight or a dark room; until
  then a lamp is "not calibrated" and Adaptive Eco uses its fallback.
- Several lamps on one sensor are verified only at their own switching
  moments; a fault cannot be pinned on one of them.
- After a Node reset its 24-hour count starts again; the Hub's count does not.
- The first camera build is a snapshot over local HTTP; a release needs
  HTTPS or a camera Node over MQTT TLS (ADR-028).

## Alternatives considered

- **A schedule on the Node** for lights without the Hub: needs a trusted
  clock and a second schedule model; the lease keeps the safe failure.
- **Lux as PPFD** with a fixed factor: wrong for mixed daylight and LED
  spectra. Only an owner-supplied factor, marked as an estimate.
- **Video for the diary**: more data and privacy risk for no gain; one still
  a day at a fixed time is comparable and small.
