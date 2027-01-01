# PRD 170 - Grow lights and adaptive lighting

**Milestone:** M13 · **Status:** software DONE for the prototype 2026-12-23, first manual channel OPEN · **Depends on:** PRD 132, ADR-023
**Decision:** [ADR-029](../adr/029-adaptive-lighting-and-plant-camera.md) · **Issues:** [M13-034](../issues/M13/034-grow-light-component.md) to [M13-037](../issues/M13/037-grow-light-bench-bring-up.md)

Lighting is a main function next to soil monitoring and watering. A lamp is
a standard Component of the owner's hardware, not bound to a maker. Nothing
here gates the first supervised watering (M11).

## Hardware and compatibility

Invoice confirmed 2027-01-01, receipt unconfirmed. 2 x Secret Jardin Cosmorrow COP20FS, 2 x COM20 (ordered
as COM20R1; the maker's pages list COM20). Read from the maker's datasheets
(COP bulbs 2024-01-08, power supplies 2024-01-09), FAQ and DFRobot's wiki:

| Part | Facts | Consequence |
| --- | --- | --- |
| COP20FS | 24 V DC, 0.78 A, 47 cm (sold as 50 cm), IP65, 0-40 °C; 53 µmol/s, 2.85 µmol/J; 2700 K, 4000 K, 6500 K 23 % each, 660 nm 31 %; average 238 µmol/m²/s at 15 cm over 60 x 40 cm; 5.5 x 2.1 mm socket | One lamp per channel; nominal 18.7 W |
| COM20 | 100-220 V in, 24 V DC out, 20 W max, one 20 W lamp, 5.5 x 2.1 x 10 mm plug, 0-40 °C; "not dimmable themselves" | Mains stays inside the supply. Switch the 24 V side only |
| Dimming | FAQ: PWM dimmer for 24 V LED strips between supply and lamp, 100 Hz-3 kHz, down to about 1 W, about 0.8 A per 20 W lamp; never lower the voltage | DFR0457 at 500 Hz fits both; off until measured |
| DFR0457 | VIN 5-36 V, 0-20 A (heatsink above 10 A), logic 3.3-10 V, 0-1 kHz, PH2.0-3P; VIN, GND, VOUT terminals | 0.78 A needs no heatsink. 3.3 V is its lower logic limit. Check actual ON/OFF |
| Reset | Pins float until configured | External pull-down at the control input (4.7 kΩ on Pico A2, 10 kΩ on DevKitM-1); channels off at boot (firmware) |

Light sensors on hand or ordered: SEN0641 PAR (PPFD, RS485) and VEML7700
(lux, I2C); INA260 power monitors for energy and electrical confirmation.
Start with ESP32-C3 channel 1 on GPIO10 and [the original COM20R1 output lead](../hardware/bring-up.md#dfr0457-and-cop20fs-with-com20-dfr0457-cop20fs-com20).
[Walkthrough](../wiring/grow-light-1-dfr0457.json). The Hub configures ON/OFF.
The Node needs USB `dim` for PWM. No sensor is required for manual switching.

## Functional requirements

| ID | Requirement | State |
| --- | --- | --- |
| F-170-01 | A lamp is a piece of hardware of category grow light with power, type, model, spectrum, distance, plants; integration manual, monitored or controlled; control methods; supply and switching module; Node channel | done |
| F-170-02 | Several lamps, each for one or more plants, each with its own sensors; lamps on the plant page, Node page, diagram, catalog and inventory | done |
| F-170-03 | The diagram tells an electrical connection (solid), a lamp's sensor (dotted, logical) and placement next to a plant apart | done |
| F-170-04 | Modes: Manual, Scheduled, Adaptive Eco, Monitoring only; on/off; dimming only where the lamp is set up for it | done |
| F-170-05 | Desired, reported, observed and verification shown apart; a warning when a lamp should be on and the sensor does not see it, with possible causes and no single blame; ambiguous with a shared sensor | done |
| F-170-06 | Daylight, other lamps, delays (settle time) and saturation taken into account; calibration of each lamp's contribution per sensor | done |
| F-170-07 | Power monitor narrows the causes and gives measured energy | done |
| F-170-08 | Statistics per day, week, month, year: on-time, light and dark periods, switches, estimated and measured energy, cost at the owner's tariff, measured DLI, daylight and lamp shares where estimable, savings against the fixed schedule, events | done |
| F-170-09 | Lamp runs as bands on the light and power charts, like pump runs on moisture | done |
| F-170-10 | PPFD and DLI only from a PAR sensor; lux never shown as PPFD; lux only with an owner factor, marked as an estimate | done |
| F-170-11 | Plant light targets from the catalog with sources and confidence, changed and confirmed per plant; never invented | done |
| F-170-12 | Adaptive Eco: daylight first, hysteresis, minimum switch interval, catch-up, photoperiod and dark period, daily limit, bounded fallback with a warning; only with the owner's yes and confirmed targets | done |
| F-170-13 | Node limits (continuous, 24 h, dark, switch interval, replay) from USB only; Hub limits before each command; off at boot and after a lost Hub; lights off before sleep | done |
| F-170-14 | Simulator: daylight, lamp dead, supply off, covered sensor, stale sensor | done |
| F-170-15 | First lamp visibly follows UI ON/OFF on one channel | open (M13-037). Second lamp, reset checks, calibration and warning deferred |
| F-170-16 | Manual hardware PWM for compatible bars | 500 Hz implemented, physical confirmation and UI-only setup open. Automatic PPFD regulation deferred |

## Safety

Cloud can request, Hub can authorize, Node can refuse. Lights never reach
the water gate. The Node's limits are compiled ceilings narrowed by USB
provisioning; the Hub cannot lift them. Off at boot, after a reset, after
three minutes without the Hub, before sleep, and on a lost or invalid
clock (commands refused). No 230 V is switched by a Node.

## Interface

`GET /grow-lights?plant_id=&node_id=`, `GET`/`PUT /grow-lights/{id}`,
`POST /grow-lights/{id}/calibration`, `GET /grow-lights/{id}/stats?period=`,
`GET`/`PUT /plants/{id}/lighting`, `GET`/`PUT /energy/tariff`. UI:
`#/hardware/lights`, `#/hardware/lights/{id}`, panels on plant and Node pages.

## Limits of the prototype

- Nothing is physically verified. Calibration and verification thresholds
  (half the contribution, 20 % step) are first guesses to tune on the bench.
- Natural and lamp shares of the DLI need a calibrated lamp and a PAR sensor
  over 20 h of the day; otherwise they are not shown.
- Statistics read raw readings; a year needs that much retention.
- Schedules use a fixed UTC offset; DST is not followed (ADR-023).
