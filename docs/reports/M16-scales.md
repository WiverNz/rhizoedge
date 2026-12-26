# M16 - Scales and dose verification (software part)

Prototype, 2026-12-26. Governed by
[ADR-020](../adr/020-verified-watering-and-delivery-evidence.md) and
[PRD 160](../prd/160-verified-watering.md); events, alerts and notifications
through [ADR-034](../adr/034-events.md). Not a prerequisite for the first
supervised watering. **No scale hardware exists on the bench yet: nothing
here is hardware verified.**

## Architecture

| Layer | What it does | What it never does |
| --- | --- | --- |
| Node (`firmware/node-app/src/env.rs`) | NAU7802 driver: reset, power-up check, internal LDO 3.0 V, gain 128, 80 samples/s, internal offset calibration. Each reading is a burst of 8 conversions: `scale_raw` (mean, counts) and `scale_spread` (max - min). At a rail: `suspect`. No answer: `fault` with no value. Optional power-down between readings | Grams, tare, calibration, a safety input, a reason to water |
| Contract | Additive kinds `scale_raw`, `scale_spread` (unit count); `config.peripherals.scale`, `scale_low_power` behind `config.hardware`. Older Hubs keep unknown kinds as `Unknown` | Replace `pot_weight` or `command.tare` (both stay for the existing pot path) |
| Hub (`crates/hub/src/scale.rs`, `api/scales.rs`) | Grams = (raw - zero) / counts per gram, from the accepted `scale_factor` calibration of the **current physical unit** (M13-057 component units). Tare as a separate offset per unit. Still reading when the burst spread in grams is within the scale's limit. Reservoir and plant views, the weighed pump calibration run, the dose check | Use an old factor for a replaced load cell or ADC; count an estimate as a measurement |
| Observer (`notify/scales.rs`) | Alerts and events through ADR-034, every 2 s | Send a command, retry a dose, change a decision |
| Simulator (`model/scale.rs`) | A NAU7802 scale with a true zero and factor the Hub must find; roles reservoir (follows the tank), plant (the pot), catch (a receiving container), generic; noise, drift, ringing after a load change, faults `scale-unplugged`, `scale-overload`, `scale-unstable` | Tell the Hub its constants |
| Board resources | `nau7802`: I2C 0x2A, one per Node, remote-configurable | - |

Why the Hub calibrates: a calibration belongs to one physical scale
(PRD 160); the component unit already models replacement, so the factor is
bound to it and a new load cell has no calibration until it is calibrated.
The Node stays small and keeps no mass state across reboots. A later
Node-side dose state machine (M16-007) can receive the accepted factor
through `node.config`; that is not implemented.

## Hardware choice

The bench inventory has no load cell or load-cell ADC. Requirements: the
ESP32-C3 board in use, the ESP32-C6 and RP2350 profiles, 3.3 V logic, low
power for battery Nodes, a small own driver, reuse of an existing bus.

| Candidate | Verified facts used | For | Against |
| --- | --- | --- | --- |
| **Nuvoton NAU7802** (chosen) | SparkFun product page (official board vendor): 24-bit, dual channel, PGA 1-128, 2.7-5.5 V, fixed I2C address 0x2A, under 1 µA standby, programmable output rates | Shares the existing I2C bus (SDA GPIO3, SCL GPIO2 on DevKitM-1) with INA260/OLED: no new pins, which the C3 board does not have (hardware guide, I2C address table); same driver pattern as INA260; power-down for battery Nodes | One per bus (fixed address): more scales need an I2C multiplexer, not implemented |
| Avia HX711 | Not verified: the official page failed with a certificate error and the datasheet PDF could not be read | Very common, inexpensive | Two GPIOs per chip and a timed bit-banged protocol; the C3 board has no two free GPIOs |
| TI ADS1220 | TI product page: SPI, two differential inputs, 2.3-5.5 V, up to 20 bits effective, 20 samples/s with 50/60 Hz rejection, about 120 µA in duty-cycle mode | Two load cells on one chip | SPI and a chip select, which conflict with the SPI camera profiles; better for a later two-scale Node |

**Datasheet status: the NAU7802 register values in the driver are from the
published register map and are marked in the code to be checked against the
delivered part's datasheet before the driver is called hardware verified.**
Neither the Nuvoton PDF (the vendor URL returned 404; a vendor copy is hosted
by SparkFun) nor the HX711 or ADS1220 PDFs could be read in this environment.

Sources:

- NAU7802 board and summary: <https://www.sparkfun.com/products/15242>
- NAU7802 datasheet V1.7 (copy hosted by SparkFun):
  <https://cdn.sparkfun.com/assets/e/c/8/7/6/NAU7802_Data_Sheet_V1.7.pdf>
- ADS1220: <https://www.ti.com/product/ADS1220>,
  <https://www.ti.com/lit/ds/symlink/ads1220.pdf>
- HX711 (copy hosted by SparkFun):
  <https://cdn.sparkfun.com/datasheets/Sensors/ForceFlex/hx711_english.pdf>

Missing equipment, none bought: a NAU7802 board (for example SparkFun
SEN-15242), a 4-wire load cell sized for the load (about 5 kg for a pot or a
receiving container, more for a full reservoir), a rigid platform and base,
known reference masses (for example 500 g and 1 kg), a Qwiic cable or four
jumper wires, and for more than one scale an I2C multiplexer.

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
| scale.overload (warning) | reading at a converter rail | valid reading off the rail |
| scale.unstable (warning) | the last five calibrated readings all unsteady | a steady reading |
| component.calibration, metric scale (warning) | answering scale without a calibration for its unit | accepted calibration |
| reservoir.low (warning) | steady water below the low limit | above the limit plus 5 % of capacity (at least 50 g) |
| reservoir.unusual_loss (warning) | loss in 6 h beyond the doses reported by more than 5 % of capacity (at least 100 g) | a later pass without it |
| watering.not_delivered (warning) | dose check not_detected | dose check confirmed |
| dose.mismatch (warning) | confirmed with mismatch | confirmed without mismatch |

Facts: `scale.calibrated`, `scale.tared`, `scale.verified`,
`reservoir.refilled`, `dose.confirmed`, `dose.not_detected`,
`dose.inconclusive`, `dose.unavailable`, `dose.mismatch`. Missing data
closes nothing. Routine readings create no event or notification.

## UI and walkthrough

The calibration page of a scale component shows the mass, the eight-step
calibration, tare, role settings, the reservoir or plant view and the dose
checks, in four languages. The pump calibration offers "weigh with" for each
suitable calibrated scale. The catalog lists the NAU7802 under weight
sensors with support `implemented, simulator_tested`. Permanent walkthrough
`docs/wiring/scale-nau7802-connect-calibrate.json` (Bench Wiring has no
NAU7802 type yet; the board is drawn as a labelled 4-pin header, every
connection unverified).

The plant page lists the scales that carry the plant (`GET /api/v1/scales?plant_id=`),
with net mass and quality, linking to the scale's calibration page.

## Physical checks still open

The register map against the delivered datasheet; module pinout and load
cell colours; noise, drift and settling of a real cell; mechanical mount; a
reservoir and a receiving container on real scales; a weighed pump run on the
bench; the real Node's I2C bus with INA260 or OLED sharing it.
