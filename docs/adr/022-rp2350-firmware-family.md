# ADR-022 - RP2350 firmware family for the Raspberry Pi Pico 2 W

## Status

**Proposed - 2026-12-22. Not accepted.** A first implementation exists:
`firmware/rp2350-node`, profile `board-pico2w`, builds and passes clippy on
Linux and native Windows with the host toolchain pin, and CI builds it. It has
not run on a board: two Pico 2 WH boards are ordered (see the
[hardware inventory](../hardware/inventory.md)). Until this ADR is accepted,
[ADR-007](007-esp32-rust-framework-and-toolchain.md) remains the only accepted
firmware framework decision.

### First run on a board (2026-12-27)

One Pico 2 WH (RP2350 A2, QFN60) runs the image as Node `node-86d3d4`, USB
only, nothing on the headers. Flashed with picotool 2.3.1 from BOOTSEL; Wi-Fi,
DHCP, MQTT v1, the Hub clock, `node.status`, configuration and the Hub's
hardware setup work, and provisioning and configuration survive reflashing.
Found and fixed on the board:

- The USB serial device used the boot ROM's own id `2e8a:000f`; now `2e8a:0009`.
- Boot lines were lost before a terminal opened; output now waits for DTR,
  and `log` replays the kept lines.
- After a broker session ended, joining the associated radio again made
  `cyw43` 0.7 panic (`IOCTL error -5`); the loop now joins only when the link
  is down. A taken-over session recovers in about 2 s.
- `CHIP_RESET.HAD_POR` stays set through later resets, and the boot ROM's
  restart after loading an image latches the watchdog: the reset reason now
  uses a RAM note and a watchdog scratch marker (firmware README).

Added: `command.manage` restart, diagnostics and log level through the shared
`Updater` with a one-slot image (update record in 8 KiB of flash below the
state), and a `watchdog-test` console line, which reset the chip on the board.
Still open before acceptance: the pin map against the board, the pre-power
checks, a power cut during a flash write, and updates (M13-028).

### Updates and sleep on the board (2026-12-27, later)

- **Updates:** `embassy-boot-rp` 0.10 as a second workspace,
  `firmware/rp2350-boot`, in front of a 1536 KiB `ACTIVE` slot and a `DFU`
  slot one page larger; layout and choice in
  [Node OTA](../architecture/node-ota.md#raspberry-pi-pico-2-w). Five signed
  updates over Wi-Fi, a requested rollback (through the bootloader's revert),
  an automatic rollback after a reset on trial, a cancel and a reset during
  the download, all on `node-86d3d4`
  ([results](../operations/firmware-updates.md#results-on-the-pico-2-w-2026-12-27)).
  A power cut in each phase is still open.
- **Deep sleep:** POWMAN P1 with the AON timer, under the shared `node-app`
  wake cycle. 21 consecutive timer wakes through the Hub without a missed
  wake or an alert (2026-12-27). After a restart through the watchdog that
  keeps POWMAN (the boot ROM's restarts) the first power-down never completed
  (eight times on the board): POWMAN, clocks, oscillators and PSM read the same
  as after a power-on, and the Pico SDK's sleep fix, parking core 1, a
  software reset and a switched-core watchdog reset did not cure it; a
  watchdog reset with POWMAN reset did. Decision: such a start restarts once
  more with `POWMAN.WDSEL.RESET_POWMAN_ASYNC`, told apart from a timeout by
  its latch. The LPOSC runs about 21 % slow on this board and is calibrated at
  each start.
- `embassy-rp` 0.10 writes the RP2040 layout of `PSM.WDSEL`, which on the
  RP2350 leaves both processors out of a watchdog reset; the image writes the
  RP2350 mask after starting the watchdog.
- The reset reason `deep_sleep` needs the sealed POWMAN scratch words, because
  `HAD_SWCORE_PD` stays set through later resets.

### What the implementation chose (2026-12-22)

- **Versions:** `embassy-rp` 0.10, `embassy-executor` 0.10, `embassy-net` 0.9,
  `embassy-usb` 0.6, `cyw43` 0.7 with `cyw43-pio` 0.10, the radio firmware from
  `cyw43-firmware` 0.1 and the Pico W NVRAM text from the Embassy repository
  (`firmware/rp2350-node/cyw43/`, Infineon permissive binary licence).
- **MQTT client:** `rust-mqtt` 0.6 speaking MQTT 5 to the broker, QoS 1,
  retained status/config/policy, the shared last will
  (`node-app::will`), clean start, keep-alive 60 s with PINGREQ every 20 s.
  The topics and payloads are MQTT v1's, produced by the same `node-app` code.
- **Storage:** `node-app::flash_store`, two 32 KiB slots in the last 64 KiB of
  flash (outside the image, `memory.x`), header written last, CRC-32, no
  rewrite of an unchanged state. Host tests cover a power cut at every byte,
  corruption and sequence wrap-around.
- **Heap:** 160 KiB `embedded-alloc`. Allocation failure reaches the panic
  handler, which drives the pump line low through SIO and resets.
- **Run guard:** the hardware watchdog, fed only from the dose's own poll with
  a 500 ms timeout while the pump runs (8 s otherwise).
- **Console:** USB CDC, running the shared `node-app` provisioning console.
- **Deliberately not implemented:** offline-policy execution (a policy message
  is logged and not applied, so the status never claims one), battery mode and
  deep sleep (the status always reports `always_on`), and history replay.
  Readings taken while the broker is unreachable are kept in the shared
  telemetry ring.
- **One executor:** a flash write blocks it; the radio keeps its association,
  and the keep-alive tolerates the pause. A dose does not block it (2026-12-28):
  the run is the shared `pump_run::Drive` state machine, stepped with async
  waits at most 10 ms apart while the MQTT session is read alongside
  (`node-app` `stepped`). A configuration that disables the pump disarms on
  receipt, as on ESP32, and the next step stops the pump. While a run is open
  only the run feeds the watchdog, with the 500 ms run guard; a stalled or
  failed read never delays a step; a dose dropped before its end stops the
  output and stays in flight until recovery. Not yet measured on hardware: the
  time from a stop's arrival to the last forward pulse.

If accepted, it adds a second firmware family next to ADR-007's ESP-IDF image.
It changes no wire format, no Hub behavior and no shared crate.

## Context

The Raspberry Pi Pico 2 W (RP2350 with a CYW43439 radio) is planned as a
breadboard trial board. See
[the Node extensibility assessment](../NODE_EXTENSIBILITY.md#boards-and-microcontroller-families)
and the [hardware guide](../hardware/home-node-hardware-guide.md#board-expansion-and-prototype-assembly).
It does not block the first watering prototype on the ESP32-C3.

The RP2350 has no ESP-IDF and no `std` environment. All application and safety
logic is in `firmware/node-app`, which now builds as `no_std` with `alloc`. CI
checks that build for `thumbv8m.main-none-eabihf`. The shared contract and
policy crates already build without `std`.

## Decision (proposed)

### Stack

- **Embassy** on the RP2350's Arm Cortex-M33 cores: `embassy-rp`,
  `embassy-executor`, `embassy-time`, `cyw43` with `cyw43-pio` for the radio,
  and `embassy-net` for DHCP, DNS and TCP. The RISC-V Hazard3 cores are not
  used.
- **Target `thumbv8m.main-none-eabihf`.** It is a stable Rust target, so the
  crate can use the host toolchain pin without the ESP nightly. The chosen
  Embassy versions must build with that pin.
- **A `no_std` MQTT client over `embassy-net`.** It is chosen at
  implementation time, and it must support everything MQTT v1 uses: QoS 1,
  retained messages, the last will and the session behavior of the ESP image.
- **A heap for `alloc`**, sized and bounded, with allocation failure treated as
  a fault that leaves the pump off.

### Crate

`firmware/rp2350-node`, its own workspace excluded from the root, like
`esp32-node` ([ADR-001](001-rust-workspace-and-crate-boundaries.md)). It
depends on `rhizo-node-app` with `default-features = false`, and on the
contract and policy crates without `std`. It implements
`rhizo_node_app::ports`:

| Port | RP2350 implementation |
| --- | --- |
| Pump, rails | GPIO from the board profile, constructed de-energised |
| Soil serial bus (`Exchange`) | UART plus the RS485 direction control from the board profile |
| Persistent state | Flash-backed storage, below |
| Watchdog | RP2350 hardware watchdog |
| Clock, RNG | Timer and SNTP as on the ESP image ([ADR-013](013-clock-and-time-semantics.md)); hardware TRNG for boot IDs |
| Console | USB CDC or UART, running the same `provision` console from `node-app` |

Board profiles follow ADR-007's rules unchanged: exactly one profile per build
by Cargo feature, compile-time pin maps only in `src/board/`, and a
board-isolation check. No vendor name appears above the board layer.

### Persistent storage with NVS semantics

A reserved flash region, outside the program image, holds the same records
`esp32-node` keeps in NVS, with the same keys, serialization and limits:

- **Atomic replacement.** A record is written to a new location with a CRC,
  and only then made current. A power cut leaves the previous valid version.
- **Detected corruption.** A failed CRC reads as corrupt, never as empty state,
  exactly as `node-app` already handles it.
- **Wear.** Writes are spread across sectors, and the expected write rate stays
  within the flash's rated endurance.
- **XIP stalls.** Flash erase and program stall execution from flash, so the
  writing code runs from RAM, and the second core and radio are not executing
  from flash during the write.

### MQTT v1 parity

The image publishes the same topics, payloads, QoS, retained status, last will,
boot IDs and sequence numbers as the ESP image. It applies the same deduplication
and command handling, because those come from `node-app`. The
simulator/firmware conformance suite (M9-014) is the reference.

### Flashing from Linux and Windows

- **UF2 in BOOTSEL mode**, with `picotool` or by copying the file to the
  mass-storage device.
- **`probe-rs` with a debug probe** on the SWD pins, for flashing and logs.

Both work on Linux and Windows. The exact commands are documented and executed
when the crate exists.

### Pre-power safety requirements

No pump power on a Pico 2 W board or carrier until all of these pass for that
exact combination:

1. **External pull-down** on the pump control line, so the driver input is
   defined while the RP2350 is in reset or its GPIO is unconfigured.
2. **RP2350 erratum E9 review.** Internal GPIO pull-downs can fail to pull a
   pin low under some conditions. The design must not rely on them for any
   safety-relevant input or output.
3. **Scope capture of the pump control line** through power-up, reset,
   brownout, watchdog reset and flashing (BOOTSEL/UF2 and SWD). The line must
   show no pulse that could energize the driver.
4. **Unchanged Node-side safety.** The final veto, the independent run guard,
   the hard limits from the contract crate, frequency and cumulative budgets,
   cooldown and conservative restart all come from `node-app` and are not
   reimplemented.

Until then, the board runs with the virtual actuator or with no pump connected.

## Alternatives considered

- **The Pico C SDK with Rust over FFI.** Rejected: it adds C to the firmware
  and a second build system.
- **RTIC instead of Embassy.** Possible, but Embassy provides the radio driver,
  network stack and async executor together.
- **Porting ESP-IDF's `std` approach.** Not available for the RP2350.

## Consequences

- A second firmware family, with its own crate, CI job, flashing procedure and
  bench checks.
- No change to `node-app`'s behavior, MQTT v1, Hub or the UI.
- The board seam proves itself across chip families, not only across ESP32
  boards.

## Open before acceptance

1. ~~Choose the MQTT client crate~~ `rust-mqtt` 0.6 (above). Confirm against
   the broker on hardware, including the last will and retained status.
2. ~~Confirm the Embassy versions build with the host toolchain pin~~ Done,
   Linux and Windows.
3. ~~Define the flash storage layout~~ Done. Endurance: one erase of a 32 KiB
   slot per changed state; measure the real write rate on the bench.
4. Run the breadboard trial with no pump connected: ~~flash, provisioning,
   Wi-Fi, MQTT session~~ (2026-12-27), power cut during a state write.
5. ~~Add the CI job that builds the image~~ Done (`rp2350-image`).
6. The pre-power safety requirements above, on the delivered board.
