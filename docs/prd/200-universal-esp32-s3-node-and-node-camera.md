# PRD 200 - Universal ESP32-S3 Node and the Node camera

**Milestone:** M13 · **Status:** specified 2026-12-23; implementation next, in one pass · **Depends on:** PRD 090, PRD 132, PRD 170, PRD 180, PRD 190
**Decision:** [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) ·
**Hardware:** [ESP32-S3 universal Node](../hardware/esp32-s3-universal-node.md) ·
**Protocol:** [Node camera proposal](../protocol/node-camera-proposal.md) ·
**Issues:** [M13-046](../issues/M13/046-esp32-s3-chip-and-toolchain.md) to [M13-055](../issues/M13/055-dfr0975-bench-bring-up.md)

## Goal

When a Seeed XIAO ESP32-S3 Sense or a DFRobot FireBeetle 2 ESP32-S3 (DFR0975)
arrives, the owner flashes it over USB, provisions it, sees it on the Hub,
assigns its camera to a plant and gets the first picture, with no new
software beyond fixes the real board shows. The same board runs the soil
probe, the pump, the lights and the other sensors, as optional Components.

## Principles

1. **Construction kit** (ADR-031 §1). The soil sensor is the core; every other
   Component is optional, absent without error, claims nothing when absent,
   and the UI follows the manifest.
2. **Safety first** (ADR-031 §5). Watering and the Node's local limits always
   win over a picture. A camera fault never reaches the pump.
3. **Offline-first.** The Node keeps its schedule and its limits without the
   Hub; the Hub keeps every picture without the Cloud.
4. **Prototype-first.** Plain HTTP for pictures only on a trusted bench, marked
   as such. Nothing is hardware verified before it ran on the board.
5. **One firmware.** One crate, board profiles, a `camera` feature; no camera
   branch of the firmware.

## Functional requirements

| ID | Requirement |
|---|---|
| F-200-01 | ESP32-S3 chip in `firmware/esp32-node`: target `xtensa-esp32s3-espidf`, `MCU=esp32s3`, `build.rs` chip table, pinned Xtensa toolchain meeting MSRV 1.100.1, `sdkconfig.defaults.esp32s3` (octal PSRAM, 8 MB flash, USB Serial/JTAG console, the asserted watchdog, brownout and rollback settings) |
| F-200-02 | `partitions-8mb.csv` with two 3.5 MB slots and NVS for every ESP32-S3 board; rollback bootloader written by `scripts/esp-flash.sh` / `esp-flash.py` for the ESP32-S3 |
| F-200-03 | Board profiles `board-xiao-esp32s3`, `board-xiao-esp32s3-sense` and `board-firebeetle2-esp32s3`, with the pin plans of the hardware document, chip guards, the exclusivity checks and `board_isolation.rs` coverage (I2C handed up) |
| F-200-04 | Every existing driver runs on the ESP32-S3 boards unchanged: SEN0601 and SEN0641 on RS485, SHT45, VEML7700, INA260, SEN0575 and the OLED on I2C, the DFR0523 pump, the DFR0457 lights, the contacts |
| F-200-05 | Resource allocator in `node-app`: each profile's resource table and alternative groups, each Component's claims (pins, LEDC, UART, I2C port and addresses, Modbus addresses, camera interface, GDMA, SPI, PSRAM, internal RAM), refused at `provision` with both claimants named, re-checked at boot |
| F-200-06 | Feature `camera`: `espressif/esp32-camera` at an exact version through `esp-idf-sys` extra components; allowed only with a profile that has a camera group; the C3, C6 and RP2350 images keep their size (CI compares the C3 image) |
| F-200-07 | Camera driver: init with the profile's pins, sensor ID read and model detected (OV2640, OV3660, OV5640, GC2145), JPEG capture, frame size and quality, vflip, hmirror, white balance and exposure where the sensor has them, frame buffers in PSRAM, every buffer returned, deinit, timeouts, recovery with back-off, diagnostics. Default UXGA 1600x1200 where supported, HD 1280x720 on the GC2145 (software JPEG) |
| F-200-08 | No audio: the microphone is never initialised and its pins are never claimed |
| F-200-09 | Camera Component on the Node: `provision camera on|off [model auto] [flip v|h]`; manifest Component `camera` with detected model and capabilities; status block; own task at lower priority; never during a dose; RAM floor; compiled limits (10 min between scheduled pictures, 48 a day, 1 manual a minute) |
| F-200-10 | Schedule from the retained `config`; one picture a day after the owner turns it on; several a day optional; no scheduled picture without a synchronised clock |
| F-200-11 | Optional microSD ring buffer (compiled count and size limits, oldest dropped first), uploaded oldest first after an outage; never internal flash |
| F-200-12 | Camera powered down between pictures; on battery Nodes a picture only on a scheduled wake (ADR-018, M14-016 limits) |
| F-200-13 | Transfer: `camera/captured`, `camera/grant`, `commands/camera` over MQTT; one HTTP PUT to the separate ingest listener with a single-use token bound to Capture ID, size and hash; size, MIME and signature, length, hash and full decode checked; duplicate and replay handling; interrupted upload leaves nothing; per-Node and global rate limits |
| F-200-14 | Ingest listener binds to 127.0.0.1 unless `ingest.trusted_lan` is set; plain HTTP is shown as "trusted bench, not ready for use"; the admin API stays local |
| F-200-15 | Hub provider `camera_node` built (no longer 501): camera row linked to `node_id` and `component_id`, created from the manifest or by the owner, plants and regions as for other cameras |
| F-200-16 | Timeline additions to PRD 180: latest picture on the plant page, history, calendar of days with pictures, compare two, week/month/year, notes, timelapse in the page, delete one photo, watering and light events with the pictures (reuse the existing diary, add what is missing) |
| F-200-17 | Quality checks on the Hub for each stored picture: too dark, overexposed, blurred, corrupt JPEG (refused at ingest), no new picture after its scheduled time plus grace, a large change of view against the camera's reference picture (reported only above a high threshold, as a hint) |
| F-200-18 | Each picture records the lamp state and the latest light reading at capture; the Hub never switches a lamp for a picture unless the owner turned "light for the picture" on, and then only through the light command with the Node's limits |
| F-200-19 | `VisionProvider` trait in the Hub with a mock provider used by tests and the demo; reports observations, confidence and evidence; can call nothing that acts; external providers only with `external_ai_allowed` and only plant regions |
| F-200-20 | Privacy: pictures only on the Hub; no Cloud, no outside service without consent; no video, no sound; retention, storage limit, thumbnails, re-encode without EXIF, backup setting, a master switch that stops every camera |
| F-200-21 | Simulator camera Node: a simulated Node with a `camera` Component, generated pictures (no third-party photos), daily schedule at time scale, faults `camera_fault`, `upload_interrupted`, `storage_full`, `offline` (MQTT loss), and the whole grant and upload path against a real Hub |
| F-200-22 | Hardware Catalog entries for the three boards and the XIAO Sense camera expansion, support `implemented` and `simulator_tested` only, own text, no vendor photos |
| F-200-23 | Bring-up instructions for both boards: flashing, provisioning, camera check, Wi-Fi, first picture, power measurement (M13-054, M13-055) |
| F-200-24 | `scripts/check.py` and CI: ESP32-S3 images at `standard` when ESP32-S3 or camera files change, always at `full`; a CI matrix line per profile; the C3 size comparison; the build cache bounded (section "Build cache") |

## Out of scope in this pass

- Bench Wiring parts and the five example diagrams: drawn separately in the
  Bench Wiring repository. This work does not change Bench Wiring.
- TLS on MQTT and on the ingest listener (M14-011, before use outside the
  bench).
- Sharing the camera SCCB bus with the I2C sensors on the XIAO (hardware
  document §3, option 3).
- USB cameras on the Hub, timelapse video export, a real AI model.
- Buying anything.

## One-pass implementation plan

Order matters only where a later step uses an earlier one. Each step lists
its checks. File names are where the code goes.

1. **Chip and toolchain** (M13-046): `build.rs` chip table and cfg values;
   `.cargo/config.toml` target section for `xtensa-esp32s3-espidf`;
   `sdkconfig.defaults.esp32s3` and its selection through
   `ESP_IDF_SDKCONFIG_DEFAULTS`; `partitions-8mb.csv` and the flash size
   switch in `espflash.toml` or the flash script; `scripts/esp-flash.py`
   `--board` for the S3 profiles with the `esp` toolchain; ADR-007 amendment.
   Check: an empty-profile S3 build fails with the guard message.
2. **Allocator** (M13-047, host): `firmware/node-app/src/resources.rs` with
   the resource table type, claims for every existing Component, alternative
   groups, the refusal text; `provision` and boot call it; tests per profile
   and for the five example configurations
   (`docs/hardware/examples/*.provision`).
3. **Board profiles** (M13-047): `src/board/xiao_esp32s3.rs` (both XIAO
   features), `src/board/firebeetle2_esp32s3.rs`, shared construction in
   `board/common.rs` generalised from "C6" to every assembled board, camera
   group and SD group as optional parts of `Assembled`. Check: images build
   for the three profiles without `camera`.
4. **Camera driver** (M13-048): `src/hal/camera.rs` behind `cfg(feature =
   "camera")`, the bindings header, extra component metadata, sensor ID to
   model, frame size per model, GC2145 software JPEG, power-down. The
   decision logic (limits, back-off, dose exclusion, RAM floor, schedule) is
   in `firmware/node-app/src/camera.rs`, host-tested with a fake camera port
   (`ports::Camera`). Check: images build with `camera` for both camera
   profiles; C3 image size unchanged.
5. **Camera Component on the Node** (M13-049): task, request and result
   channel, manifest and status, `config` section, `commands/camera`,
   `camera/captured`, grant handling, chunked PUT from PSRAM or SD with
   `esp-idf-svc` HTTP client, SD ring (`src/hal/sd.rs`, FAT on SPI).
   Contract types in `crates/mqtt-contract` (topics, payloads, validation).
6. **Hub ingest** (M13-050): `crates/hub/src/ingest.rs` (listener, router,
   grants table, rate limits, storage through `api::photos::process` and
   `camera::cut`), MQTT handlers for `camera/captured`, `camera_node`
   provider, `cameras.component_id`, `camera_grants` and `camera_captures`
   tables in `0001_initial.sql` (and `scripts/addobjects.py` for the bench),
   settings `ingest.bind`, `ingest.trusted_lan`.
7. **Timeline, quality, light context** (M13-051): quality metrics stored per
   photo, events `camera_picture_missed`, `camera_picture_dark`,
   `camera_picture_blurred`, `camera_view_changed`, `camera_fault`;
   UI: calendar, delete, the Node camera status card, master switch, quality
   badges, all four locales.
8. **Vision provider** (M13-052): `crates/hub/src/vision.rs`, trait, mock,
   stored reports, the daily report UI marked "advice, not a diagnosis".
9. **Simulator** (M13-053): `crates/node-simulator` camera group and faults,
   generated JPEGs, scenario test through broker and Hub.
10. **Catalog and docs**: `docs/hardware/catalog.json`, bring-up chapters,
    `mqtt-v1` §5.17-5.19 and `http-api-boundaries` from the proposal,
    NODE_EXTENSIBILITY, ROADMAP, issue check-boxes.

## Checks

AGENTS.md quick and standard levels, targeted:

- `node-app` tests (allocator, camera logic, provisioning), `board_isolation`.
- Contract tests for the new payloads.
- Hub tests: grant, every ingest answer in the table, replay, interrupted
  upload, quota, rate, `camera_node` provider, quality checks, vision mock.
- Simulator scenario through a real broker and Hub (WSL Docker, isolated
  stack as in the rain demo).
- Images: C3 (size unchanged), the three S3 profiles, the two with
  `camera`, C6 and RP2350 unchanged.
- UI build and its host tests; screenshots from an isolated demo stack.
- docscheck.

No board is flashed. The bench Hub is updated only after a backup and a
rehearsal on a copy, as for the rain deployment, and only if the owner asks.

## Build cache

The Xtensa toolchain (about 1.5-2 GB with LLVM) and a second ESP-IDF build
directory per MCU and component set grow the cache. Rules:

- One `.embuild` for every ESP image (already `--targets all`).
- The ESP32-S3 images build only when their files change (`standard`) and at
  `full`; `quick` never builds an image.
- `scripts/disk.py` reports the ESP target directories; the implementation
  removes the S3 `target` subdirectories of intermediate builds it no longer
  needs (`cargo clean -p esp32-node --target ...` for debug builds), never
  the shared `.embuild`.

## Acceptance

Software acceptance for this pass is every F-200 requirement but F-200-23's
measurement, shown by the checks above. Hardware acceptance (M13-054,
M13-055) stays open until the boards ran: flashing, the pump output's
reset behaviour on a scope, the camera model detected, a picture stored on
the Hub, current measured during capture and upload.
