# Node extensibility assessment

**Recommendation.** Keep MQTT v1 as the integration boundary for independent
Nodes. For drivers shipped in the Rhizo firmware, link reviewed Rust adapters
at build time and select among them at boot. The next useful changes are a
single adapter table and a generic read-only measurements view. Neither needs
a plugin runtime.

Linux and Windows are both first-class hosts for developing and building
modules from the same portable Rust source. Linux remains the primary Hub
deployment. The preferred direction for future Hub plugins is native Linux
`.so` and Windows `.dll` files built against one documented, versioned C ABI
and installed without rebuilding Hub. This is a direction, not a final
decision. Plugins never take part in pump control. The runtime does not exist
yet; see
[Cross-platform modules](#cross-platform-modules).

This is an assessment of the prototype. The proposed interfaces and example
driver below are design guidance. [MQTT v1](protocol/mqtt-v1.md),
[ADR-016](adr/016-plant-binding-and-policy-model.md) and
[ADR-017](adr/017-extensible-measurement-model.md) govern existing behavior.

The planned Node manifest and shared hardware catalog are described in
[hardware-manifest.md](architecture/hardware-manifest.md).

## Where a change spreads today

| Extension | What already works | Remaining coupling |
| --- | --- | --- |
| Independent monitoring node | A separately built publisher can speak v1 with its own provisioned identity, boot and sequence tracking, status, connectivity and telemetry. Empty actuators are valid. | Follow the full Node lifecycle and broker permissions. A new sensor instance needs no Hub Node-type switch. A new display or control meaning needs more work. |
| Another soil probe | `firmware/node-app/src/ports.rs` defines `SoilSensor::read` and `SoilReading` with moisture and optional temperature and EC. Host fakes exercise this path. | Since 2026-12-22, one `ADAPTERS` table entry in `sensors.rs` declares the key, transport, channels, calibration support and presence rule, and validation, construction, declarations, health and fault samples derive from it. ESP startup asks the adapter for its transport. Remaining: one model per configuration, up to three addresses, and the fixed 8-byte request and 11-byte response of `Exchange`. |
| Environmental sensor | Ambient temperature, humidity and illuminance already have canonical kinds and units. | `firmware/node-app/src/telemetry.rs` has fixed sensor slots. Add sampling and declaration in `firmware/esp32-node/src/run.rs` plus configuration and transport. A soil reading cannot represent a humidity-only Node. |
| Board or microcontroller family | [ADR-007](adr/007-esp32-rust-framework-and-toolchain.md) isolates pins and peripherals behind `firmware/esp32-node/src/board/`. All application and safety logic is in `firmware/node-app`, which has no board dependency. | Another ESP32-C3 board needs a profile, a feature, exclusivity checks in `board/mod.rs` and CI coverage. An ESP32-C6 also needs a second target and chip configuration. A non-ESP family such as RP2350 needs its own firmware crate. See [Boards and microcontroller families](#boards-and-microcontroller-families). Keep pin selection compile-time. |
| Another actuator | Status has a separate actuator list. | Only `irrigation_pump` has v1 control semantics. Other named variants are reserved and unfamiliar names collapse to `ActuatorKind::Unknown`. A new action needs its own reviewed commands, limits, failure behavior, binding and tests. |

### What is dynamic?

1. **Instances and declarations.** In `crates/mqtt-contract/src/payload/status.rs`,
   sensors declare stable IDs, points, kinds, presence, health, error counts and
   optional calibration status. The Hub decodes by topic in
   `crates/hub/src/pipeline/mod.rs`. Accepted status replaces the
   Node's `node_capabilities` rows transactionally in
   `crates/storage/src/repo/ingest.rs`. The change event compares a nonempty
   previous set on reboot. Treat changes as boot-time declarations. Registration
   does not install code. The simulator already uses one `SensorSpec` table for
   declaration and sampling in `crates/node-simulator/src/{capabilities,telemetry}.rs`.
2. **Samples.** The same batch carries 1-64 samples. SQLite stores narrow rows
   with numeric or boolean values, unit, quality and provenance. No per-model
   column or topic is needed. A decoded invalid sample can be nulled while its
   valid siblings survive. `crates/mqtt-contract/src/payload/telemetry.rs`
   preserves unfamiliar kind strings as `Unknown(String)` for advisory use.
   `Unit` is closed. An unrecognized unit fails deserialization of the enclosing
   batch before per-sample validation. A known unit paired with the wrong known
   kind fails sample validation. Never relabel a quantity to fit an existing unit.
3. **Meaning and authority.** Known kinds require wire mapping in both directions
   and a compiled `KindSpec` for class, unit and range. Review every addition
   against `control_eligible()` because recognized non-power scalars currently
   qualify by default. `crates/domain/src/binding.rs` checks declared Node,
   sensor, point, kind and control eligibility. The telemetry insert loop checks
   sample validity without joining declarations. A stored row is no proof of
   authorization or physical identity. In particular, an untrusted source could
   claim an existing kind. Rejecting unknown control kinds alone is insufficient.

### What the desktop can discover

`GET /api/v1/nodes/{id}` exposes sensors and normalized capabilities.
`GET /api/v1/nodes/{id}/measurements/latest` returns the latest value per
sensor, point and kind, with unit, quality and age.

Since 2026-12-22 the desktop has a read-only "All declared measurements" panel
(`ui/rhizo-ui/src/measurements.rs`). It joins declared sensors and capabilities
with the latest rows by sensor, point and kind. It keeps missing, stale, fault,
suspect, uncalibrated, boolean false and numeric zero distinct. It marks
undeclared streams, unknown kinds and sensors that report a problem, and shows
unknown kind, unit and quality names as bounded text with control and
direction-override characters removed. Actuator declarations are listed without
any controls. It needs no new REST endpoint, and an older Hub without
`capabilities` still works. Since 2026-12-22 cards,
charts and the CSV export cover every numeric quantity a Node sends:

* `crates/hub/src/api/series.rs` takes units and ranges from
  `MeasurementKind::spec`. An unknown kind is returned as it was sent.
* `ui/rhizo-ui/src/model.rs` lists titles, colors and axes in `QUANTITIES`. An
  unknown kind needs no entry. Yes-or-no kinds have no chart.
* `crates/hub/src/api/nodes.rs` still limits the raw 24 hour history to the soil
  quantities. Only the fallback for an older Hub uses it.
* Model inference from firmware version, IDs and channel count can mislabel a
  second soil vendor as SEN0601 or simulated.

## Adding a second soil probe

Assume a hypothetical `probe-b` returning the same three quantities from a
different register block, with the current transport timing, 8-byte request,
11-byte response and exception framing. Scope is monitoring with no calibration
or control binding. This is a software change list for the current tree.

| Action | Exact path | Work |
| --- | --- | --- |
| Add | `firmware/node-app/src/sensors/probe_b.rs` | Implement `SoilSensor` over the existing shared `Exchange`. Encode the read, check length, address, function, byte count, CRC, scaling and ranges. Return a complete `SoilReading` or `SensorError`. Include frame and timeout tests here. |
| Edit | `firmware/node-app/src/sensors.rs` | Declare `mod probe_b` and add one `ADAPTERS` entry: key `probe-b`, `Build::OnBus` with its missing-bus error, the three channels in sample order, `calibration: false` and `reports_presence: true`. Validation, construction, declarations, health, companion fault samples and the ESP's bus requirement all follow from that entry. The console's unknown-adapter text lists keys by hand, so add `probe-b` there if it should be named. |
| Edit | `firmware/README.md` | Document the hypothetical selector `provision soil probe-b 1`, boot selection, units, limitations and fault behavior when implemented. |

`main.rs` needs no edit: it opens the UART whenever the selected adapter
declares a serial bus. Sensor IDs remain `soil-<address>` for every adapter, so
a new probe at an address previously used by SEN0601 inherits that stream. Use
distinct addresses or clear old bindings when switching models.

The test `a_new_table_entry_needs_no_other_edit` in `sensors.rs` shows such an
entry working with no other change. Put factory tests alongside the existing ones
in `sensors.rs`. Exercise console
staging, persistence, duplicate addresses, missing bus, stable IDs on reorder,
matching status and batch, and three null fault samples after a bad frame.
Recheck old selectors and calibration data. Run these checks from the repository root.

```sh
cargo test --manifest-path firmware/node-app/Cargo.toml --lib sensors::
cargo test --manifest-path firmware/node-app/Cargo.toml --test board_isolation
```

The generic console in `firmware/node-app/src/provision.rs` delegates validation
to `SoilConfig`. Existing `run.rs` consumes the adapters' capabilities and
samples. No edits to those files, manifests, board profile, MQTT, schema,
simulator, Hub or UI are needed under these assumptions. The UI will show
the existing soil quantities with unknown source. A different frame size would
also require revisiting `Exchange` and `firmware/esp32-node/src/hal/soil_bus.rs`.
Host tests cannot verify the ESP image or physical behavior.

### Executable compatibility check

A second example uses `vendor_leaf_wetness` with the existing `percent` unit.
The Hub test decodes v1 envelopes, persists them in migrated in-memory SQLite,
reads declarations and latest data through the router, and checks that a control
binding returns HTTP 422 with `control_kind_not_eligible`. The contract test
records the unknown-unit limitation. Neither test runs a broker or hardware.

```sh
cargo test -p rhizo-hub --lib vendor_sensor_round_trips_without_granting_control
cargo test -p rhizo-mqtt-contract --lib a_future_kind_does_not_open_the_unit_vocabulary
```

## Incremental path to third-party adapters

1. **Consolidate selection. Done 2026-12-22.** `sensors.rs` has one static
   table keyed by stable configuration name with factory, required transport,
   channels, calibration support and presence rule. Declarations and fault
   samples derive from the same channels. Tests reject duplicate keys. Old IDs,
   defaults, serialized configuration and console texts are unchanged.
   Per-instance health stays separate. For an independent Rust
   crate, put the decoder and bounded reads there and implement the node trait
   on a local wrapper. This avoids a dependency cycle with `node-app`. Add the
   path dependency to its manifest and refresh affected lockfiles. Extract a
   small versioned ports crate only once multiple adapters need it. Workspace
   crates are unpublished. Review distribution rights under [LICENSE](../LICENSE)
   before offering an SDK.
2. **Enable discovery without granting authority. View done 2026-12-22.** The
   read-only measurements panel above is tested with unknown names, undeclared
   streams, missing data and an older server. Add a general sensor interface only when a non-soil
   adapter needs it. Have it describe channels and read into a bounded sample
   sink. The host owns identity, timestamps, quality checks and batch creation.
   Keep the shared contract and policy crates usable without `std`.
3. **Before accepting untrusted sources, enforce isolation.** Bind authenticated
   identities to permitted topics and source IDs. Permit only approved inbound
   data through a validating gateway. Enforce size, rate, freshness, declaration
   and unit checks. Keep untrusted streams monitoring-only even when they claim
   known kinds. Require an independently maintained trusted-source allowlist
   for control, required inputs and actuator bindings, including offline policy.
   Test impersonation, forged healthy inputs, stale data and adapter loss.
   This applies to independent MQTT Nodes only. Hub plugins never qualify.
4. **Add binary Hub plugins as a separate, later step.** Follow the plugin
   requirements below. Firmware adapters stay source-linked.

## Cross-platform modules

### What works today

| Area | Linux | Windows | Limits |
| --- | --- | --- | --- |
| Host workspace: contract, domain, policy, storage, Hub, simulator | Builds and tests. CI runs on `ubuntu-latest`. | Builds and tests. On 2026-12-22, `cargo test --workspace --all-features --locked` passed with native Windows Rust (`x86_64-pc-windows-msvc`). A `windows-host` CI job now runs it on `windows-latest`; it has not yet run in CI. | Formatting, clippy, SQLx metadata and the broker suite run on Linux only. |
| `firmware/node-app` adapter logic and fakes | Host tests run in CI. It is `no_std` with `alloc`, and CI builds it for `thumbv8m.main-none-eabihf`. | All tests passed with native Windows Rust on 2026-12-22, and the `windows-host` job runs them. | The same adapter source and its tests are used on both. |
| ESP32 firmware image | CI builds the `board-devkitm1` image and checks the profile guards. The chip is chosen per build: ESP32-C3 by default, ESP32-C6 with `--target riscv32imac-esp-espidf` and `MCU=esp32c6`. | Native build verified in [ADR-007](adr/007-esp32-rust-framework-and-toolchain.md) with `espup`. | Windows needs a short `CARGO_TARGET_DIR`. Only the ESP32-C3-DevKitM-1 pin map has run on hardware. The three ESP32-C6 profiles have documentation-derived pin maps and their images build in CI. ESP32-C6 support is a proposed ADR-007 amendment. |
| RP2350 firmware image (`firmware/rp2350-node`) | Builds and passes clippy; CI job `rp2350-image`. | Builds with native Windows Rust (2026-12-22); the `windows-host` job builds it. | Not yet run on a board. No offline policy, no battery mode. |
| Hub deployment | Docker on Debian bookworm, x86_64 or aarch64 (Raspberry Pi per [ADR-004](adr/004-sqlite-hub-persistence-model.md)). | Not a documented deployment. | |
| Independent MQTT v1 Node | Any host or language that follows the protocol and broker permissions. | Same. | Needs no Rhizo build. |
| Binary plugins | None. | None. | No plugin API, loader, packaging or install flow exists. |

Today, a third-party module is source code. A soil adapter added to
`node-app` builds and tests the same way on both hosts. To deploy it, rebuild
and flash the firmware image. The Hub does not change.

### Development rules for every module

* Write portable Rust. Use `std::path`, not literal separators. Put
  OS-specific code behind `cfg(unix)` or `cfg(windows)` in one platform module,
  with both branches compiled in CI.
* A module never opens a serial port, USB device or GPIO by name. `/dev/ttyUSB0`
  and `COM5` belong to host or board code, which passes bounded bytes in.
* Check in the lockfile, pin the toolchain, and keep files LF.
* Keep the shared contract and policy crates `no_std`-compatible so the same
  types serve firmware, host tests and future plugins.
* Run a module's tests on Linux and Windows before claiming support.

### Firmware adapters on either host

The ESP32 has no runtime plugin loading, and none is planned. Loading code at
runtime would put unreviewed code in the image next to the pump controller and
exceed the platform's memory and safety budget. A firmware adapter is a Rust
module or crate that is compiled into the image. Build it on Linux or Windows
with the `espup` toolchain and the target, linker and ESP-IDF version pinned in
`firmware/esp32-node/.cargo/config.toml`. Other ESP32 variants need their own
target, board profile and toolchain check (Xtensa or RISC-V). `espup` installs
those on both hosts. Distribute firmware adapters as source, then as reviewed
firmware images. Never distribute them as loadable binaries.

### Requirements for future Hub plugins

Native plugins are feasible on both platforms with standard Rust. They need
these decisions before any loader is written:

1. **One plugin API crate.** Add a versioned `rhizo-plugin-api` with
   `#[repr(C)]` types and `extern "C"` functions. The same source becomes
   `lib<name>.so` on Linux and `<name>.dll` on Windows through
   `crate-type = ["cdylib"]`. Because plugins use only the C ABI, they need not
   match the Hub Rust version.
2. **A data-only ABI.** One exported entry point returns a descriptor with
   the ABI major and minor version, plugin ID, version and declared channels.
   Functions take bounded byte input and write samples into buffers the host
   owns. Use fixed-width integers and `f64` only, never `c_long` (32-bit on
   Windows, 64-bit on Linux). Pass no Rust `String`, `Vec`, trait object or
   allocator across the boundary. Return an error code and catch panics inside
   the plugin.
3. **Out-of-process loading.** The Hub process never loads native
   plugin code. A separate plugin-host process loads plugins with absolute
   paths only. On Linux, ignore the library search path. On Windows, restrict
   DLL search to the plugin's own directory and System32 to prevent DLL
   planting. The plugin host exchanges size-limited messages with the Hub over
   stdio, which works the same on both OSes. If a plugin crashes, only the
   plugin host stops.
4. **Per-target binaries.** Supported targets are `x86_64-unknown-linux-gnu`,
   `aarch64-unknown-linux-gnu` and `x86_64-pc-windows-msvc`. On Linux, build
   against a glibc no newer than the Hub runtime (Debian bookworm). On
   Windows, link the CRT statically (`+crt-static`) so no redistributable
   runtime is needed.
5. **Packaging and install.** A package holds a manifest with ID, version, ABI
   version, target triple, SHA-256 and requested channels, plus one binary per
   target. The Hub verifies the hash and signature, rejects an incompatible ABI,
   a wrong target or an ID collision, and requires operator approval. Install
   and update by restarting the plugin host only. Keep the previous version for
   rollback and disable a plugin that fails repeatedly. In Docker, mount the
   plugin directory read-only.
6. **CI.** The Windows host job exists (`windows-host`). Build and test one
   example plugin on all three targets before publishing the API.

Native `.so` and `.dll` plugins are the preferred direction because they
match how third-party developers build on Linux and Windows. Confirm that
choice with the first real third-party plugin before freezing the ABI. WASM
stays a possible later addition for one portable artifact and stronger
isolation. Because the ABI is data-only, a WASM host could use the same
descriptor and functions. Neither choice changes the safety rules below.

## Boards and microcontroller families

The ESP32-C3-DevKitM-1 remains the reference board and the only one used for
the first watering prototype. The boards below are planned. None has a pin map,
an image or a measurement yet, and none blocks the prototype. The three ESP32-C6
boards have implemented profiles with documentation-derived pin maps; their images build, nothing has run on them.

### Two extension levels

| Level | What changes | What does not change |
| --- | --- | --- |
| Board profile within a supported family | One file in `firmware/esp32-node/src/board/`, a Cargo feature, the exclusivity checks in `board/mod.rs` and a CI matrix line. A new chip in the family also needs its target, `MCU` value and ESP-IDF configuration. | `node-app`, the MQTT contract, identity, configuration semantics, persisted data model, safety logic, Hub and UI. |
| New microcontroller family | A new firmware crate beside `esp32-node` that implements the `rhizo_node_app::ports` traits with that family's HAL, plus its own board profiles, toolchain pin, flash method and CI job. | Application and safety logic stays in `node-app` and is reused unchanged. MQTT v1, Hub and UI see an ordinary Node. |

Since 2026-12-22, `firmware/node-app` is `no_std` with `alloc`. Its default
`std` feature only enables `std` in its dependencies, and CI builds it without
`std` for `thumbv8m.main-none-eabihf`. That is what a family without an ESP-IDF
`std` environment needs. `rhizo-mqtt-contract` and `rhizo-policy` already
build without `std`. `board_isolation.rs` keeps checking that no board or HAL
code enters `node-app`, and that every board profile in the ESP manifest is
guarded and either implemented or reserved.

### Planned boards

The three ESP32-C6 boards are equal alternatives. Pick whichever is available
first. No code above the board profile may depend on the vendor, and no
interface, configuration key or MQTT field may name one. Each board becomes its
own profile file, and every board must meet the same checks.

| Board | Family and target | Level | Before it can be built |
| --- | --- | --- | --- |
| Espressif ESP32-C3-DevKitM-1 | ESP32-C3, `riscv32imc-esp-espidf`, ESP-IDF | Reference profile, in use | Nothing. |
| DFRobot FireBeetle 2 ESP32-C6 | ESP32-C6, `riscv32imac-esp-espidf`, ESP-IDF | Profile `board-firebeetle2-esp32c6`, image builds, pin map unverified | Check the pin map on the delivered board and run the pre-power checks ([bring-up](hardware/bring-up.md)); accept the ADR-007 amendment. |
| Seeed XIAO ESP32-C6 | ESP32-C6, `riscv32imac-esp-espidf`, ESP-IDF | Profile `board-xiao-esp32c6`, image builds, pin map unverified | The same as above, and the XIAO's antenna and RF-switch control and its limited pin count from the vendor schematic. The reserved `board-xiao-esp32c3` profile stays reserved. |
| Olimex ESP32-C6-DevKit-Lipo | ESP32-C6, `riscv32imac-esp-espidf`, ESP-IDF | Profile `board-olimex-esp32c6-devkit-lipo`, image builds, pin map unverified | The same as above, and the pinout, the UEXT connector, the LiPo charger, the battery and USB power paths and the USB console from the open vendor schematic. |
| Raspberry Pi Pico 2 W (RP2350, CYW43439 radio) | RP2350, `thumbv8m.main-none-eabihf`, no ESP-IDF | New family: `firmware/rp2350-node`, profile `board-pico2w`, image builds, never run on a board | Run it on the delivered board and the pre-power checks, then accept or amend the proposed [ADR-022](adr/022-rp2350-firmware-family.md). The crate implements the ports for flash state, watchdog, clock, USB console, Wi-Fi, MQTT, UART, I2C, lights and the pump output; every decision is `node-app`'s. Always-on only. |

The RP2350 target is a stable Rust target, so the Pico can use the pinned host
toolchain without the ESP nightly. Flash it as UF2 in BOOTSEL mode, or with
`probe-rs` and a debug probe. Both work from Linux and Windows. The Pico needs
its own MQTT client and flash-storage layout, but it must produce the same
MQTT v1 messages, identity and configuration meaning as the ESP image.

Every real board must hand an I2C bus upward (`i2c: Some(..)`, checked by
`board_isolation.rs`). That is all the SEN0575 rain gauge and the other I2C
sensors need, so the planned ESP32-S3 boards (XIAO ESP32-S3 Sense, ADR-029
§8a) get them with their profile. Keep the gauge on an always-on 3V3 pin.

The ESP32-S3 boards (Seeed XIAO ESP32-S3 and Sense, DFRobot DFR0975) are
specified in [ADR-031](adr/031-modular-universal-node-and-esp32-s3.md) and
[PRD 200](prd/200-universal-esp32-s3-node-and-node-camera.md): a third chip
in `esp32-node` (Xtensa), profiles with resource tables and alternative pin
groups, and a `camera` feature. Pins, resources and power are in the
[ESP32-S3 analysis](hardware/esp32-s3-universal-node.md).

### Safety for every new board

A new board or carrier changes the pump's electrical path, so it repeats the
essential pre-power checks before pump power. The pump output must stay off
through power-up, reset, brownout, watchdog reset and flashing, which needs a
scope capture of the control line. Put a hardware pull-down on that line rather
than relying on the internal one. Check the chip errata. For RP2350, review
erratum E9 on GPIO input pull-downs. The Node keeps its veto, run guard and
hard limits unchanged. A board profile cannot change limits or policy. Until a
board passes these checks, use it with the virtual actuator or with no pump
connected.

See the [home node hardware guide](hardware/home-node-hardware-guide.md#board-expansion-and-prototype-assembly)
for the physical prototyping sequence.

## Execution and safety boundaries

| Location | Future execution model |
| --- | --- |
| Hub | Run independently deployed native plugins only in the separate plugin-host process. Run it as a dedicated low-privilege user on either OS, adding systemd or container sandboxing on Linux and a restricted token or job object on Windows. For portable decoders, consider WASM with only explicitly linked read/emit functions, memory and execution budgets, deadlines and trap handling. Deny ambient filesystem, network and Node access. See [Wasmtime isolation](https://docs.wasmtime.dev/security.html). |
| Native `.so` or `.dll` | Both use the same source and versioned C ABI. Native code shares the privileges of the process that loads it, so load it only in the plugin host, with explicit buffer ownership, length checks and error codes. Keep Rust trait objects and unwinding inside the module. The [Rust ABI has no stability guarantee](https://doc.rust-lang.org/reference/items/external-blocks.html#abi). |
| Desktop | Leptos and Tauri consume Hub REST data on Linux and Windows alike, so adapters need no desktop build. Keep rendering and user actions in trusted UI code. No vendor JavaScript, HTML, native libraries, MQTT credentials or hardware access. |
| Firmware | Link reviewed source only and use board-owned transports. A Rust trait limits ordinary calls but cannot sandbox malicious code in the image. Keep untrusted implementations outside the actuator controller. A third-party controller with physical pump access requires independent safety validation. The Hub cannot enforce its internal behavior. |

**Pump safety stays in trusted code.** No plugin or third-party module can
command or enable an actuator, or bypass the Node's veto, on any platform. The plugin host gets
no MQTT credentials, database access or actuator channel. Plugin samples are
permanently monitoring-only: they can never become a control input, a required
safety input or an actuator binding, and no allowlist or configuration can
promote them. The trusted-source allowlist in step 3 applies only to
independent MQTT Nodes. Give sensor adapters no pump or GPIO
handle, raw shared bus writes to actuators, command publisher, policy store,
database or credentials. A decoder should receive bounded input bytes wherever
possible. Treat timeouts and invalid data as unavailable. Never substitute
healthy tank or leak readings. Preserve existing manual and automatic rules,
Hub validation, persistence before publish, deduplication and the single
`rhizo_policy::evaluate_offline` implementation. The Node retains final veto,
independent run guard, hard limits, frequency and cumulative budgets, cooldown
and conservative restart. A capability declaration cannot widen those limits.
