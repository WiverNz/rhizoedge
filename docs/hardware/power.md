# Power: data, procedures and Node 2

Power data of boards and Components, the measurement procedures and the plan for the autonomous
Node 2 ([PRD 210](../prd/210-power-management-and-autonomy.md),
[ADR-035](../adr/035-power-profiles-and-autonomy.md)). **Nothing on this page is measured on this
bench yet.** Every figure says where it comes from:

| Quality | Meaning |
| --- | --- |
| datasheet | A manufacturer's document, as cited by the Bench Wiring catalog or below |
| estimate | Reasoned from the parts on a board, used by the Hub's model until measured |
| measured | Read from an instrument on this hardware (none yet) |
| unknown | Not in any document at hand; to be measured or read from the datasheet |

## Boards

A chip's sleep current is the chip's. A development board keeps its regulator, USB-UART bridge
and power LED powered, so its sleep current is much higher and only a meter tells it.

| Board | Chip deep sleep | Chip light sleep | Whole board asleep | Awake, Wi-Fi connected | Always powered parts |
| --- | --- | --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 | 5 µA typ., RTC timer and memory on (datasheet: [ESP32-C3 Series Datasheet](https://www.espressif.com/sites/default/files/documentation/esp32-c3_datasheet_en.pdf)) | 130 µA typ. (module datasheet: [ESP32-C3-WROOM-02](https://www.espressif.com/sites/default/files/documentation/esp32-c3-wroom-02_datasheet_en.pdf)); not used by any firmware | estimate 1-15 mA at 5 V, unknown | estimate 35-110 mA at 5 V, unknown | SGM2212 LDO, CP2102N bridge, power LED, addressable RGB LED on GPIO8 (its idle draw unknown) |
| Raspberry Pi Pico 2 W | unknown | not used | estimate 1-12 mA, unknown | estimate 30-90 mA, unknown | the board's buck-boost regulator, CYW43439 when powered |
| ESP32-C6 boards (FireBeetle 2, XIAO, Olimex) | unknown here | not used | estimate 0.1-10 mA, unknown | estimate 35-110 mA, unknown | per board: charger, LED, regulator |

## Capability matrix

From the code and the bring-up records. Implemented means code with host or simulator tests;
verified means seen on a board. The Hub serves the same table at `GET /api/v1/energy/profiles`.

| Capability | ESP32-C3 | ESP32-C6 | RP2350 | ESP32-S3 |
| --- | --- | --- | --- | --- |
| Wi-Fi power saving | SDK default, not set | SDK default | SDK default | blocked (toolchain) |
| Light sleep | no | no | no | blocked |
| Deep sleep, announced | implemented, not tried on board #1 | implemented | verified on `node-86d3d4` after a power-on reset | blocked |
| Timer wake | implemented | implemented | verified | blocked |
| GPIO wake | no | no | no | blocked |
| Switched sensor and RS485 rails | implemented (GPIO6, GPIO7); needs a load switch, none fitted | implemented | implemented | blocked |
| INA260 / HUSB238 readings | implemented | implemented | implemented | blocked |
| Remote configuration | verified | implemented | verified | blocked |
| Maintenance mode (Hub side) | implemented | implemented | implemented | blocked |
| Signed OTA | verified | implemented | verified | blocked |
| Actuators with a sleeping profile | refused | refused | refused | refused |

## Components

Supply and current are from the Bench Wiring catalog (manufacturer data) unless marked. Switching
means a supply the firmware can cut; none of the parts below is switched on this bench today.

| Component | Supply | Current | Switch-off possible | Warm-up | Back-powering risk | Profiles |
| --- | --- | --- | --- | --- | --- | --- |
| SEN0601 soil probe | 5-30 V DC | unknown | through the DFR0845's isolated output, which needs the DFR0845 itself switched | unknown (M10-011) | low on the isolated side | any; sleeping profiles cut it with the board |
| DFR0845 RS485 | 3.3-5 V logic; isolated output up to 12 V / 2 W | unknown own draw | needs a load switch on its logic supply (firmware rail GPIO7) | unknown | GPIO18 TX into an unpowered logic side | any |
| SEN0641 PAR | 5-30 V DC | below 10 mA (datasheet) | same as the RS485 bus | unknown | low | any |
| SHT45 | 3-5 V at VIN | unknown here | load switch only | unknown | I2C pull-ups to VIN | any |
| VEML7700 | 3-5 V at VIN | unknown here | load switch only | unknown | I2C pull-ups to VIN | any |
| INA260 | 2.7-5.5 V logic | unknown here | not useful: it is the meter | none | 10 kOhm pull-ups to VCC | any |
| HUSB238 | from the PD source | unknown here | no | none | no pull-ups on the board | always-on use only (PD source) |
| SEN0575 rain gauge | 3.3-5.5 V | below 3 mA (datasheet) | load switch; its tip counter is lost without power | unknown | I2C | any; counts only while powered |
| SH1106 OLED | 3.3 V (check PCB) | unknown | load switch | none | I2C | leave off on a power bank |
| DFR0523 pump | 5-6 V | 1.8 A continuous, 2.5 A peak (datasheet) | DFR0457 supply switch (M11-019) | none | PPM line | always-on only |
| DFR0457 switch | 5-36 V VIN | unknown quiescent | it is the switch | none | optocoupler input | always-on with a load |
| COP20FS lamp | 24 V DC | 0.78 A, 20 W (datasheet) | DFR0457 | none | none | always-on only |
| SEN0454 leak | 7-18 V DC | below 30 mA (inventory reference) | not while a pump runs | unknown | relay contacts | always-on with a pump |
| SEN0368 level | 5-12 V DC | unknown | not while a pump runs | unknown | output level unknown | always-on with a pump |
| Arducam Mega 3MP | 3.3 or 5 V | 55-56 mA idle, 136-154 mA active (datasheet) | load switch | unknown | SPI | camera Nodes on mains |
| KIT0176 scale | 3.3 or 5 V | below 20 mA (datasheet) | load switch, calibration kept on the module | unknown | I2C | any |

The power section of each entry in [catalog.json](catalog.json) carries the same data.

## The power bank problem

A power bank boosts its cell to 5 V and switches the output off when it sees no load, to save its
own charge. The threshold and delay differ between models and are rarely documented; tens of
milliamps for tens of seconds are common. The DevKitM-1 in deep sleep may draw less than that. A
power bank that switches off leaves the Node without power: the timer never fires and the Node
does not come back. The Hub then shows **wake overdue** and raises `node.offline`, which is all it
can know.

The Hub therefore asks for the behaviour at small loads: always on, low-current mode, switches off,
unknown, and whether it was checked with this Node. "Switches off" refuses every sleeping profile;
unknown or unchecked needs an accepted warning; Balanced (always-on) avoids the question. No
artificial keep-alive load is used: it costs the energy it is meant to save and is a hardware change
of its own.

Check (walkthrough step 9): Eco profile, meter in series, three wake intervals untouched. Pass:
every wake arrives. Fail: the current falls to 0 and stays, the Hub shows wake overdue.

## The power bank on hand: INIU P41-E2 (POWER-06)

Identified from Amazon ASIN B0CB1DC7GS as the INIU P41, 45 W version, which matches the P41-E2.
**The label of the unit is not yet checked against it** (walkthrough step 9). Four kinds of
evidence, kept apart:

### POWER-06 manufacturer specifications

From the listings ([INIU P41-E2](https://de.iniushop.com/products/iniu-p41-e2-power-bank),
[INIU P41 45 W](https://eu-main.iniushop.com/de/products/iniu-p41-power-bank-fast-charge-45w-10000mah),
[Amazon B0CB1DC7GS](https://www.amazon.de/-/en/dp/B0CB1DC7GS),
[manuals.plus](https://manuals.plus/asin/B0CB1DC7GS),
[powerbanks.fyi](https://powerbanks.fyi/products/iniu-p41-10000-45w)):

| Property | Value |
| --- | --- |
| Capacity, energy | 10 000 mAh, 37 Wh (label to be checked) |
| Ports | 2 USB-C in and out, 1 USB-A out |
| USB-C output | 5 V/3 A, 9 V/3 A, 10 V/2.25 A, 12 V/3 A, 15 V/3 A; 45 W at most on one port |
| USB-A output | 5 V/3 A, 9 V/2 A, 10 V/2.25 A, 12 V/1.5 A |
| Several ports at once | 15 W in total |
| Input | 27 W at most |
| Protocols | PD 3.0, PD 2.0, PPS, QC 3.0, QC 2.0, AFC |
| Weight | 182 g |
| Smallest current | about 15 mA in a general INIU FAQ ([FAQ](https://iniushop.com/pages/avada-faqs)), not stated for this model |
| Double press | switches the flashlight; no confirmed low-current mode |

### POWER-06 third-party observations

One independent test of the P41 45 W ([ameblo, dandunite](https://ameblo.jp/dandunite/entry-12954249009.html)):
the output switches off below about 30-50 mA; some loads keep it on below that; after a
switch-off a manual restart gives 5 V without a new PD negotiation. One unit, one test, its own
loads: not a specification.

### POWER-06 engineering estimates

| Figure | Estimate | Basis |
| --- | --- | --- |
| Usable energy, phone charging | 28-33 Wh | 37 Wh x 75-90 % |
| Usable energy, a sleeping Node | 22-31 Wh (typical 28) | 37 Wh x 60-85 %: a boost converter at a few mA is less efficient and the bank's own standby counts; the Hub uses this below 50 mA average |
| DevKitM-1 asleep | 1-15 mA at 5 V | board estimate above; **below the reported 30-50 mA**, so a switch-off in deep sleep is likely |
| DevKitM-1 awake | 35-110 mA | board estimate; above the reported threshold |
| Always-on runtime | about 2-8 days, typical 4.4 | the Hub's estimate for Balanced |

### POWER-06 local measurements

None yet. Steps 9-13 of the walkthrough produce them: label, switch-off threshold and delay at
60, 50, 40, 30, 20, 15 and 10 mA, voltage at switch-off and restart, Eco and Ultra Low Power with
the Node, pass-through.

### POWER-06 in the Hub and what follows

The Hub records it as the source of node-579814: power bank, 37 Wh, behaviour at small loads
"switches off", basis "third-party test", switch-off between 30 and 50 mA, not checked with this
Node. Consequences:

- Eco, Ultra Low Power and Adaptive show the warning "reported to switch off at small loads" and
  need it accepted; once a local measurement shows the switch-off (basis "measured here" or
  "checked with this Node"), they are refused and Balanced is suggested.
- Every estimate on this source carries `auto_off_risk`; a sleeping runtime holds only if the bank
  stays on, which nothing has shown.
- Not confirmed and not assumed: continuous low-current output, Eco compatibility, automatic
  recovery after a switch-off, UPS behaviour while charging.
- Restarting after a switch-off is a press of the button; the Node then cold-boots and its
  configuration is kept. A Node fed over USB-C PD (HUSB238) would get 5 V only after such a
  restart, according to the third-party test.

## Load sweep without the Node

Resistors from the kit (PROTO-02, 1/4 W): values are not listed for the kit, so measure each one
unpowered with the P 4390 before use. Keep each resistor at 1/8 W or less. At 5 V:

| Target | Resistance | Built from | Per resistor |
| --- | --- | --- | --- |
| 60 mA | about 83 Ohm | 3 x 240-270 Ohm in parallel | about 0.1 W |
| 50 mA | about 100 Ohm | 2 x 200 Ohm in parallel | 0.125 W |
| 40 mA | about 125 Ohm | 2 x 240-270 Ohm in parallel | about 0.1 W |
| 30 mA | about 167 Ohm | 2 x 330 Ohm in parallel | about 0.08 W |
| 20 mA | about 250 Ohm | 2 x 470-510 Ohm in parallel, or 240-270 Ohm | 0.05-0.1 W |
| 15 mA | about 333 Ohm | 330 Ohm | about 0.08 W |
| 10 mA | about 500 Ohm | 470-510 Ohm | about 0.05 W |

The script records the current actually flowing (the meter's burden lowers it slightly), not the
target. `scripts/bench/bench-cutoff.py` starts a P 4390 series bound to step 10, waits for a stable
current, reports `switched_off` with the delay or `stayed_on` after 5 minutes, and saves the
series as a measurement; its tests are `scripts/tests/test_bench_cutoff.py`. About two readings a
second: the delay is known to a second, short dips are not seen; the scope step covers those.

## Measurement procedures

The walkthrough `docs/wiring/archive/autonomous-node-2.json` holds these as steps (archived
2026-12-27: move it back to `docs/wiring/` to run it in Bench Wiring). Claude reads the P 4390 through the Bench
Wiring Instruments API and records each series bound to the step
([runbook](peaktech-p4390.md)).

Path for current: power bank USB-C output, USB-C cable (ORDER-36), USB-C breakout (ORDER-44, its
5.1 kOhm on CC ask the bank for 5 V), VBUS through the meter to the board's 5V pin (J1.13), GND
straight to J1.15. The board's USB socket stays empty: never both supplies at once.

| Procedure | Circuit | Meter | Power during set-up | Instrument limit | Expected, if justified | Duration | Pass | Limits of the method |
| --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Supply voltage | Meter across 5V and GND | DC V, COM and VΩ | on | 600 V range | 4.75-5.25 V | 30 s | in the USB range | Mean only; dips during Wi-Fi bursts not seen |
| Awake current | Meter in series in VBUS | DC mA, mA socket | **off** while connecting | mA socket fuse, see the manual | tens of mA (estimate) | 60 s | a stable value | Wi-Fi bursts of a few ms are not captured |
| Sleep current | Same | DC mA, mA or µA range | off while connecting | as above | 1-15 mA estimated for the board | 60 s asleep | a stable value | The meter's burden voltage drops the supply slightly |
| Wake energy | INA260 in series (VIN+ from VBUS, VIN- to 5V), I2C to the Node | Node telemetry | off while connecting | 15 A, 36 V | - | 10 wakes | a value per wake | INA260 sampling (default averaging) misses short peaks; it measures itself too |
| Wi-Fi peak | 0.1-1 Ohm shunt in GND, DHO814 across it | scope | off while connecting | DHO814 low voltage only | - | one wake | shape recorded | Probe ground on the shunt's GND side only; never across an isolation barrier |
| Peripheral off | Meter in series, switch the peripheral off in the Hub | DC mA | on | as above | difference = its draw | 60 s each | difference stable | Shared rails: the difference may include other parts |
| Power bank at low load | Meter in series, Eco | DC mA | on | as above | - | 3 wake intervals | every wake arrives | One bank, one temperature, one charge level |

Never put the meter in a current mode across a supply: it is a short circuit through the meter.
After current measurements move the red lead back to VΩ.

Measured figures go into the Node's power source (measured usable Wh) and into the calculator's
awake and asleep currents, which then replace the board estimate.

## Runtime scenarios for Node 2

From the Hub's calculator (`POST /api/v1/energy/estimate`, board `devkitm1`, power bank rated at
3.7 V, efficiency 75-90 %, wake 4-30 s, 10 min a day awake by M14-016). These are **estimates from
assumed currents** (awake 35-110 mA, asleep 1-15 mA at 5 V), not measurements; the sleep current
dominates every sleeping row, so its measurement changes them most.

| Power bank | Interval | Energy per day | Runtime (typical) |
| --- | --- | --- | --- |
| 5 000 mAh (18.5 Wh) | 1 min, always-on | 4.2-13.2 Wh (7.2) | 25 h - 4 d (2.2 d) |
| 5 000 mAh | 5 min, deep sleep | 0.20-3.02 Wh (0.94) | 4.6-82 d (17 d) |
| 5 000 mAh | 15 min | 0.17-2.26 Wh (0.82) | 6.1-100 d (19 d) |
| 5 000 mAh | 1 h | 0.15-1.97 Wh (0.78) | 7.0-109 d (20 d) |
| 10 000 mAh (37 Wh) | 1 min, always-on | 4.2-13.2 Wh (7.2) | 2.1-7.9 d (4.4 d) |
| 10 000 mAh | 5 min | 0.20-3.02 Wh (0.94) | 9.2-164 d (34 d) |
| 10 000 mAh | 15 min | 0.17-2.26 Wh (0.82) | 12-200 d (38 d) |
| 10 000 mAh | 30 min | 0.16-2.07 Wh (0.79) | 13-212 d (40 d) |
| 10 000 mAh | 1 h | 0.15-1.97 Wh (0.78) | 14-218 d (40 d) |
| 20 000 mAh (74 Wh) | 1 min, always-on | 4.2-13.2 Wh (7.2) | 4.2-16 d (8.7 d) |
| 20 000 mAh | 15 min | 0.17-2.26 Wh (0.82) | 25-400 d (77 d) |
| 20 000 mAh | 1 h | 0.15-1.97 Wh (0.78) | 28-436 d (81 d) |

All sleeping rows assume the bank does **not** switch off at the sleep current. If it does, the
runtime is one wake interval.

## Node 2 plan

- **Board:** ESP32-C3-DevKitM-1 board #2 (MCU-01). Its firmware has the battery mode, the
  M14-016 limits and OTA verified on board #1; the Pico 2 WH's deep sleep is experimental and its
  second board is not reported delivered; the ESP32-C6 boards are not delivered.
- **Needed, on hand:** board #2, a USB A to Micro-B data cable (USB-02 to USB-04) for the first
  flash, the P 4390, the INA260 (MON-01, optional).
- **Needed, ordered 2026-12-24:** USB-C to USB-C cable (ORDER-36) and USB-C breakout (ORDER-44)
  for measuring in series; SHT45 and VEML7700 as first sensors.
- **Power bank:** POWER-06, INIU P41-E2 by its listing (above), now on node-579814. Node 2
  can use it once node-579814 is back on USB, or a second bank.
- **Not on hand:** a second DFR0845 for a SEN0601 on Node 2
  (the only one is on node-579814); a load switch for the sensor rail.
- **Leave off:** OLED, pump, lights, RS485 if no probe is fitted.
- **First profile:** Balanced until the power bank check passes, then Eco. Adaptive once the
  source has a stated energy and a "full" time.
- **Through the UI:** Devices, Energy, the Node: power source (kind, capacity, behaviour at small
  loads unknown until checked), profile, then Full now on a full bank.
- **Physical steps for the owner:** flash and provision over USB, connect the sensors with power
  off, move the Node to the power bank, place the meter leads for each measurement, leave the Node
  alone for the power bank and 24 h checks, switch Wi-Fi off for an hour, pull the bank for the
  notification check, and the long run.
