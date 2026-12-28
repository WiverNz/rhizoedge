# M16 - Scales and dose verification (software part)

Prototype, 2026-12-26; hardware models chosen by the owner on 2026-12-27. Governed by
[ADR-020](../adr/020-verified-watering-and-delivery-evidence.md) and
[PRD 160](../prd/160-verified-watering.md); events, alerts and notifications
through [ADR-034](../adr/034-events.md). Not a prerequisite for the first
supervised watering. **No scale hardware exists on the bench yet: nothing
here is hardware verified.**

## Architecture

| Layer | What it does | What it never does |
| --- | --- | --- |
| Node (`firmware/node-app/src/scale.rs`, wired in `env.rs`) | Adafruit NAU7802 driver (`scale-0` channel A, `scale-1` channel B) and DFRobot KIT0176 driver (`scale-64`..`scale-67`). Each reading is a burst: `scale_raw` (mean, counts) and `scale_spread` (max - min); a KIT0176 also reports `scale_event` (its buttons). At a rail: `suspect`. No answer: `fault` with no value | Grams, tare, calibration, a safety input, a reason to water |
| Contract | Additive kinds `scale_raw`, `scale_spread`, `scale_event` (unit count); `config.peripherals.scale`, `scale_low_power`, `scale_channel_b`, `scale_gain`, `scale_rate`, `scale_ldo_mv`, `kit0176` (addresses) behind `config.hardware`. Absent fields keep what the Node has; older Hubs keep unknown kinds as `Unknown` | Replace `pot_weight` or `command.tare` (both stay for the existing pot path) |
| Hub (`crates/hub/src/scale.rs`, `api/scales.rs`) | Grams = (raw - zero) / counts per gram, from the accepted `scale_factor` calibration of the **current physical unit** (M13-057 component units). Tare as a separate offset per unit. Still reading when the burst spread in grams is within the scale's limit. Reservoir and plant views, the weighed pump calibration run, the dose check | Use an old factor for a replaced load cell or ADC; count an estimate as a measurement |
| Observer (`notify/scales.rs`) | Alerts and events through ADR-034, every 2 s | Send a command, retry a dose, change a decision |
| Simulator (`model/scale.rs`) | One model per component (`scale-0` a 5 kg cell, `scale-1` a 1 kg cell on channel B, KIT0176 kits at their addresses), each with a true zero and factor the Hub must find; roles reservoir, plant, catch, generic; noise, drift, ringing, KIT0176 buttons (`/sim/state` `scale_button`, `scale_id`), faults `scale-unplugged`, `scale-overload`, `scale-unstable` on every scale | Tell the Hub its constants |
| Board resources | `nau7802`: I2C 0x2A, one chip per bus (channel B is the same chip and takes no address); `kit0176`: 0x64-0x67, four per bus; both remote-configurable. A multiplexer can later add a use with its own channel without changing these entries | - |

Why the Hub calibrates: a calibration belongs to one physical scale
(PRD 160); the component unit already models replacement, so the factor is
bound to it and a new load cell has no calibration until it is calibrated.
The Node stays small and keeps no mass state across reboots. A later
Node-side dose state machine (M16-007) can receive the accepted factor
through `node.config`; that is not implemented.

## Supported hardware

The owner chose five models on 2026-12-27; none is in the inventory yet.

| Model | Kind | Driver | I2C address | Instances | Calibration | Power saving | Software | Simulator | Physical checks left |
| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |
| Adafruit NAU7802 24-Bit ADC (4538) | measuring module | `nau7802` in `firmware/node-app/src/scale.rs` | 0x2A, fixed | 1 per bus; 2 load cells on rev C (channels A, B, read in turn) | Hub `scale_factor` per unit and channel; tare apart | PUA/PUD power-down; reconfigure, TRDY 600 ms and recalibrate after it | implemented | tested | everything: register access, settling, noise, drift, wake-up time, the board's and the cell's current, two bridges on E+ |
| DFRobot KIT0176 (1 kg kit, HX711 behind its own MCU) | measuring module and cell | `kit0176` in the same file | 0x64-0x67 (A0/A1) | 4 per bus | Hub `scale_factor`; the kit's own tare and factor are never applied | none documented: always on (below 20 mA per DFRobot) | implemented | tested | protocol on a real kit, whether reading 0x69 clears the flag, button behaviour, restart behaviour, current |
| Adafruit 4540, 1 kg | load cell | none (on a NAU7802) | - | - | through its module | - | catalog, settings | 1 kg model | electrical data (not published), bridge resistance measured, wire colours |
| Adafruit 4541, 5 kg | load cell | none | - | - | through its module | - | catalog, settings | 5 kg model | excitation and input resistance (not stated), bridge resistance measured, wire colours |
| SparkFun TAL220B (SEN-14729), 5 kg | load cell | none | - | - | through its module | - | catalog, settings | 5 kg model | wire colours and bridge resistance on the delivered cell against the datasheet (1000 ± 10 Ω) |

Board support for both modules: every Node board with the shared I2C bus
(ESP32-C3 DevKitM-1, the ESP32-C6 profiles, RP2350 Pico 2 W); all three
builds were checked. Normal set-up is remote, through the Hub plan (M13-057);
USB `provision scale ...` and `provision kit0176 ...` stay for diagnosis and
recovery.

### Remote configuration (corrected 2026-12-27)

The earlier report said the firmware does not persist a remote scale
configuration. That was wrong in its reason: the images (ESP32
`run.rs`, RP2350 `node.rs`) apply `node.config` through
`config::apply_with_peripherals`, which persists the checked hardware and
restarts. The scale fields were only wired into the older helper
`Peripherals::with_remote`, which no image uses, and not into
`remote::next`. Not a regression and not a platform limit: an incomplete
integration of the scale models. Fixed in `node-app` (both images share it,
no image changed): `remote::next` applies the scale fields through the same
`Peripherals::apply_scales` as the helper, and `resources::wanted` claims
0x2A and the kits' addresses, so the board's allocator refuses a conflict.
`config::tests::scales_set_remotely_survive_a_restart` sets a NAU7802 with
channel B, low power and 20 samples/s and two KIT0176, persists, rebuilds
the sensors from the stored state and refuses a duplicate address.

### Two load cells on one NAU7802

The plan check refuses channel B unless both bridges' input resistance is
known: from the catalog (TAL220B, 1000 ± 10 Ω, taken as 990 Ω) or measured
on the bench and entered as `bridge_ohm` in the plan. The current at the
chosen excitation, `V / (R1 ‖ R2)`, must stay within the datasheet's 10 mA:
two TAL220B at 3.0 V draw 6.1 mA. The Adafruit cells publish no resistance,
so with them the measurement is a required physical step. A TAL220B below
its rated 3.0 V excitation is refused (`excitation_below_rating`). A single
channel needs no measurement.

### Power management

| Module | Wake-up | Per reading | Low power | Note |
| --- | --- | --- | --- | --- |
| NAU7802 channel A | 600 ms TRDY, then internal calibration (at most 1 s) | 4 discarded and 8 averaged conversions: 1.2 s at 10 samples/s | PUA/PUD off, reconfigure and recalibrate on the next reading | about 2.8 s at worst; 0.2 µA is the chip only, the board's power LED stays lit |
| NAU7802 channel B | a channel change costs one internal calibration | the same 12 conversions | as channel A | about 2.2 s more |
| KIT0176 | not documented | 1 flag read and 8 raw reads at 22 ms each, about 0.2 s | none documented: always on, below 20 mA (DFRobot) | put it on a switched sensor rail on a battery Node |

One sensor pass with both channels and four kits stays below 6 s, inside
the 30 s minimum awake budget, the ESP32's 30 s task watchdog and the
RP2350's 8 s hardware watchdog (the last with the smallest margin: a bench
measurement on the Pico 2 W is listed below). A dose cannot be delayed: it
runs in the same loop and blocks it, so no sensor pass runs during a dose. A
chip that lost power on a switched rail is detected (PUR/PUA clear) and
configured again instead of failing the first reading after every wake.

### Sources read

- Nuvoton NAU7802 datasheet Rev 2.7 (Nuvoton) and V1.7 (Adafruit copy),
  downloaded and read as text: register map 0x00-0x1F, power-on sequencing
  8.1, TRDY 7.3, calibration 7.12, PGA_CAP_EN 8.4, LDO load 10 mA, power-down
  0.2 µA for the chip.
- [Adafruit 4538](https://www.adafruit.com/product/4538) and its
  [guide](https://learn.adafruit.com/adafruit-nau7802-24-bit-adc-stemma-qt-qwiic):
  address 0x2A, rev C 6-pin terminal with B+/B- since 2025-06-23, E+ is AVDD
  2.4-4.0 V, 10 kΩ pull-ups on SDA/SCL, 25.3 x 23.0 x 4.5 mm.
- [Adafruit_NAU7802](https://github.com/adafruit/Adafruit_NAU7802) and
  [SparkFun Qwiic Scale](https://github.com/sparkfun/SparkFun_Qwiic_Scale_NAU7802_Arduino_Library)
  source: initialisation order, defaults, 600 ms wake-up, calibration on a
  channel change, SparkFun enabling PGA_CAP_EN for its single-channel board.
- [DFRobot KIT0176](https://www.dfrobot.com/product-2289.html),
  [wiki](https://wiki.dfrobot.com/kit0176), [reference](https://wiki.dfrobot.com/kit0176/docs/21751)
  and [DFRobot_HX711_I2C](https://github.com/DFRobot/DFRobot_HX711_I2C):
  addresses, pinout and wire colours, range and deviation, and the register
  protocol (the wiki has none; the library is the only source).
- [Adafruit 4540](https://www.adafruit.com/product/4540),
  [Adafruit 4541](https://www.adafruit.com/product/4541) and
  [SparkFun TAL220B](https://www.sparkfun.com/load-cell-5kg-straight-bar-tal220b.html)
  (SparkFun page read in part), and on 2026-12-27 the datasheets the vendors
  link: the [TAL220B datasheet](https://cdn.sparkfun.com/assets/e/5/f/5/6/TAL220B.pdf)
  (HTC Sensor) with full electrical data, and the
  [Adafruit 4540 "datasheet"](https://cdn-shop.adafruit.com/product-files/4540/Datasheet.pdf),
  which is a printed drawing of another product (5231) and is not used, and
  the [Adafruit 4541 drawing](https://cdn-shop.adafruit.com/product-files/4541/C14641+C14642+C14643+datasheet.png)
  (a 1-10 kg family: 1.0 ± 0.1 mV/V, output 1000 ± 10 Ω, four M4 holes;
  excitation and input resistance not stated). Nothing electrical is
  published for the 4540.

### NAU7802 driver against the datasheet

The earlier driver differed in three places, now fixed: it calibrated
straight after powering the analog part (now TRDY, 600 ms, first, as the
datasheet and the Adafruit library do); it set PGA_CAP_EN, which puts a
capacitor across VIN2P/VIN2N, the B+/B- terminal of a rev C board (now off,
as the Adafruit library leaves it); and it ran at 80 samples/s (now 10, the
Adafruit default, with 20/40/80/320 selectable). It also reads the revision
register (low nibble `1111`) so another chip at 0x2A is not taken for it,
bounds every wait (power-up 10 ms, calibration 1000 ms, a conversion three
periods) and reads the 24-bit result as one burst from 0x12, which latches
one sample (datasheet 4.9).

Channel B: the chip has one converter and one excitation. The driver
selects the channel, runs the internal offset calibration (recommended
after a channel change), discards four conversions and averages eight; the
two channels are never presented as simultaneous. Two bridges load E+
together, which the datasheet limits to 10 mA: at 3.0 V that needs a combined
bridge resistance of at least 300 Ω. The cells' resistance is not documented
on their pages, so the walkthrough measures it before two are wired.

### KIT0176 module buttons

The library applies tare and its factor on the host, so the kit's raw
counts do not change when RST or CAL is pressed. The driver reports raw
counts and the button flag and never writes 0x71-0x74. The Hub records
`scale.module_tare` or `scale.module_calibrated`, keeps its own calibration
in use and opens `scale.check_calibration` until a known mass passes
(`/verify`) or a new calibration is accepted. Whether reading 0x69 clears
the flag is not documented and is a bench check; either way the Hub counts
a press only on a change of the flag, so a flag that stays set is one
event and one check, not one per poll (tested).

### Load cells, platform and rated load

A scale's settings name its load cell (`adafruit-4540`, `adafruit-4541`,
`sparkfun-tal220b`, `kit0176-cell`, or `other` with its own rated load) and
the platform's mass. A load cell that does not fit the module is refused.
Another load cell is another physical unit: the calibration and tare of the
old one no longer apply. A reference mass that, with the platform, exceeds
the rated load is refused, and a reading above it raises `scale.overload`.
The converter's 24 bits say nothing about the accuracy of the finished
scale; only the calibration's measured noise and the verification do.

### Mounts, platforms, cables and masses still to get

| Item | For | Note |
| --- | --- | --- |
| Rigid platform and base, two spacers per bar | each NAU7802 cell | the bar must bend freely; only the fixed end touches the base |
| Screws for the bars | 4541: four M4 (pairs 10 mm apart, 44 mm between the inner holes); 4540: not published, measure | the drawing linked for the 4540 shows another product |
| M5 screws | TAL220B | two M5 holes 40 mm apart (datasheet) |
| STEMMA QT / Qwiic cable or four jumper wires | NAU7802 | the board has 10 kΩ pull-ups |
| Gravity 4-pin I2C cable | KIT0176 | in the kit, with its acrylic bracket, feet and M3/M4/M5 screws (full kit) |
| Reference masses 100 g, 200 g, 500 g | 1 kg scales (4540, KIT0176) | 500 g is the calibration reference; with the platform below 1 kg |
| Reference masses 500 g, 1 kg, 2 kg | 5 kg scales (4541, TAL220B) | 2 kg is the calibration reference |
| A kitchen scale | weighing the platforms | the rated load includes the platform |

## Roles, calibration and tare

| Role | Mass shown | Used for |
| --- | --- | --- |
| reservoir | water = net - container mass; volume at the configured density | level, use per hour, refills, unexplained loss, estimate of time to empty |
| plant | pot and plant, net | history, change after each dose, loss per hour between doses, changes no dose explains, SEN0601 moisture beside it |
| calibration | receiving container | weighed pump calibration runs |
| dose | receiving container | dose check of regular doses |
| generic | net | nothing derived |

Calibration (`/nodes/{id}/scales/{c}`): raw readings, set zero (latest still
run of at least three readings), a known reference mass, the factor and its
noise, a preview with resolution and smallest detectable change, accept for
this unit, verify again with a known mass (tolerance: the larger of 3 sigma,
1 % and one count). Refused when the reference barely moves the reading or
the readings are not still enough. Tare captures the current still gross
mass as the zero of net readings and never changes the factor; a new
calibration clears it. A replacement (`/components/{c}/replaced`) starts a
new unit with no calibration and no tare.

## Pump calibration with a scale

The existing DFR0523 calibration (`command.calibrate`, the Node's own run
limits, SAFETY-007) is unchanged. A run can now be measured either in a cup
(`measured_ml`) or by a calibrated calibration, dose or reservoir scale of
the same Node (`scale`): still mass in the two minutes before the command
against the still mass after it settled, converted at the scale's density.
Too small a run for the scale's resolution is refused. The shared rate
check (several runs, spread) and the person's acceptance are as before; the
pump range is never widened from a scale result.

## Dose verification

For each completed `water` or `calibrate` command of the last two hours and
each calibrated scale of the Node that can witness it (a plant scale only
for its plant; a calibration scale only for calibration runs):

| Outcome | Condition |
| --- | --- |
| confirmed | measured change at least half the estimated dose; mismatch flagged when it differs by more than 30 % |
| not_detected | still readings before and after, and a change below the larger of the noise floor and 20 % of the estimate |
| inconclusive | no still readings around the dose, a dose below twice the noise floor, or a partial change |
| unavailable | no calibration for the scale's current unit |

The estimated dose is what the Hub can calculate without the Node: the
requested volume of a `water` command, or for a `calibrate` run its reported
run time at the pump's calibrated (or draft) rate. The Node's own
`delivered_ml` is used only when the run was clamped or no rate exists; it
is a rate times time figure and cannot show water that did not flow.

The noise floor is 3 sigma of two readings plus one count, plus twice the
larger standard deviation of the two series. A reservoir scale reports
`left_reservoir`, a plant or container scale `arrived`: a reservoir that went
down is no proof the plant got the water. Results are stored in
`dose_checks`, recorded as events and never feed a watering decision, a
retry or the budget.

## Events and alert rules

| Kind | Opens | Closes |
| --- | --- | --- |
| scale.unavailable (warning) | fresh reading the Node could not take | fresh valid reading |
| scale.overload (warning) | reading at a converter rail, or gross mass plus platform above the load cell's rated load | valid reading off the rail and within the rating |
| scale.unstable (warning) | the last five calibrated readings all unsteady | a steady reading |
| component.calibration, metric scale (warning) | answering scale without a calibration for its unit | accepted calibration |
| reservoir.low (warning) | steady water below the low limit | above the limit plus 5 % of capacity (at least 50 g) |
| reservoir.unusual_loss (warning) | loss in 6 h beyond the doses reported by more than 5 % of capacity (at least 100 g) | a later pass without it |
| watering.not_delivered (warning) | dose check not_detected | dose check confirmed |
| dose.mismatch (warning) | confirmed with mismatch | confirmed without mismatch |
| scale.check_calibration (warning) | a KIT0176 button press after the latest check | a passing `/verify` or an accepted calibration after the press |

Facts: `scale.calibrated`, `scale.tared`, `scale.verified`,
`scale.module_tare`, `scale.module_calibrated`,
`reservoir.refilled`, `dose.confirmed`, `dose.not_detected`,
`dose.inconclusive`, `dose.unavailable`, `dose.mismatch`. Missing data
closes nothing. Routine readings create no event or notification.

## UI and walkthrough

The calibration page of a scale component shows the mass, the eight-step
calibration, tare, role settings, the reservoir or plant view and the dose
checks, in four languages. The pump calibration offers "weigh with" for each
suitable calibrated scale. The catalog lists the NAU7802 under weight
sensors with support `implemented, simulator_tested`. Walkthroughs (archived 2026-12-27 in `docs/wiring/archive/`, where the generator now writes them)
`scale-nau7802-4540-connect-calibrate.json`,
`scale-nau7802-4541-connect-calibrate.json`, `scale-nau7802-tal220b-connect-calibrate.json`
and `scale-kit0176-connect-calibrate.json`, generated from one set of steps by
`scripts/wiring/gen-scale-walkthroughs.py` (`--check` compares). They use the Bench Wiring part types `nau7802`, `kit0176`,
`loadCell4540`, `loadCell4541` and `tal220b` (defined in the Bench Wiring
repository, not copied here); the KIT0176's built-in cell has no type and
stays a labelled header. Bench Wiring reports one risk on each, GPIO2 a
strapping pin under the I2C load, which the steps warn about. Every
connection is unverified.

The plant page lists the scales that carry the plant (`GET /api/v1/scales?plant_id=`),
with net mass and quality, linking to the scale's calibration page.

## Checks, 2026-12-27

| Check | Result |
| --- | --- |
| `node-app` register-level NAU7802 tests (mock register file: order, TRDY, PGA_CAP off, revision, CAL_ERR, bounded waits, channel B, negative counts, power-down) | passed |
| `node-app` KIT0176 protocol tests (mock I2C with stop and 22 ms delay: init, 0x12 marker, skipped invalid replies, flag, factor, no button command, absent kit) | passed |
| `env.rs`: low power and restart, channel B, KIT0176 beside a NAU7802 and two kits, one kit faulting alone, address conflicts, remote set-up, stored configurations from before | passed |
| Contract, board resources (four kits plus a NAU7802 fit, a fifth does not), Hub plan building and checks with and without a board table | passed |
| Hub: KIT0176 buttons, load cells, reference above the rated load, overload by rating, a changed load cell; the earlier scale and weighed pump tests | passed |
| Hub: a real Node's KIT0176 alert delivered, signed, to a webhook test receiver (`a_scale_alert_reaches_a_webhook_receiver`) | passed |
| Simulator: every model configured remotely, own counts per component, the KIT0176 CAL press reported once, channel B off with the chip | passed |
| `windows_scales.py` end to end: everything of 2026-12-26 plus channel B and a KIT0176 through the plan, the kit calibrated by the Hub, its CAL press recorded and checked, a changed load cell, a simulated alert kept off the configured webhook (ADR-034), browser pages in four languages | passed |
| Firmware builds: ESP32-C3, ESP32-C6 (FireBeetle 2), RP2350 (Pico 2 W), `node-app` no_std | passed |

## End-to-end runs not completed

| Run | State |
| --- | --- |
| `windows_scales.py`, full | the last full run (2026-12-27) passed every step to the weighed pump run and was then stopped on request; the dose-check, replacement and browser steps passed in the earlier full run and in the `E2E_FROM=models` runs |
| `windows_scales.py`, after the excitation check and the remote-configuration fix | only `E2E_FROM=models` was run |
| `windows_notifications.py` after the Cloud export fix | not run; the cause is covered by `bench_entries_parking_time_quality_and_cursor` |
| Docker scenario suite, Cloud API with PostgreSQL | not run (no change to the Cloud or the scenarios) |

## Physical checks still open

For each module: register or protocol access on a real part, the board
revision (NAU7802), wake-up and settling times, noise and drift of a real
cell, the board's and the cell's current in operation and in power-down
(the NAU7802 board's power LED included), the shared I2C bus with INA260 or
OLED, and one full sensor pass on the RP2350 against its 8 s watchdog. For
the NAU7802 also channel B with two cells and the measured bridge
resistance of each Adafruit cell (E+ to E-, entered in the plan). For the
KIT0176: 3.3 V supply only (its pull-ups go to VCC), the buttons, whether
the 0x69 flag clears on reading, the behaviour after a restart and its
excitation (about 2.5 V by the schematic). For the load cells their wire
colours, and the threads of the 4540 (not published). Then a reservoir and a receiving container on
real scales and a weighed pump run on the bench. Until each is done the
catalog keeps `implemented, simulator_tested` and nothing is
`hardware_verified`.
