# Inexpensive cameras and I2C GPIO expanders (investigation)

**Date:** 2026-12-23. **Status:** investigation only; nothing bought, nothing
implemented from this document. **Decision record:** [ADR-031](../adr/031-modular-universal-node-and-esp32-s3.md) §11.2.

Facts are from the pages named in each row. A price or property that no
fetched page showed is marked "not confirmed"; nothing here assumes that an
unbranded module behaves like the original.

## 1. A camera for EUR 5-15

What a Node without a parallel camera interface needs: a module that holds a
JPEG in its own memory and hands it over SPI (or a serial line), so the Node
keeps no frame in RAM.

| Option | Interface | JPEG | Price | Fits our Nodes? | Source |
| --- | --- | --- | --- | --- | --- |
| Arducam Mini 2MP Plus (B0067), OV2640 | SPI (8 MHz, mode 0) + I2C for the sensor | yes, 8 MB frame buffer | not confirmed (store page refused); the owner's figure is EUR 30-45 | yes, driver protocol in the tree | docs.arducam.com, "Arducam-Shield-Mini-2MP-Plus" |
| SKU B006701 | - | - | - | not documented on the pages read | - |
| "ArduCAM Mini 2MP" clones | not confirmed | not confirmed | not confirmed | **not assumed**: no evidence of the same frame-memory chip or register map | no listing read |
| OV7670 + AL422B FIFO | 8-bit parallel read plus control lines | no (raw, YUV, RGB565) | not confirmed | no: about 11 pins, which no board has free, and no JPEG | esp32-camera sensor table |
| VC0706 TTL serial JPEG camera | UART, up to 115200 baud | yes, 640x480 | USD 39.95 (Adafruit 397) | no: the UART carries RS485 on every board, and it is not cheap | adafruit.com/product/397 |
| Arducam Mega 3MP/5MP | SPI | yes | not confirmed (store page refused) | yes, implemented | - |
| Bare OV2640 / OV5640 DVP modules | 8-bit DVP | yes | not confirmed | only on the ESP32-S3 (blocked) | - |

**Result.** No camera under EUR 15 with an SPI JPEG interface is documented by
a page we could read. The inexpensive route is a bare DVP sensor on an
ESP32-S3 board (XIAO Sense, DFR0975), which waits for the Xtensa compiler.
Unbranded "Mini 2MP" boards stay unsupported until one is measured.

### Licence-compatible OV2640 configuration (Arducam Mini)

| Source | Licence | Usable in this proprietary image? |
| --- | --- | --- |
| ArduCAM library `ov2640_regs.h` | the folder's LICENSE is LGPL-2.1 (repository root says MIT) | **no** without a lawyer's reading; not copied |
| Espressif `esp32-camera` `sensors/ov2640.c`, `private_include/ov2640_settings.h`, `ov2640_regs.h` | Apache-2.0 (LICENSE file read) | **yes**, with the licence text and a notice of changes |
| Linux `drivers/media/i2c/ov2640.c` | GPL-2.0 | no |

Plan, when a module is on the bench: port the Apache-2.0 JPEG sequences
(`ov2640_settings_cif`, the JPEG and YUV sequences, and the window and clock
calculation of `set_framesize`) into `mini::Ov2640Tables`, record them in a
third-party notice, and check them on the module, because esp32-camera tunes
the sensor for the ESP32's DVP timing, not for the ArduChip frame memory.
Until then the Mini answers `camera_support_incomplete`, as now.

## 2. I2C GPIO expanders for non-safety Components

**Rule:** the pump output, the tank-minimum, leak and high-level contacts stay
on MCU pins, read and driven without a bus in between. An expander may carry
only Components whose failure is "off" and harmless: on/off grow-light
channels (no dimming), status LEDs, a door or button input, a camera chip
select.

| | MCP23017 | TCA9535 | PCF8575 |
| --- | --- | --- | --- |
| Supply | 2.7-5.5 V | 1.65-5.5 V | 2.5-5.5 V |
| I/O | 16 | 16 | 16 |
| Address | 0x20-0x27 | 3 address pins, 8 devices | 3 address pins, 8 devices |
| I2C | not confirmed | 400 kHz | 400 kHz |
| Outputs | push-pull, "up to 20 mA" / "25 mA" per pin (two Adafruit pages disagree) | high-current LED drive (no mA figure read) | quasi-bidirectional |
| Internal pull-ups | optional | none | weak current source |
| Interrupt | two | one, open drain | one, open drain |
| **Pins at power-on** | not confirmed (datasheet not readable here) | **inputs** | **high** |
| Price | USD 5.95 breakout (Adafruit 5346), 6.95 DIP (Adafruit 732) | not confirmed | not confirmed |
| Sources | Adafruit 732, 5346 | ti.com/product/TCA9535 | ti.com/product/PCF8575 |

**PCF8575 is unsuitable for outputs:** its pins come up high, which would
switch a DFR0457 grow-light driver on at every reset. TCA9535 comes up as
inputs, so the light drivers' required pull-downs keep them off until the
firmware writes; MCP23017 needs its power-on state confirmed from the datasheet
before it is chosen.

**What an expander would free.** Moving the two light channels to a TCA9535
(on/off only) frees GPIO4 and GPIO10 on the ESP32-C3 DevKitM-1 and GPIO3 and
GPIO14 on the FireBeetle C6, so the SPI camera and the lights fit together.
The expander's addresses (0x20-0x27) collide with none of ours (0x10, 0x1D,
0x30, 0x36, 0x3C, 0x40-0x45). A dead expander turns the lights off and reports
the light channel faulted; it cannot affect watering.

**Not implemented.** The allocator would gain an `expander` group per address,
and `LightOutput` an expander implementation without dimming. Waiting for the
owner's choice of part.

## 3. Image size of the ESP32-C3 without a camera

Measured with `riscv32-esp-elf-nm` against the image from before PRD 200:

| Image | Bytes | Slot free |
| --- | --- | --- |
| Before PRD 200 | 1 752 976 | 10.8 % |
| PRD 200, first pass (camera code linked in) | 1 776 880 | 9.6 % |
| Now (node-app `camera` feature off unless `spi-camera`) | 1 764 352 | 10.3 % |

The remaining 11 KB are what every image needs: the resource allocator and
its tables (about 6 KB), the deferred light-pin construction, the new MQTT
topics and the camera fields of the status, which are empty without a camera.

## 4. The Windows test executable

`rhizo-storage`'s `restart_reason` test executable disappears right after it
is linked, and nextest then reports "Access is denied". The active antivirus
is Kaspersky (Windows Defender is not running); the file's sibling test
binaries stay, and the same test passes under WSL
(`python scripts/dev/wsl.py cargo test -p rhizo-storage --test restart_reason`).
The antivirus is not changed from here. If the owner wants the Windows run
clean, a Kaspersky exclusion for `D:\Projects\rhizoedge\target` is their
decision.
