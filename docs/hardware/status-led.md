# Status LED

The board's own LED shows what the Node is doing, so a person at the bench or
at a power bank can tell at a glance whether it is alive. One shared module
decides what is shown (`firmware/node-app/src/indicator.rs`); each board has a
thin driver that only moves the answer to its LED. Nothing waits for the LED:
it never delays the pump, a stop, the watchdog, the network, a reading or a
sleep, and a pattern that a sleep or a restart cuts short is simply cut short.

## The LEDs

| Board | LED | Driven through | Shares its pin with |
| --- | --- | --- | --- |
| ESP32-C3-DevKitM-1 (N4X) | addressable RGB LED (WS2812 type) on GPIO8 | the RMT peripheral, `hal/status_led.rs` | the SPI camera's chip select; GPIO8 is a strapping pin |
| Raspberry Pi Pico 2 W | one-colour LED on the CYW43439's `WL_GPIO0` | the radio's control channel, `rp2350-node/src/led.rs` | nothing on the RP2350: GP25 is the radio's SPI chip select, not the LED |

On the Pico 2 W (unlike the Pico 2 without radio) there is no LED pin on the
RP2350. The LED lights only while the radio chip runs: it is dark for about a
second after a start, dark while a Wi-Fi join holds the radio (10 to 20 s on
the bench), and dark during a sleep, when the radio's power line is low.

On the ESP32-C3 the LED takes GPIO8 only when no camera is provisioned: the
camera's SPI bus uses it as chip select, and then the LED stays dark. A
WS2812-type LED keeps its colour as long as it has power, so the image writes
black before a deep sleep.

## What it shows

In priority order: a row hides the rows below it while it lasts. Short is
0.1 s, long 1.5 s.

| Shown | Flashes | Colour (RGB LED) |
| --- | --- | --- |
| LED switched off | dark | - |
| Sleeping | dark | - |
| Critical: a detected leak or a faulted pump, watering locked out | 5 fast, every 2 s | red |
| Identify (15 s, from the Hub or the console) | fast and even, 5 per second | white |
| Pump running | steady | cyan |
| Started (power-on or restart) | 3 short, once | white |
| Started after a watchdog reset (in place of the one above) | 1 long, 2 short, once | orange |
| Start complete | 1 long, once | green |
| Going to sleep | 2 long, once (often cut short by the sleep) | purple |
| Woken from a sleep | 2 short, once | green |
| Recoverable error: a refused configuration, two failed wakes in a row | 3 slower (0.25 s), every 3 s | yellow |
| Not connected to the Hub | even, once a second | blue |
| Healthy | 1 short every 10 s (every 2 s in debug) | green |

Every pattern differs from the others by its rhythm, so a one-colour LED shows
all of them; on an RGB LED the colour helps. The healthy flash is health, not
a timer: it needs a connected Node with no error and a snapshot from the
Node's loop in the last 30 s. A loop that stops stops the flash, before the
watchdog resets the board.

On both boards, a broker connection alone leaves the connecting pattern
active. A fresh `hub.time` in this session confirms the Hub. After 150 s
without another accepted time the connecting pattern returns, even if the
broker is still reachable. A lost MQTT connection needs no such timeout.

The start signals wait until the LED can show them whole: on the Pico 2 W
until Wi-Fi is up, so a start reads dark, then 3 short, then 1 long, then the
healthy flash. One-time signals queue (at most four) and play in order.

The same explanation is in the dashboard, on a Node's update panel, under
"Status LED: what the flashes mean", next to the **Identify** button.

## Settings

Over USB serial, kept with the provisioning:

```text
provision indicator off|quiet|normal|debug [brightness <1-255>]
provision commit
```

- `normal` (default): everything in the table.
- `quiet`: low power, only critical, a recoverable error, the pump, a watchdog
  reset and identify.
- `debug`: as normal, with the healthy flash every 2 s.
- `off`: always dark, except identify.
- `brightness`: RGB LEDs only, default 16 of 255.

Identify: `POST /api/v1/nodes/{id}/identify` (the Hub offers it only to a
Node that lists `identify` among its commands), the dashboard button, or the
console line `identify`. It changes nothing but the LED and is allowed during
a dose or an update.

## Power

Not measured: the boards run from the computer's USB, and no meter was
connected. What is known from the parts, not from a measurement:

- A dark LED is not a dark driver. An addressable RGB LED draws a quiescent
  current from its supply as long as it is powered, also when it shows black,
  and on the DevKitM-1 it sits on the 3V3 rail, so that current flows through
  a deep sleep too; software cannot remove it.
- On the Pico 2 W the LED is driven by the radio chip, which is powered down
  during a sleep, so neither draws during it.
- In `quiet` or `off` the LED is dark almost all the time; `normal` adds one
  0.1 s flash every 10 s while connected.

## Visual check

On the Pico 2 W, from the USB console:

1. `reboot`: dark while Wi-Fi connects, then 3 short, a pause, 1 long, then a
   short flash every 10 s.
2. `ledshow <name>` shows one pattern, 2 s of dark before it:
   `cold-boot`, `watchdog`, `ready`, `sleep`, `wake`, `connecting`, `healthy`,
   `recoverable`, `critical`, `pump`, `identify`. Its name is in the log.
3. `ledtest` plays all of them in table order, about 80 s, each named in the
   log.
4. The dashboard's **Identify**: fast flashing for 15 s.

Each change of what is shown is logged as `led: <shown>`.

## Status (2026-12-27)

| What | How it was checked |
| --- | --- |
| Patterns, priorities, queue, quiet, off, identify, health freshness, brightness | 15 host tests in `node-app` |
| Console setting, Hub identify command and its refusal without an LED | host tests in `node-app`, `rhizo-firmware` and the Hub |
| Pico 2 W: the LED follows the patterns, start sequence, `ledtest` | on `node-86d3d4`; the log shows each change at the right time; seen by eye in part, the long flash lengthened from 0.9 s to 1.5 s after that check; a full visual check by a person is open |
| ESP32-C3 driver (RMT, WS2812 timing, black before sleep) | builds and passes clippy for the ESP32-C3 and the three ESP32-C6 profiles; installed on `node-579814` over the air (release 519327): its driver started (the Node lists `identify`), and identify from the Hub was taken; seen by a person: open |
| Power of the LED and its driver | not measured |
