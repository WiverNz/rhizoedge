# Idunn - Boston fern

Idunn (`idunn`) is the first living plant in the Rhizo Edge prototype. The
first question is how the root zone dries after watering at a west-facing
window. Late-afternoon sun can reach the plant depending on season and weather.
Actual sun exposure and the condition of the fronds at repotting are unknown.

[OBI 2807634](https://www.obi.de/p/2807634/grow-by-obi-schwertfarn-topf-ca-17-cm-nephrolepis-exaltata)
identifies the 17 cm Schwertfarn as *Nephrolepis exaltata* (Boston fern,
sword fern, Нефролепис). The listing establishes the species sold. Cultivar
unknown. The individual name follows the project's Norse naming convention.

## Dated events

| Date | Event | Evidence and consequence |
| --- | --- | --- |
| 2026-12-29 | Purchased at OBI | Owner report, nursery pot diameter 170 mm |
| 2026-12-30 | Repotted into Florus Original, 190 mm | Owner report, [initial configuration](#pot-and-growing-materials). No initial water volume, condition photo or reading recorded here |
| 2026-12-30 11:15:16 UTC | Registered on the [local Hub](../operations/local-bench.md) | Created a separate plant, saved description and indoor west window location. Read back with no bindings, actuator, preset or thresholds. Automatic watering off |
| 2026-12-30 | Light manual watering before sensor connection | Owner report. Time and volume unknown. Treat the first readings as post-watering observations |
| 2026-12-30 | SEN0601 #1 in Idunn's pot | Owner reports readings with the DevKit on USB. Probe position, depth, first in-pot sample time and Hub binding unconfirmed |
| 2026-12-30 22:45:48.970 UTC | First live packet after the gap | Hub timeline note `01a2c92d-bf0f-74ba-a37a-49c57c3f7f73`. This marks telemetry resuming. Exact insertion time unknown |
| 2026-12-30 | Bound Idunn to D01-N01 C3 Odin (`node-579814`) | Verified fresh SEN0601 readings for moisture, temperature and EC on `soil-1`. All three advisory and uncalibrated. No actuator, automatic watering off |
| 2026-12-31 | Cleared earlier bench readings from the local Hub at the owner's request | Removed 40,659 sets of three readings and their rollups. All three Idunn series start at 2026-12-30 22:45:48.970 UTC |
| 2027-01-01 ~14:38 +01:00 | Manual watering, 30 mL | Owner report. Time approximated from the message. Hub event `01a2d17a-0bc5-73ce-8b76-f16457545987` |

Append an event for each repotting, substrate change, move, fertilization,
watering, probe placement or relocation, calibration and significant change in
condition. Include time with offset when known, change from the previous state,
observations and a photo, sample window or event ID where available. Keep prior
configurations dated. Record measured amounts and units separately from estimates.

## Pot and growing materials

Installed on 2026-12-30, as reported by the owner. Package sizes describe
the products purchased. Quantities put into this pot were not measured.

- **Pot.** Florus Original Flowerpot 19 cm Anthracite, part 1004155,
  EAN 8719606017450, [OBI 4822110](https://www.obi.de/p/4822110/florus-pflanztopf-original-19-cm-anthrazit).
  Outside diameter 190 mm, height 163 mm. Anthracite, 100% recycled plastic,
  UV protected and frost resistant. Owner observed drainage holes. Internal
  volume, bottom diameter and actual empty and filled weights remain unknown.
- **Around the roots.** Some original nursery soil remains. Composition,
  retained fraction and root ball dimensions unknown.
- **New mix only.** Approximately 90% COMPO and 10% SERAMIS by volume.
  SERAMIS is distributed throughout this addition. Neither percentage
  describes the whole pot.
- **Bottom.** About 20 mm of Westland Tongranulat Blähton Hydrokultur &
  Drainage, expanded clay roughly 8-16 mm across. Identified from packaging.
  [OBI 4634929, 5 L](https://www.obi.de/p/4634929/westland-tongranulat-blaehton-5-l)
  is a candidate listing. Purchased article and bag volume unconfirmed.
  Water can accumulate in fine material above a coarse layer even with
  open holes. Check outflow and standing water after watering
  ([UC Master Gardeners](https://ucanr.edu/site/uc-master-gardeners-santa-clara-county/drainage-containers)).

### COMPO SANA Grünpflanzen- und Palmenerde Torffrei

Bought at [OBI 3741949](https://www.obi.de/p/3741949/compo-sana-gruenpflanzen-und-palmenerde-torffrei-10-l),
10 L, listed EAN 4008398144845. OBI describes a peat-free medium for green
houseplants, palms and ferns, particle size up to 10 mm. The product claims
better water uptake, storage and aeration from GRANUPLANT pumice, a root
activator and immediate and slow-release fertilizer for up to about 10 weeks.
Nutrient availability in this pot has not been measured.

No exact match verified in [COMPO's German range](https://www.compo.de/produkte/erde-kompost/zimmerpflanzen)
on 2026-12-30. Its [similarly named product](https://www.compo.de/produkte/erde-kompost/zimmerpflanzen/compo-sana-gruenpflanzen-und-palmenerde)
contains peat and perlite and advertises 12 weeks. Leave the full ingredient
list, pH, EC or salt content, NPK analysis and quantitative water capacity
open pending a matching technical sheet or the 10 L bag declaration.

### SERAMIS Pflanz-Granulat für Zimmerpflanzen

Westland Deutschland GmbH, [OBI 9876913](https://www.obi.de/p/9876913/seramis-pflanzgranulat-fuer-zimmerpflanzen-15-l),
15 L. Porous granules of 100% clay. The owner read **pH (CaCl₂) 5.7** and
**plant-available potassium (K₂O, CAL) 135 mg/L** on the package. These values
apply to this component alone. [SERAMIS](https://www.seramis.com/unternehmen/presse/seramis-pflanz-granulat-fuer-zimmerpflanzen/)
describes water and nutrient storage in open pores. The aim here was to
improve structure and retention.

**Hypotheses to check.** Stored water could slow local drying while gaps
between grains could improve aeration or channel water past part of the root
ball. The core and new mix may therefore wet and dry at different rates.
Different proportions of air, wet clay and organic material near a probe can
change its dielectric response. Water connectivity, dissolved fertilizer
and temperature can change bulk EC even without a new fertilizer dose.
Compare repeat readings at the same position and temperature where possible.
Do not infer nutrient concentration from EC alone. No effect size or direction
has been established here. See [METER on media and sensor choice](https://metergroup.com/measurement-insights/which-soil-sensor-is-perfect-for-you/)
for general principles only.

## Species guidance

Reusable entry [`nephrolepis-exaltata`](../../crates/domain/data/presets.v1.json).
Published guidance reviewed 2026-12-30. No individual limits have been established.

- **Air and roots.** [NC State Extension](https://plants.ces.ncsu.edu/plants/nephrolepis-exaltata/)
  recommends 60-70 °F (15.6-21.1 °C), high relative humidity and bright
  indirect light. Keep the root ball evenly moist with air spaces and free
  drainage. Reduce watering as winter growth slows. Persistent saturation
  risks root rot. No specific indoor RH setpoint established.
- **Window and light.** [Wisconsin Extension](https://hort.extension.wisc.edu/articles/boston-fern-nephrolepis-exaltata-bostoniensis/)
  suggests filtering western sun for Boston fern. [Illinois Extension](https://extension.illinois.edu/houseplants/lighting)
  lists it in low light (75 foot-candles on that scale). Its 14-16 hours
  under low light is general houseplant advice. [Purdue HO-238, p. 2](https://www.extension.purdue.edu/extmedia/HO/HO-238-B-W.pdf)
  gives greenhouse DLI quality bands for a genus, printed "Nephrolepsis".
  The catalog records 4 acceptable, 6 good and 8-14 high quality in
  mol/m²/day. No species-specific indoor photoperiod, PPFD or DLI target
  verified. Do not convert the light category into one.
- **Water and feeding.** [Kansas State](https://hnr.k-state.edu/extension/horticulture-resource-center/publications/publications/houseplants/Fern%20Boston.pdf)
  warns that tap-water salts can affect misted fronds. Record water source
  and changes. No irrigation EC limit verified. [Missouri Botanical Garden](https://www.missouribotanicalgarden.org/PlantFinder/PlantFinderDetails.aspx?taxonid=285753)
  suggests weak monthly feeding from spring to early fall. Kansas State
  suggests quarter strength every 4-6 weeks in active growth. Choose one
  approach only after accounting for the fresh mix and growth.
- **Signs.** Frond drop can follow drying, brown tips can accompany dry
  winter air or excess fertilizer. Check for mites and scale. Regular dark
  dots beneath fronds can be spore structures. A sign alone cannot identify
  the cause. [ASPCA](https://www.aspca.org/pet-care/aspca-poison-control/toxic-and-non-toxic-plants/boston-fern)
  lists Boston fern as non-toxic to cats and dogs. This assessment covers
  the plant only.

## What belongs to Idunn

The [M10 first readings](../issues/M10/013-m10-verification.md) and
[raw comparison windows](../issues/M10/006-implement-calibration.md#reference-readings-raw)
belong to **soil without a plant**, historically `test-plant-01`,
`plant-node-579814`, sensor and point `soil-1`. On December 20-22, 2026,
the same spot went from 19.1% to 18.4%. Moving to an unwatered spot gave
14.6%. There, 38 mL poured over the probe brought the median to 17.4%.
The move breaks the drying curve. Substrate, geometry, position, weather,
light, air temperature and humidity all limit comparison with a living pot.
Keep those readings and dose solely as comparison evidence.

The Hub listed no live plants before registration.
[Plant queries](../../crates/hub/src/api/plants.rs) follow
current bindings by Node, sensor, point and kind, including earlier samples
on the same stream. A new plant ID alone cannot separate those readings.
The monitoring bindings reuse Odin's `soil-1` stream. The local Hub history
now starts at the timeline note. Exclude any older samples from archives,
late uploads and samples of uncertain origin from Idunn's
observations. The latest-value view has no such filter. Verify a separate
stream before using this data for watering decisions.

For recovery, the existing `POST /api/v1/plants` fields are `plant_id=idunn`,
`name=Idunn`, `species=Nephrolepis exaltata` and the following `soil_type`:

> Retained nursery soil, new COMPO SANA Torffrei / SERAMIS mix (90/10 by volume), expanded clay base

Check for an existing record first. Omit unknown `pot_volume_ml`, profile
and preset. The UI can match the scientific name for care. The owner's
`/details` description points here and `/rain` records indoor placement
without rainfall. [ADR-016](../adr/016-plant-binding-and-policy-model.md)
keeps bindings and policies per individual. Keep geometry, layers, changes,
calibration evidence and manual observations here. Give another fern its
own ID and log.

## First observations

1. Record a dated whole-plant view, new growth, tip colour, frond loss,
   apparent moisture and any standing water. Let Idunn acclimate under
   natural light, filtering direct afternoon sun. Hold extra feeding initially.
   Record changes in exposure, room temperature and humidity when available.
2. Document the installed SEN0601 probe ID, position relative to
   stem, rim and nursery core, orientation and insertion depth. Choose a
   representative root zone with good contact clear of roots, wall and clay
   base. Mark any relocation as a new comparison interval.
3. Observe raw moisture (%), soil temperature (°C) and EC (µS/cm) through
   settling and natural drying with automation off. Water manually before
   stress. Log time, measured mL, water source, application area, runoff
   and readings before, after and once drained and stable. Compare drying
   rates over undisturbed periods and response across repeated cycles.
4. Validate repeatability against the pot's observed need for water and
   drained condition. Use separate representative samples for dry extremes.
   Never induce wilting. Keep raw quality `uncalibrated`. The
   [M10 relative index](../issues/M10/006-implement-calibration.md) uses
   those two local references as 0 and 100. Neither the catalog defaults
   nor the project's index trigger establish an Idunn threshold or dose.
   Revalidate after repotting or probe changes.
5. Keep automatic watering off. Only proceed to a supervised trial after
   [M11 cup dosing and physical safety checks](../../ROADMAP.md) pass.
   Record the outcome under [M11-013](../issues/M11/013-run-hil-6-full-cycle.md)
   and link it from the dated log.
