# PeakTech P 4390 multimeter: automated readings

The bench multimeter (TEST-02 in the [inventory](inventory.md)) is read by
`tools/bench-dmm`, a small Rust tool, and shown live in Bench Wiring. This page
covers the PeakTech **P 4390**. The P 4390A is a different meter with a
different protocol.

## Access from Windows and WSL2

The meter's USB cable is a CP2102 bridge, USB `10c4:ea60`, the same VID:PID
as the CP2102N on the ESP32-C3 boards. The simplest reliable access is
**native Windows**: read the cable's COM port directly. Do not attach it
to WSL with usbipd. Bench Wiring in WSL Docker receives the readings over
HTTP on `localhost:8765`.

- The meter sends only in USB mode: hold REL/USB about 2 s until "USB" shows
  on the LCD (again 2 s to leave it). A short press toggles REL instead.
  Every frame carries this as the USB flag (manual 09/2021, English part p. 58).
- DTR must be high: it powers the receiver in the cable. With DTR low the
  meter sends nothing (checked 2026-12-25). RTS has no effect.
- The tool never opens a port because of its VID:PID alone. By default it
  opens only CP210x ports whose USB serial is `0001` (the cable's generic
  serial; the boards' CP2102N carry unique ones). It then accepts the port
  only after two consecutive valid frames with the USB flag. Any other port
  is opened only when named with `--port COMx`, because opening a port
  toggles DTR/RTS and can reset an ESP32.
- An ESP32 attached to WSL does not appear in Windows, so it cannot be opened
  by mistake. A port already open in another program cannot be opened twice.
- The ESP32 scripts (`esp-status`, `esp-wsl-attach/detach`, `esp-flash`) used to
  take any `10c4:ea60` bridge for the board; on 2026-12-25 `esp-status.ps1`
  opened the meter's port and reported `BOARD NOT RESPONDING`. Since then they
  count a bridge as an ESP32 only by its CP2102N USB descriptor, or by a USB
  serial listed in `ESP_USB_SERIAL` (environment or the untracked
  `local/esp.env`, comma-separated). The meter cable (serial `0001`, plain
  CP2102) is excluded by name and reported under `ignored_bridges`. With two
  boards plugged in they refuse to guess until `ESP_USB_SERIAL` names one. The
  rule lives in `scripts/firmware/esp-wsl-common.ps1` (Windows) and `scripts/firmware/esp-usb.sh`
  (Linux); `esp-flash.py` uses those. Tests: `scripts/tests/test-esp-bridge-role.ps1`,
  `scripts/tests/test-esp-usb.sh`.

## Protocol

Source: PeakTech "Communication Protocols", 2017-12-27, page 16 (P 4390). The
PDF link from the task now returns 404; the text came from a search index.
sigrok lists the meter as "planned" and describes no protocol.

4800 baud, 8N1, unidirectional, about two frames a second. Ten bytes, no
checksum:

| Byte | Content |
| --- | --- |
| 0, 1 | Header `A5 A5` |
| 2 | High nibble: digit 0 high nibble. Bit 3 AC, bit 2 DC, bit 1 AUTO, bit 0 USB |
| 3 | High nibble: digit 1 high. Low nibble: digit 0 low |
| 4 | High nibble: digit 2 high. Low nibble: digit 1 low |
| 5 | High nibble: digit 3 high. Low nibble: digit 2 low |
| 6 | Bit 7 n, bit 6 Ω, bit 5 REL, bit 4 HOLD. Low nibble: digit 3 low |
| 7 | Bit 7 m, bit 6 %, bit 5 M, bit 4 continuity, bit 3 µ, bit 2 F, bit 1 k, bit 0 diode |
| 8 | Bit 7 °F, bit 6 °C, bit 3 A, bit 2 V, bit 1 Hz, bit 0 low battery |
| 9 | Bit 2 MIN, bit 1 MAX |

Digit bits: 0 upper right, 1 middle, 2 lower right, 3 bottom, 4 top, 5 upper
left, 6 lower left. Bit 7 of digit 0 is the minus sign. Bit 7 of digits 1-3 is
the decimal point to the left of that digit; a 6000-count display needs a
point after the first digit, so no other reading fits.

| Glyph | blank | 0 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | L |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Code | 00 | 7D | 05 | 5B | 1F | 27 | 3E | 7E | 15 | 7F | 3F | 68 |

The meter sends no range code. The tool derives it from the decimal point and
prefix (`6.000 V`, `600.0 mV`) and calls it `derived_range` everywhere (JSON,
CSV, the panel's "range ... (derived)"), so it is never mistaken for data the
meter sent. Overload is shown as `0.L` and
decoded as state `OL`, with no number and no range.

### Display symbols and frame bits

LCD legend of the manual (09/2021, English part p. 61) next to the bit that
reports it. SELECT steps through resistance, diode and continuity in the
•))) ▷│ position; continuity sounds below 20 Ω and still shows the value
(p. 72).

| LCD symbol | Meaning | Frame bit |
| --- | --- | --- |
| battery | battery low | byte 8 bit 0 |
| MAX / MIN | max / min reading shown | byte 9 bit 1 / bit 2 |
| H | Data Hold | byte 6 bit 4 |
| •))) | continuity selected | byte 7 bit 4 |
| ▷│ | diode test selected | byte 7 bit 0 |
| Δ | relative mode (REL) | byte 6 bit 5 |
| AUTO | autorange | byte 2 bit 1 |
| TRMS | true RMS | not in the frame |
| USB | USB communication on | byte 2 bit 0 |
| DC / AC | DC / AC | byte 2 bit 2 / bit 3 |
| − | negative sign | bit 7 of digit 0 |
| bar graph | analogue bar | not in the frame |

### Validation

A frame is a reading only if every check passes. Anything else is reported as
invalid with its reason, never as a value:

- ten bytes, header `A5 A5`;
- every digit is a known glyph; at most one decimal point; no blank inside
  the number; `L` only in the overload pattern; no negative overload;
- exactly one unit and at most one prefix;
- not AC and DC together, AC/DC only with V or A, V and A only with AC or DC
  (except diode), continuity only with Ω, diode only with V, not both, not
  MIN and MAX together.

HOLD, REL, MIN, MAX and low battery are decoded and make a reading or series
unusable as evidence. A reading older than 3 s is stale: Bench Wiring shows
it as "last value, not current" and never as current.

### Verification status

| Item | Status |
| --- | --- |
| Port, 4800 8N1, DTR high, 10-byte frames, `A5 A5` | Verified 2026-12-25 |
| Diode, leads open: `A5 A5 01 F0 6D 08 00 01 04 00` = OL, diode, V, USB | Owner's photo 2026-12-25: ▷│, V, USB, ".0L", no AUTO |
| Continuity, leads open: `A5 A5 01 70 6D 88 40 10 00 00` = OL, continuity, Ω, USB | Owner's photo 2026-12-25: Ω, •))), USB, "0L.", no AUTO |
| Decimal point bit of digits 1-3 = point to the left of that digit | Photos: ".0L" with the bit on digit 1, "0L." with the bit on digit 3 |
| Continuity, tips together: 0.9-1.2 Ω, values jump with contact pressure | Owner heard the tone and saw the jumping digits (2026-12-25) |
| Resistance, 10 kΩ resistor: 9.75-9.78 kΩ, AUTO, derived range 60.00 kΩ | Owner read 9.76 (2026-12-25) |
| DC voltage, AA cell: +1.246 V and -1.246 V reversed, AUTO, DC | Owner read 1.24 and -1.24 (2026-12-25) |
| Transient frames while switching function (blank display) | Refused as invalid, never a reading |
| Current, AC, capacitance, frequency, temperature, HOLD/REL/MIN/MAX, low battery | Decoded from the document, not yet seen in real frames |

Real frames are kept in `tools/bench-dmm/tests/frames.txt` and tested
against what the display showed.

## Commands

Run from the repository root in Git Bash or PowerShell on Windows. `--json`
gives machine-readable output.

```sh
cargo build -p bench-dmm
./target/debug/bench-dmm ports              # list ports, open none
./target/debug/bench-dmm probe              # exit 0 READY, 11 NOT CONNECTED, 22 NO DATA
./target/debug/bench-dmm read --json        # one fresh reading
./target/debug/bench-dmm watch --seconds 60 # decoded readings as they change
./target/debug/bench-dmm raw --seconds 30   # changed raw frames
./target/debug/bench-dmm record --seconds 10 --label b1-globtek \
  --from "dc595:+" --to "dc595:-" --criterion "5.6 V to 6.0 V" --step m11-pump-first-dose:4
./target/debug/bench-dmm report local/evidence/p4390/<UTC>-b1-globtek
./target/debug/bench-dmm bridge             # feed Bench Wiring, reconnects by itself
```

Only one bench-dmm process may own the meter: every command that opens the
port takes a per-user lock (`%LOCALAPPDATA%\rhizo\bench-dmm.lock`). A second
one exits at once with 17 `BUSY` instead of fighting for the port. While the
bridge runs, record through the Bench Wiring API below.

### Running the bridge with the bench

```sh
python scripts/bench/bench-dmm.py start    # release build, copy to local/bin, start; no-op if it runs
python scripts/bench/bench-dmm.py status   # process, lock, Bench Wiring state (exit 3 if not running)
python scripts/bench/bench-dmm.py stop     # ends only the process it started, tells Bench Wiring
```

`python scripts/bench/bench-deploy.py check` prints the bridge line;
`bench-deploy.py deploy` starts it when the meter cable is plugged in
(`--no-dmm` to skip). The bridge runs from `local/bin/bench-dmm.exe`, so
building the working tree never meets a locked executable. Its log is
`local/logs/bench-dmm-bridge.log` (one line per changed frame). Every post
to Bench Wiring is a heartbeat; after 10 s without one the meter shows
`disconnected`, "bench-dmm bridge is not running".

`record` writes a new `local/evidence/p4390/<UTC>-<label>/` (ignored by Git;
an existing folder is never written into, a second run in the same second
gets `-2`): `metadata.json` (instrument, interface, times, points as given,
step, criterion, `status` complete or interrupted with its `end`, statistics,
`evidence_ok` and its problems) and `readings.csv` (one
row per frame: UTC time, raw hex, decode result, flags). Its verdict is always
"not evaluated". `report` prints a Markdown table with the first raw frames
for a hardware page or issue. A person compares it with the criterion and
the confirmed setup.

## Bench Wiring API

Served by Bench Wiring on `http://localhost:8765` while `bench-dmm bridge` runs:

| Request | Result |
| --- | --- |
| `GET /api/instruments` | Instruments behind one interface: P 4390 (`live`, with bridge state), DHO814 (`import` of capture folders) |
| `GET /api/instruments/p4390/current` | `state` live/stale/disconnected, `reading`, `lastReading`, `qualifiers`, `usable`, `unpoweredOnly`, `bridge` {running, pid, version} |
| `GET /api/instruments/p4390/history?seconds=60` | Frames of the last minute (up to 10) |
| `POST /api/instruments/p4390/series` | Start a series: `label`, `source {kind,id,revision}`, `step`, `from`, `to`, `power` (bench), `probed` (voltage at the probed contacts: `unpowered`, `powered`, `unknown`), `criterion`, `note` |
| `POST /api/instruments/p4390/series/{id}/stop` | Stop it; returns min/max/avg, counts and problems |
| `GET /api/instruments/p4390/series/{id}` | JSON with all frames; `?format=csv` for CSV |
| `POST /api/instruments/p4390/series/{id}/measurement` | Save as an immutable measurement record of that walkthrough revision and step; once per series (409 after). Save before anyone marks a step of that walkthrough: a mark changes the file revision and the save is then refused (412) |

A saved series carries a value (the average) or the state `overload` only when
it is clean: status `complete`, one function, no invalid frame, no
HOLD/REL/MIN/MAX/low battery, no interruption, and both contacts given.
Otherwise it is saved with its statistics, status and raw frames and no value.
OL is counted as overload, never as a number; different functions in one
series give no min/max/avg. Saving is never a verdict.

`power` is the bench, which may stay on (board #1 on USB). `probed` is what
the person checked at the probed contacts. Bench Wiring starts a resistance,
continuity, diode or capacitance series only with `probed: "unpowered"`, and
marks a series that switched to such a function without it as not usable.

Series are kept as `docs/wiring/measurements/series/<id>.json` plus one line
per frame in `<id>.frames.jsonl` (ignored by Git, on the Bench Wiring volume).
After a restart a series that was recording comes back `interrupted` with its
frames; saved records and series stay available.

The UI shows a compact panel above "Measured results" with the value, function,
range, connection state, flags and the last minute as a line chart. It can
record a series bound to the open walkthrough step. The drawing suggests the
contacts; they are sent only after the person ticks "I confirm the leads are
on these contacts".

## Safety rules

- Measuring points, the float position and every physical action are confirmed
  by the person at the bench, never inferred from a reading.
- No resistance, continuity or diode test on a powered circuit.
- About two readings a second: never use the meter for pulses, boot transients
  or reset behaviour. Use the [DHO814](rigol-dho814.md).
- A reading in HOLD or REL, a stale reading or a series with problems does
  not confirm a safety-critical check. Neither does a clean series alone: a
  check passes only after the person confirms the physical setup and compares
  the series with the criterion.
- The tool only reads. It does not touch the ESP32 bench, flash or power
  anything.

## M13-057 checks prepared for automatic recording

The meter checks of the [M13-057 list](bring-up.md#m13-057-what-is-still-checked-by-hand)
that no walkthrough step holds yet. Record them against the walkthrough drawn
for the part on the day it is wired (AGENTS.md §Bench Wiring), with these labels
and criteria. Inside the range is no pass until the owner confirms the display.

| Check | Meter | Power | Criterion | `record` arguments |
| --- | --- | --- | --- | --- |
| I2C module VIN | V DC | on | 3.2-3.4 V | `--label vin-<part> --criterion "3.2 V to 3.4 V"` |
| SDA idle | V DC | on, bus idle | 3.1-3.4 V | `--label sda-<part> --criterion "3.1 V to 3.4 V"` |
| SCL idle | V DC | on, bus idle | 3.1-3.4 V | `--label scl-<part> --criterion "3.1 V to 3.4 V"` |
| SEN0641 supply at its cable | V DC | on | 10.5-14 V | `--label sen0641-supply --criterion "10.5 V to 14 V"` |
| SEN0454 supply | V DC | on | 7-18 V | `--label sen0454-supply --criterion "7 V to 18 V"` |
| SEN0368 IO2 low | V DC | on, IO2 on no GPIO | 0-0.4 V | `--label sen0368-io2-low --criterion "0 V to 0.4 V"` |
| SEN0368 IO2 high | V DC | on, IO2 on no GPIO | 2.4-3.6 V | `--label sen0368-io2-high --criterion "2.4 V to 3.6 V"` |
| SEN0368 VIN | V DC | on | 5-12 V | `--label sen0368-vin --criterion "5 V to 12 V"` |
| DFR0845 logic `+` | V DC | on | 3.2-3.4 V | `--label dfr0845-plus --criterion "3.2 V to 3.4 V"` |
| COM20 output | V DC | on, no load | 22.8-25.2 V | `--label com20 --criterion "22.8 V to 25.2 V"` |
| Board 3V3 rail (C6, Pico) | V DC | USB on | 3.2-3.4 V | `--label 3v3-<board> --criterion "3.2 V to 3.4 V"` |

## M11 checks prepared for automatic recording

Steps of [`m11-pump-first-dose`](../wiring/m11-pump-first-dose.json) and
[`power-tps63070-logic`](../wiring/archive/power-tps63070-logic.json). Each is one
series with the walkthrough step; open the step in Bench Wiring and use
"Record a series", or use `bench-dmm record` with the arguments below.
Contacts are the ones the person confirms at the bench.

| Check | Step | Meter | Power | Criterion | `record` arguments |
| --- | --- | --- | --- | --- | --- |
| GlobTek output, polarity | m11-pump-first-dose:4 (B1) | V DC | on, no load | 5.6-6.0 V, positive sign | `--label b1-globtek --criterion "5.6 V to 6.0 V, positive"` |
| LS03 float, both positions | m11-pump-first-dose:5 (B2) | continuity | bench on, float wires connected to nothing (`probed: unpowered`) | closed in one position, OL in the other; position stated by the owner | one series per position: `--label b2-ls03-up`, `--label b2-ls03-down` |
| SEN0454 relay, no supply | m11-pump-first-dose:6 (B3a) | continuity | bench on, detector unpowered (`probed: unpowered`) | COM/NC/NO isolation as in [bring-up](bring-up.md#sen0454-leak-detector-sen0454-owned--ordered) | `--label b3a-sen0454-<pair>` |
| SEN0454 relay wires, 12 V on | m11-pump-first-dose:7 (B3b) | V DC | on | 0-0.1 V against black and across each relay pair | `--label b3b-sen0454-volts --criterion "0 V to 0.1 V"` |
| SEN0454 dry and wet | m11-pump-first-dose:8 (B3c) | continuity | detector on; isolated dry contacts only, each pair checked below 0.1 V first | dry and wet states stated by the owner | `--label b3c-sen0454-dry`, `--label b3c-sen0454-wet` |
| DFR0457 off-state | m11-pump-first-dose:10 (B5) | V DC | on, control open | below 0.2 V | `--label b5-dfr0457-vout --criterion "VOUT < 0.2 V"` |
| Back-feed through D | m11-pump-first-dose:13 (C2) | V DC | on, switch off | below 0.5 V | `--label c2-dfr0523-plus --criterion "DFR0523 + < 0.5 V"` |
| TPS63070 output, no load | power-tps63070-logic:1 (T1) | V DC | on, no load | 4.9-5.1 V | `--label t1-tps63070 --criterion "4.9 V to 5.1 V"` |

In the walkthrough `power: on` is the bench: board #1 stays on USB. The
probed contacts are a separate matter, stated in each step:

- B2: the float is connected to nothing, B3a: the detector has no supply. No
  voltage can reach the probes. Bench Wiring warns "power is on elsewhere".
- B3c is the one continuity test with a powered device, allowed only on its
  isolated dry relay contacts: B3a showed blue, green and yellow do not
  connect to red or black; B3b showed no voltage on them against black and
  across each pair; immediately before each pair the meter on DC V reads
  below 0.1 V across it; only then continuity. Relay wires stay loose and
  touch nothing. Any voltage: stop. Never test continuity on red/black or on
  a relay wire connected to anything.

The DFR0457 steps C3 and D2 (EN reset) are scope checks, not meter checks.

## Verification checklist (2026-12-25)

| Property | How it is held | Test |
| --- | --- | --- |
| OL is never 0 | Decoder gives `value: null`; Bench Wiring rejects OL with a number; statistics count OL apart | `overload_is_not_zero`, "never count OL as a number" |
| Stale is never current | Over 3 s without a valid frame: `reading` null, `lastReading` greyed; bridge silent 10 s: disconnected | "turns stale", "bridge heartbeat" |
| No mixed statistics | Two functions or units: no min/max/avg, not usable | "never mix functions" |
| Derived range is marked | `derived_range`, "(derived)" in the panel, `null` for OL | decoder tests |
| Recording is not a pass | No verdict unless a person sends one; comparisons say "inside the expected range" | "saved once", existing measurement tests |
| Unfinished series keep a status | `complete`, `interrupted`, `truncated`; only complete carries a value | "survive a restart" |
| Saved results survive a restart | Records and series on disk; recording series come back interrupted | "survive a restart", existing measurement tests |
| Nothing is overwritten | New record id per save, one save per series, new `record` folder per run | "saved once" |
