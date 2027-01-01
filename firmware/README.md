# Rhizo Edge firmware

> **Prototype priority (2026-11-22):** [ROADMAP](../ROADMAP.md) defines current scope. Reuse existing functionality; M10 starts without full M9 closure. Run focused tests and one relevant smoke, not every command in this reference. Preserve essential pre-power and watering safety.

Two workspaces, deliberately.

```text
firmware/
├── node-app/       the application logic - host toolchain, no ESP-IDF
└── esp32-node/     the ESP32-C3 image - nightly + build-std, cross-compiled
```

`node-app` holds every safety-relevant decision: the actuation gate's caller,
the pending-result ledger, the monotonic budget, the policy store, the event
buffer, the wake machine. It has **no ESP-IDF dependency**, so it builds and
tests on any machine with a Rust toolchain - no board, no ESP-IDF installation,
no nightly. `esp32-node` supplies the ESP-IDF implementations of its traits and
the board pin map, and is the crate that produces a flashable image.

That split is [ADR-007](../docs/adr/007-esp32-rust-framework-and-toolchain.md)'s
requirement - "`app/` contains no `esp_idf_*` imports and is host-testable" -
made structural rather than grep-enforced.

---

## The safety suite: no setup at all

```bash
cd firmware/node-app
cargo test          # about 240 tests, seconds, no board and no ESP-IDF
```

This is where SAFETY-001, -002, -007, -011, -012, -013, -015, -016, -019, -020
and -021 are covered, where the simulator/firmware conformance suite lives
(M9-014), and where the structural board-isolation checks run. If you are
changing firmware behaviour, this is the loop to work in.

`rhizo-node-app` is `no_std` with `alloc`. The default `std` feature only
enables `std` in its dependencies. CI also checks that it builds without `std`
for the RP2350 target, so the same logic can serve boards without an ESP-IDF
`std` environment:

```bash
cd firmware/node-app
rustup target add thumbv8m.main-none-eabihf
cargo build --lib --no-default-features --target thumbv8m.main-none-eabihf
```

## The Raspberry Pi Pico 2 W image (`rp2350-node`)

[ADR-022](../docs/adr/022-rp2350-firmware-family.md) (Proposed). Its own
workspace on the host toolchain pin; no nightly, no ESP-IDF. Built on Linux and
native Windows. **Runs on one Pico 2 WH since 2026-12-27** (Node `node-86d3d4`,
USB only, nothing on the headers).

```bash
cd firmware/rp2350-node
cargo build --release --features board-pico2w
```

The ELF is `target/thumbv8m.main-none-eabihf/release/rp2350-node`, about
1.05 MB in flash (the radio firmware included) and 224 KiB of static RAM with
the 160 KiB heap. Since 2026-12-27 it links at `0x10012000`, the `ACTIVE` slot
behind the bootloader `firmware/rp2350-boot` (layout:
[Node OTA](../docs/architecture/node-ota.md#raspberry-pi-pico-2-w)); updates
then go over the air. A board without the bootloader, or after a full erase,
gets the three parts once, in BOOTSEL mode:

```bash
cd firmware/rp2350-boot && cargo build --release
picotool save -a backup.bin                       # full flash backup first
picotool load -u -v -t elf target/thumbv8m.main-none-eabihf/release/rp2350-boot
picotool load -u -v -t bin ff-8k.bin -o 0x10010000  # 8 KiB of 0xff: BOOTLOADER_STATE erased
picotool load -u -v -t elf ../rp2350-node/target/thumbv8m.main-none-eabihf/release/rp2350-node
picotool reboot
```

`load -x` refuses an image that does not start at the beginning of flash, so
the last step is a separate `reboot`. Signed packages for the Hub:
`python scripts/firmware/firmware-release.py build --board pico2w`, then `publish`.
`picotool` 2.3.1 for Windows comes from the
`raspberrypi/pico-sdk-tools` releases (on the development PC in
`~/tools/picotool/picotool/`); it reaches the boot ROM's USB interface without
an extra driver. With a debug probe on SWD: `probe-rs run --chip RP235x <elf>`
(not installed). Ways into BOOTSEL, all tested:

- a new board starts in BOOTSEL by itself (USB `2e8a:000f`, a drive with
  `INFO_UF2.TXT`, "Model: Raspberry Pi RP2350");
- `bootsel` on the console of a running image, then picotool, no button;
- hold BOOTSEL while plugging USB in: the recovery when the image does not
  start.

The console is the USB serial port (`2e8a:0009`, `/dev/ttyACM*` on Linux, a
COM port on Windows; COM8 on the development PC). It takes the same
`provision ...` commands as the ESP image during the first five seconds, and at
any time `log` (the newest 40 lines again, with the boot lines from before a
terminal was open), `reboot`, `bootsel` and `watchdog-test` (stalls the loop;
the hardware watchdog must reset the chip within 8 s). Output starts when the
terminal raises DTR. State lives in the last 64 KiB of flash and the update
record in the 8 KiB below it, so reflashing keeps provisioning and
configuration.

From the Hub: signed updates over the air with trial, confirmation, automatic
and requested rollback and cancel (verified on the board:
[results](../docs/operations/firmware-updates.md#results-on-the-pico-2-w-2026-12-27)),
restart, diagnostics (reset reason, last panic, heap and its low mark, RSSI, IP
address, broker connections, log lines) and a temporary log level, all through
the shared `rhizo-firmware` `Updater`. The reset reason comes from
the RP2350 latches and a note the image leaves in RAM: `software` for a
restart it made (a Hub request, a commit, the boot ROM after loading an
image, the clean start below), `watchdog` only for a timeout while the image
ran, `panic`, `brownout`,
`external` (RUN pin), `power_on` and `deep_sleep` (a timer wake; the latch
alone is not trusted, the sealed POWMAN scratch words must still be there).

Pins (profile `board-pico2w`, from the datasheet, not yet checked on the board):
pump GP15, lights GP16 and GP17, reservoir minimum GP10, leak GP11, reservoir
high GP12, I2C0 SDA GP4 and SCL GP5, RS485 UART0 TX GP0 and RX GP1. External
pull-downs on GP15-GP17 are required (RP2350 erratum E9).

Battery mode (experimental): the shared `node-app` wake cycle, with POWMAN
powering all four domains down and the AON timer waking the chip (P1, a reset
with `CHIP_RESET.HAD_SWCORE_PD`). The radio is off (WL_ON low) while it
sleeps; sleep accounting and wake counters stay in the POWMAN scratch
registers. The low-power oscillator on this board runs at about 25.9 kHz, not
32.768 kHz, so the image measures it against the system timer at each start.
Verified on the board: 21 consecutive timer wakes through the Hub with no
missed wake and no alert, 30 162 ms slept for 30 000 asked, Hub `sleeping`
then `online`; wakes after a power-on, a software reset, a watchdog timeout, a
boot ROM restart and an update. A wake of a Node with nothing to measure ends
once the Hub has answered, 6.4 s on the board: it used to wait for a telemetry
acknowledgement that cannot come, ran its whole 60 s budget and counted as a
failed wake (`publish`).

A restart through the watchdog that does not reset POWMAN (the boot ROM's
restarts after picotool or BOOTSEL) leaves POWMAN in a state no register
shows, after which the first power-down never completes and the chip needs a
USB replug. Neither the Pico SDK's sleep fix, nor a software reset, nor a
watchdog reset of the switched core cures it; a POWMAN reset does. So such a
start restarts once more at once, through the watchdog with POWMAN reset
asynchronously (`sleep::clean_start`); `CHIP_RESET` then reads
`HAD_WATCHDOG_RESET_POWMAN_ASYNC` and the reason `software`. While the image
runs a watchdog timeout resets POWMAN too (`HAD_WATCHDOG_RESET_POWMAN`,
reason `watchdog`). Core 1 is parked in the boot ROM before every power-down,
and the watchdog's reset mask is set for the RP2350 (embassy-rp 0.10 writes
the RP2040 one). Never sleeps during an update.

Console diagnostics: `powman` prints the POWMAN, clock, oscillator, PSM,
watchdog and ticks registers; `sleeptest <s>` powers the core down at once
(the Hub sees an unannounced disconnect); `identify`, `ledtest` and `ledshow
<pattern>` show the status LED ([status LED](../docs/hardware/status-led.md)). Offline policies are not
executed. Everything else on the MQTT v1 path, the watering gate included, is
the shared `node-app` code.

### Stopping a dose on the Pico (2026-12-28)

A dose no longer blocks the executor. The run is the shared
`pump_run::Drive` state machine behind `stepped::run_dose`
(`node-app/src/stepped.rs`, used by `run_water` in `rp2350-node/src/node.rs`),
stepped with async waits at most `POLL_MS` (10 ms) apart while the MQTT session
is read alongside. How a stop gets through, part by part:

1. **Receipt.** rust-mqtt acknowledges a QoS 1 publication (PUBACK, then a TCP
   flush) before it returns it. The client's `ack_manually_when` hook runs on
   the decoded publication before that, so a configuration for this Node that
   disables the pump disarms there (`stepped::receipt::gate`; it only ever
   disarms, and acknowledgements stay automatic), however long its own PUBACK
   then takes. The client still reads one packet at a time: a stop queued
   behind an *earlier* publication whose PUBACK or flush is stuck is not
   decoded. For that case the hook also notes when each acknowledgement
   started waiting (`pump_run::AckWatch`), and a run ends as if disarmed once
   one has waited `ACK_STALL_MS` (500 ms), so such a stop takes effect within
   that bound and never waits for the end of the run. One that completes past
   the bound between two pump steps still ends the run: the watch latches
   until the next dose resets it. The bound is a software one, subject to
   scheduling, and not measured. esp-mqtt on ESP32
   delivers before it acknowledges.
2. **To the output.** The wait in progress ends as soon as the pump is
   disarmed, so the step that stops the output runs in the same executor turn
   as the receipt, without the end-of-dose hold. The reader yields after every
   packet, so continuous traffic cannot starve the run.
3. **On the wire.** The PWM compare changes at once, and the servo driver
   sees the stop pulse from the next 50 Hz frame: up to 20 ms more.

Parts 1 and 2 are host-tested with a fake clock and with the real rust-mqtt
client on a socket whose writes never complete; nothing here is a measured
figure. Every other message waits, bounded (`Backlog`: 16 messages, 16 KiB),
in `DEFERRED` and is handled after the dose, oldest first, so a water command
received meanwhile never overlaps it; `start_water` also refuses a dose while
one is in flight. A full backlog refuses the message and the session
reconnects after the dose (the broker sends the retained configuration again;
a refused command gets no result and expires at the Hub). While a run is open
only the run feeds the watchdog (`RUN_OPEN`, 500 ms run guard), which is also
what bounds a run whose steps stop coming; a read that stalls or fails never
delays a step (the session reconnects after the result is ledgered); a dose
dropped before its end stops the output through `run_dose`'s guard and stays in
flight until recovery reports it interrupted. Host tests: `pump_run` (every
state; the drive call for call against the loop it replaced) and `stepped`
(stop in the same turn, a stop whose PUBACK cannot leave, a stop behind an
earlier stuck PUBACK, continuous traffic,
stalled and failed reader, other Node's or enabling configuration, disarmed
start, cancellation through the real guard, the bounded backlog).

**Hardware verification pending** (not flashed; nothing was measured):

1. Flash the image to a Pico 2 W with **no pump connected**; the DFR0523
   signal pin on the scope (CH1), the 10 kOhm pull-down in place.
2. Send a 20 s dose from the Hub, then `POST /api/v1/nodes/{id}/pump/stop`
   after about 5 s. Measure from the stop's publish on the broker (Hub log
   time, or a second channel on a GPIO the image toggles on receipt) to the
   first stop pulse (1500 us) on CH1.
3. Pass: the pulses change to stop within 100 ms of the stop reaching the
   Node, and the result is `completed` with about a quarter of the volume.
   Record the software part (receipt to output change, from a GPIO toggled
   in the gate and one toggled at the output change) apart from the physical
   part (to the first stop pulse on CH1).
4. Repeat with the broker stopped mid-dose (the run must end at its time),
   with the Node's Wi-Fi blocked mid-dose (the same), and with the broker
   publishing to the Node continuously during the dose (the run ends at its
   time and a stop inside the traffic still passes step 3); the watchdog must
   not reset during a normal dose, and must reset within 500 ms if the run's
   steps are stopped on purpose (a test build that skips the step loop).
5. Record the figures in `docs/reports/` before calling the stop verified.

## The status display

An SH1106 128x64 I2C OLED shows the Node id, MQTT and clock state, soil
moisture and temperature, air temperature and humidity, tank and leak state,
and the pump state with PPFD or lux. It is monitoring only: a missing display is
retried every 30 s and never affects the loop. Enable it with
`provision oled 0x3c` (or `0x3d`), then `provision commit`; `provision oled
off` disables it. It shares the I2C bus with the SHT45, VEML7700 and INA260.

---

## Building the image

The full procedure, its findings, and its measured timings are in
[ADR-007](../docs/adr/007-esp32-rust-framework-and-toolchain.md) §Toolchain
setup. The short version:

```bash
cargo install espup ldproxy
cargo install espflash            # only needed to flash

# --targets all, NOT --targets esp32c3. A RISC-V-only install provides no
# libclang and the build fails in bindgen six minutes in.
espup install --targets all --std

# Every shell that builds firmware. Sets LIBCLANG_PATH *and* PATH; both matter.
. $HOME/export-esp.sh             # Windows: . $HOME\export-esp.ps1

cd firmware/esp32-node
cargo build --locked --release
cargo clippy --locked --release --all-targets -- -D warnings
```

The image pins `nightly-2026-10-19` (rustc 1.101.0-nightly), which satisfies
the shared crates' MSRV (1.101.0), so no `--ignore-rust-version` is needed. Do
not move to a newer nightly until rust-lang/rust#164555 is fixed: later
nightlies cannot build `std` for ESP-IDF (ADR-007).

**Linux / WSL2 (verified on Ubuntu 26.10, 2026-12-09).** For this RISC-V
target `espup` is optional. With `rustup`, `ldproxy`, `python3`/`python3-venv`
and a system `libclang` (e.g. Ubuntu's LLVM 22), the two commands above work
with no exported environment: `rust-toolchain.toml` selects the nightly and
`esp-idf-sys` downloads ESP-IDF v5.5.1 and its GCC/CMake/Ninja into
`.embuild/`. A cold build takes about 9 minutes on `/mnt/d`.

```bash
rustup toolchain install nightly-2026-10-19 --profile minimal -c rust-src,rustfmt,clippy
cargo install ldproxy --locked
```

### Windows: `CARGO_TARGET_DIR` must be short

`esp-idf-sys` refuses an output directory over 88 characters after
canonicalisation, and cargo's fixed suffix uses 73 of them - so the target
directory must be **15 characters or fewer**. This repository's natural one is
47.

```powershell
$env:CARGO_TARGET_DIR = "D:\rzt-fw"
```

Without it the build fails with `Too long output directory`. `subst` does not
help; the message says so.

### The Linux-container fallback

Building in a Linux environment and flashing from the host remains the
documented alternative, and CI's `firmware-image` job is the reference for what
that needs. On Windows the native build works with the short target directory,
so the fallback is a fallback rather than the default.

### Cold build

About six and a half minutes plus downloads the first time - `esp-idf-sys`
clones ESP-IDF v5.5.1 and builds its C components - and roughly 2.5 seconds for
a warm rebuild after a source edit. Repeated builds need no network.

---

## Reaching the board from WSL2 (Windows)

On a Windows host that flashes from WSL2, the board's USB-UART bridge has to be
handed to WSL with [usbipd-win](https://github.com/dorssel/usbipd-win). Two
PowerShell helpers do that:

```powershell
.\scripts\firmware\esp-wsl-attach.ps1    # board -> WSL2, appears as /dev/ttyUSB0
.\scripts\firmware\esp-wsl-detach.ps1    # board -> Windows, appears as a COM port again
```

- **Prerequisite:** `usbipd-win` installed on Windows.
- **One-time bind, as Administrator.** A Node usbipd has never shared shows
  as `Not shared`, and the attach helper stops and prints the command to run in
  an elevated PowerShell - `usbipd bind --busid <BUSID>`. It never elevates
  itself. After that, attach and detach need no Administrator rights.
- **The BUSID is discovered, not configured.** It depends on the USB port and
  changes when the cable moves, so the helpers find the bridge by VID:PID
  `10c4:ea60` (Silicon Labs CP210x, including the board's CP2102N) on every run.
- **More than one matching CP210x connected:** the helpers list the matches
  and refuse to guess. Unplug the extra one, or call `usbipd` with an explicit
  `--busid`.
- **Both are idempotent.** Attaching an attached board or detaching a detached
  one reports it and exits 0.
- **Attach cleans up after usbipd.** `usbipd attach` can leave `/run/usbipd-win`
  mounted in WSL, which makes a MicroK8s kubelet there restart in a loop. The
  helper unmounts it as root (`wsl -u root`); the attached board does not need it.
- **Re-run attach after a WSL restart, `wsl --shutdown`, or unplugging the
  board.** Attachment does not survive any of them.

While the board is attached to WSL, Windows serial tools cannot open it.

> **After using the board from Windows, replug it before attaching it to WSL
> again.** Once a Windows program has opened the COM port, `usbipd attach` can
> refuse with `Node busy (exported)` / "appears to be used by Windows" even
> though nothing visibly holds the port. Retrying the attach in that state was
> followed by a Windows bugcheck (BSOD) on the development machine. Unplug and
> replug the board instead. Do not reach for `usbipd bind --force`.

### Is the board ready? - `esp-status`

**Run this first** whenever you, or an agent, are unsure whether the real
ESP32-C3 is usable right now:

```powershell
.\scripts\firmware\esp-status.ps1           # native Windows (PowerShell 5.1 or 7)
.\scripts\firmware\esp-status.ps1 -Json
```

```bash
./scripts/firmware/esp-status.sh            # inside WSL2 or Linux
./scripts/firmware/esp-status.sh --json
```

It finds the bridge by VID:PID `10c4:ea60` **and** the CP2102N USB descriptor
of the DevKitM-1 (it never assumes `COM5` or `/dev/ttyUSB0`). VID:PID alone is
the whole CP210x family: the PeakTech P 4390 multimeter cable (serial `0001`,
plain CP2102) has it too and is never opened, attached or flashed; it shows up
under `ignored_bridges`. To pin a board, or to use a board with another
CP210x, list its USB serial in `ESP_USB_SERIAL` (environment, or
`ESP_USB_SERIAL=...` in the untracked `local/esp.env`, comma-separated); then
only listed serials count. `esp-wsl-attach/detach` and `esp-flash` use the same
rule (`scripts/firmware/esp-wsl-common.ps1`, `scripts/firmware/esp-usb.sh`). It checks that the port can be opened, and reads the chip with
`espflash board-info`. It reports the chip, revision, flash size, crystal,
radios, and Secure Boot / Flash Encryption state. It never flashes, erases,
binds, attaches, or detaches, but `board-info` does pulse the reset line, so
running firmware restarts. The JSON output leaves out the MAC address.

| Exit | State | Meaning |
| --- | --- | --- |
| 0 | `READY` | verified, usable from this environment now |
| 2 | `UNSUPPORTED` | `.ps1` run outside Windows (use the `.sh`); also the `.sh`'s usage error |
| 10 | `ESPFLASH MISSING` | `espflash` not found |
| 11 | `NOT CONNECTED` | no ESP32 bridge visible (other CP210x are listed as ignored); inside WSL this usually means "not attached" - run `.\scripts\firmware\esp-wsl-attach.ps1` from Windows |
| 12 | `PERMISSION ERROR` | the tty exists but this user cannot open it (usually not in `dialout`) |
| 13 | `ATTACHED TO WSL` | Windows only: present but owned by WSL2. **Not a fault.** `.\scripts\firmware\esp-wsl-detach.ps1` returns it |
| 14 | `WRONG DEVICE` | the bridge answers, but the chip is not an ESP32-C3 |
| 15 | `BOARD NOT RESPONDING` | the port opened but the chip did not answer within 60 s |
| 16 | `MULTIPLE DEVICES` | more than one ESP32 bridge; refuses to guess until `ESP_USB_SERIAL` names one |
| 17 | `PORT BUSY` | another program holds the port (a serial monitor, usually) |

Inside an agent sandbox the serial device and supplementary groups can be
hidden, which reads as `NOT CONNECTED` or `PERMISSION ERROR`. Re-run outside the
sandbox before concluding anything about the hardware.

## Flashing and monitoring

```bash
./scripts/firmware/esp-flash.sh backup before-update   # whole flash to local/secrets/, about 4 minutes
./scripts/firmware/esp-flash.sh flash                  # or: flash <ELF> for another ESP32 board
espflash monitor
```

On Windows, `python scripts/firmware/esp-flash.py` does the same with the same checks, also
`build`; it finds the CP210x COM port itself. See
[Windows and WSL](../docs/testing/local-development.md#15-windows-and-wsl).

Every ESP32 board gets two firmware slots ([layout](../docs/architecture/node-ota.md)).
Use the script and not plain `espflash flash`, which writes its own bootloader without
rollback. The script also gives the partition table and its offset, writes the first slot
and compares the stored settings before and after. It never prints flash contents. For a
board with native USB set `ESPFLASH_PORT=/dev/ttyACM0`.

### Recovery over USB

| Problem | Step |
| --- | --- |
| New firmware does not start or misbehaves | Build the older version and `esp-flash.sh flash <ELF>`. Settings stay |
| Settings are damaged | `esp-flash.sh restore-nvs local/secrets/NAME.bin` |
| Nothing works, or back to the old layout | `esp-flash.sh restore local/secrets/NAME.bin`: firmware, layout and settings as they were |
| The board does not answer | Hold BOOT, press and release RST, release BOOT, then repeat the step |
| No backup | `esp-flash.sh flash`, then provision again over serial |

- **Disconnect pump power first.** Afterwards the pump stays disabled until the Hub
  enables it with a newer configuration.
- A restored backup also brings back the old record of the daily limit and of handled
  commands. Do not water for 24 hours after it.
- A backup holds the Wi-Fi and MQTT passwords. Keep it in `local/secrets/`, never open or
  print it, and delete it when it is no longer needed.
- Writing and comparing were tried on the ESP32-C3. A full `restore` was not.
- The Pico 2 W has its own way: BOOTSEL and `picotool`, see
  [its section](../docs/architecture/node-ota.md#raspberry-pi-pico-2-w).

On Linux, `espflash` needs `libudev-dev`.

> **Before a pump is ever wired to the board**, put a meter on the pump driver
> input and confirm it reads inactive from power-on, through the bootloader, and
> into `main`. The window before any Rust runs is not coverable from firmware -
> only the external pull-down documented in `esp32-node/src/board/devkitm1.rs`
> covers it. A DMM checks steady voltage only. HIL-1 additionally requires scope or
> suitable logic-analyzer traces to rule out short boot/reset pulses.

---

## Updates over Wi-Fi (M13-027)

After one USB flash with this build and provisioning, a Node is updated through
the Hub. Full procedure, keys and the UI: [firmware updates](../docs/operations/firmware-updates.md).
First test on board #2: Bench Wiring walkthrough
[`esp32c3-ota-experimental-node`](http://localhost:8765/diagrams/esp32c3-ota-experimental-node).

```bash
python scripts/firmware/firmware-release.py keygen                     # once; keys stay in local/secrets/firmware/
python scripts/firmware/firmware-release.py release --experimental --notes "what changed"
```

`release` builds this crate with `RHIZO_FIRMWARE_RELEASE` set, checks the slot size,
makes the application image with the build's esptool, signs it with OpenSSL and
imports it into the bench Hub. Then choose it for the Node on the Firmware page.

- The image needs `crates/firmware/keys/trust.json`; without keys it reports
  `update_client: no_trust_store` and refuses every update.
- `std` is built without backtraces and the release profile uses LTO with one
  codegen unit (`.cargo/config.toml`, `Cargo.toml`): with the update client the image
  otherwise does not fit a slot. A panic still prints its message and location.
- The update client is compiled and tested in software only. It has not run on a
  board yet; until it has, keep USB recovery at hand.

## Provisioning

One firmware image serves every Node: no binary contains a Node name and no
binary contains a secret ([ADR-012](../docs/adr/012-node-identity-and-provisioning.md)).

Connect the serial console and, before the network comes up:

```text
provision wifi <ssid> <psk>
provision mqtt <host> <user> <pass>
provision node-id <id>        # optional; otherwise derived from the MAC
provision show                  # secrets redacted, always
provision commit
```

Optional peripherals, all off until provisioned (old NVS records have none).
The console refuses address conflicts, for example an INA260 at the SHT45's
0x44 or a PAR address used by a soil sensor:

```text
provision sht45 on|off                 # SHT45 at 0x44: air temperature, humidity
provision veml7700 on|off              # VEML7700 at 0x10: lux
provision ina260 <0x40..0x4f> <point>  # INA260 power monitor; `clear` removes it
provision par <address>|off            # SEN0641 on the RS485 bus (9600 baud)
provision light <1|2> on|off [dim]     # DFR0457 channel; `dim` passes levels, else on/off
provision pump-rate 45 85|none         # range of the fitted pump in ml/min, at most 90; without it no pumping
provision pump-switch dfr0457|none     # DFR0457 in the pump driver's supply, on only during a dose (DevKitM-1: GPIO4, takes light 2)
provision husb238 on|off               # HUSB238 USB PD sink at 0x08, read only: pd_voltage, pd_current
provision tank-high fitted|none        # reservoir high-level switch (C6 boards)
provision invert tank|leak|tank-high on|off   # loses broken-wire detection
```

Each light is declared as `light-<n>` and is off at boot. The Hub drives it with a
leased `command.light`; when the lease ends the light turns off.

A successful commit persists to NVS and reboots automatically. Input is not
echoed. A provisioned board opens this console for five seconds after reset;
unprovisioned boards wait for provisioning. The Node derives `node-<3-byte MAC hex>` when no identity
is set, connects, publishes its retained status, and the Hub auto-registers it
with no plant attached.

The physical image has no runtime serial reader. Reboot to use the pre-network
window; `provision unlock` is a parser command, not a wired runtime entry point.

### Hardware through the Hub

The ESP32 and RP2350 images take the hardware from the `peripherals` block of
`node.config` and list `config.peripherals` and `config.hardware`
([PRD 132](../docs/prd/132-owner-added-plants-and-hardware.md), M13-057): SHT45,
VEML7700, SEN0641 and SH1106 since 2026-12-23, and since 2026-12-26 the SEN0601
addresses and calibrations, tank, leak and tank-full contacts, the pump supply
switch, light channels, INA260, HUSB238 and the rain gauge. The page "Change
configuration" of a Node sends it. `rhizo_node_app::remote::next` checks it like
`provision` and against the board's table; a dose in flight refuses it
(`watering`), a new or wider pump range too (`pump_limit`). The image stores it
in NVS with the configuration version, turns pump and lights off and restarts
to build its buses again; the status after the restart is the confirmation. A
change is paid from the settings budget even with the pump off, so restarts
cannot loop. Over USB stay the network and identity, contact inversion and the
first `provision pump-rate`. Tried on the ESP32-C3 on 2026-12-23 for the
monitoring fields only; the rest is built and simulated, not run on a board.

### Periodic deep sleep

Continuous operation is the default. In periodic deep sleep the node wakes on a
timer, connects, reads its sensors, delivers the reading and sleeps again. The
usual way to set it is the Hub, with no serial cable and no rebuild:

```bash
./scripts/diagnostics/sleep_cycles.py --node <id> set 30          # seconds, 30 to 86400
./scripts/diagnostics/sleep_cycles.py --node <id> set continuous
```

That is `PUT /api/v1/nodes/{id}/config` with
`"power": {"mode": "battery", "wake_interval_seconds": 30}`. A sleeping node picks
the change up at its next wake. Over serial:

```text
provision power deep-sleep 30
provision power continuous
provision commit
```

Battery mode is experimental. The Hub can set at most one hour. A longer sleep needs the
cable. The Node stays awake for 10 minutes after a reset and at least 10 minutes a day;
`provision service-window off` removes that added time for a battery Node.

A serial setting holds until the Hub sends a newer configuration, so the last
writer wins. A timer wake skips the five-second console window; press EN to get
it back.

- A wake ends as soon as the broker has the reading, the Hub has answered with
  the time, no result or history is owed, and the line has been quiet for 1.5 s.
  Otherwise it ends at `awake_budget_seconds` (default 60, never under 30 for
  reaching the Hub). A node that cannot reach Wi-Fi or the broker sleeps then
  too, unannounced, and tries again at the next wake.
- Readings from a wake that never connected are lost: the RAM ring does not
  survive deep sleep. The wake itself is counted and reported by the next good one.
- Sleep is refused while a dose runs. Before sleep the pump output is stopped and
  held low; the hold is released at the next start with the pulses still off.
- Every wake is a boot, and every boot disarms the pump. A node in deep sleep
  therefore refuses water until a person enables the pump again in that wake.
  Water from a node in continuous mode.
- Lights are switched off before sleep.
- Each wake writes the state to NVS once, for the boot generation. A write that
  would change nothing is skipped.

To test it on a board, see [deep-sleep-bench.md](../docs/testing/deep-sleep-bench.md).

**Reconnection.** A Wi-Fi attempt ends as soon as the driver reports the
disconnect (for example "no AP found"), then the jittered backoff applies.

**Hub presence on ESP32 and Pico 2 W.** The Node sends `node.status` on
connection and at least once a minute while awake and connected. The Hub
answers with non-retained `hub.time` (MQTT v1 section 5.12). Only a strictly
newer time for this Node confirms the Hub in this session. After 150 s of
silence the LED and display show disconnection even with a working broker.
Clock validity has its own longer timeout. This check covers the Hub's MQTT
path. It says nothing about the web dashboard or the irrigation control loop.

**History during an outage.** A continuously powered Node keeps sampling at
the configured interval. Before sending a reading it requests a status reply
if the last probe was at least 10 s ago. While a reply is outstanding it
buffers readings and retries the probe once a minute. A 16-batch RAM ring
keeps the first and newest readings. On overflow it drops the interior reading
whose removal leaves the smallest gap. Thus a day at five-minute intervals
retains up to 16 actual readings spanning the day, with less detail as the
outage grows. On a fresh reply the Node sends them oldest first with `age_ms`.
Telemetry has no application acknowledgement. A failure during delivery can
still lose data. Reboot and deep sleep clear the RAM ring.

**ESP32 flash journal (always-on).** After 150 s without a Hub reply, the
first eligible isolated reading and then one at most every 30 minutes go
to NVS instead of the RAM ring. At 10 s between samples this saves 22
checkpoints in 11 hours. The journal keeps 32 batches, thinning the densest
part when full and preserving both endpoints. A power cut loses the RAM
samples, including the tail since the last checkpoint. The Pico 2 W still
uses RAM only.

The Node needs one time sync in the current boot to date checkpoints. Until
then all readings stay in RAM. The last Hub time plus monotonic elapsed time
estimates the acquisition time even after sync expires. This estimate is
for history only. It cannot authorize watering. After a reboot, replay waits
for fresh Hub time and keeps the original batch id. Each checkpoint stays
until its MQTT PUBACK. A retry is deduplicated by Node and batch id on the
Hub. PUBACK does not guarantee a database commit.

The existing NVS partition has a separate `telemetry` namespace with 33 keys
of up to 1024 bytes each, including one spare. Each record has a CRC-32.
The Node verifies a new record before evicting an older one. Boot scans the
keys for this Node and skips damaged records. Low space, a failed write or
an oversized batch leaves the reading in RAM. Writes reserve space for the
state slots and OTA. The partition table and dosing ledger format are unchanged.

**Watering.** ESP32 runs the same offline evaluator on fresh local readings
when Wi-Fi fails or the Hub stops answering, including during MQTT retries.
Compaction only affects history. A valid enabled policy, an armed pump and
all safety checks are still required. A broker reconnect alone cannot reset
offline timing. After reset the pump stays disarmed until a new enabling
configuration is applied. Pico 2 W does not execute offline policies.

---

### An image with an SPI camera (PRD 200)

The Arducam Mega on the board's camera group is the opt-in feature
`spi-camera`. Built for size with link-time optimisation it leaves 17.1 % of the slot free
on the ESP32-C3 and 14.9 % on the FireBeetle C6 (the rule is 5 %):

```sh
CARGO_PROFILE_RELEASE_OPT_LEVEL=z CARGO_PROFILE_RELEASE_LTO=fat \
  CARGO_PROFILE_RELEASE_CODEGEN_UNITS=1 python scripts/firmware/esp-flash.py build --features spi-camera
python scripts/firmware/firmware-size.py <the built ELF>      # must not warn
```

Then `provision camera arducam-mega` and `provision commit`. On the ESP32-C3
DevKitM-1 and the FireBeetle 2 ESP32-C6 the camera takes the two light
channels' pins: the allocator refuses lights and camera together. The
ESP32-S3 profiles (`board-xiao-esp32s3`, `board-xiao-esp32s3-sense`,
`board-firebeetle2-esp32s3`) are prepared and refuse to build until an
Xtensa Rust release meets the MSRV (M13-046).

## Board profiles

Exactly one per build, selected by a Cargo feature:

```bash
cargo build --locked --release --no-default-features --features board-devkitm1
```

| Profile | Board | State |
| --- | --- | --- |
| `board-devkitm1` | Espressif ESP32-C3-DEVKITM-1-N4X | the reference board; the default |
| `board-xiao-esp32c3` | Seeed XIAO ESP32-C3 | **reserved name, no pin map** |
| `board-firebeetle2-esp32c6` | DFRobot FireBeetle 2 ESP32-C6 | pin map from vendor documentation, **not physically verified**; builds in CI |
| `board-xiao-esp32c6` | Seeed XIAO ESP32-C6 | pin map from vendor documentation, **not physically verified**; builds in CI |
| `board-olimex-esp32c6-devkit-lipo` | Olimex ESP32-C6-DevKit-Lipo | pin map from vendor documentation, **not physically verified**; builds in CI |

Zero or two profiles is a `compile_error!` naming the available profiles - not a
runtime default, because a Node that boots with the wrong pin map drives the
pump GPIO as something else. A reserved profile fails the same way. The three
ESP32-C6 boards are equal alternatives; each profile file documents its pin
plan, and [bring-up.md](../docs/hardware/bring-up.md) the checks before use.

ESP32-C3 is the default chip. Another chip is chosen per build with its target
and a matching `MCU`, without editing `.cargo/config.toml`:

```bash
MCU=esp32c6 cargo build --locked --release --target riscv32imac-esp-espidf \
    --no-default-features --features <an ESP32-C6 profile>
```

A mismatched `MCU` and target is refused. `build.rs` sets
`cfg(rhizo_mcu = "...")`, and each implemented profile refuses any other chip.
ESP32-C6 support is a proposed ADR-007 amendment, not yet accepted.

The FireBeetle 2 and XIAO ESP32-C6 have only the chip's native USB, so put
their console there (not yet tried on hardware):

```bash
ESP_IDF_SDKCONFIG_DEFAULTS="sdkconfig.defaults;sdkconfig.defaults.usb-console" \
MCU=esp32c6 cargo build --locked --release --target riscv32imac-esp-espidf \
    --no-default-features --features board-xiao-esp32c6
```

Adding a board is a new file in `src/board/`, a feature entry, its name in
`exactly_one!` and `available!` in `src/board/mod.rs`, a chip guard, and a line
in CI's matrix. It is not a change to application, safety, sensor, pump, or
networking code, and `node-app/tests/board_isolation.rs` fails if it becomes
one.

---

## What is verified and what is not

`docs/reports/M9.md` labels every criterion as **VERIFIED (no hardware)**,
**IMPLEMENTED, HARDWARE VERIFICATION PENDING**, or **NOT STARTED**. As of the
2026-09-02 board-free pass, everything involving a radio, real flash, the RTC
domain, deep sleep, or a GPIO measured with a meter is in the second category.
A compile is not a board.

## Explicit M9 bare-board verification features

Use `--features bench-sensors` only for the M9 fake-sensor path. Configured
channels publish at point `m9-bench`; scalar values are `uncalibrated`, leak is
`null/fault`, and firmware status has a `-bench` suffix. These measurements are
advisory and cannot establish safe sensor conditions for actuation. The default
build supports provisioned SEN0601 adapters as described below. Keep the pump disabled.

`bench-accounting` additionally enables the pre-network serial command
`bench seed-accounting`: it requires a disabled pump and no in-flight dose,
raises used budget to at least 40 ml and cooldown to at least 120000 ms, and
resets elapsed window credit to zero. It persists the fixture without changing
credentials. Send `provision commit` afterward to reboot. This hook only makes
accounting more conservative; it is not an actuator override.

`bench-corrupt-rtc` implies `bench-accounting` and deliberately corrupts the
retained checksum immediately before sleep. It is solely for the negative
retention test and must be removed from the final flashed image.

For the report's disabled policy with a 90000 ms window and 60-second sleeps,
validate captured logs using:

```bash
python3 scripts/diagnostics/m9-check-accounting-log.py cold <after-power-cycle.log>
python3 scripts/diagnostics/m9-check-accounting-log.py timer <two-timer-wakes.log>
python3 scripts/diagnostics/m9-check-accounting-log.py invalid <corrupt-timer-wake.log>
```

These checks make no GPIO or HIL-1 assertion. External GPIO5 pull-down and
transient capture remain separate physical prerequisites.

### Real-board virtual actuator (M9 only)

`--features bench-virtual-actuator,bench-sensors` selects a compile-time-only
adapter that constructs no actuator or peripheral GPIO output. Default builds
still select `GpioPump` and unknown leak/missing tank inputs. There is no runtime
switch. The virtual build supplies explicit clear-leak/75% tank fixtures to the
unchanged validator; all other checks, NVS, dedup, ledger and MQTT paths remain
shared. Startup profile and firmware status contain `VIRTUAL-ACTUATOR-BENCH`.
Keep every load disconnected. This image cannot prove physical actuation.

`VIRTUAL_DELIVERY` names each incoming command and generation; `VIRTUAL_EXEC`
counts boundary calls within that boot; `VIRTUAL_HANDLED` identifies execution
versus replay/refusal; `VIRTUAL_STATE` logs redacted loaded/committed ledger and
accounting state. Pair the boot-local counter with generation, command IDs and
continuous UART capture across the planned power-cycle segments. No credentials
are logged. Broker capture and Hub database queries provide independent result
and accounting counts. Do not describe simulated delivered amounts as water.

**Partition table:** always flash with `scripts/firmware/esp-flash.sh`, as in
[Flashing and monitoring](#flashing-and-monitoring).
The 192 KiB NVS partition is required for the durable ledger. Previously flashed
boards using the default 24 KiB NVS require a preserved-state migration first;
see M9 report §13. Never erase NVS to make saturation pass.

## SEN0601 prototype configuration (M10-001)

For another sensor model, see the [adapter change list](../docs/NODE_EXTENSIBILITY.md#adding-a-second-soil-probe).

The same default `board-devkitm1` image selects soil adapters from local NVS
provisioning. In the existing pre-network serial console, run:

```text
provision soil sen0601 1
provision show
provision commit
```

Reboot to apply. Omitted addresses default to `1`. For three sensors already
assigned distinct addresses, use `provision soil sen0601 1 2 3`. The accepted
range is 1-254, with at most three unique addresses. This selects polling
addresses; it does **not** reprogram sensors. Assign each sensor its own address
individually before sharing the bus (for example using FIT0737 independently).
Use `provision soil fake 1` for host/bench development, or `provision soil none`
to disable the adapters; commit and reboot after either. Invalid kinds and
addresses are rejected, and old NVS records default to `none`. The legacy
`bench-sensors` feature remains available; explicit soil provisioning replaces
its soil samples. The no-peripheral `bench-virtual-actuator` profile cannot
initialize a real UART and rejects `sen0601` at boot.

The adapter uses UART1 at **9600 baud, 8N1** with DFR0845 automatic direction,
function 03 and registers 0x0000-0x0002. Moisture and signed Celsius temperature
are divided by ten; EC is µS/cm, per the
[DFRobot SEN0601 register reference](https://wiki.dfrobot.com/sen0601/docs/21001).
Transactions have a 300 ms response deadline and validate address, function,
length and CRC. Errors publish null/fault for all three channels, never cached
values. Existing telemetry cadence, MQTT topics, buffering and Hub ingestion
are reused. Status capabilities and sample sensor IDs/points are `soil-1`,
`soil-2`, etc., following the configured address. Bind plants to those IDs/points.
Values are `uncalibrated`: manufacturer-scaled moisture uses the existing
`vwc_percent` channel but is not soil-specific validated VWC; `calibrated=false`
and no calibration reference is claimed. These advisory samples cannot satisfy
an automatic-watering gate.

Use always-on, externally powered sensors and transceiver for this prototype;
this adapter does not enable switched power rails. Allow the probe to settle
before judging measurements. Battery/duty-cycled sensor power is not verified.
The existing board allocation is UART1 **TX GPIO18 / RX GPIO19**, not proof of
actual wiring. UART pins are constructed only when `sen0601` is selected.
Before connecting or powering hardware, verify board revision, actual pin
assignments, 3.3 V logic, supply polarity and RS485 isolation. Keep pump power
disconnected. No physical wiring, flash or real sensor measurements were verified
as part of this software implementation.

**First real reading (selected path: ESP32-C3 → DFR0845 → SEN0601).** Follow the
Bench Wiring walkthrough [`docs/wiring/m10-dfr0845-sen0601.json`](../docs/wiring/m10-dfr0845-sen0601.json)
(`http://localhost:8765/d01-bench01/m10-dfr0845-sen0601`). Logic side, 3.3 V only:
module **T ← GPIO18 (TX)**, **R → GPIO19 (RX)**, − to GND, + to 3V3. In the DFRobot
V1.0 schematic T is the transceiver's driver input, so it is not crossed. One
sensor runs from the module's isolated 12 V output (2 W, about 160 mA): brown 12V,
black GND, yellow A, blue B; 12V-IN stays empty.
**First reading, 2026-12-20:** board #1 published three consecutive batches from
`soil-1` over MQTT with no soil errors: 15.4-15.5 % moisture, 19.7 °C, 107-108 µS/cm,
all uncalibrated. Images built before 2026-11-27 have no SEN0601 support: if
`provision show` prints no `soil` line, flash a current build first; saved settings
survive.
The 3V3 startup overshoot is a
[known issue, accepted for the prototype](../docs/hardware/rigol-dho814.md#3v3-startup-overshoot-known-issue---risk-accepted-prototype).

**Moisture reference.** The node sends raw moisture as `uncalibrated` and the Hub keeps
it unchanged. On the Hub page, with the probe in its final place in the pot, save the
reading once when the soil needs water and once after watering, when it has drained
and settled. The Hub then shows a relative index, 0 to 100, and may water automatically
below 10. It is not a water content, and it holds only for that pot and probe position.
Without both readings automatic watering stays blocked.

`provision soil-cal` maps the sensor to a *known* water content instead. It is not
needed for the prototype, and its readings are not used together with the index.

**Pump (DFR0523), software only so far.** GPIO5 sends 50 Hz servo pulses:
1500 µs stop, 600 µs forward. Every boot leaves the pump disabled until a newer
configuration enables it. A run ends at the dose time, at `run_limit_seconds`, on a
stop, on an open tank or leak contact, or at the 20 s firmware maximum; a timer on
another task stops it if the main task hangs. Between runs the Node waits 60 s, or
`cooldown_seconds` if that is longer; a reset never shortens it. `provision pump-rate
<min> <max>` says what the fitted pump can deliver, in ml/min. Without it, or with a rate
from the Hub outside it, every dose is refused.

Tank is GPIO1 and leak is GPIO0. Each contact must **close to GND when safe**.
Declare them only once fitted, with `provision tank fitted`,
`provision leak fitted` and `provision commit`; without both, no pump is offered
and every dose is refused. The Hub page (`/` on the Hub API port, 8080 by default) shows readings
and has the limits, a manual dose and the stop button.

**Do not connect motor power yet.** GPIO5 stayed low through one cold start
and one EN reset, then sent stop pulses. Still to be measured: the forward pulse, what
the DFR0523 does with no pulses or a cut-off pulse, its supply, and
the stop.

Fallback only, not part of the active workflow: `scripts/diagnostics/sen0601_read.py` reads a
separately powered sensor through a USB-RS485 adapter on the PC (function 03 only).

Focused hardware-free checks: in `firmware/node-app`, run
`cargo test --lib sensors` and `cargo test --lib provision`;
`python3 scripts/tests/test_sen0601_read.py` for the PC reader.
