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
| `sparkfun-battery-babysitter` | SparkFun PRT-13777 | BQ27441-G1A (`driver_model`) + BQ24075 | 0x55 | as G1A | as G1A | yes, 100 mA / 500 mA / 1.5 A by switch S2 |
| `dfr0528` | DFRobot UPS HAT for Pi Zero | own MCU (MAX17043 on board, not addressed), `gauge/dfr0528.rs` | 0x10 | voltage, state of charge | nothing | yes, up to 1.6 A |

A reading a module does not measure is never published; the Hub and the dashboard show it as
"not measured by this gauge". A remaining energy in Wh is always an estimate.

## Register facts used by the drivers

**MAX17043** (DFRobot_MAX17043 and SparkFun MAX1704x libraries; the Analog Devices datasheet was
not reachable when this was written, so these values are **to be confirmed against it**):
`VCELL` 0x02, 12 bits in bits 15-4, 1.25 mV; `SOC` 0x04, high byte percent, low byte 1/256 %;
`MODE` 0x06 (quick start 0x4000); `VERSION` 0x08; `CONFIG` 0x0C, default 0x971C: RCOMP high byte,
SLEEP bit 7, ALRT bit 5, ATHD bits 4-0 (32 minus the percent, 0x1C = 4 %); `COMMAND` 0xFE (POR
0x5400). The driver never sends quick start or a power-on reset, leaves RCOMP as it is, clears
ALRT when it sees it, and with `low_power` sets SLEEP after a reading and clears it, then waits
1 s, before the next. Asleep it tracks no charge (SparkFun). The first charge estimate comes about
1 s after power-up (SparkFun), so a reading in the Node's first second is `suspect`. It measures
no current.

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
| V1.2 (value not documented) | below 5 % | by itself at 7 % with a charger |
| V1.3 (value not documented) | as V1.2 | as V1.2 |

The Hub reads the version the Node reports (`firmware` in the capabilities) and keeps its
critical level at least 5 points above the cut-off; for an unknown version it assumes the 10 % of
V1.0. A Node that goes dark is still only `node.offline`: an absence never names a cause.

## Battery profiles

| Profile | Status | Figures (maker) |
| --- | --- | --- |
| `laskakit-lipol-6060100-5000` | planned, not bought | 1S LiPo, 3.7 V, 4.2 V max, 5000 mAh, 18.5 Wh, protection cutting off at 3.0 V, JST-PH 2.0, charge up to 2 A, 100 x 60 x 6 mm ([LaskaKit](https://www.laskakit.cz/en/ehao-lipol-baterie-6060100-5000mah-3-7v/)) |
| `generic-lipo-1s` | template | 1S LiPo or Li-ion to 4.2 V; the owner sets the capacity |

A profile is a `battery` block in a `parts` entry of [catalog.json](catalog.json). Another battery
is another entry; no driver, firmware or rule changes. Choosing one on the Node's Energy page fills
capacity, cell voltage, energy, the lowest voltage (cut-off + 0.2 V) and the highest (4.25 V) where
the owner left them empty; the capacity stays editable.

### LaskaKit 6060100 against the three gauges

| Point | DFR0563 (MAX17043) | Babysitter (BQ27441-G1A) | DFR0528 |
| --- | --- | --- | --- |
| Chemistry, voltage | 2.5-4.2 V cell input (DFRobot): fits | G1A is for 4.2 V cells: fits. G1B would misjudge it and is refused | "3.7 V lithium battery": fits |
| Charge current | does not charge | 100 / 500 / 1500 mA, all under the cell's 2 A | up to 1.6 A, under 2 A |
| Charge voltage | - | BQ24075, 4.2 V (taken from the 3.3-4.2 V battery range on the schematic; the BQ24075 datasheet was not read) | not stated |
| Protection, cut-off | 3.0 V protection below the module's 2.5 V lower range | protection at 3.0 V is below the stated 3.3 V battery range: warning, the charger pre-charges a deep cell | the HAT cuts its output at 5-10 % first |
| Terminate Voltage | - | 3200 mV: 0.2 V above the protection, so 0 % comes before the protection opens | - |
| Design parameters | - | 5000 mAh, 18 500 mWh (both inside the gauge's limits), Taper Rate from the charge current: 500 mA gives 50 mA termination (10 %, estimated), 55 mA taper, rate 909 | - |
| Connector | PH2.0 socket and KF396 screw terminal in parallel | 2-pin battery connector | PH2.0-2P |
| Polarity | not standard on LiPo packs: **measure** (the DFR0563 has an AO3400 and a REV BAT LED for a reversed cell) | **measure**, no protection against reversal is shown on the schematic | **measure**; not documented on the board |

The Hub runs the same comparison for every pairing ([`rhizo_domain::battery::compatibility`](../../crates/domain/src/battery.rs))
and shows it on the Energy page and as plan findings; refusals block the plan.

## Boards and supply paths

Board pins come from the board tables in `crates/board-resources` and the Bench Wiring parts:

| Board | SDA | SCL | 3.3 V | Supply input | Notes |
| --- | --- | --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 | GPIO3 (J1.5) | GPIO2 (J1.4), a strapping pin kept high by the pull-ups | J1.2 | 5V (J1.13) into the board's LDO | from one cell the LDO holds 3.3 V only well above 3.3 V plus its dropout: measure at 3.6 V; a buck-boost (TPS63070, catalog) covers the whole range |
| FireBeetle 2 ESP32-C6 | GPIO19 (P1.5) | GPIO20 (P1.4) | P1.2 | VIN (P1.1), into its own charger | has its own LiPo charger (0.5 A) and BAT socket; pin map not physically verified; headers loose |
| Raspberry Pi Pico 2 W | GP4 (pin 6) | GP5 (pin 7) | 3V3(OUT) pin 36, under 300 mA | VSYS pin 39, 1.8-5.5 V | USB reaches VSYS through Schottky D1; a second source through its own Schottky (Pico 2 W datasheet, Powering); GPIOs 3.3 V only |

Rules for every combination:

- **One common ground** between the module, the board and the cell's negative.
- **Pull-ups to 3.3 V only.** DFR0563: 10 kΩ to its own 3.3 V regulator (schematic V1.0).
  Babysitter: 4.7 kΩ to V_PU, an external pin (1.62-6 V): wire it to the board's 3.3 V. DFR0528:
  pull-ups and the MCU's logic level are not stated: measure SDA and SCL with the HAT alone; above
  3.4 V it needs a level shifter.
- **No back-feed with USB.** A second supply goes to VSYS (Pico) or 5V/VIN (ESP32 boards) through
  a Schottky diode (or the datasheet's P-FET circuit) so that USB and the battery path never feed
  each other. Check the diode is reverse biased with USB connected, and that unplugging USB does
  not reset the Node.
- **One charger per cell.** The FireBeetle 2 ESP32-C6 has its own: with the Babysitter its BAT
  socket stays empty, with the DFR0563 the cell sits on the FireBeetle's BAT socket and the gauge
  only senses it.
- **The DFR0528 is a Raspberry Pi Zero HAT**, not a Pico or ESP32 board accessory. It is wired by
  its header (5 V pin 2, GND pin 6, SDA pin 3, SCL pin 5, inferred from the Raspberry Pi layout;
  DFRobot gives no table) and never plugged onto a board. Its 3V3 pins 1 and 17 pass a Pi's 3.3 V
  through and stay free. Its 5 V boost output goes to VSYS or 5V through a Schottky diode. 0x10 is
  also the VEML7700's address: the two cannot share a bus, and the Hub and the Node both refuse it.
- **The DFR0563 powers its MAX17043 from the Node's 3.3 V**, so the gauge restarts and estimates
  afresh whenever the Node does. It neither charges the cell nor switches the load.

Walkthroughs (Bench Wiring, generated by `scripts/gen-gauge-walkthroughs.py`, all unverified):

| Module | ESP32-C3-DevKitM-1 | FireBeetle 2 ESP32-C6 | Pico 2 W |
| --- | --- | --- | --- |
| DFR0563 | `gauge-dfr0563-esp32c3` | `gauge-dfr0563-esp32c6` | `gauge-dfr0563-pico2w` |
| Babysitter | `gauge-babysitter-esp32c3` | `gauge-babysitter-esp32c6` | `gauge-babysitter-pico2w` |
| DFR0528 | `gauge-dfr0528-esp32c3` | `gauge-dfr0528-esp32c6` | `gauge-dfr0528-pico2w` |

Bench Wiring's electrical check reports no error on any of them; what it leaves open (cell
polarity, the FireBeetle's unsoldered headers, the diode's rating, the HAT's pull-ups) is the
physical check list below.

## Self-consumption and sleep

| Module | Chip current | Low-power behaviour |
| --- | --- | --- |
| MAX17043 / DFR0563 | 50 µA operating (DFRobot); sleep current not read | `low_power`: sleep between readings, 1 s wake; no charge tracking asleep. On the DFR0563 add the regulator and the LED |
| BQ27441 / Babysitter | 93 µA normal, 21 µA sleep (TI) | sleeps by itself below 10 mA and keeps gauging; the Babysitter's charger and LEDs add to it |
| DFR0528 | not stated | no documented sleep; its boost converter runs while the output is on |

These currents count for a deep-sleeping Node; the estimate takes them from the board model, not
from these figures, until they are measured.

## Physical checks before use

1. Measure the cell: voltage 3.0-4.2 V, label, plug polarity against each module's + and -.
2. DFR0563: REV BAT LED off with the cell in; VCC 3.3 V; first reading after 1 s; voltage within
   0.05 V of the meter.
3. Babysitter: S2 position and the real charge current (meter in series); V_PU on 3.3 V; OUT with and
   without USB; CHEM_ID 0x0128 reported; parameters written; cell pulled for 10 s and the restore
   seen; full-charge capacity after a full cycle.
4. DFR0528: SDA and SCL idle level with the HAT alone; firmware version as reported; 5 V output
   under the Node's load; behaviour at the cut-off and the restart, once, supervised.
5. Every board: diode direction and back-feed with USB connected; no reset when USB is pulled;
   3V3 rail at the lowest cell voltage (DevKitM-1 LDO dropout); I2C bus with the other parts on it.
6. Self-consumption of each module at the cell, Node asleep.
7. MAX17043 register map against the Analog Devices datasheet.

## Sources

- MAX17043: [datasheet](https://www.analog.com/media/en/technical-documentation/data-sheets/MAX17043-MAX17044.pdf)
  (not reachable when written), [DFR0563 wiki](https://wiki.dfrobot.com/dfr0563/),
  [DFR0563 schematic](https://dfimg.dfrobot.com/wiki/20187/DFR0563_gravity-max17043-37v-lithium-battery-fuel-gauge-module_schematics_V1.0.pdf),
  [DFRobot_MAX17043](https://github.com/DFRobot/DFRobot_MAX17043),
  [SparkFun MAX1704x library](https://github.com/sparkfun/SparkFun_MAX1704x_Fuel_Gauge_Arduino_Library)
- BQ27441: [product](https://www.ti.com/product/BQ27441-G1), [datasheet](https://www.ti.com/lit/ds/symlink/bq27441-g1.pdf),
  [TRM SLUUAC9](https://www.ti.com/lit/pdf/SLUUAC9), [quickstart SLUUAP7](https://www.ti.com/lit/ug/sluuap7/sluuap7.pdf),
  [Babysitter schematic](https://cdn.sparkfun.com/assets/learn_tutorials/5/3/0/sparkfun-battery-babysitter-v10-schematic.pdf),
  [SparkFun BQ27441 library](https://github.com/sparkfun/SparkFun_BQ27441_Arduino_Library),
  [leftger/bq27441](https://github.com/leftger/bq27441)
- DFR0528: [wiki](https://wiki.dfrobot.com/dfr0528), [registers and versions](https://wiki.dfrobot.com/dfr0528/docs/19883),
  [example code](https://wiki.dfrobot.com/dfr0528/docs/19884)
- Pico 2 W: [datasheet](https://pip-assets.raspberrypi.com/categories/1088-raspberry-pi-pico-2-w/documents/RP-008304-DS-4-pico-2-w-datasheet.pdf),
  [schematic](https://pip-assets.raspberrypi.com/categories/1088-raspberry-pi-pico-2-w/documents/RP-008306-DS-1-pico-2-w-schematic.pdf)
- LaskaKit 6060100: [product page](https://www.laskakit.cz/en/ehao-lipol-baterie-6060100-5000mah-3-7v/)
  (figures as given in the request; the page itself was not opened)
