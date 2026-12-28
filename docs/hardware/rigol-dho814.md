# RIGOL DHO814 bench runbook

**Primary oscilloscope** for Rhizo Edge bench measurements from 2026-12-15.
The [PicoScope 2205A](picoscope-2205a.md) remains a supported backup; its
tooling, reports and evidence are unchanged. Instrument validation never
closes a HIL or safety criterion by itself (see
[HIL procedures](../testing/hardware-in-the-loop.md)).

## Instrument

| Item | Value |
| --- | --- |
| Model | RIGOL DHO814, 4 channels, 12-bit ADC |
| USB VID:PID | `1ab1:044d` (USBTMC; Windows shows "USB Test and Measurement Device (IVI)") |
| Serial | `DHO8A283109007` |
| Firmware | `00.01.05`, build 2026/04/23 18:26:12, hardware revision 12 |
| Verified IDN | `RIGOL TECHNOLOGIES,DHO814,DHO8A283109007,00.01.05` |

## Connectivity status

| Path | Status |
| --- | --- |
| Windows 11, RIGOL VISA/IVI driver + UltraSigma SCPI panel `*IDN?` | VERIFIED by operator before 2026-12-15 |
| WSL2 Ubuntu, usbipd attach + pyvisa-py/pyusb (USBTMC) | VERIFIED 2026-12-15: `*IDN?`, settings, 2 × 10 M-point RAW download |
| LAN (`TCPIP::<host>::INSTR`, VXI-11) | **Preferred/default transport.** VERIFIED 2026-12-15 from WSL by DNS hostname: `*IDN?`, `status`, triggered 1 M-point known-signal captures; 2026-12-18 triggered 2 × 10 M-point boot capture |

Transport is chosen per run; acquisition, export and analysis are shared:

1. `--resource <VISA>` / `RIGOL_RESOURCE`: explicit, used as is.
2. `--transport auto` (default, `RIGOL_TRANSPORT`): LAN if `RIGOL_LAN_HOST`
   is set, falling back to USB; failures are recorded in `transport_failures`.
   Without a host, USB. `--transport lan|usb` forces one (no fallback).
3. USB resource is built from VID:PID and `RIGOL_USB_SERIAL` (default the
   serial above). No BUSID or IP is stored in the repository.

`scripts/rigol/dho814.sh` loads optional untracked `local/dho814.env` (ignored), e.g.:

```sh
RIGOL_LAN_HOST=192.168.1.50
```

Do **not** replace the Windows RIGOL VISA driver with Zadig/WinUSB. While the
scope is attached to WSL, Windows tools (UltraSigma) cannot use it; `detach`
returns it. The ESP32 CP210x (`10c4:ea60`) is a separate device: the helpers
match only `1ab1:044d` and never touch it.

## One-time setup

### USB (fallback / current)

Windows, Administrator PowerShell, once (discover BUSID; it changes, e.g. `4-1` → `5-1`):

```powershell
usbipd list            # find 1ab1:044d
usbipd bind --busid <BUSID>
```

WSL, from the repository root:

```sh
python3 -m venv local/venv-scope
local/venv-scope/bin/pip install -r scripts/rigol/requirements-scope.txt   # pyvisa, pyvisa-py, pyusb
sudo cp scripts/udev/99-rigol-dho814.rules /etc/udev/rules.d/
sudo udevadm control --reload-rules
./scripts/rigol/dho814.sh detach && ./scripts/rigol/dho814.sh attach   # re-enumerate so the rule applies
```

The rule grants `plugdev` (user must be a member) `0660` on the USB node; a
node that existed before the rule stays `root:root 0664` until re-enumerated.
Uses system `libusb-1.0-0`; no NI-VISA, vendor Linux driver or kernel
`usbtmc` (the WSL kernel has none). `local/venv-scope/` is ignored by Git.

### LAN (preferred, when connected)

Connect the scope's LAN port to the bench network, set DHCP or a static IP in
Utility → IO → LAN on the instrument, note the IP, then:

```sh
echo 'RIGOL_LAN_HOST=<scope-ip>' > local/dho814.env
./scripts/rigol/dho814.sh idn --transport lan
```

VXI-11 (`TCPIP::<ip>::INSTR`) needs no extra packages. Large records may be
faster over USB; use `--transport usb` for those. Record LAN as verified
here only after a real capture over it.

## Commands

All from the repository root in WSL. Close UltraSigma before attaching.

```sh
./scripts/rigol/dho814.sh attach            # usbipd attach of 1ab1:044d only (exit 18 = needs admin bind)
./scripts/rigol/dho814.sh idn               # *IDN? and model check (exit 0 READY, 11 NOT CONNECTED)
./scripts/rigol/dho814.sh status --json     # IDN + acquisition/timebase/trigger/channel settings + error queue
./scripts/rigol/dho814.sh measure --json    # read-only: settings + :MEASure:ITEM? VMAX/VMIN/VAVG/VPP/FREQ of shown channels
./scripts/rigol/dho814.sh capture ...       # configure, single shot, download, save, analyse
./scripts/rigol/dho814.sh analyze <dir>     # re-run analysis on saved DHO814 or PicoScope evidence
./scripts/rigol/dho814.sh detach            # return the scope to Windows
```

`measure` sends queries only; it configures, arms and stops nothing. A
`9.9E37` answer is recorded as `null`. Whether a `:MEASure:ITEM?` query adds
the item to the scope's on-screen list on firmware 00.01.05 is not yet seen:
watch the screen on its first run. Not yet run on the real scope (it was not
connected on 2026-12-25); tested against a fake scope.

### Bench Wiring

Captures reach Bench Wiring as measurement records through `import-capture.mjs`
or the capture picker, the same store the P 4390 series use; `GET
/api/instruments` lists the DHO814 as an `import` instrument. A live feed like
the multimeter's is not built: it would need a second bridge inside WSL (the
scope is read with pyvisa there) for readings the scope is not used for, since
its job is transients that a capture records. `measure` covers a quick
read-only look.

Exit codes follow the PicoScope tooling: 0 OK, 11 not connected, 16 multiple
devices, 18 not shared (needs bind), 20 venv missing, 21 failure, 22 capture
timeout (no waveform), 23 invalid capture.

### What `capture` does

1. `*IDN?`; refuses any model other than `--expect-model` (DHO814).
2. Clears `:SYSTem:ERRor?`, `:STOP`, `:TIMebase:ROLL 0`, then configures DC
   coupling, probe ratio, V/div, offset, bandwidth limit, timebase scale and
   offset, `:ACQuire:MDEPth`, `:ACQuire:TYPE`, edge trigger source/slope/level
   and sweep (NORMal when triggered: no auto-trigger). Any SCPI error aborts.
3. Records settings read back from the instrument.
4. `:SINGle`; requires the trigger status to leave `STOP` before printing
   `ARMED` (a stale record can never be read as the capture). Untriggered runs
   then `:TFORce`. Polls `:TRIGger:STATus?` until `STOP` within `--timeout-s`,
   else `:STOP` and exit 22 without a waveform. Then `*OPC?`.
5. Per channel: `:WAVeform:MODE RAW` (full acquisition memory, not the screen
   record), `FORMat WORD`, preamble, then `STARt/STOP` + `:WAVeform:DATA?` in
   `--chunk` (1 M) blocks over the whole `:ACQuire:MDEPth?` record. A short
   block is an error; a briefly empty first block is retried for ≤10 s.
6. Scales with the preamble: `volts = (raw − yorigin − yreference) × yincrement`,
   `t = xorigin + i × xincrement` (seconds relative to the trigger).
7. Compares decoded on-screen min/max with the scope's own
   `:MEASure:ITEM? VMAX/VMIN` of the same stopped record. Disagreement,
   on-screen-range clipping or SCPI errors make the capture INVALID (exit 23).
   An invalid scope measurement (`9.9E37`) is recorded as `ok: null`, never pass.

### Verified firmware 00.01.05 behaviour

- Roll mode is on by default at slow timebases (e.g. 100 ms/div) and prevents
  single triggering; `:TIMebase:ROLL OFF` is rejected (`-120 Invalid number`),
  `:TIMebase:ROLL 0` works.
- The preamble `points` field mirrors `:WAVeform:POINts` (100000), not the
  record; the record length is `:ACQuire:MDEPth?`.
- RAW memory is centred on the screen and longer than it: 10 M points at
  100 ms/div is 6.25 MSa/s (160 ns), 1.6 s, versus a 1 s screen. Coverage is
  taken from the preamble (`first_sample_time_s`, `sample_span_s`).
- `:ACQuire:SRATe?` read while stopped before arming may show a stale rate;
  the preamble `xincrement` of the captured record is authoritative.
- Just after `STOP`, the first `:WAVeform:DATA?` can return 0 points once.
- With four channels on, a RAW read right after a change of settings returned CH1 data as CH3 and CH2 as CH4
  (2026-12-22). The scale check marked these records INVALID. The CLI now switches unused channels off, waits
  1 s and reads the screen record first: 5 of 5 correct, 1 M points per channel. Use 1 M with four
  channels, 10 M failed. Never use a record marked INVALID.
  Evidence: `channel-map-01/`.

The official DHO800/DHO900 programming guide could not be downloaded from the
vendor (download host unresolvable on 2026-12-15); the behaviour above is from
the instrument. Store the PDF under `docs/vendor/` when obtained.

### Evidence format

`local/evidence/dho814/<UTC>-<id>/` (ignored), or a new `--output` directory:

| File | Content |
| --- | --- |
| `request.json` | Parsed CLI arguments |
| `metadata.json` | PicoScope-compatible `captures[]` (`sample_count`, `sample_interval_s`, `analysis`, `raw_csv`, `valid`, ...), plus `idn`, `transport`, `resource`, `settings_before/after`, per-channel `preamble`, `scale_check`, coverage |
| `capture-0001-CHn.u16le` | Lossless raw WORD samples (little-endian uint16) |
| `capture-0001-CHn.csv` | `sample_index,offset_s,nominal_trigger_offset_s,adc,probe_tip_v` (auto when ≤ 2 M points; `--csv always/never`) |
| `armed.txt` | Host UTC when armed (not a per-sample timestamp) |

Analysis is a direct port of `MathUtil.Analyze` from the PicoScope backend:
regions above `--pulse-v`, with left/right censoring at record boundaries.
`analyze` reproduced the stored PicoScope analysis exactly on saved LOW and
1 kHz known-signal evidence (pulse counts and all widths).

## GPIO5 boot/reset workflow

Pump, MOSFET driver and other actuator loads stay **disconnected**. Do not
change firmware or the external 10 kΩ GPIO5 pull-down.

Grounding: DHO814 BNC shells are tied to protective earth. The ESP32 powered
from the same PC over USB already shares that reference. Put **all** ground
clips on the ESP32 board GND only. Never clip probe grounds to different
isolated supplies; with an isolated supply, the clip earths that domain.

Wiring with the board unpowered (both probes switched ×10; the CLI sets ×10):

```text
CH1 tip → GPIO5        CH1 ground → board GND (next to GPIO5)
CH2 tip → 3V3 rail     CH2 ground → board GND
```

### Profile `gpio5-boot` (power-up / reset window)

```sh
./scripts/rigol/dho814.sh capture --profile gpio5-boot --json
```

CH1 GPIO5 + CH2 3V3, 1 V/div, screen −2..6 V, DC, ×10, 10 M points per
channel. Trigger CH2 rising at 1.5 V (the supply ramp). Screen 100 ms/div with
0.1 s pre-trigger; the RAW record then covers about **−0.4 s … +1.2 s at
160 ns** (verify `first_sample_time_s`/`sample_interval_s` per capture). After
`ARMED` (timeout ≥ 60 s), apply board power. For a reset capture, move CH2 to
EN (CHIP_PU) and keep the rising trigger. About 40 MB, ≈8 s to download.

Coverage is only the saved record; anything before its first sample or after
its end is unmeasured. Use `--mdepth 25M`, `--time-per-div`, `--pre-s` to
extend. A 160 ns interval resolves pulses of tens of µs with hundreds of
samples; it cannot exclude pulses shorter than a few samples.

### EN/reset capture (no usable edge)

An EN reset leaves 3V3 up, so the CH2 supply trigger never fires. Arm with a
CH2 overvoltage trigger and a timed force, then reset at a known time:

```sh
./scripts/rigol/dho814.sh capture --channels 1,2 --time-per-div 0.2 --pre-s 0.5 --mdepth 10M \
  --trigger rising --trigger-source 2 --trigger-v 3.6 --force-after-s 2.0 --timeout-s 60 --json
```

The record (10 M points, 400 ns, −1.5…+2.5 s around the force) is taken
around the forced instant unless CH2 crosses 3.6 V first (`triggered: true`,
`forced_utc: null`). Do the reset about 1 s after `ARMED`, by pulsing RTS on
the CP210x auto-reset circuit (EN low 100 ms with DTR deasserted) from a port
opened beforehand: opening the port itself resets the board. Do not use
`espflash monitor` as the reset: it enters download mode, uploads its stub and
resets again at an uncontrolled time. Note that EN reset is not a power cycle.

### Profile `gpio5-glitch` (any HIGH excursion)

```sh
./scripts/rigol/dho814.sh capture --profile gpio5-glitch --pulse-v 0.8 --timeout-s 120 --json
```

Triggers on CH1 rising through the threshold; arm, then run the power/reset
sequence. A timeout (exit 22) means no edge crossed the trigger level while
armed. It is supporting evidence, not a waveform, and says nothing about
sub-threshold activity or periods when not armed.

**Threshold chatter:** the analysis (ported unchanged from PicoScope) has no
hysteresis. At ns-scale sampling, noise on an edge passing slowly through the
threshold produces extra regions of one to a few samples (seen as 6.4-25.6 ns
"pulses" on the compensation square wave at 6.4 ns/sample). Inspect short
regions at edges before calling them glitches. For GPIO5, a level that sits
near the threshold is itself a finding.

Claims must state the actual sample interval, bandwidth limit, probe/ground
arrangement and coverage window. Do not claim GPIO5 startup safety until
physical captures support it, with the required HIL counts.

## 3V3 startup overshoot: KNOWN ISSUE - RISK ACCEPTED (PROTOTYPE)

**Decision by the project owner, 2026-12-20.** Every captured USB power-up took 3V3 to
3.77-4.06 V, above the ESP32-C3 absolute maximum of 3.6 V: two boards, two cable lengths,
a PC and a power bank. Both boards still work. For the prototype this risk, including a
damaged or shortened-life board, is accepted.

- This is a deliberate acceptance, not evidence that the peaks are harmless.
- No further measurements or fixes during prototype development. It blocks no prototype
  work and needs no approval per power-up. It is not repeated in unrelated reports.
- Revisit on hardware failure, unexplained instability, or when production hardware design
  starts. This acceptance does not cover production hardware.
- Pump safety is unaffected: the fail-safe checks for GPIO5, the DFR0523, its supply and the
  stop are still required before motor power.

The findings below are kept as the record behind the decision.

Measured on ESP32-C3-DevKitM-1 board #1 at USB hot plug (2 of 2 cold plug-ins):
3V3 peaks at **4.03 V** and **3.93 V**, ≥ 3.6 V for 141-156 µs, ≥ 3.4 V for
286-608 µs, back to 3.30 V after ≈ 0.9 ms (cause: see the corrected
interpretation in the verification record below). This exceeds the ESP32-C3 3.6 V
supply limit. An EN reset only avoids the
event, and a switched USB hub port may reproduce the same input step.

Board #2 does the same (1 cold plug-in, 2026-12-18 22:22 UTC, same wiring and
settings): 3V3 peaks at **3.93 V**, ≥ 3.6 V for 57 µs, ≥ 3.4 V for 573 µs, back
to 3.30 V after ≈ 0.9 ms; 5V settles at 4.81 V. So it is not specific to
board #1. Evidence: `local/evidence/dho814/board2-cold-plug-5v-3v3-01/`.

Swapping to board #2 is ruled out as a fix (above).

**A 470 µF capacitor on 3V3 is not recommended** (withdrawn 2026-12-19). The
[SGM2212 datasheet](https://www.endrich.com/Datenbl%C3%A4tter/Aktive%20Komponenten/1690103353.pdf)
(Rev. A.2) recommends 1-10 µF effective output capacitance for stability; the
[board schematic](https://dl.espressif.com/dl/schematics/SCH_ESP32-C3-DEVKITM-1_V1_20200915A.pdf)
already has 3 × 10 µF nominal on 3V3. 470 µF would also hold the regulator in
current limit (1.1 A typical, 0.36 A into a short) for roughly 1.4-4.3 ms.

**A longer USB cable chain does not fix it** (2026-12-19, board #1, 3 m: 2 m cable
plus 1 m extension, PC front-panel USB 3.0 port, one cold plug-in, same scope
settings): 3V3 peaks at **4.06 V**, ≥ 3.6 V for 172 µs, ≥ 3.4 V for 629 µs, and is
back at 3.30 V after ≈ 0.9 ms. 5V rings to 6.45 V, sags to ≈ 3.7 V while 3V3
charges, then falls from ≈ 5.3 V to 5.0 V within the record; 4.69 V measured with
the board running. Cable and port changed together, so their effects are not
separated. Evidence: `local/evidence/dho814/board1-3m-cold-plug-01/`.

**With the DFR0845 and SEN0601 connected** (2026-12-20 14:38 UTC, board #1, one cold
plug-in, 160 ns/sample): 3V3 peaks at **3.77 V**, ≥ 3.6 V for 70 µs, ≥ 3.4 V for
386 µs, and is at 3.31 V after 2 ms. Lower than every earlier capture, but still above
3.6 V. One capture; 5V was not probed. Later single-sample
excursions (2.59-3.93 V) fall exactly on GPIO5 edges and look like probe coupling; that
was not checked separately. Evidence: `local/evidence/dho814/board1-dfr0845-gpio5-cold-plug-01/`.

**A USB power bank does not fix it** (2026-12-20 15:43 UTC, INIU 45 W, USB-A output,
board #1, same 2 m cable, DFR0845 and SEN0601 connected, one cold start, 160 ns/sample):

| Source, same load and cable | 3V3 peak | 1 µs mean | ≥ 3.6 V | ≥ 3.4 V | 5V peak |
| --- | --- | --- | --- | --- | --- |
| PC, 14:38 UTC | 3.77 V | 3.76 V | 70 µs | 386 µs | not probed |
| Power bank, 15:43 UTC | 3.79 V | 3.71 V | 29 µs | 346 µs | 5.07 V |

One capture each, so the shorter time is not shown to be repeatable. The power bank first
holds 5V at 0.7-1.0 V for about 11 ms, then ramps to 3.9 V in about 60 µs. 5V dips to
3.9-4.0 V several times in the first 1.5 ms, and both 3V3 peaks come after 1 ms, not at the
first rise. The DFR0845 supply is the likely load, which was not checked. After 2 ms 3V3
is 3.28 V and 5V 4.6-4.7 V. Evidence: `board1-powerbank-cold-plug-02/`.

An earlier attempt, `board1-powerbank-cold-plug-01/`, is INVALID: it triggered on a 240 ns
burst, identical on both channels, before power came on. For a floating source use the
1.6 s window (`--time-per-div 0.1 --pre-s 0.1 --mdepth 10M`).

## GPIO5 pump signal, no pump connected

Board #1, firmware `a18466586`, R1 10 kΩ pull-down, CH1 on h35, 2026-12-20:

| Event | GPIO5 |
| --- | --- |
| Cold USB plug-in | at most 0.16 V until the first pulse at 0.627 s; nothing above 0.2 V |
| EN reset | at most 0.08 V for 725 ms, then pulses again |
| Running, pump disabled | 1499 µs every 20.0 ms, about 3.4 V: the stop pulse |

One capture each. The reset fell between two pulses. Not covered: a watchdog reset, the 600 µs forward pulse, or what the DFR0523
does during 0.7 s without pulses. Evidence: `board1-dfr0845-gpio5-cold-plug-01/`,
`board1-gpio5-en-reset-01/`.

**With two firmware slots and our own bootloader** (2026-12-22, board #1, firmware
`e23b9089c0b6.dirty`, same probes, LAN, 400 ns/sample, 25 EN resets fully recorded):

| | Before, 1 reset | Two slots, 25 resets |
| --- | --- | --- |
| GPIO5 from the reset to the first pulse | at most 0.08 V | at most 0.09 V, never 0.4 V |
| Time without pulses | 725 ms | 760-778 ms, depends on the phase of the reset |
| Pulses after the start | 1499 µs | 1499 µs |
| Reset inside a pulse | not covered | **5 of 5 cut the pulse: 531, 532, 864, 887, 1339 µs** |

- The new bootloader adds no pulse. The application starts about 38 ms later by the boot log.
- **A cut pulse has the shape of a forward command** (500-1400 µs). The reset itself causes
  it, not the bootloader. A reset at a random moment hits a pulse in about 7.5 % of cases.
- What the DFR0523 does after one such pulse and 0.76 s of silence is not documented. If it
  keeps the last command, the pump runs until the first stop pulse, about 1 ml, or without
  end if the Node does not start again. This must be measured before motor power
  ([M11-001](../issues/M11/001-implement-pump-driver-adapter.md)).

Not covered: power loss, watchdog and software resets, and pulses shorter than about 1 µs.
Evidence: `two-slots-gpio5-01/`.

**Firmware `89f926c`, flashed from Windows** (2026-12-23, board #1, same probes, LAN,
400 ns/sample, 3 EN resets, all between pulses): stop pulses 1499 µs every 20 ms, high
level 3.29 V (median); from the reset to the first pulse GPIO5 at most 0.08 V for
765-779 ms. Short peaks up to 4.3 V on pulse edges were not examined. Cold power-up and a
reset inside a pulse not covered. Evidence: `windows-89f926c-gpio5-01/`.

## Verification record

2026-12-15, WSL2 Ubuntu, USB transport, scope firmware 00.01.05:

| Check | Result | Evidence (`local/evidence/dho814/`) |
| --- | --- | --- |
| WSL USB access | usbipd BUSID 5-1 attached; node `root:plugdev 0660` after re-enumeration | - |
| `*IDN?` from WSL | `RIGOL TECHNOLOGIES,DHO814,DHO8A283109007,00.01.05` | - |
| Settings readback | all queries accepted, error queue empty | - |
| LAN preferred + fallback | unreachable TEST-NET host failed in ~5 s, fell back to USB, recorded | - |
| Untriggered RAW capture CH1 | 100 k points, 80 ns, −1.5…+6.5 ms | `smoke-untriggered-03/` |
| Boot-profile memory config (forced trigger, CH1+CH2) | 2 × 10,000,000 points, 160 ns, −0.3…+1.3 s, ~12 s total | `dryrun-boot-config-03/` |
| Voltage scaling | decoded on-screen extremes = scope `:MEASure` VMAX/VMIN (0.054265 vs 0.054267 V; −0.069998 vs −0.0700 V) | `dryrun-boot-config-03/` |
| Saved-capture re-analysis | identical extremes/pulse counts from raw files | `dryrun-boot-config-03/` |

Rows above: probe inputs not connected to a defined signal (noise ≈ ±70 mV at ×10).

Known-signal check, 2026-12-15, **LAN** (`rigol.fritz.box`): CH1 RIGOL passive
probe at ×10 on the front-panel compensation output, ground clip on its
adjacent GND terminal. Nothing connected to the ESP32.

| Check | Result | Evidence (`local/evidence/dho814/`) |
| --- | --- | --- |
| Amplitude (untriggered, 100 k pts, 80 ns) | plateaus −0.020 / 3.002 V (3.022 V); decoded on-screen max/min 3.0841/−0.1024 V vs scope 3.0815/−0.0971 V (PASS) | `known-signal-amplitude-01/` |
| Threshold chosen from data | 50 % of measured amplitude: trigger and pulse threshold **1.49 V** | - |
| Rising trigger, 1 M pts, 6.4 ns, −1.2…+5.2 ms | triggered; samples cross 1.49 V upward at the trigger index; a pulse starts at t = 0 | `known-signal-rising-01/` |
| Falling trigger, same settings | triggered; samples cross downward at the trigger index | `known-signal-falling-01/` |
| Pulse widths / period | 6 complete pulses per capture, 499.955-500.019 µs, starts every 1.000 ms; scope `:MEASure` PWIDth 500.02 µs, NWIDth 499.98 µs, 1.0000 kHz | both |
| Voltage scaling | scale check PASS on both; scope VTOP/VBASe 2.990/−0.031 V vs decoded plateaus 3.002/−0.020 V | both |
| Saved analysis | `analyze` reproduced extremes and all 14 regions (identical sample boundaries); CSV written | both |
| Chatter | 8 extra 6.4-25.6 ns regions at edges per capture (see threshold chatter above) | both |

Scope `:MEASure` widths returned `9.9E37` (not ready) when queried immediately
after the first capture; the second query returned values. The tool records
such results as `ok: null`, never as a pass.

First GPIO5 boot capture, 2026-12-18, **LAN**, profile `gpio5-boot`
(`--timeout-s 300`). ESP32-C3 powered by plugging the PC USB cable in after
`ARMED`; pump/MOSFET disconnected; external 10 kΩ GPIO5 pull-down fitted;
pre-power P4390 checks passed (GPIO5-GND ≈ 10 kΩ, both probe grounds
continuous to GND, 3V3 not shorted). CH1 GPIO5, CH2 3V3, both ×10, grounds on
board GND, BW limit OFF. Firmware image on the board was not recorded.

| Check | Result | Evidence (`local/evidence/dho814/gpio5-boot-01/`) |
| --- | --- | --- |
| LAN 10 M-point download | 2 × 10,000,000 points, 160 ns, −0.4…+1.2 s (t = 0 at CH2 1.5 V); ~4.7 s per channel | `metadata.json`, raw `.u16le` |
| 3V3 ramp (CH2) | leaves 0 V at −0.088 ms, 1.5 V at 0, 3.0 V at +0.028 ms; peak 4.03 V at +0.050 ms (hot-plug overshoot/ringing, also includes probe ground-lead pickup); last 160 ms mean 3.281 V (3.18-3.38 V) | `hysteresis-analysis.txt` |
| GPIO5 before 3V3 rise | mean −0.009 V, −0.068…+0.052 V (noise) | same |
| GPIO5 transient | one excursion at the 3V3 ramp start: peak 0.30 V at −0.083 ms, 8.3 µs ≥ 0.15 V, 4.5 µs ≥ 0.25 V; coincides with the supply ramp (coupling/ground bounce; not distinguishable here from a pin effect) | same |
| GPIO5 after 3V3 rise, +0…+1.2 s | mean −0.008 V, max 0.30 V (the above), otherwise ≤ 0.06 V | same |
| HIGH pulses | **none**: 0 regions ≥ 0.8 V (tool analysis) and 0 ≥ 0.5 V with 50 mV hysteresis; no chatter at these thresholds | same |
| Voltage scaling | CH1 scale check PASS (decoded = scope VMAX/VMIN 0.3005/−0.0775 V); CH2 `:MEASure` returned 9.9E37 → `ok: null` | `metadata.json` |

Interpretation: in this single power-up, GPIO5 stayed LOW (≤ 0.30 V) from
0.4 s before to 1.2 s after the 3V3 rise at 160 ns resolution; pulses shorter
than a few samples (≲ 0.5 µs) are not excluded, and behaviour after +1.2 s,
on reset (EN) and on warm reboot was not measured. This is one acceptable
cold-start observation, not the HIL-count proof of GPIO5 startup safety.

EN reset capture, 2026-12-18, **LAN**, same wiring, board on USB power.
Firmware from the boot log: `esp32_node`, board profile devkitm1, app
compiled Oct 14 2026 22:10:07, ELF SHA256 `091d3744d…`; log shows
`pump de-energised first` at 585 ms. Reset by RTS→EN pulse (host-timed,
±~20 ms): EN low −0.987…−0.886 s relative to the forced trigger.

| Check | Result | Evidence (`local/evidence/dho814/gpio5-en-reset-03/`) |
| --- | --- | --- |
| Record | 2 × 10,000,000 points, 400 ns, −1.5…+2.5 s; CH2 3.6 V trigger did not fire, forced at +2.0 s after ARMED | `metadata.json` |
| Reset inside record | ROM log `rst:0x1 (POWERON)`, app boot to console ready; CH1 blip −0.15/+0.07 V at −893 ms = EN release | `serial-boot.log`, `hysteresis-analysis.txt` |
| GPIO5 | −0.075…+0.069 V throughout (before, during EN low, boot, app); 0 regions ≥ 0.15/0.25/0.5/0.8 V with 50 mV hysteresis | `hysteresis-analysis.txt` |
| 3V3 | 3.17-3.42 V everywhere, mean 3.285 V; no change at reset; **4.03 V not seen** | same |
| CH2 scaling | probe ×10, 1 V/div; scope `:MEASure` VAVG 3.2844 V vs decoded 3.2843 V (VMAX/VMIN returned 9.9E37) | - |

The 4.03 V peak of the cold capture is therefore specific to USB hot-plug; an
EN reset cannot exclude it. Ripple of ±0.12 V on 3V3 is present with the board
idle and with Wi-Fi active and includes probe ground-lead pickup. Checking
whether the 4.03 V peak is real needs another cold plug-in with the probe
ground spring at the 3V3 point and BW limit 20M for comparison.

`gpio5-en-reset-01/` (espflash monitor reset, timing not localized) shows the
same levels but cannot place the reset; `-02/` failed before arming (see
below).

**Wedged `:TIMebase:MODE?`:** once after a forced capture the scope stopped
answering `:TIMebase:MODE?` (VISA timeout, `-232 Format err` on each try) while
other queries worked; device clear did not help, `*RST` did. The CLI
reconfigures everything it uses, so `*RST` loses nothing it needs.

Probe compensation check, 2026-12-18, **LAN**: CH2 probe ×10 on the
compensation output (ESP32 unplugged), 0.5 V/div, 1 M points, 6.4 ns, rising
trigger 1.49 V; 6 rising and 6 falling edges averaged per window, deviation from
the 420-490 µs plateau. Compared with the CH1 capture `known-signal-rising-01/`.

| Probe | 10-90 % rise | Peak deviation 10-50 µs | Settled (< 2 mV) | Verdict |
| --- | --- | --- | --- | --- |
| CH2 (`ch2-compensation-02/`) | 3.15 µs | +7.9 mV (+0.26 %) | ~200 µs | correctly compensated (marginally over) |
| CH1 (2026-12-15) | 2.98 µs | +48.5 mV (+1.6 %) | ~300 µs | slightly overcompensated, acceptable |

The ~3 µs edge is the compensation output itself. A +0.26 % probe error cannot
account for the cold-start 3V3 reading (3.6-3.99 V for ~156 µs, +10…+22 %), so
compensation does not explain it; it does not prove a real regulator overshoot
either. `ch2-compensation-01-failed-mode-query/` and `-01/` (−200 errors,
marked INVALID by the CLI) are kept as failed attempts.

The CLI no longer reads `:TIMebase:MODE?` back (it still writes `MAIN`); the
wedged query recurred after a normal capture, and `*RST` cleared it again.

Cold plug-in, 5V and 3V3 together, 2026-12-18, **LAN**: CH1 ×10 on 5V
(J1.13 via jumper at a56), CH2 ×10 on 3V3 (J1.2 via a45), both grounds on the
board GND post, 1 V/div, 1 M points, 1.6 ns, −650…+950 µs, trigger CH2
rising 1.5 V, ESP32 USB plugged in by hand after `ARMED`. Scale check PASS on
both channels (scope VMAX 5.6852/3.9295 V vs decoded 5.6859/3.9310 V).

| t (µs) | −85 | −80 | −50 | 0 | +27 | +43 | +50 | +100 | +200 | +400 | +940 |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| 5V (V) | 2.38 | 5.52 | 4.48 | 4.00 | 3.95 | 4.53 | 4.92 | 4.84 | 4.82 | 4.80 | 4.80 |
| 3V3 (V) | 0.30 | 0.20 | 0.30 | 1.47 | 2.99 | **3.88** | 3.78 | 3.65 | 3.58 | 3.49 | 3.30 |

- 5V: hot-plug ring to 5.69 V peak (≥ 5.0 V for 20 µs in total, at −80 µs, while 3V3
  is still ≈ 0.2 V), then a sag to ≈ 4.0 V while capacitors charge, settling at 4.80 V.
- 3V3: rises while 5V sags (regulator in dropout), overshoots to **3.93 V peak**
  at +43 µs when 5V recovers from 4.0 to 4.9 V, then decays only slowly:
  ≥ 3.6 V for 141 µs, ≥ 3.4 V for 608 µs, back to 3.30 V after ≈ 0.9 ms.
- Interpretation (corrected 2026-12-19): the regulator charges the 3V3 capacitors
  near its current limit and stops late. On board #1 3V3 crosses 3.3 V at +31 µs
  with 5V still ≈ 4.0 V and peaks 12 µs later (board #2: +42 µs, 15 µs later).
  5V recovers because that charging stops; its recovery is not the cause. The
  datasheet lists no soft-start. The regulator does not pull 3V3 back down, so the
  load discharges it slowly. Probe compensation (CH2 +0.26 %), scale checks and
  the slow µs-ms time scale rule out the known probe artifacts; it repeated on
  both cold plug-ins (4.03 V, 3.93 V). It exceeds the ESP32-C3 3.6 V supply
  limit briefly on every hot plug of this board.

Evidence: `cold-plug-5v-3v3-02/` (`plug-analysis.txt`). `-01-false-trigger-comp-signal/`
triggered on the compensation signal (CH2 not yet moved back); not a plug-in.

Not measured, and not planned for the prototype: the cable left in with the supply
switched, repeated power-ups.
