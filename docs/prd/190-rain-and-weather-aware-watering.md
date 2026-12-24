# PRD 190 - Rain detection and weather-aware watering

**Milestone:** M13 · **Status:** software DONE for the prototype 2026-12-23, awaiting hardware (SEN0575 not bought) · **Depends on:** PRD 060, PRD 132, ADR-023
**Decision:** [ADR-030](../adr/030-rain-aware-watering.md) · **Issues:** [M13-041](../issues/M13/041-sen0575-rain-gauge-driver.md) to [M13-045](../issues/M13/045-weather-provider.md)

Plants on balconies, terraces and in gardens get rain. A rain gauge lets the
Hub, and a Node with its own gauge, **postpone** automatic watering while it
rains and for a pause afterwards. Rain never requests water, never blocks a
manual dose and never holds watering forever.

## Hardware: DFRobot Gravity SEN0575

Read 2026-12-23 from DFRobot's product page, wiki and the MIT-licensed
`DFRobot_RainfallSensor` library (no code copied; values re-derived and
tested in `firmware/node-app/src/rain.rs`):

| Fact | Value | Consequence |
| --- | --- | --- |
| Supply | 3.3-5.5 V DC, below 3 mA | Runs from the Node's 3V3; I2C level follows the supply |
| Principle | Tipping bucket, about 0.28 mm per tip (wiki); library default 0.2794 mm | Counts whole tips: drizzle shows late |
| Interfaces | I2C at **0x1D, fixed**, or UART (Modbus RTU, device 0xC0); switch on the adapter | One gauge per I2C bus; I2C preferred, the RS485 UART stays for soil sensors |
| I2C registers | PID/VID 0x00 (VID 0x3343, PID 0x100C0), version 0x0A, last-N-hours rain 0x0C, cumulative 0x10 (1/10000 mm), tips 0x14, working minutes 0x18, hour window 0x26 (1-24), mm per tip 0x28 (1/10000 mm) | Driver reads identity, counters, window and writes the calibration |
| Delays | Library waits 100 ms after a write (comments say 12 ms) | Driver waits 100 ms |
| Pins | D/T (SDA/TX), C/R (SCL/RX), - (GND), + (3.3-5 V), Gravity PH2.0 | Bench Wiring part `sen0575` |
| Environment | -40 to 85 °C; the adapter board is not waterproof | Adapter in a closed box, gauge level with free drainage |

**Calibration:** the wiki's 0.28 mm and the library's 0.2794 mm are the same
bucket (0.011 in) rounded differently. The driver keeps the gauge's own value
unless one is provisioned, rounds rather than truncates, and refuses zero,
negative, non-finite and anything outside 0.1-1.0 mm. Open: the UART switch
position, cable length, exact dimensions, and whether the gauge keeps its
counters across its own power loss.

## Functional requirements

- **F-190-01** Rain Sensor is a standard Component: model `sen0575`, kinds
  `rainfall_total` (mm, a counter), `rain_tips` (count) and
  `rain_gauge_uptime` (the gauge's working minutes), sensor `rain-0`,
  point `rain`, evidence `detected` after the identity check. Neither kind is
  control-eligible.
- **F-190-02** Firmware driver shared by every board through `I2cBus`
  (ESP32-C3-DevKitM-1, FireBeetle 2 ESP32-C6, XIAO ESP32-C6, Olimex
  ESP32-C6-DevKit-Lipo, Pico 2 W): identity and version, counters, last-N-hours
  rainfall, calibration write, errors as `fault` samples, a smaller counter
  reported as `suspect` (restart), the first reading after a Node boot a
  baseline. UART frames are provided and tested; no board wires the gauge's
  UART.
- **F-190-03** USB provisioning: `provision rain on [tip <mm>] [defer-offline on|off] [pause <minutes>]|off`.
- **F-190-04** Hub rain from differences of consecutive readings of one gauge;
  a smaller counter counts as nothing. States: no recent rain, rain detected,
  rain recently ended, unknown (no reading or older than the stale limit),
  sensor fault. A rain ends only after `rain_gap_minutes` without a tip.
  The threshold `min_tips` is configurable from 1 to 20 (default 2); with 1 a
  single tip is rain. Protection against false tips: several tips between two
  readings faster than `max_rate_mm_h` (default 150) are not rain (a bumped,
  cleaned or hand-tipped gauge); a rain of a single tip gets no pause after
  it, so it postpones at most the gap; restarts and the first reading are
  never rain. Intensity is the rain since it began over 10 to 60 minutes.
- **F-190-04a** Counters across sleep, power loss and reconnection: a Node
  that sleeps with the gauge powered loses nothing, the difference at wake is
  rain. A gauge that lost power restarts its counter and its working time;
  the Hub sees the working time go back (the 16-bit wrap excepted) and counts
  the tips since the restart only when that working time places the restart
  after the previous reading, otherwise nothing. Buffered readings replayed
  after a reconnection keep their own times. The gauge must be powered from
  the always-on 3V3, never from a switched sensor rail, or it counts nothing
  while the Node sleeps (about 3 mA, some 72 mAh a day on battery).
- **F-190-05** Plant location: indoor, outdoor, balcony exposed, balcony
  protected, greenhouse, custom; the owner says explicitly whether rain
  reaches the plant (outdoor and exposed balcony suggest yes). One gauge may
  serve plants on any Nodes.
- **F-190-06** Rain postpones only the **automatic** dose of a plant that
  receives rain: while raining, then `pause_after_minutes` after the rain,
  never past `max_defer_minutes` (at most 48 h) from the start of the first
  of the rains that follow each other before the previous pause ends. The
  limit is computed from stored readings, so neither a Hub restart nor a Node
  or gauge restart, nor a new shower, starts it again.
  When it ends, the soil reading decides again: wet soil skips the dose, dry
  soil waters. Manual and recommended doses are never affected.
- **F-190-07** A missing, stale, faulty or unreadable gauge postpones
  nothing, and the page says so.
- **F-190-08** Rain only adds a wait after every other check: the safety
  gate, cooldown (and M11-018), daily limits, the Node's own limits all stay.
- **F-190-09** A Node with its own gauge and `defer-offline on` postpones its
  offline doses after a tip it saw this boot, for its pause, never more than
  24 h from the start of the postponement. The start is kept in its persisted
  state (written when a postponement starts or ends), so a reboot does not
  restart the 24 h; it is forgotten only after the Node watched a whole pause
  without a tip. Without a synchronised clock, or when the start cannot be
  stored, nothing is postponed.
- **F-190-10** UI: Rain gauges page (state, last hour, 24 h, intensity, last
  tip, rain periods, rainfall per hour); plant card "Location and rain" with
  the postponement and its reason; translucent blue rain bands on moisture
  charts; events rain started, rain ended, rain gauge fault, watering
  postponed, skipped, resumed.
- **F-190-11** Measured rain, a weather station, a forecast and manual
  records stay apart (`RainSource`). Manual rain is a `weather` annotation:
  the `rain` type (optional mm), entered by the owner and shown as reported,
  never as measured. Rain shows under the chart's Weather filter, with the
  other weather events; it has no filter of its own.
- **F-190-12** Offline-first: the gauge, the Hub logic and the Node logic
  need no internet.
- **F-190-13** A moisture rise is never called rain. It is not flagged as a
  suspected watering when an entered event explains it (a `rain` included)
  or when the plant's gauge measured rain from 20 minutes before to 60
  minutes after its onset, for a plant that the owner said rain reaches. A
  sheltered or indoor plant's rise stays suspicious.

## Not in scope now

Forecast-based postponement and a built-in Weather Provider (M13-045),
gauge UART wiring, several gauges per I2C bus (needs a multiplexer), heating
against snow and ice.
