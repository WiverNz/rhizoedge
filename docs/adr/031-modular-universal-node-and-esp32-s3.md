# ADR-031 - Modular universal Node, ESP32-S3 boards and the Node camera

**Status:** Accepted 2026-12-23 at the owner's request (sections 1 to 9),
**amended the same day after the owner's review** (section 11). Section 10,
ESP32-S3 as the main platform, is **proposed** and decided after the boards
have run on the bench. **The ESP32-S3 itself is blocked:** no Xtensa Rust
release meets MSRV 1.101.0 (section 11.1).
**PRD:** [PRD 200](../prd/200-universal-esp32-s3-node-and-node-camera.md) ·
**Hardware analysis:** [ESP32-S3 universal Node](../hardware/esp32-s3-universal-node.md) ·
**Protocol proposal:** [Node camera messages and photo ingest](../protocol/node-camera-proposal.md) ·
**Amends:** [ADR-007](007-esp32-rust-framework-and-toolchain.md) (Xtensa
family), [ADR-029](029-adaptive-lighting-and-plant-camera.md) §8 and §8a
(camera on a Node).

## Context

The owner plans to buy a Seeed Studio XIAO ESP32-S3 Sense (113991115) and is
weighing the DFRobot FireBeetle 2 ESP32-S3 N16R8 (DFR0975). Both carry an
ESP32-S3 with 8 MB of PSRAM and a camera connector. The owner does not want a
separate camera board next to every plant: it adds cost, power, wires and
space. One board should, where it can, run the camera, the SEN0601 soil
probe on RS485, the light, air and rain sensors, the pump, the grow lights,
the tank and leak contacts and the other Components together.

What exists today:

- `firmware/esp32-node` builds for the ESP32-C3 and three ESP32-C6 boards,
  all RISC-V, with one dated nightly toolchain. ADR-007 rejected the
  ESP32-S3 as the primary chip because of the Xtensa compiler fork, and kept
  it as a fallback.
- Board profiles are compile-time pin maps (`src/board/`); every
  safety-relevant decision is in `firmware/node-app`, tested on the host.
- Optional peripherals (`env::Peripherals`) are provisioned over USB, and a
  bus is built only when a provisioned sensor needs it.
- The Hub has cameras as providers (`crate::camera`): `simulated`,
  `http_snapshot`, `esp32_s3` (a GET to a local URL), and `usb` and
  `camera_node`, which are refused as not built. Pictures go through
  `api::photos::process`, are cut per plant region and stay on the Hub.
- The Hub API has no login and listens on 127.0.0.1 only. The broker has no
  TLS (M14-011). Every Node has its own broker account.

## Decision

### 1. Rhizo Edge is a construction kit

A Node is a board plus the Components the owner fitted. **The soil sensor is
the core Component.** The camera, pump, grow lights, rain, light, air and
water-level sensors, the leak contact, displays and future Components are
optional.

- A Component that is not provisioned is **absent**, not faulty. It raises no
  warning, appears nowhere in the UI and is never polled.
- An absent Component claims no pin, bus, timer, DMA channel, memory or
  power. Its pins stay as the board profile leaves them at reset (input, no
  pull, except the pump and light outputs, which are always driven off).
- The Node declares what it has in its manifest (ADR-025). The Hub and the UI
  build their pages from it (M13-022), so they follow the actual Node.
- Adding or removing a Component is provisioning, not a new firmware image,
  within what the image was built with (section 4).
- No feature, configuration key or MQTT field names a board or a vendor.

### 2. Resources are claimed, and conflicts are refused at provisioning

ADR-007's rule stands: a GPIO number appears only in a board profile, and no
message can choose which pin energises the pump. On top of it, each profile
publishes a **resource table**, and each Component **claims** resources:

| Resource | Examples |
| --- | --- |
| GPIO roles | `pump`, `light.1`, `light.2`, `contact.tank`, `contact.leak`, `contact.tank_high`, `uart.tx`, `uart.rx`, `i2c.sda`, `i2c.scl`, `camera.*`, `sd.*`, `rail.sensor` |
| Peripheral units | LEDC timers and channels, UART ports, I2C ports, the camera interface (LCD_CAM on the ESP32-S3), GDMA channels, SPI hosts |
| Shared buses | I2C addresses on a bus, Modbus addresses on RS485 |
| Budgets | PSRAM and internal RAM, peak current of a power rail |

A profile may list **alternative groups** for the same pins, for example the
camera group or an SD group. **The pump is never in one**: its pin is fixed,
claimed by every configuration and driven off first at boot. Light pins may
be: on the ESP32-C3 and C6 boards the SPI camera can only replace both light
channels, so those pins are built after the provisioning is read, as lights
at zero duty or as the camera bus; until then their required external
pull-downs keep the light drivers off. Leak and tank contacts are never
dropped to make room: the camera or card that needs their pins is refused.
Choosing an alternative group is a provisioning choice that the allocator
checks; it never comes from the Hub.

The allocator lives in `firmware/node-app` (host-tested). It is run by
`provision` before anything is saved, and again at boot before any
peripheral is built. A conflict is refused with the two claimants named. At
boot, a stored configuration that no longer fits the image disables the
later Component and reports it, and the pump and lights stay off.

### 3. ESP32-S3 joins `firmware/esp32-node` as a third chip

No new firmware crate: ESP-IDF, `esp-idf-svc` and the adapters are the same.
The ESP32-S3 adds:

- target `xtensa-esp32s3-espidf`, `MCU=esp32s3` in `build.rs`'s chip table;
- the Xtensa Rust toolchain from `espup` (channel `esp`), pinned to an exact
  release in the ESP32-S3 build script and CI. It must satisfy the project
  MSRV 1.101.0; if no such release exists the ESP32-S3 build is blocked and
  this ADR says so, no MSRV is lowered. The RISC-V nightly pin in
  `rust-toolchain.toml` is unchanged and still builds the C3 and C6 images.
  The ESP32-S3 build selects the `esp` toolchain explicitly (`cargo +esp`);
  that is the documented exception to "respect the toolchain file";
- `sdkconfig.defaults.esp32s3`: octal PSRAM at 80 MHz, 8 MB flash, the
  console on USB Serial/JTAG, and the same watchdog, brownout and rollback
  settings, which `build.rs` keeps asserting;
- `partitions-8mb.csv` (two 3.5 MB slots, NVS, core dump) for the XIAO
  boards and `partitions-16mb.csv` (two 6 MB slots, NVS, core dump, a 3.7 MB
  `spare` partition kept for a recovery image) for the DFR0975. The slots are
  fixed at the first USB flash and never move. Photos are never stored in
  internal flash.

### 4. Cameras are compile-time features and a provisioned Component

The camera logic is generic and the same on every Node: the shared policy
(`rhizo_policy::camera`), the service and its backends
(`rhizo_node_app::camera`) and the whole flow without I/O
(`rhizo_node_app::camera_task`). A backend is a transport: an SPI
frame-memory module (Arducam Mega; Mini 2MP Plus) or a DVP sensor through
esp32-camera. Adding the DVP backend later is one `CameraBackend` impl.

- Cargo feature `spi-camera` (ESP32-C3/C6): the Arducam Mega on the board's
  camera group. Built with `opt-level = "z"`, fat LTO and one codegen unit it
  leaves 17.1 % (C3) and 14.9 % (FireBeetle C6) of the slot free.

- Cargo feature `camera` (ESP32-S3, prepared) links `espressif/esp32-camera` (ESP Component
  Registry, exact version) through `esp-idf-sys` extra components, with a
  bindings header guarded by `ESP_IDF_COMP_ESPRESSIF__ESP32_CAMERA_ENABLED`.
  The feature is allowed only with a profile that declares a camera group;
  any other combination is a `compile_error!`.
- Images for the C3, C6 and RP2350 boards do not change size because of the
  camera. CI compares the ESP32-C3 image size with `scripts/firmware/firmware-size.py`
  before and after.
- An image built with `camera` still runs without a camera: `provision
  camera off` (the default) claims nothing and builds no driver.
- Microphone and audio are never built or enabled. The XIAO Sense
  microphone pins stay untouched.

### 5. Watering and safety come first

- The camera runs on its own FreeRTOS task, far below the pump run guard
  (an ESP timer) and never above the main loop (priority 1, the same). The
  main loop never waits for a capture; it exchanges messages with the task.
- A capture never starts while a dose is in flight, during the 30 s after a
  dose, or while a pump command is pending. A dose never waits for a picture:
  a dose starting during an exposure stops the picture.
- A capture or upload that exceeds its deadline marks the camera faulted,
  puts it to sleep and retries later with a growing pause; after six failures
  in a row the camera stays off until the owner turns it on again or the Node
  restarts. A camera fault never resets the Node, stops telemetry or touches
  the pump. SPI cameras need no frame RAM on the Node; the RAM floor and PSRAM
  check belong to the DVP backend (prepared, M13-048).
- The XCLK uses its own LEDC timer and channel, never the pump's or the
  lights'. The pump keeps LEDC timer 0, the lights timer 1.
- Peak current: the camera and Wi-Fi can draw about 350 mA at 5 V on the
  XIAO Sense (Seeed's measurement). The pump never shares that supply
  without its own measurement at bring-up.
- The camera never switches a grow light. If the owner turns on "light for
  the picture", the Hub asks through the normal light command and the Node's
  light limits (dark period, daily and continuous time, switching gap) can
  refuse it; the picture is then taken without the lamp.

### 6. Pictures travel over HTTP, everything else over MQTT

Camera settings have their own retained `camera/config` topic and version,
never `node.config` (section 11.6).

Large images never go over telemetry topics. MQTT carries the capture
metadata, the upload grant, commands and status. The JPEG goes in one HTTP
PUT to a **separate photo ingest listener** on the Hub that serves nothing
else (details in the [protocol proposal](../protocol/node-camera-proposal.md)):

1. The Node publishes `camera/captured` with a Capture ID it generated, its
   size, SHA-256 and metadata.
2. The Hub checks the Node, the Component, the size, the rate and the quota,
   and answers on `camera/grant` with a single-use token bound to that
   Capture ID, size and hash, valid for two minutes, or with a refusal.
3. The Node PUTs the JPEG with the token. The Hub stores it only after the
   length, the hash, the JPEG signature and a full decode match, re-encodes
   it without EXIF and cuts the plant regions.

The Node's identity comes from its broker account, so the ingest endpoint
needs no long-lived secret. The admin API stays on 127.0.0.1. The ingest
listener binds to 127.0.0.1 by default; a LAN address needs the explicit
setting `ingest.trusted_lan = true`, and plain HTTP is accepted only with it,
which marks the setup as a trusted bench, not ready for use. Use outside the
trusted bench needs TLS on both MQTT (M14-011) and the ingest listener.

### 7. Offline-first capture

The schedule lives in the Node's configuration (retained `config`), so a
Node takes its daily picture without the Hub. Without a synchronised clock
there is no scheduled picture. With a microSD card the Node keeps a bounded
ring of pictures (compiled limits on count and megabytes) and uploads them
when the Hub returns, oldest first. Without a card a picture that cannot be
uploaded is dropped and counted as missed. Pictures never go to internal
flash. The Node enforces compiled limits: at least ten minutes between
scheduled pictures, at most 48 a day, and at most one manual picture a
minute.

### 8. Pictures from a Node camera follow PRD 180

A Node camera is the `camera_node` provider in the Hub, with `node_id` and
`component_id`. Everything PRD 180 says about regions, the diary,
retention, the storage limit, backups, no Cloud and no outside service
applies unchanged. The old pull provider `esp32_s3` stays for third-party
snapshot firmware and is the same as `http_snapshot`.

### 9. AI stays advisory

The vision provider interface (`VisionProvider`) reports observations with
confidence and evidence. It has no handle to watering, lighting or any
command. A mock provider is the test default; external providers need the
owner's consent (`external_ai_allowed`) and receive only plant regions.

### 10. ESP32-S3 as the main platform (proposed)

| | ESP32-C3 / C6 | ESP32-S3 (XIAO Sense, DFR0975) |
| --- | --- | --- |
| Camera | No camera interface or PSRAM | Camera interface, 8 MB PSRAM |
| Free pins with everything fitted | C3 DevKitM-1: enough without a camera | XIAO Sense: exactly enough without SD; DFR0975: spare pins |
| RAM for TLS and buffers | 400 KB (C3), 512 KB (C6) | 512 KB + 8 MB PSRAM |
| Toolchain | RISC-V nightly, already pinned | Second toolchain (Xtensa `esp`) |
| Radio | Wi-Fi 4; the C6 adds Wi-Fi 6 and 802.15.4 | Wi-Fi 4, external antenna |
| Deep sleep | Microamps | Microamps for the chip; the XIAO Sense board measured about 3 mA |
| Price (board) | Lower | Higher (DFR0975 USD 19.90 on DFRobot) |

Proposal: the ESP32-S3 becomes the recommended board for a Node with a
camera or many Components; the C3 and C6 stay supported for soil-only and
battery Nodes. Nothing in `node-app`, the Hub or the UI depends on the
choice. The owner decides after the bring-up (M13-054, M13-055).

## Alternatives considered

- **A separate camera firmware or crate.** Rejected: it duplicates Wi-Fi,
  MQTT, identity, provisioning and updates. One image with a feature.
- **Pictures over MQTT in chunks.** Rejected for now: it loads the broker,
  the Node's MQTT buffers and the dedup machinery with hundreds of
  kilobytes. HTTP with a grant keeps MQTT small. Kept as a fallback if the
  ingest listener cannot be secured on some setup.
- **Opening the Hub API to the network for uploads.** Rejected: the API has
  no accounts (M14-012).
- **A runtime pin table.** Rejected again (ADR-007): pins stay compiled;
  only the choice among compiled groups is provisioned.
- **Storing pictures in internal flash when offline.** Rejected: wear and
  space. microSD only.

## Consequences

- A second Rust toolchain on the developer machine and in CI, and a larger
  ESP-IDF cache. The ESP32-S3 images build only when their files change,
  at `standard`, and always at `full`.
- New MQTT topics (`camera/captured`, `camera/grant`, `commands/camera`)
  and a new listener, additive in MQTT v1.
- The pin plans of the three ESP32-S3 profiles are documentation-derived
  until bring-up. Nothing is marked hardware verified before then.

## 11. Review findings and how they are resolved (2026-12-23)

### 11.1 Toolchain gate

Checked first, as asked: the newest Xtensa Rust release is `v1.100.0.0`
(esp-rs/rust-build, 2026-11-10); the project MSRV is 1.100.1, declared by the
root workspace and `firmware/node-app`, both linked into every image. The
installed `esp` toolchain is 1.97.0. No ESP32-S3 image can be built without
lowering the MSRV or `--ignore-rust-version`, and neither is done. Everything
that does not need the Xtensa compiler is implemented; the ESP32-S3 profiles,
tables, partition layouts and sdkconfig are in the tree, and selecting one
fails with this explanation. Unblocked by an Xtensa release at or above
1.100.1 (M13-046).

Rechecked 2026-12-25: the MSRV is now 1.101.0 and the newest Xtensa release
is still `v1.100.0.0`, so the ESP32-S3 stays blocked; unblocked by an Xtensa
release at or above 1.101.0.

### 11.2 SPI frame-memory cameras on the existing boards

- Arducam Mega (B0400, B0401): SPI only; register facts from its MIT
  library, no code copied. Implemented, host-tested against a fake bus. Its
  frame cannot be read twice, so it sends no hash and a failed upload loses
  the picture.
- Arducam Mini 2MP Plus (B0067): the ArduChip frame-memory protocol and the
  OV2640 check are implemented; capture is refused (`camera_support_incomplete`)
  because the OV2640 register tables in Arducam's library are LGPL-2.1 and do
  not go into this proprietary image. A licence-clean set (ported from
  Espressif's Apache-2.0 `esp32-camera`) must be checked on the module. The
  B006701 variant is not documented in the sources read; clones are not
  assumed compatible.
- Boards: the Pico 2 W has a free SPI0 (GP18-21). The ESP32-C3 DevKitM-1 and
  the FireBeetle 2 ESP32-C6 can only replace both light channels. The XIAO
  ESP32-C6 and the Olimex C6 would also need the high-level contact pin, which
  is built at boot with the pump interlocks; no camera group is offered there.
- Bounded streaming: the JPEG stays in the module's memory and is read in
  1 KB chunks; no board holds it whole.

### 11.3 Resource allocation, verified

The allocator is `rhizo_node_app::resources`; each board's table sits next to
its profile and is checked on the host (`tests/board_resources.rs`): the pump
pin is shared with nothing, and the five example configurations give the
results in the hardware analysis. DFR0975: microSD exists only on a GDI
display board, whose pins (3, 4, 7, 9, 12, 13, 15-18, 21, 38) include the
contact pins; no configuration has SD, RS485 and every safety contact at once,
and none is claimed. The camera SCCB shares I2C0 with the sensors, so its
addresses (0x30, 0x3C) and the AXP313A (0x36) are checked before the camera
starts. XIAO Sense: the SD card takes the leak and high-level contact pins,
refused together. GPIO3 (XIAO) is a JTAG strapping pin that matters only with
a burnt eFuse; it is used as an input contact only. The ROM log on U0TXD
(GPIO43) reaches the RS485 transceiver at every reset; Modbus sensors ignore
it as a malformed frame, to be confirmed with a scope (M13-054). LEDC: pump
timer 0 / channel 0, lights timer 1 / channels 1-2, DVP XCLK timer 2 /
channel 3. Shared I2C ownership stays with the main loop; a camera that needs
I2C (Mini) is not run off the main loop on the ESP32 image.

### 11.4 Fault isolation

- The pump guard is an ESP timer, far above application tasks. The camera
  thread runs at the main task's priority (1), never above it; on the Pico the
  camera runs on core 1 and the watchdog is fed on core 0.
- The camera flow is a step machine: no call waits for the camera or the
  network; each SPI access is a bounded register transfer; the upload has a
  30 s deadline; a frame without a grant is given up after five notices.
- A blocking C call cannot be cancelled. The DVP backend therefore runs on
  its own task and, on overrun, the camera is marked disabled and the call is
  abandoned with its frame buffer, never waited for by watering code.
- A dose starting during an exposure stops the picture; a picture never
  starts during a dose or within 30 s after it.
- Failures back off (1 min doubling to 6 h) and disable the camera after six
  in a row, until the owner turns it on again or the Node restarts.
- Failure injection: host tests (timeouts, a missing camera, a non-JPEG
  frame, a failed or interrupted upload, refusals) and simulator faults
  `camera-fault`, `upload-interrupted`, `camera-storage-full`.

### 11.5 Power states

`PowerControl` says what sleeping achieves: `SensorStandby` (Arducam Mega
low-power register, Mini sensor power-down), `DriverOnly` (DVP deinit on the
XIAO Sense, where no supply switch is on a GPIO: the sensor keeps drawing its
standby current) and `SupplySwitched` (DFR0975 V1.1, AXP313A rails). A camera
that is not provisioned is never initialised and its pins are not built.

### 11.6 Protocol and privacy

Resolved in [the protocol document](../protocol/node-camera-proposal.md):
idempotent grants, a lost answer, concurrent uploads, atomic storage, no
temporary files, decode limits, light readings with their own times, the
master switch reaching offline Nodes, acknowledged settings, daylight-saving
time, duplicate slots after a reboot or a clock correction, one budget for
manual and scheduled pictures, and no picture without a synchronised clock.
Plain HTTP and MQTT stay limited to a trusted bench; the admin API is not
exposed.
