# Rhizo Edge - hardware inventory

**The source of truth for what hardware the project owns, has ordered or plans
to use, and how far each item is integrated.** Updated 2027-01-01.

Growing materials in use are indexed by [plant](../README.md#living-plants).
[Idunn's material record](../plants/idunn.md#pot-and-growing-materials) holds
the Florus pot, COMPO, SERAMIS and Westland specifications and quantities.

- **Pinouts, contact functions and electrical limits** live in the Bench Wiring
  catalog (`GET http://localhost:8765/api/catalog`, see [AGENTS.md](../../AGENTS.md)
  §Bench Wiring). The `BW` column is the catalog part type and inventory id;
  this file does not repeat pin tables.
- **Bring-up steps** for each item: [bring-up.md](bring-up.md).
- **Power data, measurement procedures and the autonomous Node 2**: [power.md](power.md).
- **Bench assembly history and procurement notes**:
  [home-node-hardware-guide.md](home-node-hardware-guide.md).
- No personal, payment, shipping or order data is recorded here.

On 2026-12-29 the owner reported delivery of DigiKey ORDER-01..07 and
the six Reichelt items below. All 10 DigiKey units and all six Reichelt
lines match the documented quantities. All are available for future prototypes.
None of these additions is connected, assigned or physically verified.
The original MON-01, ACT-02 and LEAK-01 each account for one earlier unit.

Status: **owned** (on hand), **received** (delivered, not yet checked against
the order), **ordered** (paid, not yet delivered), **planned** (intended, not
ordered). The owner's five stages map to the columns: ordered and received in
*Status*; driver implemented and simulator verified in *Software*; hardware
verified in *Physical*. Verification columns use these terms only:

| Term | Meaning |
| --- | --- |
| implemented | Code exists on the path named |
| build verified | The firmware image or crate compiles for that target |
| tests passed | Focused automated tests pass (host, simulator or the Hub) |
| simulator verified | The simulator exercises the path end to end |
| physically verified | Recorded evidence on real hardware exists |
| awaiting hardware | Software done as far as possible; needs the part |
| blocked | Missing information or a technical dependency |

A compilation, a simulator run or a diagram is **never** physical verification.

## Controllers

| Item | Qty | Status | BW | Firmware support | Software | Physical |
| --- | ---: | --- | --- | --- | --- | --- |
| Espressif ESP32-C3-DevKitM-1-N4X (ESP32-C3-MINI-1, 4 MB) | 2 | owned | `esp` MCU-01 | Reference profile `board-devkitm1`: pump, 2 light channels (GPIO10, GPIO4), tank and leak contacts, I2C (SDA 3, SCL 2), RS485 UART1 (18/19), rails 6/7. No pin left for a high-level switch | build verified, tests passed | Board #1 flashed and running with SEN0601 (M10). Pump output boot behavior: **not verified** (M11-009) |
| Raspberry Pi Pico 2 WH, SC1634 (RP2350, CYW43439, headers fitted) | 2 | 1 delivered 2026-12-27 (the other not reported yet) | `rp2350w` ORDER-16 | Image `firmware/rp2350-node`, profile `board-pico2w` (Embassy, [ADR-022](../adr/022-rp2350-firmware-family.md), Proposed): pump GP15, lights GP16/GP17, contacts GP10/11/12, I2C GP4/GP5, RS485 UART0 GP0/GP1, USB serial console, state in the last 64 KiB of flash. Two slots behind `firmware/rp2350-boot`; battery mode experimental; no offline policy | runs on the delivered board as Node `node-86d3d4` (USB only): flash with picotool, provisioning, Wi-Fi, MQTT, Hub setup, restart, diagnostics, watchdog reset, session recovery, signed updates over Wi-Fi with rollback, timer wake from deep sleep after a power-on reset ([bring-up](bring-up.md#raspberry-pi-pico-2-wh-rp2350w-one-running-since-2026-12-27)) | nothing on the headers. Pin map from the datasheet, not checked on the board. Pre-power checks in ADR-022 apply |
| DFRobot FireBeetle 2 ESP32-C6, DFR1075 (4 MB) | 1 | ordered | `esp32c6firebeetle` ORDER-17 | Profile `board-firebeetle2-esp32c6`, pin map from the vendor schematic | build verified (C6 image, clippy clean) | awaiting hardware |
| Seeed Studio XIAO ESP32-C6, 113991254 | 1 | ordered | `esp32c6xiao` ORDER-19 | Profile `board-xiao-esp32c6`, RF switch GPIO3/14 driven low | build verified | awaiting hardware; headers must be soldered |
| Olimex ESP32-C6-DevKit-Lipo (rev B) | 1 | ordered | `esp32c6devkitlipo` ORDER-18 | Profile `board-olimex-esp32c6-devkit-lipo` | build verified | awaiting hardware |
| DFRobot FireBeetle 2 ESP32-S3 N16R8 with camera, DFR0975 | 1 | ordered | - ORDER-20 | ESP32-S3 (Xtensa), 16 MB flash, 8 MB PSRAM, camera connector; resource plan and two-slot layout in [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) | Allocator, camera driver and photo ingest in software; **no ESP32-S3 image**: no Xtensa Rust toolchain at MSRV 1.101.0 ([M13-046](../issues/M13/046-esp32-s3-chip-and-toolchain.md)) | awaiting hardware; bring-up [M13-055](../issues/M13/055-dfr0975-bench-bring-up.md) |
| Seeed Studio XIAO ESP32-S3 Sense, 113991115 | 1 | ordered (backordered) | - ORDER-21 | ESP32-S3 (Xtensa), 8 MB PSRAM, camera on board; pins are exactly enough without the SD card (ADR-031) | As the DFR0975 | awaiting hardware; bring-up M13-054 |

All ESP32-C6 pin maps are documentation-derived. ESP32-C6 support is a
proposed [ADR-007](../adr/007-esp32-rust-framework-and-toolchain.md) amendment.

## Sensors

| Item | Qty | Status | BW | Interface, supply | Integration | Software | Physical |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| DFRobot SEN0601 soil moisture, temperature, EC | 3 | owned | `sen0601` SENSOR-01 | RS485 Modbus RTU via DFR0845, 9600 8N1, addr 1 factory; 5-30 V | Adapter table entry `sen0601`, up to 3 addresses, calibration, Hub, UI charts | tests passed | **physically verified** for one sensor (M10, 2026-12-20). Multi-sensor bus: not verified |
| DFRobot SEN0641 PAR (PPFD 0-2500 µmol/m²/s) | 1 | owned | `sen0641` ORDER-01 | RS485 Modbus RTU, **4800 baud addr 1 factory**; 5-30 V, <10 mA | Driver `env::sen0641`, shared RS485 bus, kind `ppfd`, Hub DLI, UI panel, simulator | tests passed, simulator verified | unwired, unverified. Must be set to 9600 baud and a free address first |
| Adafruit 4162 VEML7700 lux | 1 | owned | `veml7700` ORDER-03 | I2C 0x10 fixed; 3-5 V | Driver `env::veml7700`, kind `illuminance`, Hub, UI, simulator | tests passed, simulator verified | unwired, unverified. Resolution constant to confirm |
| Adafruit 5665 SHT45 air temperature and humidity | 1 | owned | `sht45` ORDER-02 | I2C 0x44 fixed; 3-5 V | Driver `env::sht45`, kinds `ambient_temperature`, `ambient_humidity`, Hub VPD, UI, simulator | tests passed, simulator verified | unwired, unverified |
| Adafruit 4226 INA260 current, voltage, power | 3 | owned | `ina260` MON-01, ORDER-04 | I2C 0x40/0x41/0x44/0x45 (A0/A1 jumpers); bus 0-36 V, ±15 A | Driver `env::ina260`, up to 4, kinds `load_*`, Hub energy, UI, simulator | tests passed, simulator verified | unwired, unverified |
| DFRobot SEN0454 water leak detector | 2 | owned | `sen0454` LEAK-01, ORDER-06 | Relay COM/NO/NC; supply 7-18 V | Leak contact input, inversion option, `leak_state`, pump veto and in-run stop, simulator | tests passed, simulator verified | not verified. Wire colours differ between sources |
| DFRobot SEN0368 non-contact level switch | 2 | owned | `sen0368` ORDER-07 | Switch output, level not documented; supply 5-12 V | Reservoir minimum (tank contact) and high (`tank_high`) inputs, inversion option, simulator | tests passed, simulator verified | unwired, unverified. **Needs a level interface before a 3.3 V GPIO** |
| Standex-Meder LS03-1A66-PA-500W float switch | 1 | owned | `float` LEVEL-01 | Reed contact | Tank contact input, `tank_level` 0/100 | tests passed | not verified |
| Binghe SH1106 1.3" OLED, 128x64, white | 3 | owned | `sh1106` UI-01 | I2C 0x3C or 0x3D (jumper); 3.3 V | `node-app::display` SH1106 driver and six-line status screen, monitoring only; `provision oled 0x3c`; ESP32-C3, ESP32-C6 and Pico images | tests passed, build verified | 0x3C answered on one module with the bench probe (`examples/oled_probe.rs`). The image's display path: not verified |

## Actuators and lighting

| Item | Qty | Status | BW | Interface, supply | Integration | Software | Physical |
| --- | ---: | --- | --- | --- | --- | --- | --- |
| DFRobot DFR0523 peristaltic pump with driver | 1 | owned | `dfr0523` ACT-01 | Servo pulses on D, 50 Hz, stop 1500 µs, forward 600 µs; 5-6 V, 1.8 A, 2.5 A peak | Full watering path: gate, run guard, arming, cooldown, budgets, leak/tank veto, calibrate, Hub manual and automatic, simulator; optional switched supply (M11-019) | tests passed, simulator verified | **not verified**: boot/reset pulse capture (M11-009), dose calibration (M11-010). Owner-reported photos 2026-12-24: driver V1.0, motor NKP-DE-B08D, D / + / - connector, green/red/black harness; mapping and harness rating unverified |
| DFRobot DFR0457 MOSFET power controller | 3 | owned | `dfr0457` ACT-02, ORDER-05 | High-side P-MOSFET via optocoupler, control 3.3-10 V high = on, PWM ≤1 kHz; 5-36 V, ≤20 A | Light channels (`LightOutput`), 500 Hz PWM, off at boot. Pump driver supply switch: `provision pump-switch dfr0457`, GPIO4 on the DevKitM-1, on only during a dose (M11-019, ADR-032). V1.0 schematic: no input pull-down, the power GND terminal must be wired | build verified, tests passed | unwired, unverified; off-state and back-feed through D not measured |
| Secret Jardin Cosmorrow COP20FS 20 W full spectrum | 2 | ordered, invoiced | `cop20fs` PLAN-01 | 24 V DC, 0.78 A, 5.5x2.1 mm, IP65, 47 cm; 53 µmol/s, 2.85 µmol/J (datasheet 2024-01-08) | Grow Light Component (PRD 170): leased `command.light`, Hub manual, schedule and Adaptive Eco, Hub and Node limits, verification, statistics, UI, simulator with lamp faults | tests passed, simulator verified | Receipt unconfirmed. [Manufacturer FAQ](https://www.secretjardin.com/faq/) confirms 100 Hz-3 kHz PWM after the supply. 500 Hz on DFR0457 fits, physically untested |
| DFRobot Gravity SEN0575 tipping-bucket rain gauge | 1 | ordered | `sen0575` ORDER-22 | I2C 0x1D fixed or UART; 3.3-5.5 V, <3 mA; about 0.28 mm per tip; adapter not waterproof | Rain Sensor Component (PRD 190): driver, provisioning, Hub rain state, plant location, rain-aware watering, UI, simulator | tests passed, simulator verified, build verified | awaiting hardware |
| Secret Jardin Cosmorrow COM20R1 supply with accessories (COM20, 1x 20 W) | 2 | ordered, invoiced | `com20` PLAN-02 | 100-220 V in, 24 V DC out, 20 W max, plug 5.5x2.1x10 mm, 0-40 °C; not dimmable | One per lamp, switched on its 24 V side; recorded as the lamp's supply | - | Receipt and polarity unconfirmed. [COM20 sheet](https://www.secretjardin.com/wp-content/uploads/2024/06/20240109-COSMORROW-POWER-SUPPLIES-DATASHEET.pdf) lists pole clips. Check actual AC label covers local mains before use |

## Communication, power and test equipment

| Item | Qty | Status | BW | Role | Software | Physical |
| --- | ---: | --- | --- | --- | --- | --- |
| DFRobot DFR0845 isolated RS485-UART | 1 | owned | `dfr0845` COMM-01 | Shared RS485 bus for SEN0601 and SEN0641 | tests passed | physically verified with one SEN0601 (M10) |
| DFRobot FIT0737 USB-RS485 | 1 | owned | `fit0737` COMM-02 | PC-side readdressing of SEN0601/SEN0641 | - | - |
| GlobTek TR9CB3000LCP-N(R6B) 5.95 V 18 W | 1 | owned | `dc595` POWER-03 | Pump supply | - | connector and polarity unverified |
| Seeed 110061506 12 V 2 A | 1 | owned | `dc12` POWER-04 | Sensors (SEN0601, SEN0641, SEN0454, SEN0368) | - | polarity unverified |
| Adafruit 6091 bq25185 charger, SparkFun COM-15208 TPS63070, Adafruit 5366 solar panel | 1 each | owned | POWER-01/02/05 | Deferred battery and solar experiments (ADR-018) | - | - |
| INIU P41-E2 power bank, 45 W, 10 000 mAh, 37 Wh (from Amazon ASIN B0CB1DC7GS; label not yet checked) | 1 | owned | POWER-06 (catalog `iniu-p41-e2`, no Bench Wiring type) | Supply of the ESP32-C3 Node since 2026-12-27; Node 2 bank ([power](power.md#the-power-bank-on-hand-iniu-p41-e2-power-06)) | Hub source description, cutoff script `bench-cutoff.py` | a third-party test reports a switch-off below about 30-50 mA; not measured here |
| RIGOL DHO814, PicoScope 2205A, PeakTech P 4390, P6100 probes | 1 each | owned | TEST-01..04 | Pre-power and boot-pulse measurements | - | DHO814 verified ([runbook](rigol-dho814.md)); P 4390 read over USB ([runbook](peaktech-p4390.md)) |
| ReSpeaker XVF3800 | 1 | owned | `xvf3800` AUDIO-01 | Separate audio experiment | - | - |
| Joy-IT DEBO USB-PD 4 / DEBO USB-PD 3 USB-PD trigger modules | 1 each | ordered | ORDER-26, ORDER-27 | Fixed supply voltage from a USB-PD charger | - | measure output unloaded before use |
| Adafruit 5991 USB Type C Power Delivery board (exact variant to confirm), Adafruit 5807 HUSB238 sink | 2 / 1 | ordered | ORDER-42, ORDER-43 | USB-PD power input; 5807 is I2C configurable | HUSB238 PD status read only over I2C 0x08 (`provision husb238 on`, `pd_voltage`, `pd_current`), never written: tests passed | awaiting hardware; measure output unloaded before use |
| Adafruit 4090 USB C breakout | 2 | ordered | ORDER-44 | USB-C 5 V and data breakout | - | - |
| Joy-IT DEBO BREAD POWER breadboard supply | 2 | ordered | ORDER-28 | 3.3 V / 5 V breadboard rails | - | - |
| Joy-IT DEBO DCDC DOWN 6, Joy-IT SBC-BUCK4 (10-40 V in, IP64) step-down | 1 each | ordered | ORDER-29, ORDER-30 | Logic rail from the 12 V or 24 V supply | - | set and measure output unloaded before use |
| SparkFun COM-15208 TPS63070 buck-boost (second unit) | 1 | ordered | ORDER-49 | 2 in total with POWER-02 | - | - |
| IMAXX H7120 inline mini blade fuse holder, 32 V | 2 | ordered | `bladeFuseHolder` ORDER-37 | Fusing pump and lamp supplies | - | - |
| FK1 mini blade fuse 3 A / [Littelfuse 0297003.WXT MINI](https://www.littelfuse.com/assetdocs/littelfuse_datasheet_297_mini32v.pdf?assetguid=42c9dd21-a88e-4328-8e67-2f832444faf1) blade fuse 3 A | 5 / 5 | ordered | ORDER-38, ORDER-48 | Fuses; both MINI, verify H7120 fit on receipt | - | - |

## Weighing, expansion boards and other circuit components

Ordered on 2026-12-28. Delivery and physical verification are pending.
The four additional Adafruit 4210 cables are included in ORDER-47 below.

| Item | Qty | Status | BW | Use and software |
| --- | ---: | --- | --- | --- |
| DFRobot Gravity KIT0176, HX711 with 1 kg load cell | 1 | ordered | `kit0176` ORDER-55 | I2C weighing kit, driver implemented and simulator verified |
| Adafruit 4538 NAU7802, 24-bit ADC | 2 | ordered (backordered) | `nau7802` ORDER-56 | Load cell interface, driver implemented and simulator verified |
| SparkFun SEN-14729 TAL220B, 5 kg | 1 | ordered | `tal220b` ORDER-57 | Bar load cell |
| Adafruit 4541, 5 kg | 1 | ordered | `loadCell4541` ORDER-58 | Four-wire load cell |
| Adafruit 6376 JST SH debug cable, female | 1 | ordered | ORDER-59 | Debug header adapter |
| Adafruit 6375 JST SH debug cable, male | 1 | ordered | ORDER-60 | Debug header adapter |
| DFRobot Gravity DFR0095 | 1 | ordered | ORDER-61 | Digital IR transmitter |
| Adafruit 1586 NeoPixel Ring, 24 RGB LEDs | 1 | ordered | ORDER-62 | Addressable lighting |
| Seeed Studio 103100142 Grove Shield for Pi Pico V1.0 | 1 | ordered | ORDER-63 | Pico Grove expansion |
| DFRobot DFR0848 | 1 | ordered | ORDER-64 | Gravity expansion for Pico |
| DFRobot DFR0924 | 1 | ordered | ORDER-65 | Terminal block board for Pico |
| DFRobot DFR0528 UPS HAT for Raspberry Pi Zero | 1 | ordered | `dfr0528` ORDER-66 | Backup power board, gauge driver implemented and simulator verified |
| MPD BH-18650-W | 1 | ordered | ORDER-67 | 18650 holder with leads, no cell included in the order |
| Adafruit 5580 MAX17048 | 1 | ordered | ORDER-68 | Li-ion / LiPo fuel gauge |
| Seeed Studio 103020312 | 1 | ordered | ORDER-69 | Grove Base for XIAO |
| Seeed Studio 103030356 | 1 | ordered | ORDER-70 | Expansion Base for XIAO |
| Adafruit 4209 JST SH 4-pin to male headers | 2 | ordered | ORDER-71 | I2C breakout cable |
| Adafruit 5626 PCA9548, STEMMA QT | 1 | ordered | ORDER-72 | Eight-channel I2C multiplexer |

## Prototyping material

No firmware involved. For the soldered carrier described in the
[hardware guide](home-node-hardware-guide.md#board-expansion-and-prototype-assembly).

| Item | Qty | Status | BW | Use |
| --- | ---: | --- | --- | --- |
| BusBoard BB830 breadboard | 1 | owned | `bb830` PROTO-01 | 3.3 V signal prototyping only |
| SparkFun PRT-12615 full-size breadboard | 2 | ordered | `prt12615` ORDER-08 | Second bench; Pico 2 WH breadboard trial |
| Adafruit 1606 Perma-Proto full-size PCB | 2 | ordered | `permaProtoFull` ORDER-09 | Soldered carrier with socketed controller |
| Adafruit 5583 socket headers for Raspberry Pi Pico (female, 2 x 1x20 per pack, as listed by Adafruit; confirm on delivery) | 4 packs | ordered | `socketStrip` ORDER-10 | Removable Pico 2 WH on the carrier. In Bench Wiring, set `socketStrip` to 20 ways per strip; two strips carry one Pico |
| Sullins PRPC040SAAN-RC male pin headers, 40 pin | 10 | ordered | `pinHeader` ORDER-11 | XIAO headers, breakout pins |
| Würth 691210910002 / 003 / 004 screw terminals, 2.54 mm, 2/3/4 pin | 6 / 4 / 6 | ordered | `terminal254` ORDER-12..14 | Sensor and logic wiring on the carrier. **2.54 mm terminals are not rated for the pump or lamp currents**; check the rating before carrying more than signal current |
| Adafruit 1311 22 AWG solid hook-up wire, 6 x 25 ft | 1 | ordered | ORDER-15 (not a Node) | Carrier wiring, signal level |
| SparkFun 10969 resistor kit | 1 | owned | `resistor` PROTO-02 | 10 kΩ pull-downs on pump and light pins; pull-ups |
| SparkFun 12794 / 12795 / 12796 jumper wires, 6 in: M/F, M/M, F/F | 20 each | owned | WIRE-01..03 | Breadboard and header wiring, signal current only |
| Dupont female-to-female jumper set, 10-40 cm | 160 | owned | WIRE-04 | Header wiring; not for pump current |
| SparkFun 14724 USB 3.0 A to USB 3.0 Micro-B, 1 m | 2 | owned | USB-01 | **Not** the ESP32 Micro-B socket; do not force it |
| CNC Tech 102-1092-BL-00100 / 102-1492-BL-F0100 USB 2.0 A to Micro-B, 1 m | 1 / 2 | owned | USB-02, USB-03 | ESP32-C3 and Pico 2 WH to the PC |
| Delock 83901 USB 2.0 A to Micro-B, 2 m | 1 | owned | USB-04 | ESP32-C3 and Pico 2 WH to the PC |
| Delock 83881 / 83883 USB 2.0 A extension, 1 m / 2 m | 1 each | owned | USB-05, USB-06 | USB extension |
| Adam Tech CG-P-M16 cable gland, 4.5-8.5 mm | 3 | owned | CASE-01 | Enclosure cable entry |
| Amphenol LTW VENT-PS1NBK-N8002 vent, M12x1.5 | 1 | owned | CASE-02 | Enclosure pressure equalisation; no sensor |
| Schurter 6004.0225 EU mains to angled IEC C13 cord, 2.5 m | 1 | owned | MAINS-01 | For an adapter with an IEC C14 inlet; check before use |
| ELL STA 2,5 Solder-Ex desoldering braid, 2.5 mm x 1.6 m | 1 | owned | SOLDER-01 | Rework |
| ELP METALL metal desoldering pump | 1 | owned | SOLDER-02 | Rework |
| Weller WE1010 soldering station 70 W, ESD, with T0054104699 ET tip set | 1 + 1 set | ordered | ORDER-24, ORDER-25 | Soldering headers, terminals and the carrier |
| Chip Quik SMDSWLF.020 lead-free solder 0.5 mm, CQ4LF flux pen | 1 each | ordered | ORDER-51, ORDER-50 | Soldering |
| Adafruit 3718 PCB holder, DigiKey DKS-SLDCLN tip cleaner, Adafruit 3536 silicone mat, ZD-153 fume extractor | 1 each | ordered | ORDER-52, -53, -54, -40 | Soldering workplace |
| Delock 86278 heat-shrink assortment, 230 pieces | 1 | ordered | ORDER-39 | Insulating joints |
| WAGO 221-412 / 221-413 / 221-415 lever connectors, 2/3/5 conductors | 15 / 10 / 2 | ordered | `leverSplice2` ORDER-33, `leverSplice` ORDER-45, `leverSplice5` ORDER-34 | Splicing supply and load wires |
| DG381 3,5-2 / Phoenix Contact 5442248 PCB terminals, 2 pin, 3.5 mm | 4 / 4 | ordered | ORDER-32, ORDER-46 | Power wiring on the carrier; check the current rating before pump or lamp current |
| Stranded wire 4 x 0.50 mm², black/green/red/blue, 10 m | 1 | ordered | ORDER-35 | Supply and load wiring |
| Cliff FC681493 panel DC socket 5.5 x 2.5 mm, 5 A / 12 V | 2 | ordered | ORDER-31 | Enclosure power inlet. Does not mate with 5.5 x 2.1 mm plugs (COP20FS) |
| [Tensility 10-03671](https://www.tensility.com/products/10-03671) 5.5 x 2.5 mm DC jack cable | 2 | ordered | `dcJackCable25` ORDER-41 | DC pigtail for the GlobTek 5.95 V plug (M11 pump supply); confirm gender, size, gauge and which lead is the centre on delivery |
| Delock 83043 USB 2.0 C to C cable, 5 A, 0.5 m | 1 | ordered | ORDER-36 | USB-PD charger to trigger boards |
| Adafruit 4210 JST SH 4-pin cable (STEMMA QT / Qwiic) | 8 | ordered | ORDER-47 | I2C sensor wiring |

### Reichelt bench materials and tools

| Item | Qty | Status | BW | Use |
| --- | ---: | --- | --- | --- |
| [FREI STECKBOARD 3K5V](https://www.reichelt.de/de/de/shop/produkt/experimentier-steckboard_1920_500_kontakte-67681) | 1 | owned | `steckboard3k5v` PROTO-03 | EIC-406 layout, 235 x 185 mm aluminium base. Three 640-hole sections (L/M/R), five 100-hole distribution blocks (D1-D5) and four independent binding posts. With power off, check continuity within each group, across rail breaks and between sections. Label + and return by voltage. Colours do not establish polarity or continuity. Signals only, never DFR0523 power |
| [TESA 55224 WS](https://www.reichelt.de/de/de/shop/produkt/klettband_selbstklebend_1_m_x_20_mm_weiss-78936) | 1 roll | owned | CASE-03 | White self-adhesive hook-and-loop mounting tape, 1 m x 20 mm |
| [Delock 65421](https://www.reichelt.de/de/de/shop/produkt/kupplung_aussen_5_5_mm_innen_2_1_mm-127462) | 1 | owned | `dcJackScrew` POWER-07 | [Female 5.5 x 2.1 mm DC jack to two screw terminals](https://cdn-reichelt.de/documents/datenblatt/C160/DS_DELOCK65421.pdf), 5 mm pitch. See polarity check below |
| [WERA 05030104001](https://www.reichelt.de/de/de/shop/produkt/schraubendreher_kraftform_micro_schlitz_2_5_mm-169212) | 1 | owned | TOOL-01 | Kraftform Micro 2.5 mm slotted screwdriver for matching unpowered terminals. No live-work insulation assumed |
| [Delock 19519](https://www.reichelt.de/de/de/shop/produkt/klett-kabelbinder_l_150_x_b_12_mm_weiss_10_stueck-316408) | 1 pack | owned | CASE-04 | 10 reusable white hook-and-loop cable ties, 150 x 12 mm, for cable organisation |

For POWER-07 check fit and continuity unpowered. A centre-positive plug
should map centre to + and sleeve to -. Before attaching a load, measure
unloaded DC volts with red on + and black on -. Stop on reversed polarity,
unexpected voltage or loose fit. No cable cutting needed. Exclude the
2.5 mm GlobTek plug and any pump peak current without confirmed ratings.

## Socket test equipment

Keep the socket tester out of low-voltage diagrams.

| Item | Qty | Status | BW | Use |
| --- | ---: | --- | --- | --- |
| [BENNING SDT 1 (020053, listed as BENNING STD 1)](https://www.benning.de/sbd/POL/produkte/pruef-und-messtechnik/pruefgeraete-spannungspruefer/steckdosentester-sdt-1.html) | 1 | owned | TEST-05 | Socket, PE and 30 mA RCD tester. Read the [operating manual](https://www.benning.de/sbd/GER/produkte/pruef-und-messtechnik/pruefgeraete-spannungspruefer/steckdosentester-sdt-1.html?cid=196042&file=files%2Fbenning%2Fglobal_content%2Fdownloads%2Finstruction_manuals%2Fbenning_sdt_1_manual.pdf) before use |

SDT 1 is for qualified personnel on dry, earthed 230 V sockets for under
two minutes. Inspect and check on a known good socket before and after use.
PE + L indicates phase right (30 mA trip test orientation), N + PE phase
left. The manual flags all dark as possible open L, L alone as open N,
PE alone as open PE, N alone with warning as possible L/PE reversal and
all lit as a wiring fault. The LCD PE warning indicates possible hazardous
touch voltage. Any abnormal indication or failure to trip requires stopping
and calling an electrician. The test interrupts power. Insulation underfoot
can mask a PE hazard. It cannot detect N/PE reversal, prove absence of
voltage, measure trip time or certify the installation.

## I2C and RS485 address plan

Proposed only. Preserve the running SEN0601 at 9600 8N1, address 1.
Check actual bus occupants and jumper states individually before sharing.
See [bring-up](bring-up.md) for manufacturer links and pre-power checks.

| Bus | Device | Address | Conflict |
| --- | --- | --- | --- |
| I2C | VEML7700 | 0x10 fixed | none |
| I2C | SHT45 | 0x44 fixed | an INA260 with A1 bridged is also 0x44: firmware refuses that combination |
| I2C | INA260 #1 / #2 / #3 | 0x40 / 0x41 (A0) / 0x45 (A0+A1) | use these three; 0x44 is the SHT45 |
| I2C | SH1106 | 0x3C (bench probe, one module) or 0x3D | none. Three identical displays at one address cannot share a bus; the firmware drives one |
| RS485 | SEN0601 x3 | 1, 2, 3 | factory 1: readdress one at a time |
| RS485 | SEN0641 | 10 | factory 1 at **4800**: set 9600 and address 10 on the FIT0737 first |

## Remaining integration work

- **Pico 2 WH image** (`firmware/rp2350-node`): runs on one board since
  2026-12-27 (`node-86d3d4`, USB only). Still open: flash-state survival across
  a power cut and per update phase, a Wi-Fi outage, the pin map against the
  board, the ADR-022 pre-power checks before any pump power, a sleep wake after
  a boot ROM restart. Deliberately absent: offline-policy execution.
- **OLED status display**: verify the image's display path on one module, at
  the address the probe found.
- **Physical verification** of every item marked so, in the order in
  [bring-up.md](bring-up.md#recommended-order).
- **First light** on ESP32-C3 GPIO10 via [M13-037](../issues/M13/037-grow-light-bench-bring-up.md). ON/OFF from the UI first. PWM support is documented, bench confirmation and USB `dim` are separate from first light.
- **USB PD source**: the [INIU P41-E2 specifications](power.md#power-06-manufacturer-specifications)
  list 15 V at 3 A. This profile is unverified on POWER-06. The single-USB-C Water Node (ADR-032, M13-056) needs one of at least 30 W.
- **Independent pump stop**: the DFR0457 is driven by the same MCU. A stop the firmware
  cannot hold on (retriggerable timer in the enable line) is not in stock; needed before
  unattended watering, not for the supervised dose.
- **Lamp wiring parts**. Plan to interrupt one COM20R1 output lead on the 24 V side only. Reuse its original moulded plug. Keep the second kit intact. No additional DC adapters required. Reserve Delock 65421 for M11. Confirm ORDER-35, ORDER-45 and load path ≥1 A at 24 V DC ([bring-up](bring-up.md#dfr0457-and-cop20fs-with-com20-dfr0457-cop20fs-com20)).
- **Plant camera**: an Arducam Mega 3MP SPI camera (B0400, ORDER-23) is ordered and backordered, for the SPI camera driver of [M13-048](../issues/M13/048-esp32-camera-driver.md), besides the cameras of the two ESP32-S3 boards ([PRD 180](../prd/180-plant-camera-and-vision.md#hardware-proposals)). A second PAR sensor: proposal only.
- **VEML7700 resolution** constant against the delivered part's datasheet.
- **SEN0368 output level** and the interface circuit to a 3.3 V GPIO.
