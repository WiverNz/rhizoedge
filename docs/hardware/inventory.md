# Rhizo Edge - hardware inventory

**The source of truth for what hardware the project owns, has ordered or plans
to use, and how far each item is integrated.** Updated 2026-12-22.

- **Pinouts, contact functions and electrical limits** live in the Bench Wiring
  catalog (`GET http://localhost:8765/api/catalog`, see [AGENTS.md](../../AGENTS.md)
  §Bench Wiring). The `BW` column is the catalog part type and inventory id;
  this file does not repeat pin tables.
- **Bring-up steps** for each item: [bring-up.md](bring-up.md).
- **Bench assembly history and procurement notes**:
  [home-node-hardware-guide.md](home-node-hardware-guide.md).
- No personal, payment, shipping or order data is recorded here.

Status: **owned** (on hand), **ordered** (paid, not yet delivered), **planned**
(intended, not ordered). Verification columns use these terms only:

| Term | Meaning |
|---|---|
| implemented | Code exists on the path named |
| build verified | The firmware image or crate compiles for that target |
| tests passed | Focused automated tests pass (host, simulator or Edge) |
| simulator verified | The simulator exercises the path end to end |
| physically verified | Recorded evidence on real hardware exists |
| awaiting hardware | Software done as far as possible; needs the part |
| blocked | Missing information or a technical dependency |

A compilation, a simulator run or a diagram is **never** physical verification.

## Controllers

| Item | Qty | Status | BW | Firmware support | Software | Physical |
|---|---:|---|---|---|---|---|
| Espressif ESP32-C3-DevKitM-1-N4X (ESP32-C3-MINI-1, 4 MB) | 2 | owned | `esp` MCU-01 | Reference profile `board-devkitm1`: pump, 2 light channels (GPIO10, GPIO4), tank and leak contacts, I2C (SDA 3, SCL 2), RS485 UART1 (18/19), rails 6/7. No pin left for a high-level switch | build verified, tests passed | Board #1 flashed and running with SEN0601 (M10). Pump output boot behavior: **not verified** (M11-009) |
| Raspberry Pi Pico 2 WH, SC1634 (RP2350, CYW43439) | 2 | ordered | `rp2350w` ORDER-16 | Shared logic (`node-app`) builds `no_std` for `thumbv8m.main-none-eabihf`. **No `rp2350-node` image yet**; see [ADR-022](../adr/022-rp2350-firmware-family.md) and §Remaining work | build verified (logic only) | awaiting hardware; blocked on the RP2350 firmware crate |
| DFRobot FireBeetle 2 ESP32-C6, DFR1075 (4 MB) | 1 | ordered | `esp32c6firebeetle` ORDER-17 | Profile `board-firebeetle2-esp32c6`, pin map from the vendor schematic | build verified (C6 image, clippy clean) | awaiting hardware |
| Seeed Studio XIAO ESP32-C6, 113991254 | 1 | ordered | `esp32c6xiao` ORDER-19 | Profile `board-xiao-esp32c6`, RF switch GPIO3/14 driven low | build verified | awaiting hardware; headers must be soldered |
| Olimex ESP32-C6-DevKit-Lipo (rev B) | 1 | ordered | `esp32c6devkitlipo` ORDER-18 | Profile `board-olimex-esp32c6-devkit-lipo` | build verified | awaiting hardware |

All ESP32-C6 pin maps are documentation-derived. ESP32-C6 support is a
proposed [ADR-007](../adr/007-esp32-rust-framework-and-toolchain.md) amendment.

## Sensors

| Item | Qty | Status | BW | Interface, supply | Integration | Software | Physical |
|---|---:|---|---|---|---|---|---|
| DFRobot SEN0601 soil moisture, temperature, EC | 3 | owned | `sen0601` SENSOR-01 | RS485 Modbus RTU via DFR0845, 9600 8N1, addr 1 factory; 5-30 V | Adapter table entry `sen0601`, up to 3 addresses, calibration, Edge, UI charts | tests passed | **physically verified** for one sensor (M10, 2026-12-20). Multi-sensor bus: not verified |
| DFRobot SEN0641 PAR (PPFD 0-2500 µmol/m²/s) | 1 | ordered | `sen0641` ORDER-01 | RS485 Modbus RTU, **4800 baud addr 1 factory**; 5-30 V, <10 mA | Driver `env::sen0641`, shared RS485 bus, kind `ppfd`, Edge DLI, UI panel, simulator | tests passed, simulator verified | awaiting hardware. Must be set to 9600 baud and a free address first |
| Adafruit 4162 VEML7700 lux | 1 | ordered | `veml7700` ORDER-03 | I2C 0x10 fixed; 3-5 V | Driver `env::veml7700`, kind `illuminance`, Edge, UI, simulator | tests passed, simulator verified | awaiting hardware. Resolution constant to confirm |
| Adafruit 5665 SHT45 air temperature and humidity | 1 | ordered | `sht45` ORDER-02 | I2C 0x44 fixed; 3-5 V | Driver `env::sht45`, kinds `ambient_temperature`, `ambient_humidity`, Edge VPD, UI, simulator | tests passed, simulator verified | awaiting hardware |
| Adafruit 4226 INA260 current, voltage, power | 3 (1 owned + 2 ordered) | owned + ordered | `ina260` MON-01, ORDER-04 | I2C 0x40-0x45 (A0/A1 jumpers); bus 0-36 V, ±15 A | Driver `env::ina260`, up to 4, kinds `load_*`, Edge energy, UI, simulator | tests passed, simulator verified | awaiting hardware (the owned unit is unwired) |
| DFRobot SEN0454 water leak detector | 2 (1 owned + 1 ordered) | owned + ordered | `sen0454` LEAK-01, ORDER-06 | Relay COM/NO/NC; supply 7-18 V | Leak contact input, inversion option, `leak_state`, pump veto and in-run stop, simulator | tests passed, simulator verified | not verified. Wire colours differ between sources |
| DFRobot SEN0368 non-contact level switch | 2 | ordered | `sen0368` ORDER-07 | Switch output, level not documented; supply 5-12 V | Reservoir minimum (tank contact) and high (`tank_high`) inputs, inversion option, simulator | tests passed, simulator verified | awaiting hardware. **Needs a level interface before a 3.3 V GPIO** |
| Standex-Meder LS03-1A66-PA-500W float switch | 1 | owned | `float` LEVEL-01 | Reed contact | Tank contact input, `tank_level` 0/100 | tests passed | not verified |
| SH1106 1.3" OLED, 128x64 | 3 | owned | `sh1106` UI-01 | I2C 0x3C/0x3D unverified | Bench probe example only | - | not verified |

## Actuators and lighting

| Item | Qty | Status | BW | Interface, supply | Integration | Software | Physical |
|---|---:|---|---|---|---|---|---|
| DFRobot DFR0523 peristaltic pump with driver | 1 | owned | `dfr0523` ACT-01 | Servo pulses on D, 50 Hz, stop 1500 µs, forward 600 µs; 5-6 V, 1.8 A, 2.5 A peak | Full watering path: gate, run guard, arming, cooldown, budgets, leak/tank veto, calibrate, Edge manual and automatic, simulator | tests passed, simulator verified | **not verified**: boot/reset pulse capture (M11-009), dose calibration (M11-010) |
| DFRobot DFR0457 MOSFET power controller | 3 (1 owned + 2 ordered) | owned + ordered | `dfr0457` ACT-02, ORDER-05 | High-side P-MOSFET via optocoupler, control 3.3-10 V high = on, PWM ≤1 kHz; 5-36 V, ≤20 A | Light channels (`LightOutput`), 500 Hz PWM, off at boot | build verified, tests passed | awaiting hardware |
| Secret Jardin Cosmorrow COP20FS 20 W full spectrum | 2 | planned | `cop20fs` PLAN-01 | 24 V DC, 0.78 A, 5.5x2.1 mm; 53 µmol/s | Leased `command.light`, Edge manual and schedule, UI, simulator | tests passed, simulator verified | not ordered. PWM dimming not documented by the maker |
| Secret Jardin Cosmorrow COM20 24 V supply | 2 | planned | `com20` PLAN-02 | 100-220 V in, 24 V DC out, 20 W max; not dimmable | One per lamp, switched on its 24 V side | - | not ordered |

## Communication, power and test equipment

| Item | Qty | Status | BW | Role | Software | Physical |
|---|---:|---|---|---|---|---|
| DFRobot DFR0845 isolated RS485-UART | 1 | owned | `dfr0845` COMM-01 | Shared RS485 bus for SEN0601 and SEN0641 | tests passed | physically verified with one SEN0601 (M10) |
| DFRobot FIT0737 USB-RS485 | 1 | owned | `fit0737` COMM-02 | PC-side readdressing of SEN0601/SEN0641 | - | - |
| GlobTek TR9CB3000LCP-N(R6B) 5.95 V 18 W | 1 | owned | `dc595` POWER-03 | Pump supply | - | connector and polarity unverified |
| Seeed 110061506 12 V 2 A | 1 | owned | `dc12` POWER-04 | Sensors (SEN0601, SEN0641, SEN0454, SEN0368) | - | polarity unverified |
| Adafruit 6091 bq25185 charger, SparkFun COM-15208 TPS63070, Adafruit 5366 solar panel | 1 each | owned | POWER-01/02/05 | Deferred battery and solar experiments (ADR-018) | - | - |
| RIGOL DHO814, PicoScope 2205A, PeakTech P 4390, P6100 probes | 1 each | owned | TEST-01..04 | Pre-power and boot-pulse measurements | - | DHO814 verified ([runbook](rigol-dho814.md)) |
| ReSpeaker XVF3800 | 1 | owned | `xvf3800` AUDIO-01 | Separate audio experiment | - | - |

## Prototyping material

No firmware involved. For the soldered carrier described in the
[hardware guide](home-node-hardware-guide.md#board-expansion-and-prototype-assembly).

| Item | Qty | Status | BW | Use |
|---|---:|---|---|---|
| BusBoard BB830 breadboard | 1 | owned | `bb830` PROTO-01 | 3.3 V signal prototyping only |
| SparkFun PRT-12615 full-size breadboard | 2 | ordered | `prt12615` ORDER-08 | Second bench; Pico 2 WH breadboard trial |
| Adafruit 1606 Perma-Proto full-size PCB | 2 | ordered | `permaProtoFull` ORDER-09 | Soldered carrier with socketed controller |
| Adafruit 5583 female socket headers (2x20) | 4 | ordered | `socketStrip` ORDER-10 | Removable Pico 2 WH or ESP board on the carrier |
| Sullins PRPC040SAAN-RC male pin headers, 40 pin | 10 | ordered | `pinHeader` ORDER-11 | XIAO headers, breakout pins |
| Würth 691210910002 / 003 / 004 screw terminals, 2.54 mm, 2/3/4 pin | 6 / 4 / 6 | ordered | `terminal254` ORDER-12..14 | Sensor and logic wiring on the carrier. **2.54 mm terminals are not rated for the pump or lamp currents**; check the rating before carrying more than signal current |
| Adafruit 1311 22 AWG solid hook-up wire, 6 x 25 ft | 1 | ordered | ORDER-15 (not a device) | Carrier wiring, signal level |
| SparkFun 10969 resistor kit | 1 | owned | `resistor` PROTO-02 | 10 kΩ pull-downs on pump and light pins; pull-ups |
| Jumper sets, USB cables, cable glands, vent | various | owned | WIRE-01..04, USB-01..06, CASE-01/02 | As named |

## I2C and RS485 address plan

| Bus | Device | Address | Conflict |
|---|---|---|---|
| I2C | VEML7700 | 0x10 fixed | none |
| I2C | SHT45 | 0x44 fixed | an INA260 with A1 bridged is also 0x44: firmware refuses that combination |
| I2C | INA260 #1 / #2 / #3 | 0x40 / 0x41 (A0) / 0x45 (A0+A1) | use these three; 0x44 is the SHT45 |
| I2C | SH1106 | 0x3C or 0x3D, unverified | none expected |
| RS485 | SEN0601 x3 | 1, 2, 3 | factory 1: readdress one at a time |
| RS485 | SEN0641 | 10 | factory 1 at **4800**: set 9600 and address 10 on the FIT0737 first |

## Remaining integration work

- **RP2350 firmware crate** (`firmware/rp2350-node`): blocked on ADR-022
  acceptance, Embassy version selection, the CYW43439 firmware blobs and an
  MQTT client choice. The shared logic is ready.
- **Physical verification** of every item marked so, in the order in
  [bring-up.md](bring-up.md#recommended-order).
- **PWM dimming** of the COP20FS: measure before enabling `dim` on a channel.
- **VEML7700 resolution** constant against the delivered part's datasheet.
- **SEN0368 output level** and the interface circuit to a 3.3 V GPIO.
