# Rhizo Edge - physical bring-up checklists

One checklist per component, for the day it arrives. The software path for
each is already implemented and tested without hardware
([inventory](inventory.md) has the status). Bring-up is wiring, configuration,
measurement and correction.

Before any of it:

1. Run the status check (`./scripts/firmware/esp-status.sh --json`) and read the local
   inventory, as the local agent instructions require.
2. Get the current bench state from Bench Wiring (`GET /api/benches/{id}/current`) and
   draw the change as a walkthrough (AGENTS.md §Bench Wiring). Use the catalog
   part types named below.
3. Wire with power off. Measure before power. Change one thing at a time.

**Writing a Bench Wiring guide.** Start with the actual bench. Group related
connections in one step. Give each new wire one action with both ends, the
connector or hole and a short expected result. First name its ID in `targets`
on that action so Guide reveals it there. Keep later wires out of earlier
steps with `layout.removed`. Separate power-up and checks from assembly.
Check the JSON and API. The owner reviews the screen.

Never connect 5 V, 12 V or 24 V to a GPIO. Never carry pump or lamp current
through a breadboard, Dupont jumpers or 2.54 mm terminals. A diagram, a build
or a simulator run is not physical verification; record evidence.

Console commands are typed in the pre-network serial window
(`provision unlock` first if the Node is already configured), then
`provision commit`, which persists and reboots.

## M13-057: what is still checked by hand

The software for hardware setup through the Hub is done
([M13-057](../issues/M13/057-hardware-setup-through-the-hub.md)). This is the one
list of what only the bench can show, by board and by part. Each line names
where its procedure is: a step of a permanent walkthrough, or the part's own
section below. Nothing here is done yet.

**Meter steps.** The agent reads the P 4390 through the Bench Wiring
Instruments API ([runbook](peaktech-p4390.md#m13-057-checks-prepared-for-automatic-recording)).
A step is **inside the range** when every frame of the stable series lies in
it; it is **outside** when any stable frame leaves it, and then the step's stop
rule applies. OL, mixed functions, HOLD or released probes give no verdict:
repeat the step. A recorded series is never a pass by itself: the owner
confirms the display, and only then the step is marked.

### Board #1, ESP32-C3-DevKitM-1 (`node-579814`)

| Check | How | Expected | Where |
| --- | --- | --- | --- |
| New image with `config.hardware` | Status check, backup, flash over USB | Manifest lists `config.hardware` | [firmware README](../../firmware/README.md#flashing-and-monitoring) |
| A hardware change through the Hub, pump unpowered | Node configuration page: add an SHT45 that is not wired, send | Node restarts once, setup `applied`, the SHT45 configured but not answering | this section |
| A refusal of the board | Add a full-tank contact | Refused before sending (`board_missing_group`) | this section |
| Modbus counters | Diagnostics page, "Ask the Node" | `soil-1`: answers rising, checksum and frame errors 0 | this section |
| I2C probe | The same, OLED wired or not | Lists 0x3C only when the SH1106 is wired | [SH1106](#sh1106-oled-sh1106-owned) |
| 3V3 rail, V DC, USB on | `m10-dfr0845-sen0601`, "Power on, check 3V3" | 3.2-3.4 V | walkthrough |
| Isolated 12 V of the DFR0845, V DC | `m10-dfr0845-sen0601`, "Measure the isolated 12 V" | 10.5-14 V, positive, no load | walkthrough |

### ESP32-C6 boards and Pico 2 W, at delivery

| Check | How | Expected | Where |
| --- | --- | --- | --- |
| Pin plan | Compare each pin of `crates/board-resources` with the header print; continuity, board unpowered, from header pin to the part's contact | Closed on every planned pair | [ESP32-C6](#esp32-c6-boards-esp32c6firebeetle-esp32c6xiao-esp32c6devkitlipo-ordered), [Pico 2 W](#raspberry-pi-pico-2-wh-rp2350w-one-running-since-2026-12-27) |
| 3V3 rail, V DC, USB on | Probe 3V3 against GND | 3.2-3.4 V | board section |
| Pump pin at reset | Scope, as for the DevKitM-1 | Stop pulses or low only | [DFR0523](#dfr0523-pump-dfr0523-owned) |

### Parts

| Part | Check | Meter, power | Expected (inside = pass) | Where |
| --- | --- | --- | --- | --- |
| SEN0601 | A/B not swapped, address | none | plausible first reading on `soil-1` | [SEN0601](#sen0601-soil-probe-sen0601-owned-one-verified) |
| SEN0641 | 9600 baud and own address set on the FIT0737 | none | answers at its address on the shared bus | [SEN0641](#sen0641-par-sen0641-owned) |
| SEN0641 | supply at its cable | V DC, on | 10.5-14 V | [SEN0641](#sen0641-par-sen0641-owned) |
| SHT45, VEML7700, INA260, HUSB238, SEN0575 | VIN at the module | V DC, on | 3.2-3.4 V | part section |
| Any I2C part | SDA and SCL idle against GND | V DC, on, bus idle | 3.1-3.4 V; above 3.6 V: pulled to 5 V, disconnect; below 3.0 V: pull-ups missing | part section |
| SH1106 | pin order read on the PCB, photo | none | matches the drawing (VCC or GND first) | [SH1106](#sh1106-oled-sh1106-owned) |
| SEN0575 | mode switch | none | on I2C | [SEN0575](#sen0575-rain-gauge-sen0575-planned) |
| SEN0454 | supply | V DC, on | 7-18 V (11.4-12.6 V from the 12 V adapter) | [SEN0454](#sen0454-leak-detector-sen0454-owned) |
| SEN0454 | wire colours, switch state | Ω disconnected in B3a, DC V only in B3b-B3c | closed only when powered and dry, open wet or without power | `m11-pump-first-dose` |
| SEN0368 | IO2 in both states, not yet on a GPIO | V DC, on | both at most 3.6 V, low at most 0.4 V, high at least 2.4 V; otherwise a level interface first | [SEN0368](#sen0368-level-switch-sen0368-owned) |
| SEN0368 | VIN | V DC, on | 5-12 V | [SEN0368](#sen0368-level-switch-sen0368-owned) |
| LS03 | both float positions | Ω, disconnected | down OL, up near zero | `m11-pump-first-dose` B2 |
| DFR0457 | VOUT with control open | V DC, on | below 0.2 V | `m11-pump-first-dose` B5 |
| DFR0457 | control at 3.3 V switches | from the light Component page | lamp follows ON/OFF | [DFR0457](#dfr0457-and-cop20fs-with-com20-dfr0457-cop20fs-com20) |
| DFR0523 | its supply | V DC, on, no load | near 5.95 V, positive and within 5-6 V including uncertainty | `m11-pump-first-dose` B1 |
| DFR0523 | back-feed through D, switch off | V DC and scope, GlobTek disconnected then connected | driver supply magnitude below 0.5 V including peaks | `m11-pump-first-dose` C2 and C2b |
| DFR0523 | cup calibration through the Hub | none | three runs, spread at most 10 % | calibration page |
| DFR0845 | `+` at the logic side | V DC, on | 3.2-3.4 V | `m10-dfr0845-sen0601` |
| COM20 | output, no load | V DC, on | +22.8 to +24.0 V for this plan | [DFR0457](#dfr0457-and-cop20fs-with-com20-dfr0457-cop20fs-com20) |
| Arducam Mega | pinout against the maker's sheet, test picture | none | a picture on the camera page | camera page |

**Sources that disagree** (kept as they are, resolved only on the part):
SEN0454 wire colours (DFRobot product page, Mouser 2023-01-11, DFRobot sheet
2021-08-12 at DigiKey); SEN0368 output level (undocumented) and its two wiki pin
tables; SH1106 pin order (VCC-first and GND-first modules); DFR0845 T/R, where the
wiki text reads T as an output but the V1.0 schematic and the bench show T takes
the board's TX (resolved: T to TX, R to RX).

## Cross-cutting checks

| Topic | Rule |
| --- | --- |
| I2C addresses | VEML7700 0x10, SHT45 0x44, INA260 0x40 / 0x41 / 0x45. Do **not** bridge A1 alone on an INA260 (0x44 = SHT45); the console refuses it |
| I2C pull-ups | Adafruit boards pull SDA/SCL to their VIN. Power them from **3.3 V** so the bus never sees 5 V |
| RS485 | One bus, 9600 8N1. SEN0601 at 1/2/3, SEN0641 at 10. Readdress each device alone with the FIT0737. Terminate the two bus ends only if needed |
| PWM | DFR0457 0-1 kHz; firmware 500 Hz. Secret Jardin's FAQ allows PWM dimming of the COP20FS at 100 Hz-3 kHz between the 24 V supply and the lamp, down to about 1 W, with a dimmer rated about 0.8 A per 20 W lamp; the datasheet says nothing about it. Keep `dim` off until measured on the bench |
| GPIO at reset | Pump and light pins float until configured. Keep M11 and DevKitM-1 light pull-downs at 10 kΩ. For Pico 2 WH A2 light outputs use **4.7 kΩ** to logic GND (RP2350-E9) |
| Sensor outputs | SEN0368 output level is undocumented and may be its 5-12 V supply. SEN0454 contacts must be checked to be dry contacts. Neither may meet a GPIO until measured |
| Contact sense | Inputs are closed-to-ground = safe, pulled up, so a broken wire is unsafe. `provision invert …` reverses that and **loses broken-wire detection**; prefer inverting at the sensor (SEN0368 IO1) or in the interface |
| Supplies | Pump 5.95 V supply only to DFR0523. 12 V supply to SEN0601/SEN0641/SEN0454/SEN0368. One COM20 per COP20FS (20 W supply, 18.7 W lamp). Common ground only where the topology needs it; keep DFR0845's isolated side isolated |

## Controllers

### ESP32-C3-DevKitM-1 (`esp`, owned)

- Power: USB only for bring-up.
- Pins: pump GPIO5, light 1 GPIO10, light 2 GPIO4, tank GPIO1, leak GPIO0,
  I2C SDA GPIO3 / SCL GPIO2 (4.7 kΩ pull-ups to 3V3, GPIO2 is a strapping
  pin), RS485 UART1 TX 18 / RX 19, rails GPIO6/7. No high-level input.
- Flash: `firmware/README.md` §Building the image (default target and profile).
- Check: serial log shows "pump on GPIO5 … stopped and disarmed".
- Measure: scope GPIO5, GPIO10 and GPIO4 through 20 resets, a watchdog reset
  and power cuts: no pulse (M11-009 / HIL-1).

### ESP32-C6 boards (`esp32c6firebeetle`, `esp32c6xiao`, `esp32c6devkitlipo`, ordered)

- Pin maps: the doc comment at the top of each profile file in
  `firmware/esp32-node/src/board/`. Documentation-derived: **compare every pin
  with the delivered board's silkscreen first**.
- Build: `MCU=esp32c6 cargo build --locked --release --target riscv32imac-esp-espidf --no-default-features --features <profile>`.
  FireBeetle and XIAO: add
  `ESP_IDF_SDKCONFIG_DEFAULTS="sdkconfig.defaults;sdkconfig.defaults.usb-console"`
  for the console on native USB (not yet tried on hardware).
- Flash: the command in [firmware/README.md](../../firmware/README.md#flashing-and-monitoring). Hold BOOT if it does
  not enter download mode.
- XIAO: solder headers first. Check Wi-Fi works with GPIO3/GPIO14 driven low
  (Seeed: RF switch on, built-in antenna).
- Olimex: never feed EXT1.1 while USB is connected; keep GPIO2/3 solder
  jumpers open.
- Measure: same pulse captures as the C3 on the pump and light pins.
- Uncertain: reset state of each chosen GPIO on the C6; confirm on the scope.

### Raspberry Pi Pico 2 WH (`rp2350w`, one running since 2026-12-27)

- Image: `firmware/rp2350-node`, `--features board-pico2w`
  ([firmware README](../../firmware/README.md#the-raspberry-pi-pico-2-w-image-rp2350-node)).
  Runs on one board, USB only, nothing on the headers: Node `node-86d3d4`,
  "Pico 2 W - Node 02". Walkthrough: `docs/wiring/archive/pico2w-first-start.json`
  (archived 2026-12-27).
- Flash: a new board starts in BOOTSEL by itself (USB `2e8a:000f`, drive with
  `INFO_UF2.TXT`). Later: `bootsel` on the console, or hold BOOTSEL while
  plugging in. Since 2026-12-27 the board has the bootloader and two slots:
  a first flash writes bootloader, erased boot state and image (the commands
  in the firmware README, full backup first with `picotool save -a`); after
  that, updates go over Wi-Fi from the dashboard (picotool 2.3.1 from
  `raspberrypi/pico-sdk-tools`).
- Console: the USB serial port (`2e8a:0009`, COM8 on the development PC);
  `provision node-id`, `provision wifi`, `provision mqtt`, `provision commit`,
  plus `log`, `reboot`, `bootsel` and `watchdog-test`. The Node needs its own
  broker account first (`NODE_IDS` and `RHIZO_<ID>_PASSWORD` in `.env`, then
  `python3 scripts/mqtt/broker-accounts.py apply --reload` in WSL, which checks the new password file
  on a throwaway broker before the running one reloads it: see
  [local bench](../operations/local-bench.md#broker-accounts)).
- Checked on the board: Hub registration as a separate Node, model and chip
  revision (A2), configuration applied and kept across restarts and reflashes,
  Hub restart, diagnostics and log level, broker session taken over and
  recovered in 2 s, last will, the watchdog resets a stalled loop, reset
  reasons, IP address in diagnostics, five signed updates over Wi-Fi with
  requested and automatic rollback, cancel and a reset during the download
  ([results](../operations/firmware-updates.md#results-on-the-pico-2-w-2026-12-27)),
  deep sleep with timer wakes after a power-on reset. Not yet: power cut during
  a flash write and per update phase, Wi-Fi outage, 20 sleep cycles, a wake
  after a boot ROM restart (the chip does not wake then; replug USB).
- Pins: pump GP15, lights GP16/GP17, contacts GP10/11/12, I2C GP4/GP5, UART0
  GP0/GP1 (datasheet-derived; not yet checked against the board, nothing is
  wired).
- Power: USB. 3V3(OUT) under 300 mA.
- Uncertain: whether the RP2350 pad isolation (ISO) keeps a pin's last level
  through a watchdog or brownout reset until firmware reconfigures it. The
  panic handler drives the pump pin low before resetting; those resets do not.
  Capture the pump pin through each.
- Before any pump wiring: external pull-down on the pump pin, erratum E9
  review, scope captures (ADR-022 §Pre-power safety).

## Sensors

### SEN0601 soil probe (`sen0601`, owned, one verified)

- Supply 12 V; RS485 via DFR0845 A/B.
- `provision soil sen0601 1 2 3`.
- Expect `soil_moisture`, `soil_temperature`, `soil_ec` per address,
  `uncalibrated` until `provision soil-cal …`.
- Calibrate: two-point VWC per sensor (`firmware/README.md`).

### SEN0641 PAR (`sen0641`, owned)

[Pinout](https://wiki.dfrobot.com/sen0641/),
[Modbus registers](https://wiki.dfrobot.com/sen0641/docs/20337) and
[additional DFRobot reference](https://wiki.dfrobot.com/sen0641/docs/20336).
This measures incident photons in the 400-700 nm band as PPFD for plants.
Check brown VCC (one photo looks orange), black GND and the cable markings
before power. Keep the isolated RS485 side separate from logic ground.
The working SEN0601 already uses address 1 at 9600 8N1. Leave it unchanged.

- Supply 5-30 V (12 V); RS485 A yellow, B blue (verify on the cable).
- First, alone on the FIT0737 at **4800 8N1, address 1**, confirm
  identity. Only if 10 is free, plan 0x07D0 = 10 and 0x07D1 = 2 (9600).
  Follow the maker procedure and match the adapter to each change.
  Require readback at 10 and 9600 8N1 before joining the unpowered bus.
- `provision par 10`.
- Expect `ppfd` at point `canopy`, sensor `par-10`; 0 in the dark, about
  240 µmol/m²/s 15 cm under one COP20FS at full output (maker's average).
- Remove the white cap to measure. No calibration in firmware; range 0-2500.

### VEML7700 (`veml7700`, owned)

[Adafruit #4162](https://www.adafruit.com/product/4162),
[pinout](https://learn.adafruit.com/adafruit-veml7700/pinouts)
and [schematics and PCB](https://learn.adafruit.com/adafruit-veml7700/downloads).
Match the delivered board to the STEMMA QT/Qwiic or original drawing first.
Check gain and integration time for saturation. Lux weights light for human
vision. Compare it with SEN0641 PPFD under the same lamp, without treating
one reading as a conversion of the other.

- Supply 3.3 V at VIN; I2C on the controller's SDA/SCL.
- `provision veml7700 on`.
- Expect `illuminance` at `canopy`. Gain 1/8, 100 ms, about 35 klux full
  scale; saturation is reported `suspect`.
- Check: resolution constant 0.0042 lux/count at gain 2, 800 ms against the
  delivered part's datasheet revision; compare with a phone lux meter only
  as a sanity check.

### SEN0575 rain gauge (`sen0575`, planned)

Not bought. Driver, Hub, UI and simulator are ready (PRD 190); nothing is
verified on hardware. Walkthrough: `docs/wiring/archive/rain-gauge-sen0575.json`.

- I2C at the fixed address 0x1D: one gauge per bus. No clash with SH1106
  (0x3C/0x3D), VEML7700 (0x10), SHT45 (0x44) or INA260 (0x40/0x41/0x44/0x45).
- Pins: D/T → SDA, C/R → SCL, - → GND, + → 3V3 (3.3-5.5 V allowed; at 3.3 V
  the bus level matches every board). SDA/SCL per board profile:
  ESP32-C3-DevKitM-1 GPIO3/GPIO2, FireBeetle 2 ESP32-C6 GPIO19/GPIO20,
  XIAO ESP32-C6 GPIO22/GPIO23 (D4/D5), Olimex ESP32-C6-DevKit-Lipo GPIO6/GPIO7,
  Pico 2 W GP4/GP5. The UART pins stay with the RS485 soil bus.
- Power the gauge from the always-on 3V3, never from the switched sensor
  rail (DevKitM-1 GPIO6): on the rail it would lose its count at every sleep.
- Mechanics: gauge level (spirit level on the rim), free drainage under the
  outlet, away from walls, drips and sprinklers; the adapter board in a closed
  box, cable leaving downwards through a gland.

Checklist:

1. Status check of the board first; Node unpowered while wiring. Do not run
   the pump. Tell Claude before unplugging the bench Node (the soil readings
   pause).
2. Mode switch on I2C. Photograph the board, note the switch label.
3. Wire as above, power on, `provision rain on`, `provision commit`, reboot.
4. Expect `rain-0` present, model `sen0575`, evidence `detected` (identity
   VID 0x3343, PID 0x100C0), `rainfall_total` and `rain_tips` every cycle with
   quality `ok`. `present=false` with errors: wrong mode or wiring.
5. Tip the bucket by hand ten times: `rain_tips` +10, `rainfall_total`
   +10 x 0.2794 mm.
6. Known water: funnel area A in cm² (measure the inner diameter), pour
   V = A x 0.1 x 10 ml for 10 mm, slowly over at least 5 minutes. Expect
   10 mm ±5 %. If the tips differ, set `provision rain on tip <mm>` with
   mm = 10 / tips, repeat once, record both runs.
7. Power-cycle the gauge alone: note whether its counters restart. The Hub
   must show a restart, not rain (Rain gauges page, restarts).
8. Unplug the gauge cable: within the stale limit the page shows a fault or
   unknown and plants are **not** postponed.
9. Assign the plants on their pages; only plants rain really reaches get
   "Rain reaches this plant".
10. Only now mark the catalog entry `hardware_verified` (M13-044).

### SHT45 (`sht45`, owned)

[Adafruit #5665](https://www.adafruit.com/product/5665),
[pinout](https://learn.adafruit.com/adafruit-sht40-temperature-humidity-sensor/pinouts),
[SHT45 schematic](https://github.com/adafruit/Adafruit-SHT40-PCB/blob/main/Adafruit%20SHT45.sch)
and [datasheet and PCB](https://learn.adafruit.com/adafruit-sht40-temperature-humidity-sensor/downloads).
Use the SHT45 drawing in the shared library. Both STEMMA QT/Qwiic sockets
parallel the header. VIN (3-5 V) sets the bus pull-up voltage.
With power off check common logic GND, SDA data and SCL clock against
the existing OLED bus. Account for parallel pull-ups (10 kΩ on #5665,
4.7 kΩ on QT #4162, 10 kΩ per #4226). Check sink current, rise time and
rail budget before adding boards. Stop if the bus can rise above 3.3 V.
Confirm breakout supply currents for the actual modes and revisions.

- Supply 3.3 V at VIN; I2C. On the ESP32-C3 SDA is GPIO3, SCL is GPIO2.
- The header is delivered loose: solder it, or use a STEMMA QT cable with Dupont ends.
- `provision sht45 on`, then `provision commit`. The charts then appear by themselves.
- Expect `ambient_temperature` and `ambient_humidity` at `air`; the Hub shows VPD.
- Keep it out of the lamp's direct heat and away from the pump's water.

### SH1106 OLED (`sh1106`, owned)

- Supply 3.3 V at VCC; I2C on the board's bus. Check the module's own pull-ups
  go to VCC, not 5 V.
- `provision oled 0x3c` (or `0x3d` if the address jumper is moved), then
  `provision commit`.
- Expect six lines within 2 s of boot: Node id, `MQTT up|down clock ok|--`,
  soil, air, tank and leak, pump. A missing value shows `--`, never 0.
- Unplug it while running: the node logs `status display did not respond` and
  carries on; plug it back in and it redraws within 30 s.
- One display per bus: the three modules share an address.

### INA260 (`ina260`, owned)

[Adafruit #4226 pinout](https://learn.adafruit.com/adafruit-ina260-current-voltage-power-sensor-breakout/pinouts)
and [schematic and PCB](https://learn.adafruit.com/adafruit-ina260-current-voltage-power-sensor-breakout/downloads).
VCC (2.7-5.5 V), logic GND, SDA and SCL are separate from screw-terminal
load current. Sensing is non-isolated. Check the ground reference and
0-36 V bus limit. The chip's ±15 A rating does not qualify the whole path.
Limit current to the weakest terminal, copper, wire or thermal rating,
fuse accordingly and keep load current off breadboards and jumper leads.
Low-side option only after separate review of the VB trace cut and VBus
connection to supply positive, with VIN+ on load return and VIN- on
supply return. Leave VB and address jumpers unchanged for now.

- Logic 3.3 V at VCC; I2C. Optional later lamp monitoring needs a separate ground-reference review. The INA260 is not isolated. Do not bridge the optocoupler with its logic GND. The first light omits it.
- Address jumpers: 0x40 (none), 0x41 (A0), 0x45 (A0+A1).
- `provision ina260 0x40 light-1`, `provision ina260 0x41 light-2`.
- Expect `load_voltage` ≈ 24 V, `load_current` ≈ 0.78 A at full output,
  `load_power` ≈ 18.7 W; the Hub shows energy.
- Measure: compare voltage with the multimeter; current in series with the
  meter's protected input for one reading.

### SEN0454 leak detector (`sen0454`, owned)

[DFRobot](https://www.dfrobot.com/product-2316.html) shows blue COM,
green NO and yellow NC. [Mouser](https://www.mouser.com/pdfDocs/Product-Overview-DFRobot-SEN0454.pdf)
shows blue COM, green NC and yellow NO. Treat every colour as provisional.
With the unit fully disconnected, check the candidate pair and require OL
from each used contact to both supply leads. Insulate unused yellow. Map
other combinations only if the actual pinout differs. No GPIO during identification.

- Supply 12 V red/black. **Wire colours differ between DFRobot sources: check
  the supply and the intended contact pair on the unit.** Red is positive,
  black negative. Insulate unused conductors. B3 assumes blue-green open
  without power. Stop if the unit differs or any contact carries supply voltage.
- Follow [B3a-c](../wiring/m11-pump-first-dose.json). Test resistance only on
  the disconnected sensor. Screen for voltage in DC V before testing the relay
  with an isolated cell, 10 kΩ and DC V. Check blue and green against black
  dry and wet before the cell test. Do not ground the sensor supply to ESP.
- Only a pair closed when **powered and dry** and open on water, supply
  loss and wire break qualifies. Never infer this from NC/NO or invert the input.
  Stop if no such pair exists. Use GPIO0 and logic GND on DevKitM-1.
- `provision leak fitted`.
- Check both states and a disconnected detector: dry = `leak_state false`,
  wet or unplugged = `true` and the pump refuses.

### SEN0368 level switch (`sen0368`, owned)

[DFRobot adapter table](https://wiki.dfrobot.com/sen0368/) and
[wiring and example](https://wiki.dfrobot.com/sen0368/docs/19134).
Verify both sides by marking before power. The two sides use different colours.

| Pin | Head to adapter terminals | Adapter Gravity lead |
| --- | --- | --- |
| 1 | Brown VOUT to head supply | Red VIN |
| 2 | Blue GND | Black GND |
| 3 | Black IO1 mode | Blue IO1 |
| 4 | Yellow IO2 output | Green IO2 |

Check the 3V3/VIN supply selector against the head's 5-12 V requirement
and both UP/DOWN pull jumpers. The example gives wet high and dry low
with IO1 high, wet low and dry high with IO1 low. Verify each unit in
DC volts, red probe IO2 and black GND, allowing 500 ms per change.
Use a suitable non-metal wall (outer diameter at least 11 mm, nominal
level error ±1.5 mm). Turn anticlockwise for more sensitivity, clockwise
for less. Check films and wall thickness. Keep the adapter dry.
Trial alongside the mechanical float only. The C3 has no spare high
contact in this profile. Keep the float and all safety requirements.

- Supply 5-12 V. **Measure IO2 in both states before anything touches a
  GPIO.** Stop on unknown or incompatible levels. Adapt as needed (NPN transistor or
  optocoupler pulling the GPIO to ground) so that the safe state pulls low.
- Use IO1 to choose the sense at the sensor rather than inverting in firmware.
- Minimum level: `provision tank fitted` (shares the tank contact).
  High level: `provision tank-high fitted` (C6 boards only).
- Expect `tank_level` 100/0 and `tank_high` true/false. The pump refuses when
  the minimum switch is open.
- Uncertain: output type and level, connector labelling (the wiki's two
  pin tables disagree).

## Actuators and lighting

### DFR0523 pump (`dfr0523`, owned)

- For M11 use the switched path below. Never bypass the switch or put
  12 V on the pump. Verify the complete harness and connector ratings for
  1.8 A continuous and 2.5 A peak, and D compatibility with 3.3 V.
- GPIO5 has a 10 kΩ pull-down before the candidate series resistor.
- `provision pump-rate 45 85`: the range of the fitted pump in ml/min. Without it the
  pump never runs. Narrow it after the calibration into a cup.
- `provision tank fitted`, `provision leak fitted`; then a config with
  `pump.enabled = true` from the Hub arms it for this boot.
- Reuse [GPIO5 measurements](rigol-dho814.md#gpio5-pump-signal-no-pump-connected).
  Check D after the new resistor alongside RST, enable and switched power.
  A reset can shorten a stop pulse to a forward width.
- Keep the driver disconnected during preliminary switch tests. Confirm
  signal-loss and watchdog safety before water
  ([test plan](dfr0523-signal-loss-test.md)).
- **With a switched supply (M11-019, ADR-032):** GlobTek → Tensility 10-03671 pigtail →
  FK1 3 A fuse → DFR0457 VIN; DFR0457 VOUT → DFR0523 +; DFR0523 − and the DFR0457 power GND
  to the adapter −. Use one [WAGO 221-415](https://www.wago.com/us/wire-splicing-connectors/compact-splicing-connector/p/221-415)
  after confirming receipt. G1 is switch power GND, G2 is ESP32 reference
  only, G3 spare, G4 pump − and G5 adapter −. The two positive splices
  stay separate on either side of the fuse. GPIO4 to the DFR0457 control
  with 10 kΩ to GND, D through 1 kΩ (candidate).
  `provision pump-switch dfr0457`. Checks, one at a time
  ([guide](../wiring/m11-pump-first-dose.json), steps B5, C2, C3): VOUT below 0.2 V with the
  control open; DFR0523 + below 0.5 V with stop pulses and the switch off; one EN reset with
  GPIO4 and DFR0523 + staying low. Check the rail on the scope, including transients.
- [DFRobot](https://wiki.dfrobot.com/dfr0523/) specifies the module current.
  The [JST PH rating](https://www.jst-mfg.com/product/pdf/eng/ePH.pdf)
  of 2 A with AWG 24 alone cannot qualify an unidentified PH-compatible
  harness for that peak. Confirm the actual assembly or use a rated one.
  Keep the original integrated driver. Check one dry EN under load and
  confirm the local guard and signal-loss protection before water. A separate
  hardware cutoff is for unattended operation under ADR-032.
- Then into a cup: `POST /nodes/{id}/commands/calibrate` for a few seconds,
  record at least three completed volumes and Node durations. Apply only
  an accepted rate (relative sample deviation ≤10%, within the Node range).
- Verify: stop (`POST /nodes/{id}/pump/stop`), maximum run, cooldown, leak
  and tank vetoes, stale and expired commands, MQTT loss mid-dose.

### HUSB238 USB PD sink (Adafruit 5807 / 5991, ordered)

- Set the 5807 jumpers to 15 V before use; the 5991's switch can reach 20 V.
- Measure VOUT with no load from a source with and without a 15 V PDO
  ([guide](../wiring/archive/power-usb-pd-15v.json)).
- `provision husb238 on` reads `pd_voltage` and `pd_current` over I2C 0x08 (3.3 V
  pull-ups on the bus, none on the board). The driver never writes to the chip.

### DFR0457 and COP20FS with COM20 (`dfr0457`, `cop20fs`, `com20`)

[DFRobot pinout](https://wiki.dfrobot.com/dfr0457/) and
[V1.0 schematic](https://dfimg.dfrobot.com/wiki/17549/DFR0457_mosfet-power-control-module_schematics_V1.0.pdf).
Use the [three-step procedure](http://localhost:8765/d01-bench01/grow-light-1-dfr0457)
([tracked copy](../wiring/grow-light-1-dfr0457.json)). One COM20R1, one spare
DFR0457 V1.0, one bar. Preserve soil-1, pump wiring and checks.
Idunn readings pause while ESP USB is disconnected and the Node reboots.
No light or power sensor is needed.

1. **Supply alone.** Confirm the [COM20](https://www.secretjardin.com/wp-content/uploads/2024/06/20240109-COSMORROW-POWER-SUPPLIES-DATASHEET.pdf)
   label covers local mains. A 100-220 V rating alone is insufficient at 230 V.
   Follow the original barrel plug to the marked 24 V output. Keep the second
   kit intact. Check the probe tips fit separately. With the lamp disconnected,
   measure V DC at the intact plug, red VΩ inside and black COM on the sleeve.
   Do not bridge the contacts. This plan requires +22.8 to +24.0 V DC unloaded.
   The lower bound is a bench criterion. The [maker](https://www.secretjardin.com/faq/)
   says never exceed 24 V. Stop on uncertainty. Unplug mains and confirm 0 V.
2. **Cold wiring.** Keep the mains plug in sight and disconnect ESP USB.
   Never open the supply or cut the mains cable. On the first supply only,
   identify two insulated 24 V conductors. Leave slack away from strain reliefs.
   Mark each conductor A or B on both sides of the intended cut. Cut one at
   a time. Stop if the cable construction or pairing is unclear.
   Trace the detached plug P by continuity. Transfer centre (+) and sleeve (-)
   to the matching A/B marks on the supply side. Ignore wire colours.
   Strip to suit the clamps (11 mm at WAGO). Use rated terminals and leads
   (≥1 A at 24 V DC). Follow the table, check for shorts, confirm separate
   grounds and trace the plug and control paths. Keep P out of the lamp.
3. **Manual control.** With mains and USB still disconnected, secure the cables
   against pull, insulate terminals and insert P directly into the lamp.
   Keep COM20 unplugged from mains and power ESP by
   USB only. Follow [M13-037](../issues/M13/037-grow-light-bench-bring-up.md)
   to set up the channel. Confirm OFF before powering COM20. Stop on unexpected
   light, heat or loss of control. Unplug COM20 first, then ESP USB.

```text
ESP GPIO10 ---+---- P1.1   | opto |   PS1 + --> VIN --switch--> VOUT --> P centre
            10k            |      |
ESP GND ------+---- P1.3   |      |   PS1 - --> G ----+--> P sleeve
                                                      +--> P2.2 GND
```

| From | To |
| --- | --- |
| [ESP32-C3-DevKitM-1](https://docs.espressif.com/projects/esp-dev-kits/en/latest/esp32c3/esp32-c3-devkitm-1/user_guide.html), USB at row 40, J1 right. GPIO10 J1.11 at L I44 | L J44 to M F45. M J45 to Gravity P1.1 control (green on the pictured harness) |
| GND J1.12 at L I43 | L J43 to M F43. M J43 to P1.3 logic GND (black) |
| Gravity plug via 1x3 male header (2.54 mm) | M J43, J44, J45 down one column. P1.2 (red) at J44 only. Leave M F44-I44 empty |
| M H43 | RL 10 kΩ upright to M H45. Keep the bent lead clear of other contacts. Leave R1, scope clips and the left half of M alone |
| COM20R1 positive wire | SW1 VIN P2.1 |
| COM20R1 negative wire, SW1 power GND P2.2 via 0.50 mm² jumper, P sleeve wire | WAGO 221-413 G positions 1, 2, 3 respectively |
| SW1 VOUT P2.3 | P centre. Insert P into COP20FS only after cold checks |

Check the loose harness against the actual P1 pinout without power. The
centre pin marked VCC has no internal connection on the V1.0 schematic.
Only the outer pins provide the signal and its return. Keep SW1 and the
load circuit off the breadboard.

PS1 and P are the two pieces of the same COM20R1 output cable. The diagram
uses one connection (`bar`) for the original plug in the lamp socket. It
joins centre to centre and sleeve to sleeve. No extension is needed.

The 3.3 V control is at the lower end of the DFR0457 range. Stop on weak
or erratic switching. Never raise GPIO voltage. A module rating of 20 A
does not rate the assembly. Select protection for the weakest conductor
and connector. Inductive loads need separate flyback protection.

For other compatible DC lamps keep the correct fixed-voltage supply per load.
Check polarity, switch and harness ratings for that load. Use ON/OFF unless
the lamp accepts supply PWM at 500 Hz. Never dim a COM supply, reduce the
voltage or substitute a constant-current driver for a COP20FS.

## Recommended order

The ESP32-C3 light above can start independently of the watering and sensor list.

1. Controller on USB alone (status check, flash, console).
2. SEN0601 path, already verified, as the reference.
3. I2C sensors at 3.3 V: SHT45, then VEML7700, then one INA260; the OLED
   any time after the bus works.
4. SEN0641 readdressed on the FIT0737, then on the shared RS485 bus.
5. Leak detector and level switches, unpowered contacts first.
6. Pump pre-power captures, then the cup test (M11-009, M11-010).
7. First supervised plant watering under M11.
8. SEN0575 rain gauge on I2C when available (M13-044).
