# ESP32-S3 universal Node: boards, pins, resources and example configurations

**Status 2026-12-23:** analysis from the vendors' documentation. No ESP32-S3
board has been bought, built for or measured. Every pin plan here is
**documentation-derived and not hardware verified.**
**Decision:** [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) ·
**PRD:** [PRD 200](../prd/200-universal-esp32-s3-node-and-node-camera.md)

Sources read on 2026-12-23:

- Seeed wiki: [pin multiplexing](https://wiki.seeedstudio.com/xiao_esp32s3_pin_multiplexing/),
  [camera usage](https://wiki.seeedstudio.com/xiao_esp32s3_camera_usage/),
  [getting started](https://wiki.seeedstudio.com/xiao_esp32s3_getting_started/).
- DFRobot: [DFR0975 wiki](https://wiki.dfrobot.com/dfr0975/),
  [product page](https://www.dfrobot.com/product-2676.html).
- Espressif: [esp32-camera README](https://github.com/espressif/esp32-camera),
  esp-idf-sys `BUILD-OPTIONS.md` (extra components).

Facts from the ESP32-S3 datasheet that the vendor pages do not repeat, and
that the implementation must confirm: an ESP32-S3 with octal PSRAM (R8)
reserves GPIO33 to GPIO37 for it; GPIO19 and GPIO20 are USB D- and D+;
GPIO0, GPIO3, GPIO45 and GPIO46 are strapping pins.

## 1. Support in this tree (2026-12-23)

Before this work none of the three boards had a profile, a chip entry or a
catalog entry. Now, **prepared and not compiled** (the Xtensa compiler is
blocked, ADR-031 §11.1):

| Item | XIAO ESP32-S3 | XIAO ESP32-S3 Sense | FireBeetle 2 ESP32-S3 (DFR0975) |
| --- | --- | --- | --- |
| Firmware profile | `board/xiao_esp32s3.rs` | same file, feature `board-xiao-esp32s3-sense` | `board/firebeetle2_esp32s3.rs` |
| Resource table (host-tested) | `board/resources/xiao_esp32s3.rs` | `.../xiao_esp32s3_sense.rs` | `.../firebeetle2_esp32s3.rs` |
| Chip, sdkconfig, partitions | `build.rs`, `sdkconfig.defaults.esp32s3`, `partitions-8mb.csv` | same | same, `partitions-16mb.csv` |
| Hardware Catalog | `planned` | `planned`, with the camera board | `planned` |
| Camera | none | DVP backend mapping written (`hal/dvp_camera.rs`), not code | same |
| Bench Wiring | not changed by this work (drawn separately) | same | same |

## 2. The boards

| | XIAO ESP32-S3 | XIAO ESP32-S3 Sense | DFR0975 |
| --- | --- | --- | --- |
| Module or chip | ESP32-S3R8 | ESP32-S3R8 + camera/SD/mic expansion board | ESP32-S3-WROOM-1(U)-N16R8 |
| Flash / PSRAM | 8 MB / 8 MB | 8 MB / 8 MB | 16 MB / 8 MB |
| Camera | none | OV5640 or OV3660 (older: OV2640) on the B2B expansion | DVP connector; OV2640, OV7725, GC2145 (ships with a GC2145) |
| microSD | none | on the expansion board, shares D8-D10 | on the GDI connector only |
| Supply | 5 V USB-C or 3.7 V battery; 3V3 out up to 700 mA | same | 5 V USB-C or VCC; Li-ion charger ETA6003, 1 A |
| Camera power control | none | none on a GPIO (only power-down if wired; not stated) | AXP313A on I2C (V1.1 and earlier); "three independent supplies" from V1.2 |
| Deep sleep (vendor) | 14 µA | about 3 mA with the expansion board | not stated |
| Price | not on the wiki | not on the wiki | USD 19.90 |

## 3. XIAO ESP32-S3 and Sense: pins

| Header | GPIO | Free with camera? | Notes |
| --- | --- | --- | --- |
| D0 | 1 | yes | ADC, touch |
| D1 | 2 | yes | ADC, touch |
| D2 | 3 | yes | **strapping** (JTAG source, only with an eFuse); input use only |
| D3 | 4 | yes | ADC, touch |
| D4 | 5 | yes | default I2C SDA |
| D5 | 6 | yes | default I2C SCL |
| D6 | 43 | yes | U0TXD: **ROM boot log at reset**; never an input contact or the pump |
| D7 | 44 | yes | U0RXD |
| D8 | 7 | only without SD | SD SCK on the Sense |
| D9 | 8 | only without SD | SD MISO |
| D10 | 9 | only without SD | SD MOSI |
| D11 / D12 (Sense B2B) | 42 / 41 | no | PDM microphone CLK / DATA; freed only by cutting J1-J2, which disables the mic |
| - | 21 | - | user LED (active low) **and** SD CS |

Camera on the Sense (wiki): XCLK 10, SIOD 40, SIOC 39, Y2-Y9 = 15, 17, 18,
16, 14, 12, 11, 48, VSYNC 38, HREF 47, PCLK 13. PWDN and RESET are not on a
GPIO (-1). None of the camera GPIOs is a header pin. The SCCB lines share
GPIO39/40 with JTAG, so JTAG debugging and the camera exclude each other;
the console is USB Serial/JTAG over GPIO19/20, which still works.

### Proposed pin plan (both XIAO ESP32-S3 profiles)

| GPIO | Pin | Role | External part |
| --- | --- | --- | --- |
| 4 | D3 | pump pulses (DFR0523) | 10 kΩ pull-down |
| 1 | D0 | light 1 (DFR0457) | 10 kΩ pull-down |
| 2 | D1 | light 2 (DFR0457) | 10 kΩ pull-down |
| 5 / 6 | D4 / D5 | I2C SDA / SCL | sensor boards' pull-ups |
| 43 / 44 | D6 / D7 | UART1 TX / RX to the DFR0845 (RS485) | - |
| 3 | D2 | reservoir minimum contact | internal pull-up |
| 7 | D8 | leak contact (alternative group: SD) | internal pull-up |
| 8 | D9 | reservoir high contact (alternative group: SD) | internal pull-up |
| 9 | D10 | spare (alternative group: SD) | - |

The pump is on GPIO4: not strapping, not a boot-log pin, no boot activity
documented. The RS485 transceiver sees the ROM boot log on D6 at every
reset; the Modbus sensors ignore it as a malformed frame. Confirm with a
scope at bring-up, as for every pump output.

**Pin budget:** with the camera and no SD card the plan uses all eleven
header pins but D10. With the SD card, D8 to D10 go to it and the leak and
high-level contacts lose their pins. Choices for the owner, in this order:

1. No SD card. Offline pictures are dropped (counted as missed).
2. SD card without the leak and high-level contacts: the allocator refuses
   them together with SD. This loses a protection, so it is not the default,
   and the UI says what is missing.
3. SD card, and the I2C sensors moved onto the camera's SCCB bus
   (GPIO39/40, shared with esp32-camera through `sccb_i2c_port`), which frees
   D4/D5 for the two contacts. Address conflict: the OV5640 and OV3660 answer
   at 0x3C, like the SH1106 OLED; the OLED is then refused. Sensors at 0x10,
   0x1D, 0x40-0x45 and 0x44 do not collide. This needs a bring-up test of the
   shared bus and is a later option, not built in the first pass.

## 4. FireBeetle 2 ESP32-S3 (DFR0975): pins

The vendor's full pinout is an image; the text tables give the camera and
display connector. Camera (wiki): XCLK 45, SIOD 1, SIOC 2, D2-D9 = 39, 40,
41, 4, 7, 8, 46, 48, VSYNC 6, HREF 42, PCLK 5. PWDN pulled down and RESET
pulled up on the camera side; camera supplies from the AXP313A (V1.1 and
earlier). The default I2C pins (1/2) **are** the camera's SCCB bus, so the
I2C sensors, the AXP313A and the camera share one bus.

GPIOs left after camera, PSRAM (33-37) and USB (19/20): 3, 9 to 18, 21
(LED), 38, 43, 44, 47 (button). Which of them are on the header must be read
from the schematic in the implementation.

### Pin plan, recalculated 2026-12-23 (to confirm on the V1.3 schematic)

The first draft put RS485 on GPIO17/16 and contacts on GPIO15/9: those are
the GDI connector's SPI clock, MISO, MOSI and SD chip select. The microSD
slot exists only on a GDI display board, and the GDI connector also uses
GPIO3, 4, 7, 12, 13, 18, 21 and 38. The plan now:

| GPIO | Role | Notes |
| --- | --- | --- |
| 14 | pump pulses | 10 kΩ pull-down; not on GDI or camera |
| 10 / 11 | light 1 / light 2 | 10 kΩ pull-downs |
| 12 / 13 / 18 | tank / leak / tank-high contacts | GDI pins: no GDI display with them |
| 1 / 2 | I2C, shared with the camera SCCB and the AXP313A | addresses below |
| 43 / 44 | UART1 TX / RX to the DFR0845 | ROM log on 43 at reset |

**No configuration has microSD, RS485 and every safety contact at once on
this board.** The only pins outside the GDI connector and the camera are 10,
11, 14, 43, 44, the user LED (21, itself a GDI pin), the button (47) and
GPIO0. GPIO0 pulled to ground at reset enters download mode, and the button
on 47 pressed would read as "water present": neither may carry a safety
contact. The allocator therefore refuses SD together with the contacts.

### Shared I2C addresses on the DFR0975

| Address | Device |
| --- | --- |
| 0x10 | VEML7700 |
| 0x1D | SEN0575 |
| 0x30 | OV2640 (SCCB) |
| 0x36 | AXP313A (DFRobot_AXP313A library default) |
| 0x3C | GC2145 (SCCB) and the SH1106 OLED: **conflict**, the OLED is refused with a GC2145 |
| 0x40-0x45 | INA260 |
| 0x44 | SHT45 (also an INA260 option: the allocator refuses the pair) |

## 5. Peripheral resources with everything fitted

| Resource | ESP32-S3 has | Pump | Lights | Camera | Soil RS485 | I2C sensors | SD |
| --- | --- | --- | --- | --- | --- | --- | --- |
| LEDC timers / channels | 4 / 8 | timer 0 / ch 0 | timer 1 / ch 1, 2 | timer 2 / ch 3 (XCLK 20 MHz) | - | - | - |
| UART | 3 | - | - | - | UART1 | - | - |
| I2C | 2 | - | - | SCCB on I2C1 (XIAO) or shared I2C0 (DFR0975) | - | I2C0 | - |
| Camera interface | LCD_CAM | - | - | yes | - | - | - |
| GDMA | 5 RX, 5 TX | - | - | 1 RX | - | - | SPI2 DMA |
| SPI | SPI2, SPI3 for users | - | - | - | - | - | SPI2 |
| PSRAM | 8 MB | - | - | 1-2 frame buffers: JPEG UXGA up to about 0.5 MB; GC2145 RGB565 UXGA 3.84 MB | - | - | - |

No two Components claim the same unit. The pump's servo pulse (50 Hz) and
the camera's XCLK are different LEDC timers, so changing one never changes
the other. Camera DMA and Wi-Fi run while the pump guard runs on its own
task; the guard needs no DMA.

### Memory

- Internal RAM 512 KB: Wi-Fi, MQTT, TLS later, task stacks, NVS. The camera
  driver's frame buffers go to PSRAM (`fb_location` PSRAM). A compiled floor
  of free internal heap (proposed 48 KB) must remain before a capture starts.
- The upload streams from the frame buffer (or SD) in chunks of a few KB;
  the JPEG is never copied into internal RAM.
- GC2145 (no JPEG output, esp32-camera lists YUV/RGB565/RAW only): RGB565
  frame in PSRAM, converted with `frame2jpg` on the application core. At
  1600x1200 that is 3.84 MB plus the JPEG; the default for the GC2145 is
  therefore 1280x720 (1.84 MB). Conversion takes seconds; it runs on the
  camera task and is abandoned on its timeout like a capture.

### Power

| Case | Figure | Source |
| --- | --- | --- |
| XIAO Sense, webcam running | 5 V about 140 mA average, 347 mA peak | Seeed |
| Camera sensor at 640x480 | OV2640 up to 0.65 A, OV3660 up to 0.6 A peaks | Seeed |
| Wi-Fi active | 100-110 mA | Seeed |
| XIAO Sense deep sleep | about 3 mA (the expansion board) | Seeed |
| SVGA webcam one hour, no heat sink | back side 63.6 °C | Seeed |

Consequences: the camera is powered down (deinit, and the DFR0975's camera
rail off) between pictures; a capture lasts seconds, not an hour, so heat is
not an issue at one picture a day. The pump never runs during a capture, so
their peaks never add. A battery Node with the XIAO Sense loses about 3 mA
in sleep to the expansion board; that is about 72 mAh a day, documented for
the owner, not hidden.

### Power states of a camera

Deinitialising the driver does not make the camera's current zero. What each
board can do: XIAO Sense, no camera supply switch on a GPIO, so after deinit
the sensor still draws its standby current (not measured; M13-054); DFR0975
V1.1, the AXP313A cuts the camera rails; V1.2, separate supplies whose control
is not documented in text (M13-055); Arducam Mega, its low-power register;
Mini 2MP Plus, the sensor's power-down bit. A camera that is not provisioned
is never initialised.

### Power saving

- Always-on Node: the camera task sleeps; the camera is off between
  pictures. Light sleep is unaffected.
- Battery Node (ADR-018): a picture is taken on a wake that the schedule
  asks for, before the Node sleeps again; the wake is counted in the M14-016
  limits. The camera is never powered during deep sleep.

## 6. Can one board run everything?

| Component | XIAO Sense, no SD | XIAO Sense, SD | DFR0975 |
| --- | --- | --- | --- |
| Camera | yes | yes | yes |
| SEN0601 soil probe (RS485) | yes | yes | yes |
| SEN0641 PAR (same RS485) | yes | yes | yes |
| VEML7700, SHT45, INA260, SEN0575 (I2C) | yes | yes | yes (shared with SCCB) |
| Pump (DFR0523) | yes | yes | yes |
| Two grow-light channels (DFR0457) | yes | yes | yes |
| Tank minimum contact | yes | yes | yes |
| Leak contact | yes | **refused** (option 3 later) | yes |
| Tank high contact | yes | **refused** | yes |
| SH1106 OLED (0x3C) | yes (bus apart from the camera) | yes | not with a GC2145 |
| Microphone | never enabled | never enabled | none |

The XIAO Sense is just enough without SD. No board offers SD with every
safety contact: on the XIAO Sense the card takes the leak and high-level
contact pins, and on the DFR0975 the card needs a GDI display board whose
pins the contacts use. Offline pictures are therefore dropped and counted as
missed on every board until a board with spare pins is chosen. Other ESP32-S3 boards with a camera
and PSRAM worth a look, not analysed here: Espressif ESP32-S3-EYE (end of
life per Espressif), Freenove ESP32-S3-WROOM CAM. None is proposed for
purchase.

## 7. Example configurations

These are provisioning examples on one image, not firmware variants or
products. Bench Wiring diagrams for them are drawn separately in the Bench
Wiring repository and are not part of this work.

The allocator's verdict on every board, from
`firmware/node-app/tests/board_resources.rs` (Indoor and Full take the
board's camera: Arducam Mega on SPI, DVP on the ESP32-S3 Sense and DFR0975;
Full adds the tank-high contact, INA260 and the OLED at 0x3C):

| Board | Minimal | Watering | Indoor | Outdoor | Full |
| --- | --- | --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 | ok | ok | camera refused (needs the light pins) | ok | no high-level contact pin |
| FireBeetle 2 ESP32-C6 | ok | ok | camera refused (light pins) | ok | camera refused |
| XIAO ESP32-C6, Olimex C6 | ok | ok | no camera group | ok | no camera group |
| XIAO ESP32-S3 | ok | ok | no camera | ok | no camera |
| XIAO ESP32-S3 Sense | ok | ok | ok | ok | ok |
| FireBeetle 2 ESP32-S3 | ok | ok | ok | ok | OLED refused (camera at 0x3C) |
| Pico 2 W | ok | ok | ok | ok | ok |

Indoor without lights works on the C3 and the FireBeetle C6: the camera
replaces the lights, which is the owner's choice at provisioning.

## 8. SPI frame-memory cameras on the existing boards

An SPI camera module (Arducam Mega) needs four pins (clock, MOSI, MISO, chip
select) and an SPI host, and no frame RAM: the JPEG stays in the module and
is read in 1 KB chunks.

| Board | Camera pins | Gives up |
| --- | --- | --- |
| ESP32-C3-DevKitM-1 | SCK 4, MOSI 10, MISO 9 (BOOT button pull-up), CS 8 (RGB LED data, held high) | both light channels |
| FireBeetle 2 ESP32-C6 | SCK 6, MOSI 7 (free), MISO 3, CS 14 | both light channels |
| XIAO ESP32-C6, Olimex C6 | would need the high-level contact pin, built at boot with the pump interlocks | not offered |
| Pico 2 W | SPI0 on GP18-21, free | nothing |

Image size on the 4 MB ESP32 boards: the camera image is built with
`opt-level = "z"`, fat LTO and one codegen unit and leaves 17.1 % (C3) and
14.9 % (FireBeetle C6) of the slot free (the rule is 5 %). The Pico runs the
camera on core 1; its image is 784 KB of 4 MB.

Not assumed compatible without a check on the module: Arducam Mini 2MP Plus
variants and generic OV2640 SPI modules.
