# ADR-031 - Modular universal Node, ESP32-S3 boards and the Node camera

**Status:** Accepted 2026-12-23 at the owner's request (sections 1 to 9).
Section 10, ESP32-S3 as the main platform, is **proposed** and decided after
the boards have run on the bench.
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
|---|---|
| GPIO roles | `pump`, `light.1`, `light.2`, `contact.tank`, `contact.leak`, `contact.tank_high`, `uart.tx`, `uart.rx`, `i2c.sda`, `i2c.scl`, `camera.*`, `sd.*`, `rail.sensor` |
| Peripheral units | LEDC timers and channels, UART ports, I2C ports, the camera interface (LCD_CAM on the ESP32-S3), GDMA channels, SPI hosts |
| Shared buses | I2C addresses on a bus, Modbus addresses on RS485 |
| Budgets | PSRAM and internal RAM, peak current of a power rail |

A profile may list **alternative groups** for the same pins, for example the
camera group or an SD group or extra contacts on the DFR0975. The pump and
light outputs are never in an alternative group: their pins are fixed and
always driven off at boot. Choosing an alternative group is a provisioning
choice that the allocator checks; it never comes from the Hub.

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
  MSRV 1.100.1; if no such release exists the ESP32-S3 build is blocked and
  this ADR says so, no MSRV is lowered. The RISC-V nightly pin in
  `rust-toolchain.toml` is unchanged and still builds the C3 and C6 images.
  The ESP32-S3 build selects the `esp` toolchain explicitly (`cargo +esp`);
  that is the documented exception to "respect the toolchain file";
- `sdkconfig.defaults.esp32s3`: octal PSRAM at 80 MHz, 8 MB flash, the
  console on USB Serial/JTAG, and the same watchdog, brownout and rollback
  settings, which `build.rs` keeps asserting;
- `partitions-8mb.csv`, two firmware slots of 3.5 MB each and the NVS
  partition, used by every ESP32-S3 board with 8 MB or more (the 16 MB
  DFR0975 leaves the rest unused). The slots are fixed at the first USB
  flash and never move. Photos are never stored in internal flash.

### 4. The camera is a compile-time feature and a provisioned Component

- Cargo feature `camera` links `espressif/esp32-camera` (ESP Component
  Registry, exact version) through `esp-idf-sys` extra components, with a
  bindings header guarded by `ESP_IDF_COMP_ESPRESSIF__ESP32_CAMERA_ENABLED`.
  The feature is allowed only with a profile that declares a camera group;
  any other combination is a `compile_error!`.
- Images for the C3, C6 and RP2350 boards do not change size because of the
  camera. CI compares the ESP32-C3 image size with `scripts/firmware-size.py`
  before and after.
- An image built with `camera` still runs without a camera: `provision
  camera off` (the default) claims nothing and builds no driver.
- Microphone and audio are never built or enabled. The XIAO Sense
  microphone pins stay untouched.

### 5. Watering and safety come first

- The camera runs on its own FreeRTOS task, on the application core, at a
  lower priority than the pump run guard and the main loop. The main loop
  never waits for a capture; it sends a request and reads a result.
- A capture never starts while a dose is in flight, during the settling time
  after a dose, or while a pump command is pending. A dose request waits for
  a running capture only up to its timeout and then the capture is abandoned
  (camera powered down), never the dose.
- A capture is refused when free internal RAM is below a compiled floor or
  PSRAM cannot hold its frame. A capture or upload that exceeds its compiled
  timeout marks the camera faulted, powers it down and retries later with a
  growing pause. After a compiled number of failures the camera is disabled
  until the owner re-enables it or the Node restarts. A camera fault never
  resets the Node, never stops telemetry and never touches the pump.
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
|---|---|---|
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
