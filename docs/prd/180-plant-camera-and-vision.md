# PRD 180 - Plant camera, photo diary and AI advice

**Milestone:** M13 · **Status:** stages 2-3 base DONE in software 2026-12-23; stage 4 designed · **Depends on:** PRD 132, PRD 170
**Decision:** [ADR-029](../adr/029-adaptive-lighting-and-plant-camera.md) · **Issues:** [M13-038](../issues/M13/038-plant-camera.md) to [M13-040](../issues/M13/040-ai-plant-health-advice.md)

## Stages

1. Adaptive lighting and energy statistics: [PRD 170](170-grow-lights.md).
2. Camera support and automatic pictures: provider interface, simulated and
   local snapshot cameras, regions, daily picture, check, latest picture.
3. Photo diary: manual and camera photos with watering, lamp runs, notes and
   setting changes; week, month, year; compare two; timelapse.
4. Optional AI analysis: advisory only, designed here, not built.

## Functional requirements

| ID | Requirement | State |
| --- | --- | --- |
| F-180-01 | Camera as a standard kind of hardware, added in the interface, not tied to a model; providers simulated, network snapshot, ESP32-S3, USB on the Hub, camera Node | done (USB and camera Node refused as not built) |
| F-180-02 | One camera for several plants, with a region per plant; the stored picture is the region only | done |
| F-180-03 | Daily picture at a set time, a picture on demand, an availability check, the latest picture per plant | done |
| F-180-04 | Manual and camera photos in one history, with events between them, for a week, month or year; compare two; timelapse | done (timelapse plays in the page; a file export is open) |
| F-180-05 | Pictures stay on the Hub; camera pictures never go to the Cloud or another service; no video, no sound | done |
| F-180-06 | Retention in days, a storage limit, thumbnails and JPEG re-encoding, backup inclusion setting, space in use | done (`scripts/database/hub-backup.py` leaves photo bytes out when the setting is off) |
| F-180-07 | Consent for outside AI services is a separate setting, off by default | done (setting only) |
| F-180-08 | AI health report: daily observations, warnings and confidence from photos and sensor history; advisory only; interchangeable providers | designed (M13-040) |
| F-180-09 | Same time, angle and light for comparable pictures | partly: fixed time and region; angle and light are the owner's setup |

## Camera architecture

The Hub owns pictures. A provider only answers "give me a still now".

| Option | Integration with the Rust stack | Cost and power | Picture | Notes |
| --- | --- | --- | --- | --- |
| ESP32-S3 board with a camera, snapshot over local HTTP (`esp32_s3`) | Hub side done (GET to a local URL). The board needs its own firmware: esp-idf camera driver from Rust through `esp-idf-sys`, not yet written | Low; Seeed XIAO ESP32S3 Sense: 5 V, about 140 mA with the camera running, 347 mA peaks (Seeed wiki) | OV5640 2592x1944 (may ship with OV3660 or OV2640) | Good as a dedicated camera Node later; Wi-Fi only on the LAN |
| USB camera on the Hub (`usb`) | Needs a V4L2/UVC capture crate on Linux; not built | Any UVC webcam; powered by the Hub | Usually 1080p, autofocus on better models | Simplest image quality; ties the camera to the Hub's place |
| Local IP camera (`http_snapshot`) | Done: most models offer a JPEG snapshot URL | Mains powered | Good | Often cloud-bound by default; must be kept off the internet; credentials by `secret_ref` |
| Dedicated camera Node over MQTT (`camera_node`) | Designed: chunked JPEG over MQTT TLS with a manifest; not built | As the ESP32-S3 | As the board | The long-term secure path (ADR-028) |

**Decision 2026-12-23 (ADR-029 §8a):** the planned universal Node is a
Seeed Studio XIAO ESP32-S3 Sense with its built-in camera, the sensors, the
pump and the grow-light channels on one board. The camera is a Component of
the plant's own Node; a separate camera board next to each plant is not
required. The other providers stay optional. Open for the separate ESP32-S3
task: a board profile and pin plan (the XIAO has few free pins once the
camera is in use: pump, two light channels, I2C and RS485 must be checked
against them), the camera driver through `esp-idf-sys`, capture never during
a dose, PSRAM and power budget, and the snapshot over MQTT TLS for use
outside the trusted bench. Nothing is ordered.

**Specified 2026-12-23:** [PRD 200](200-universal-esp32-s3-node-and-node-camera.md)
and [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) cover the
XIAO ESP32-S3 Sense and the DFR0975 as universal Nodes, the camera driver,
the Node camera Component and the photo ingest path (M13-046 to M13-055).

## Hardware proposals

Not ordered; the owner decides.

| Item | Why | Facts read |
| --- | --- | --- |
| Seeed XIAO ESP32S3 Sense | Small, cheap camera board, same chip family as the Nodes | OV5640 (or OV3660/OV2640), 8 MB PSRAM, 8 MB flash, 5 V USB-C, about 140 mA streaming, microSD; price not on the wiki |
| Espressif ESP32-S3-EYE | Reference board | End of life per Espressif; OV2640 1600x1200: not recommended |
| A second PAR sensor: Apogee SQ-522-SS | Reference-grade full-spectrum PPFD, Modbus RTU on RS-485 like the SEN0641 | 389-692 nm, Modbus RTU over RS-232 or RS-485, USD 625 (Apogee, 2026-12-23); supply and range in its spec sheet, not read |
| Or Apogee SQ-520 | Same sensor class, USB | 400-700 nm, USB, ±5 % calibration, USD 469; needs the Hub's USB, no Node driver |

The ordered SEN0641 comes first; a reference sensor only if its readings
need checking, for example to fit a VEML7700 lux factor.

## Privacy and storage

Photos live in the Hub database (`photos`, `photo_data`). Camera pictures
are marked `source = camera` and never queued for the Cloud. Manual plant
photos follow the owner's earlier prototype choice (Cloud sync, M14-017
before a release). Regions keep the room out. Retention and a storage limit
delete the oldest camera pictures first, never a cover photo, and manual
photos only by age when the owner turns that on. No endpoint serves a
picture outside the Hub API, which itself needs accounts before any access
from outside (M14-012).

## AI advice (stage 4, design)

- `PlantAnalyzer` trait in the Hub: `analyze(plant, photos, history) ->
  Report`; history is soil moisture, temperature, EC, light, watering, lamp
  runs and, when available, air temperature and humidity.
- Report: observations (colour change, yellowing, darkening, wilting,
  growth, damage, possible light stress, change since earlier photos), each
  with a confidence and the evidence it used, plus warnings. Never a
  diagnosis, never an action: it cannot change watering or lighting.
- Providers: a local model on the Hub and external services, behind the same
  trait. Rhizo Edge works without any. An external provider runs only with
  `external_ai_allowed` set by the owner, sends only the plant regions, and
  is listed with what it received.
- One report a day per plant, kept with the diary.
