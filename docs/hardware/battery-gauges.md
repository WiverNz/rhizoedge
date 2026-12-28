# Battery fuel gauges and batteries

**Status 2026-12-27:** software implemented and tested on register-level simulations, in the
simulator and against a real Hub; **no module and no cell is bought, wired or measured**.
Decision: [ADR-036](../adr/036-battery-fuel-gauges.md). Issue:
[M13-059](../issues/M13/059-battery-fuel-gauges.md). Requirements: [PRD 210](../prd/210-power-management-and-autonomy.md).

Every figure below carries its source. "Not stated" means the source was read and does not say.
Nothing here is physical evidence.

## Supported modules

| Catalog key | Module | Chip and driver | Address | Measures | Configures | Charges |
| --- | --- | --- | --- | --- | --- | --- |
| `max17043` | bare chip | MAX17043, `gauge/max17043.rs` | 0x36 | voltage, state of charge | nothing | no |
| `dfr0563` | DFRobot Gravity DFR0563 | MAX17043 (`driver_model`) | 0x36 | voltage, state of charge | nothing | no |
| `bq27441-g1a` | bare chip | BQ27441-G1A, `gauge/bq27441.rs` | 0x55 | voltage, charge, current, power, remaining and full capacity, temperature, health | Design Capacity, Design Energy, Terminate Voltage, Taper Rate | no |
| `bq27441-g1b` | bare chip | BQ27441-G1B, same driver | 0x55 | as G1A | as G1A | no |
| `sparkfun-battery-babysitter` | SparkFun PRT-13777 | BQ27441-G1A (`driver_model`) + BQ24075 | 0x55 | as G1A | as G1A | yes, 100 mA / 500 mA / 1.51 A by switch S2 |
| `dfr0528` | DFRobot UPS HAT for Pi Zero | own MCU (MAX17043 on board, not addressed), `gauge/dfr0528.rs` | 0x10 (0x11-0x13 after a bench move) | voltage, state of charge | nothing | yes, up to 1.6 A |

A reading a module does not measure is never published; the Hub and the dashboard show it as
"not measured by this gauge". A remaining energy in Wh is always an estimate.

## Register facts used by the drivers

**MAX17043** (Analog Devices/Maxim datasheet MAX17043/MAX17044 Rev 7, 1/17; the libraries agree):
address 0x36 (0x6C/0x6D); `VCELL` 0x02, 12 bits in bits 15-4, 1.25 mV, averaged over 125 ms after
power-on and then every 500 ms; `SOC` 0x04, high byte percent, low byte 1/256 %, first update
within 250 ms of power-on; `MODE` 0x06 (quick start 0x4000); `VERSION` 0x08; `CONFIG` 0x0C, default
0x971C: RCOMP high byte (0x97), SLEEP bit 7, ALRT bit 5, ATHD bits 4-0 (two's complement: 0x00 =
32 %, 0x1F = 1 %, default 0x1C = 4 %); `COMMAND` 0xFE (power-on reset, "0054h" in the datasheet's
text). The chip measures no current.

- **ModelGauge is never restarted.** Quick start (MODE 0x4000 or a rising edge on QSTRT) and the
  power-on reset command restart the estimate as at power-up; the driver sends neither and writes
  only CONFIG, with RCOMP and ATHD unchanged (regression test
  `modelgauge_is_never_restarted_on_any_path`).
- **Sleep halts everything**: measurement, VCELL updates and charge tracking stop, and gauging
  continues from that point on waking. It comes two ways: the SLEEP bit, left only by clearing it
  or a power-on reset, and SDA and SCL both held low for at least 2.5 s, left by a rising edge on
  either. `low_power` uses the bit: after waking the driver waits the datasheet's 500 ms before it
  reads VCELL. A Node whose I2C lines fall low in deep sleep sends the gauge to sleep without any
  command; its first 500 ms after starting therefore read as `suspect`.
- **ALRT**: set by the chip, with the ALRT pin low, when SOC falls below ATHD, also from the first
  calculation after power-up; only the host clears it, and sleep does not. The driver clears it,
  reports event 6, and the chip raises it again only after SOC has been above the threshold.
- Current: 50 µA typical, 75 µA maximum working; 0.5 µA typical, 1.0 µA maximum asleep at VDD
  2.0 V. VDD 2.5-4.5 V; on the DFR0563 it comes from the Node's 3.3 V through the module's
  regulator, so the gauge restarts with the Node.

**BQ27441-G1** (TI SLUSBH1C datasheet, SLUUAC9A technical reference manual): address 0x55;
little-endian standard commands `Control` 0x00, `Temperature` 0x02 (0.1 K), `Voltage` 0x04,
`Flags` 0x06, `RemainingCapacity` 0x0C, `FullChargeCapacity` 0x0E, `AverageCurrent` 0x10 (mA,
positive charging), `AveragePower` 0x18, `StateOfCharge` 0x1C, `StateOfHealth` 0x20 (low byte %,
high byte status, 3 = ready). Subcommands CONTROL_STATUS 0x0000 (SS bit 13, INITCOMP bit 7),
DEVICE_TYPE 0x0001 = 0x0421, CHEM_ID 0x0008 (G1A 0x0128, G1B 0x0312), SET_CFGUPDATE 0x0013,
SEALED 0x0020, SOFT_RESET 0x0042, EXIT_CFGUPDATE 0x0043; unseal by 0x8000 twice. `Flags`:
ITPOR bit 5, CFGUPMODE bit 4, BAT_DET bit 3. State subclass 82, block 0, big-endian: Design
Capacity offset 10 (max 8000 mAh), Design Energy 12, Terminate Voltage 16 (2500-3700 mV), Taper
Rate 27 (0.1 h, max 2000). Checksum 0x60 = 255 minus the 8-bit sum of 0x40-0x5F. At 400 kHz the
datasheet asks for 66 µs between packets and single-byte writes; the driver waits 1 ms after each
write and writes the block byte by byte.

| ROM default (SLUUAC9A) | G1A | G1B |
| --- | --- | --- |
| Design Capacity | 1340 mAh | 1000 mAh |
| Design Energy | 4960 mWh | 3800 mWh |
| Terminate Voltage | 3200 mV | 3200 mV |
| Taper Rate | 100 (0.1 h) | 100 |
| Taper Voltage | 4100 mV | 4200 mV |
| Cells | LiCoO2 to 4.2 V | LiCoO2 to 4.3 or 4.35 V |

Configuration (SLUUAC9A §3.1): unseal if sealed; SET_CFGUPDATE; wait for CFGUPMODE (TRM: up to
1 s; driver: 2 s); BlockDataControl 0x00, DataClass 82, DataBlock 0; check the block against its
checksum; change only differing bytes; write the checksum; read the block back; leave with
SOFT_RESET (new values: new OCV and resimulation) or EXIT_CFGUPDATE (values already right: no
resimulation); wait for CFGUPMODE to clear; seal again if it was sealed. The gauge leaves CONFIG
UPDATE by itself after about 240 s. Data memory is RAM: a power-on reset brings back the ROM
defaults and sets ITPOR, which the driver checks at every reading and answers by configuring
again (event 1). A CHEM_ID other than the configured one is never configured (event 4); a seal
key other than the default leaves the gauge on its own parameters (event 3); three failed updates
end the attempts until a restart (event 5).

Supply current of the chip (SLUSBH1C §8.5): NORMAL 93 µA, SLEEP 21 µA, HIBERNATE 9 µA, SHUTDOWN
0.6 µA. SLEEP comes by itself below Sleep Current (10 mA) and keeps gauging; HIBERNATE loses the
gauging state and is never used.

**DFR0528** (wiki.dfrobot.com/dfr0528/docs/19883 and 19884): one byte per register, read one at
a time: 0x00 address (1-127, effective after a power cycle; never written here), 0x01 PID 0xDF,
0x02 firmware version (0x10 V1.0, 0x11 V1.1; later values undocumented), 0x03/0x04 voltage 12 bits
(low nibble of 0x03), 1.25 mV, 0x05/0x06 state of charge, 1/256 %. The driver reads a pair high,
low, high and reads again when the high byte changed in between. No control command is
documented and none is sent.

| DFR0528 firmware | Output cut-off | Restart |
| --- | --- | --- |
| V1.0 (0x10) | below 10 % | not documented |
| V1.1 (0x11) | below 5 % | manual (long press) at 7 % |
| V1.2, V1.3 | below 5 % | by itself at 7 % with a charger (DFRobot) |
| any other value, 0x12 and 0x13 included | below 10 % assumed | **none assumed**: a person restarts it |

DFRobot documents the version values of V1.0 and V1.1 only, so a HAT that reports anything else is
an unknown version: the Hub and the simulator take the earliest documented cut-off and assume no
automatic restart. The Hub reads the version the Node reports (`firmware` in the capabilities) and
keeps its critical level at least 5 points above the cut-off. A Node that goes dark is still only
`node.offline`: an absence never names a cause.

**DFR0528 address.** Register 0x00 sets the HAT's address (1-127), effective after the HAT's power
is removed and restored. The factory 0x10 is also the VEML7700's address. The Hub, the Node and
the simulator accept 0x10, 0x11, 0x12 and 0x13 (free in this catalog, and few enough for the
setup probe); with the HAT on 0x11 both share a bus. **No Node writes register 0x00.** Moving the
address is a separate procedure on the bench, with nothing else on the bus:

1. HAT alone on an I2C master you control (for example a Raspberry Pi: `i2cget -y 1 0x10 0x01`
   reads 0xDF).
2. Write the new address: `i2cset -y 1 0x10 0x00 0x11`; read back `i2cget -y 1 0x10 0x00`.
3. Remove all power from the HAT (cell and micro-USB) and restore it.
4. `i2cget -y 1 0x11 0x01` reads 0xDF, and nothing answers at 0x10.
5. Enter 0x11 as the address in the Component plan; the Hub refuses a clash before sending.

## Battery profiles

| Profile | Status | Figures (maker) |
| --- | --- | --- |
| `laskakit-lipol-6060100-5000` | planned, not bought | 1S LiPo, 3.7 V, 4.2 V charge, 5000 mAh (at 0.2C), 18.5 Wh, protection at 3.0 V (discharge) and 4.26 V (charge), JST-PH 2.0 with 10 cm leads, standard charge 1 A (0.2C, recommended or lower for the longest life), 2 A charge and discharge through the connector, 100 x 60 x 6 mm, 87 g ([LaskaKit](https://www.laskakit.cz/en/ehao-lipol-baterie-6060100-5000mah-3-7v/)) |
| `generic-lipo-1s` | template | 1S LiPo or Li-ion to 4.2 V; the owner sets the capacity |

A profile is a `battery` block in a `parts` entry of [catalog.json](catalog.json). Another battery
is another entry; no driver, firmware or rule changes. Choosing one on the Node's Energy page fills
capacity, cell voltage, energy, the lowest voltage (cut-off + 0.2 V) and the highest (4.25 V) where
the owner left them empty; the capacity stays editable.

### LaskaKit 6060100 against the three gauges

| Point | DFR0563 (MAX17043) | Babysitter (BQ27441-G1A) | DFR0528 |
| --- | --- | --- | --- |
| Chemistry, voltage | 2.5-4.2 V cell input (DFRobot): fits | G1A is for 4.2 V cells: fits. G1B would misjudge it and is refused | "3.7 V lithium battery": fits |
| Charge current | does not charge | 100 / 500 / 1510 mA, all under the cell's 2 A; **500 mA (USB500) preferred**, the fastest setting at or below the maker's 0.2C (1 A); 1.51 A (ISET) allowed with a warning | up to 1.6 A, under 2 A, above the 0.2C recommendation |
| Charge voltage | - | BQ24075 VBAT(REG) 4.20 V (4.16-4.23 V, SLUS810N) | not stated |
| Protection, cut-off | 3.0 V protection below the module's 2.5 V lower range | protection at 3.0 V is below the stated 3.3 V battery range: warning, the charger pre-charges a deep cell | the HAT cuts its output at 5-10 % first |
| Terminate Voltage | - | 3200 mV: 0.2 V above the protection, so 0 % comes before the protection opens | - |
| Design parameters | - | 5000 mAh, 18 500 mWh (both inside the gauge's limits); Taper Rate from the charger's termination: 301 at USB500 and ISET (151 mA termination, 166 mA taper), 909 at USB100 (50 mA, 55 mA) | - |
| Connector | PH2.0 socket and KF396 screw terminal in parallel | 2-pin battery connector | PH2.0-2P |
| Polarity | not standard on LiPo packs: **measure** (the DFR0563 has an AO3400 and a REV BAT LED for a reversed cell) | **measure**, no protection against reversal is shown on the schematic | **measure**; not documented on the board |

**Babysitter charge and termination** (TI BQ24075 datasheet SLUS810N, SparkFun Eagle schematic
v10: ISET R5 590 Ω, ILIM R7 1.1 kΩ, sense R11 10 mΩ). Fast charge ICHG = KISET / RISET =
890 / 590 = 1.51 A (1.35-1.65 A). S2 (EN2, EN1) limits the **input** current: 100 mA (USB100),
500 mA (USB500), ILIM 1610 / 1100 = 1.46 A (ISET) or standby, system load included. The BQ24075
has no ITERM pin: termination is internal at 10 % (9-11 %) of the programmed ICHG, about 151 mA, in
USB500 and ISET mode and 3.3 % (2.7-4.0 %), about 50 mA, in USB100 mode. It follows the programmed
current, not the switch, so a 500 mA setting still terminates near 151 mA. Termination is
suspended while the thermal, DPPM or VIN-DPM loop reduces the charge. The BQ27441 Taper Rate uses
a taper current 10 % above that termination, so the gauge sees full before the charger stops.

The Hub runs the same comparison for every pairing ([`rhizo_domain::battery::compatibility`](../../crates/domain/src/battery.rs))
and shows it on the Energy page and as plan findings; refusals block the plan.

## Boards and supply paths

Board pins come from the board tables in `crates/board-resources` and the Bench Wiring parts:

| Board | SDA | SCL | 3.3 V | Supply input | Notes |
| --- | --- | --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 | GPIO3 (J1.5) | GPIO2 (J1.4), a strapping pin kept high by the pull-ups | J1.2 | 5V (J1.13), into the board's LDO | Espressif: USB, 5V/GND and 3V3/GND are **mutually exclusive** supplies |
| FireBeetle 2 ESP32-C6 | GPIO19 (P1.5) | GPIO20 (P1.4) | P1.2 | VIN (P1.1, 5 V DC or a 5 V panel) or a cell on BAT | own charger (CN3165, 0.5 A); pin map not physically verified; headers loose; no schematic found |
| Raspberry Pi Pico 2 W | GP4 (pin 6) | GP5 (pin 7) | 3V3(OUT) pin 36, under 300 mA | VSYS pin 39, 1.8-5.5 V | USB reaches VSYS through Schottky D1; a second source through its own Schottky (Pico 2 W datasheet, Powering); GPIOs 3.3 V only |

USB and a battery path at the same time, board by board:

| Board | Battery path | With USB |
| --- | --- | --- |
| Pico 2 W | into VSYS through a Schottky diode (or the datasheet's P-FET) | allowed: the higher source feeds VSYS, D1 and the added diode keep them apart (datasheet) |
| ESP32-C3-DevKitM-1 | into 5V through a removable link; a bare cell through a 5 V converter (TPS63070) | **not allowed**: the three supplies are mutually exclusive (ESP32-C3-DevKitM-1 user guide). A diode does not make them combinable; open the link before plugging USB in |
| FireBeetle 2 ESP32-C6 | a cell on its own BAT socket, charged by the board | allowed: battery charging from USB-C is the board's design (DFRobot) |
| FireBeetle 2 ESP32-C6 | an external 5 V source into VIN through a removable link | **not allowed** until a schematic shows how VIN and USB are joined: none was found |

The Pico's diode OR is no rule for the ESP32 boards.

Rules for every combination:

- **One common ground** between the module, the board and the cell's negative.
- **Pull-ups to 3.3 V only.** DFR0563: 10 kΩ to its own 3.3 V regulator (schematic V1.0).
  Babysitter: 4.7 kΩ to V_PU, an external pin (1.62-6 V): wire it to the board's 3.3 V. DFR0528:
  pull-ups and the MCU's logic level are not stated: measure SDA and SCL with the HAT alone; above
  3.4 V it needs a level shifter.
- **One charger per cell.** With the FireBeetle 2 ESP32-C6 the cell sits on the board's BAT
  socket and its own charger; the DFR0563 only senses it there. The Babysitter is not offered on
  the FireBeetle: its gauge counts only the current through its own sense resistor, and the board
  has no input for its 3.0-4.2 V power path (VIN is the 5 V input of the board's charger).
- **The DFR0528 is a Raspberry Pi Zero HAT**, not a Pico or ESP32 board accessory. It is wired by
  its header (5 V pin 2, GND pin 6, SDA pin 3, SCL pin 5, inferred from the Raspberry Pi layout;
  DFRobot gives no table) and never plugged onto a board. Its 3V3 pins 1 and 17 pass a Pi's 3.3 V
  through and stay free. Its 5 V output goes to VSYS through a Schottky diode on the Pico, and to
  5V or VIN through a removable link on the ESP32 boards, with USB unplugged.
- **The DFR0563 powers its MAX17043 from the Node's 3.3 V**, so the gauge restarts and estimates
  afresh whenever the Node does. It neither charges the cell nor switches the load.

Walkthroughs (generated by `scripts/wiring/gen-gauge-walkthroughs.py` into `docs/wiring/archive/`, all
unverified; archived 2026-12-27 until a module is bought, so Bench Wiring does not list them and
the catalog links none; move one back to `docs/wiring/` to run it):

| Module | ESP32-C3-DevKitM-1 | FireBeetle 2 ESP32-C6 | Pico 2 W |
| --- | --- | --- | --- |
| DFR0563 | `gauge-dfr0563-esp32c3` | `gauge-dfr0563-esp32c6` | `gauge-dfr0563-pico2w` |
| Babysitter | `gauge-babysitter-esp32c3` | not offered (see above) | `gauge-babysitter-pico2w` |
| DFR0528 | `gauge-dfr0528-esp32c3` | `gauge-dfr0528-esp32c6` | `gauge-dfr0528-pico2w` |

Bench Wiring's electrical check reports no error on any of them; what it leaves open (cell
polarity, the FireBeetle's unsoldered headers, the diode's rating, the converter's output, the
HAT's pull-ups) is the physical check list below.

## Self-consumption and sleep

| Module | Chip current | Low-power behaviour |
| --- | --- | --- |
| MAX17043 / DFR0563 | 50 µA typ (75 max) working, 0.5 µA typ (1.0 max) asleep (datasheet) | `low_power`: sleep between readings, 500 ms after waking; nothing is measured asleep. On the DFR0563 add the regulator and the LED |
| BQ27441 / Babysitter | 93 µA normal, 21 µA sleep (TI) | sleeps by itself below 10 mA and keeps gauging; the Babysitter's charger and LEDs add to it |
| DFR0528 | not stated | no documented sleep; its boost converter runs while the output is on |

These currents count for a deep-sleeping Node; the estimate takes them from the board model, not
from these figures, until they are measured.

## Physical checks before use

1. Measure the cell: voltage 3.0-4.2 V, label, plug polarity against each module's + and -.
2. DFR0563: REV BAT LED off with the cell in; VCC 3.3 V; voltage within 0.05 V of the meter; the
   gauge's readings after a Node deep sleep (I2C lines held low).
3. Babysitter: S2 on USB500 and the real charge current (meter in series); termination near 151 mA
   (charge LED off); V_PU on 3.3 V; OUT with and without USB; CHEM_ID 0x0128 reported; parameters
   written; cell pulled for 10 s and the restore seen; full-charge capacity after a full cycle.
4. DFR0528: SDA and SCL idle level with the HAT alone; firmware version as reported; the address
   procedure above, if a VEML7700 shares the bus; 5 V output under the Node's load; behaviour at
   the cut-off and the restart, once, supervised.
5. Pico 2 W: diode direction and back-feed with USB connected; no reset when USB is pulled.
   ESP32 boards: USB never connected while the link is closed; TPS63070 output 5 V before the
   board is connected.
6. I2C bus with the other parts on it; self-consumption of each module at the cell, Node asleep.

## Sources

- MAX17043: [datasheet Rev 7](https://www.analog.com/media/en/technical-documentation/data-sheets/max17043-max17044.pdf)
  (read in a browser: the server refuses scripted downloads), [DFR0563 wiki](https://wiki.dfrobot.com/dfr0563/),
  [DFR0563 schematic](https://dfimg.dfrobot.com/wiki/20187/DFR0563_gravity-max17043-37v-lithium-battery-fuel-gauge-module_schematics_V1.0.pdf),
  [DFRobot_MAX17043](https://github.com/DFRobot/DFRobot_MAX17043),
  [SparkFun MAX1704x library](https://github.com/sparkfun/SparkFun_MAX1704x_Fuel_Gauge_Arduino_Library)
- BQ27441: [product](https://www.ti.com/product/BQ27441-G1), [datasheet](https://www.ti.com/lit/ds/symlink/bq27441-g1.pdf),
  [TRM SLUUAC9](https://www.ti.com/lit/pdf/SLUUAC9), [quickstart SLUUAP7](https://www.ti.com/lit/ug/sluuap7/sluuap7.pdf),
  [Babysitter schematic](https://cdn.sparkfun.com/assets/learn_tutorials/5/3/0/sparkfun-battery-babysitter-v10-schematic.pdf),
  [SparkFun BQ27441 library](https://github.com/sparkfun/SparkFun_BQ27441_Arduino_Library),
  [leftger/bq27441](https://github.com/leftger/bq27441),
  [BQ24075 datasheet SLUS810N](https://www.ti.com/lit/ds/symlink/bq24075.pdf),
  [Babysitter Eagle files](https://github.com/sparkfun/battery_babysitter)
- DFR0528: [wiki](https://wiki.dfrobot.com/dfr0528), [registers and versions](https://wiki.dfrobot.com/dfr0528/docs/19883),
  [example code](https://wiki.dfrobot.com/dfr0528/docs/19884)
- Pico 2 W: [datasheet](https://pip-assets.raspberrypi.com/categories/1088-raspberry-pi-pico-2-w/documents/RP-008304-DS-4-pico-2-w-datasheet.pdf),
  [schematic](https://pip-assets.raspberrypi.com/categories/1088-raspberry-pi-pico-2-w/documents/RP-008306-DS-1-pico-2-w-schematic.pdf)
- Boards: [ESP32-C3-DevKitM-1 user guide](https://docs.espressif.com/projects/esp-dev-kits/en/latest/esp32c3/esp32-c3-devkitm-1/user_guide.html)
  (power supply options), [FireBeetle 2 ESP32-C6 wiki](https://wiki.dfrobot.com/SKU_DFR1075_FireBeetle_2_Board_ESP32_C6)
- LaskaKit 6060100: [product page](https://www.laskakit.cz/en/ehao-lipol-baterie-6060100-5000mah-3-7v/)
