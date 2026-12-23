//! The versioned, embedded species preset catalogue (M5-017).
//!
//! Configuring a plant from nothing means choosing a target moisture band,
//! warning and critical thresholds, and a light and temperature expectation, per
//! measurement kind. An operator who has just bought a monstera does not know
//! any of those numbers, and the cost of guessing is either a dead plant or
//! automation they never enable.
//!
//! A **plant preset** is a reusable starting configuration for a species. Two
//! rules define its shape, and both are load-bearing:
//!
//! - **A preset is a template, exactly as `PlantProfile` is.** It is never
//!   runtime state. ADR-016 made per-plant bindings and [`MeasurementPolicy`]
//!   rows the authoritative configuration, and a preset reaches the plant
//!   *through* that model, never around it (M5-018).
//! - **A preset is not a schedule.** It stores what a species *prefers* - a
//!   moisture band, a temperature range, a pH range - and never "water every two
//!   days". A timer would be a second actuation authority that no sensor reading
//!   and no lockout could contradict, which is the failure this architecture
//!   exists to prevent. [`catalogue::tests`] asserts the absence over the whole
//!   catalogue.
//!
//! # Source facts and Rhizo defaults are different kinds of claim
//!
//! A horticultural source stating a figure, in that source's own units, is a
//! [`ProvenancedValue::SourceFact`]. A starting value Rhizo interpreted from it
//! is a [`ProvenancedValue::RhizoDefault`], and records what it was derived
//! from. A vendor's `soil_humidity = 6` on a 1-10 scale converted to a
//! volumetric water content is an interpretation with a guess inside it, and
//! presenting it as a measured fact gives a plausible number authority it has
//! not earned. The UI shows the difference (M12-017), and it cannot do that if
//! the domain has already flattened it. There is no third, unlabelled case: the
//! enum has exactly two variants and `provenance` is a required tag.
//!
//! # A preset describes a plant, not an installation
//!
//! Entries are keyed by [`MeasurementKind`] and carry **no** Node, sensor,
//! point, or capability identity. A catalogue cannot know which probe is in
//! which pot, and the moment an entry named one it would be competing with
//! `SensorBinding` for the same decision.
//!
//! [`MeasurementPolicy`]: crate::plant::MeasurementPolicy
pub mod catalogue;

use rhizo_mqtt_contract::payload::MeasurementKind;
use serde::{Deserialize, Serialize};

use crate::plant::MeasurementPolicy;

/// One preference value, always labelled with where it came from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "provenance", rename_all = "snake_case")]
pub enum ProvenancedValue {
    /// A figure a cited source stated, kept in that source's own units.
    SourceFact {
        /// The figure.
        value: f64,
        /// The units the source used, verbatim.
        units: String,
        /// What said it.
        source_ref: String,
    },
    /// A starting value Rhizo chose, with what it was derived from.
    RhizoDefault {
        /// The figure.
        value: f64,
        /// The reasoning, where one exists.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        derived_from: Option<String>,
    },
}

impl ProvenancedValue {
    /// The number, whatever kind of claim it is.
    #[must_use]
    pub const fn value(&self) -> f64 {
        match self {
            Self::SourceFact { value, .. } | Self::RhizoDefault { value, .. } => *value,
        }
    }
    /// Whether a cited source stated this figure.
    #[must_use]
    pub const fn is_source_fact(&self) -> bool {
        matches!(self, Self::SourceFact { .. })
    }
}

/// What a species prefers for one measurement kind.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasurementPreference {
    /// The kind. Never a sensor.
    pub kind: MeasurementKind,
    /// Lower end of the optimal band. Every bound is optional: a bound no
    /// source gives is left out, never invented.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_low: Option<ProvenancedValue>,
    /// Upper end of the optimal band.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_high: Option<ProvenancedValue>,
    /// Lower edge of what is tolerated: growth slows, no damage yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_low: Option<ProvenancedValue>,
    /// Upper edge of what is tolerated.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning_high: Option<ProvenancedValue>,
    /// Below this a source reports damage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_low: Option<ProvenancedValue>,
    /// Above this a source reports damage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_high: Option<ProvenancedValue>,
}

impl MeasurementPreference {
    /// Materialises this preference into an ordinary per-plant policy.
    ///
    /// The result is indistinguishable from a hand-configured row: nothing here
    /// records that a preset produced it, because nothing downstream may behave
    /// differently if one did (M5-018).
    #[must_use]
    pub fn to_policy(
        &self,
        stale_after_ms: u32,
        confirm_duration_ms: Option<u32>,
    ) -> MeasurementPolicy {
        MeasurementPolicy {
            kind: self.kind.clone(),
            target_min: self.target_low.as_ref().map(ProvenancedValue::value),
            target_max: self.target_high.as_ref().map(ProvenancedValue::value),
            warning_low: self.warning_low.as_ref().map(ProvenancedValue::value),
            warning_high: self.warning_high.as_ref().map(ProvenancedValue::value),
            critical_low: self.critical_low.as_ref().map(ProvenancedValue::value),
            critical_high: self.critical_high.as_ref().map(ProvenancedValue::value),
            stale_after_ms,
            hysteresis: None,
            confirm_duration_ms,
        }
    }

    /// Every value the preference carries, in a stable order.
    #[must_use]
    pub fn values(&self) -> Vec<&ProvenancedValue> {
        let mut out = Vec::new();
        out.extend(self.target_low.as_ref());
        out.extend(self.target_high.as_ref());
        out.extend(self.warning_low.as_ref());
        out.extend(self.warning_high.as_ref());
        out.extend(self.critical_low.as_ref());
        out.extend(self.critical_high.as_ref());
        out
    }
}

/// How much water a species wants per dose, expressed as a class.
///
/// Deliberately a class rather than a figure: a catalogue cannot know the pot,
/// and millilitres without a pot volume are meaningless. The class is resolved
/// against `pot_volume_ml` at application time, which keeps the dose a property
/// of the plant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoseClass {
    /// A sip. Succulents and anything that resents wet feet.
    Light,
    /// The usual houseplant dose.
    Moderate,
    /// A thirsty plant in active growth.
    Generous,
}

impl DoseClass {
    /// The fraction of pot volume one dose delivers.
    #[must_use]
    pub const fn fraction_of_pot(self) -> f64 {
        match self {
            Self::Light => 0.015,
            Self::Moderate => 0.025,
            Self::Generous => 0.040,
        }
    }
    /// The dose for a given pot.
    ///
    /// **Never clamped.** A pot large enough to want more than the firmware hard
    /// limit produces a value profile validation refuses, which is the correct
    /// answer: a curated catalogue is an input, not a trusted one (ADR-011).
    #[must_use]
    pub fn dose_ml(self, pot_volume_ml: f64) -> f32 {
        (pot_volume_ml * self.fraction_of_pot()) as f32
    }
}

/// How long a species wants between waterings, expressed as a class.
///
/// A **minimum spacing**, not a timer: it can only ever delay a dose the
/// measurements already justified. Nothing here can cause a watering.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CooldownClass {
    /// Thirsty: a short minimum spacing.
    Frequent,
    /// The usual houseplant spacing.
    Standard,
    /// Drought-adapted: a long minimum spacing.
    Infrequent,
}

impl CooldownClass {
    /// The minimum spacing in hours.
    #[must_use]
    pub const fn hours(self) -> f64 {
        match self {
            Self::Frequent => 12.0,
            Self::Standard => 24.0,
            Self::Infrequent => 72.0,
        }
    }
}

/// One curated species entry.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PlantPreset {
    /// Stable identity. Never renumbered.
    pub preset_id: String,
    /// What an operator calls it.
    pub display_name: String,
    /// The same in other languages, by code. `display_name` is English.
    #[serde(default)]
    pub names: std::collections::BTreeMap<String, String>,
    /// Botanical name.
    pub scientific_name: String,
    /// Common names, for search.
    #[serde(default)]
    pub synonyms: Vec<String>,
    /// Who compiled the entry.
    pub source: String,
    /// What the entry was compiled from.
    pub source_ref: String,
    /// The licence the entry ships under.
    pub license: String,
    /// When the entry was compiled, ISO 8601 date.
    pub retrieved_at: String,
    /// Suggested dose class. `None` where no source supports one: the plant
    /// then keeps its own profile's dose.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dose_class: Option<DoseClass>,
    /// Suggested minimum spacing class. `None` as for [`Self::dose_class`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cooldown_class: Option<CooldownClass>,
    /// Per-kind preferences.
    pub measurements: Vec<MeasurementPreference>,
    /// Care recommendations, one per source and setting.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub care: Vec<Care>,
    /// Whether the species harms cats and dogs, by the cited sources.
    #[serde(default)]
    pub pets: Pets,
    /// Every source the recommendations were taken from.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<Source>,
}

/// What one source recommends, for one setting.
///
/// An entry has one of these per source and setting, so two sources that
/// disagree are both kept and shown, never merged. Everything is a code from
/// [`vocabulary`] or a figure the source states, so the interface can say it
/// in every language and a later lighting or diagnosis model can read it. A
/// block no source supports is left out. Nothing here becomes a threshold, a
/// schedule or a lighting plan by itself.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Care {
    /// The id of the entry's source.
    pub source: String,
    /// Where the advice applies.
    pub setting: Setting,
    /// Light.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub light: Option<LightNeed>,
    /// Watering.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub watering: Option<Watering>,
    /// Air humidity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub air_humidity: Option<AirHumidityNeed>,
    /// Temperatures, in degrees Celsius, as the source states them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub temperature: Option<Temperature>,
    /// Soil, drainage and pH.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soil: Option<Soil>,
    /// Fertilizer.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fertilizer: Vec<String>,
    /// What changes with the seasons.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub seasons: Vec<String>,
    /// Growing under lamps.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub grow_lights: Vec<String>,
    /// Signs the source names, by their cause. One sign may stand under
    /// several causes, and no sign is ever read as proof of one cause.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signs: Option<Signs>,
}

/// Where a recommendation applies.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Setting {
    /// In a home or office.
    Indoor,
    /// Under glass.
    Greenhouse,
    /// In the garden or outdoors in a container.
    Outdoor,
}

impl Care {
    /// Every code used, with the group of [`vocabulary`] it belongs to.
    #[must_use]
    pub fn codes<'a>(&'a self) -> Vec<(&'static str, &'a str)> {
        let mut out: Vec<(&'static str, &'a str)> = Vec::new();
        let mut add = |group: &'static str, codes: &'a [String]| {
            out.extend(codes.iter().map(|c| (group, c.as_str())));
        };
        if let Some(l) = &self.light {
            add("light_notes", &l.notes);
        }
        if let Some(w) = &self.watering {
            add("watering_notes", &w.notes);
        }
        if let Some(s) = &self.soil {
            add("soil_textures", &s.textures);
            add("soil_drainage", &s.drainage);
            add("soil_ph_classes", &s.ph_classes);
            add("soil_notes", &s.notes);
        }
        add("fertilizer", &self.fertilizer);
        add("seasons", &self.seasons);
        add("grow_lights", &self.grow_lights);
        if let Some(s) = &self.signs {
            for list in [
                &s.underwatering,
                &s.overwatering,
                &s.low_light,
                &s.high_light,
                &s.low_humidity,
                &s.high_humidity,
                &s.other,
            ] {
                add("signs", list);
            }
        }
        out
    }

    /// Whether anything is recommended at all.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.light.is_none()
            && self.watering.is_none()
            && self.air_humidity.is_none()
            && self.temperature.is_none()
            && self.soil.is_none()
            && self.fertilizer.is_empty()
            && self.seasons.is_empty()
            && self.grow_lights.is_empty()
            && self.signs.is_none()
    }
}

/// Temperatures a source states, converted to degrees Celsius.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Temperature {
    /// Lower end of what the source calls best.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimal_low: Option<f64>,
    /// Upper end of what the source calls best.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub optimal_high: Option<f64>,
    /// The lowest it tolerates, or below which growth slows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerated_low: Option<f64>,
    /// The highest it tolerates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerated_high: Option<f64>,
    /// Below this the source reports damage.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub critical_low: Option<f64>,
    /// The lowest night temperature at which the source lets it stand
    /// outdoors or be planted out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_min: Option<f64>,
}

impl Temperature {
    /// Every figure given, for checks.
    #[must_use]
    pub fn values(&self) -> Vec<f64> {
        [
            self.critical_low,
            self.tolerated_low,
            self.optimal_low,
            self.optimal_high,
            self.tolerated_high,
            self.night_min,
        ]
        .into_iter()
        .flatten()
        .collect()
    }

    /// Whether the given bounds are in order: damage, tolerated, optimal.
    #[must_use]
    pub fn ordered(&self) -> bool {
        let ladder: Vec<f64> = [
            self.critical_low,
            self.tolerated_low,
            self.optimal_low,
            self.optimal_high,
            self.tolerated_high,
        ]
        .into_iter()
        .flatten()
        .collect();
        ladder.windows(2).all(|w| w[0] <= w[1])
    }
}

/// A light scale a source defines, so that a category such as "low" can be
/// read as a figure. Kept once per catalog.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LightScale {
    /// The id the entries' sources use for it.
    pub id: String,
    /// The source's name.
    pub name: String,
    /// Where it is.
    pub url: String,
    /// When it was read, ISO 8601 date.
    pub checked_at: String,
    /// Its categories.
    pub categories: Vec<LightCategory>,
    /// The longest daily lighting the source advises, in hours.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_light_hours: Option<f64>,
}

/// One category of a [`LightScale`], with the figures the source gives.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LightCategory {
    /// `low`, `medium`, `medium_bright`, `high` or `direct`.
    pub code: String,
    /// Photosynthetic photon flux density, µmol m-2 s-1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ppfd_low: Option<f64>,
    /// Upper end, µmol m-2 s-1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ppfd_high: Option<f64>,
    /// Illuminance in foot-candles, as the source gives it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fc_low: Option<f64>,
    /// Upper end, foot-candles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fc_high: Option<f64>,
}

/// Daily light integral bands a source charts, mol m-2 d-1.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Dli {
    /// Minimum acceptable quality, low and high.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acceptable: Option<[f64; 2]>,
    /// Good quality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub good: Option<[f64; 2]>,
    /// High quality, from.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_from: Option<f64>,
    /// High quality, up to, where the chart shows an end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high_to: Option<f64>,
}

/// The codes each group may use. A new code is added here, translated in the
/// interface, and only then used in the catalog.
#[must_use]
pub const fn vocabulary() -> &'static [(&'static str, &'static [&'static str])] {
    &[
        (
            "light_notes",
            &[
                "tolerates_low_light",
                "variegated_needs_more_light",
                "avoid_afternoon_sun",
                "avoid_midday_sun_summer",
                "shelter_from_wind",
            ],
        ),
        (
            "watering_notes",
            &[
                "soak_then_top_third_dry",
                "water_when_top_dry",
                "not_severely_dry",
                "dry_between_not_wilting",
                "avoid_tap_water",
                "water_from_below",
                "avoid_wetting_leaves",
                "short_roots_water_often",
                "plenty_in_growing_season",
                "regular_in_growing_season",
                "never_stand_in_water",
                "keep_rosette_dry",
                "frequent_for_best_bloom",
                "even_watering_for_fruit",
            ],
        ),
        (
            "soil_textures",
            &[
                "organic_rich",
                "loam",
                "sand",
                "clay",
                "rocky",
                "peaty",
                "succulent_mix",
                "soil_based_mix",
                "ericaceous_mix",
            ],
        ),
        (
            "soil_drainage",
            &[
                "good",
                "moist",
                "occasionally_dry",
                "occasionally_wet",
                "sharp",
                "no_heavy_clay",
            ],
        ),
        ("soil_ph_classes", &["acid", "neutral", "alkaline"]),
        (
            "soil_notes",
            &[
                "clay_pot_with_holes",
                "clay_pot_best",
                "pot_with_drainage_holes",
                "large_pot_slightly_pot_bound",
                "dislikes_root_disturbance",
                "shallow_roots_small_pot",
                "pot_at_most_two_sizes_up",
                "raised_beds",
                "contain_runners",
            ],
        ),
        (
            "fertilizer",
            &[
                "monthly_growing_season",
                "every_other_month_not_winter",
                "quarter_strength_flush",
                "quarter_strength",
                "low_controlled_release_spring_to_fall",
                "once_or_twice_a_year",
                "not_too_much",
                "not_too_much_nitrogen",
                "small_regular_nitrogen",
                "feed_april_to_october",
                "slow_release_at_repotting",
                "weak_monthly_spring_to_early_fall",
                "high_nitrogen_summer",
                "low_fertility",
                "balanced_micronutrients_half_slow_release",
                "rose_fertilizer_monthly_feb_to_nov",
                "smaller_every_two_weeks_summer",
            ],
        ),
        (
            "seasons",
            &[
                "reduce_water_winter",
                "reduce_water_slightly_winter",
                "water_monthly_winter",
                "water_every_one_two_months_winter",
                "winter_let_surface_dry",
                "keep_just_moist_winter",
                "reduce_fertilizer_winter",
                "dormant_winter",
                "outdoors_summer",
                "indoors_when_cold",
                "brighter_spot_in_winter",
                "overwinter_indoors_sunny_cool",
                "repot_spring",
                "repot_late_winter",
                "plant_after_frost",
                "pinch_tips_and_flower_buds",
                "cut_back_after_flowering",
                "prune_late_winter",
                "stop_deadheading_late_summer",
                "hard_to_overwinter_indoors",
                "remove_first_year_flowers",
                "replace_every_three_four_years",
                "move_outdoors_gradually",
                "drier_in_winter",
                "prune_january_february",
                "remove_faded_flowers",
                "plant_bare_root_december_january",
            ],
        ),
        (
            "grow_lights",
            &[
                "grows_under_fluorescent",
                "short_days_for_plantlets",
                "grow_lights_if_too_dark",
                "grow_lights_if_under_6h_sun",
            ],
        ),
        (
            "signs",
            &[
                "wilting",
                "leaf_curl",
                "brown_tips",
                "leaf_drop",
                "yellow_leaves",
                "root_rot",
                "black_leaf_edges",
                "fading_color",
                "variegation_loss",
                "leaf_scorch",
                "brown_spots",
                "shriveled_leaves",
                "withering",
                "spider_mites",
                "powdery_mildew",
                "leaf_discoloration",
                "blossom_end_rot",
                "fruit_splitting",
                "leafy_growth_little_fruit",
                "few_plantlets",
                "brown_tips_tap_water",
                "brown_tips_overfeeding",
                "leaf_drop_cold_drafts",
                "frond_drop",
                "oedema",
                "fungal_disease",
                "rosette_rot",
            ],
        ),
    ]
}

/// How much light, by a source.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LightNeed {
    /// From brightest to darkest, as the source lists them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub levels: Vec<LightLevel>,
    /// What the source says of direct sun, where it says anything.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub direct_sun: Option<DirectSun>,
    /// The fewest hours of direct sun a day the source asks for.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_direct_sun_hours: Option<f64>,
    /// The longest day length, in hours, at which the source says flowers
    /// and fruit still form: a photoperiod limit.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub flowering_day_length_max_hours: Option<f64>,
    /// The category on the source's own [`LightScale`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Daily light integral bands, where the source charts them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dli: Option<Dli>,
    /// Further codes from `light_notes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// A light level.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LightLevel {
    /// Direct sun most of the day.
    FullSun,
    /// Bright light without direct sun.
    BrightIndirect,
    /// Medium light.
    MediumIndirect,
    /// Direct sun only part of the day, or dappled.
    PartialShade,
    /// Little or no direct sun.
    Shade,
}

/// Direct sun.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DirectSun {
    /// Scorches the leaves.
    Avoid,
    /// Early morning or filtered sun only.
    MorningOnly,
    /// Wanted.
    Wanted,
}

/// Watering.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Watering {
    /// How moist the soil should stay, where the source says.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<SoilMoistureLevel>,
    /// The source warns against overwatering.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overwatering_sensitive: bool,
    /// The source calls it drought tolerant.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub drought_tolerant: bool,
    /// Further codes from `watering_notes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// How moist the soil should stay.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SoilMoistureLevel {
    /// Never let it dry out.
    NeverDry,
    /// Evenly moist, never soggy.
    EvenlyMoist,
    /// Let the top dry between waterings.
    DryBetween,
    /// Let it dry out completely between waterings.
    DryCompletely,
}

/// Air humidity.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AirHumidityNeed {
    /// How humid.
    pub level: AirHumidityLevel,
    /// The lowest relative humidity a source names, in percent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_percent: Option<f64>,
}

/// How humid the air should be.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AirHumidityLevel {
    /// High.
    High,
    /// Medium.
    Medium,
    /// Dry air is fine.
    Low,
}

/// Soil.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Soil {
    /// Codes from `soil_textures`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub textures: Vec<String>,
    /// Codes from `soil_drainage`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drainage: Vec<String>,
    /// Codes from `soil_ph_classes`, as the source classes them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ph_classes: Vec<String>,
    /// The lowest preferred pH, where a source gives a figure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ph_low: Option<f64>,
    /// The highest preferred pH, where a source gives a figure.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ph_high: Option<f64>,
    /// Codes from `soil_notes`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

/// Signs a source names, by their cause. Codes from `signs`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Signs {
    /// Too little water.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub underwatering: Vec<String>,
    /// Too much water.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub overwatering: Vec<String>,
    /// Too little light.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub low_light: Vec<String>,
    /// Too much light or direct sun.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub high_light: Vec<String>,
    /// Dry air.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub low_humidity: Vec<String>,
    /// Air that is too humid.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub high_humidity: Vec<String>,
    /// Other causes the source names, such as tap water or drafts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub other: Vec<String>,
}

/// Toxicity to one kind of animal.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Toxicity {
    /// A source lists it as non-toxic.
    NonToxic,
    /// A source reports only mild, self-limiting signs.
    Mild,
    /// A source lists it as toxic.
    Toxic,
    /// One source says non-toxic and another says harmful. **Never** safe.
    Conflicting,
    /// No source covers it. **Never** read as safe.
    #[default]
    Unknown,
}

impl Toxicity {
    /// What several sources say together. Disagreement between "non-toxic"
    /// and anything harmful is reported, not resolved.
    #[must_use]
    pub fn combine(said: impl IntoIterator<Item = Self>) -> Self {
        let said: Vec<Self> = said.into_iter().filter(|t| *t != Self::Unknown).collect();
        let harmful = said.iter().any(|t| matches!(t, Self::Mild | Self::Toxic));
        let harmless = said.contains(&Self::NonToxic);
        if said.contains(&Self::Conflicting) || (harmful && harmless) {
            Self::Conflicting
        } else if said.contains(&Self::Toxic) {
            Self::Toxic
        } else if said.contains(&Self::Mild) {
            Self::Mild
        } else if harmless {
            Self::NonToxic
        } else {
            Self::Unknown
        }
    }
}

/// What one source says about cats and dogs.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PetSource {
    /// The source, e.g. "ASPCA Animal Poison Control".
    pub name: String,
    /// Its entry, as it names the plant.
    pub entry: String,
    /// Where it is.
    pub url: String,
    /// When it was checked, ISO 8601 date.
    pub checked_at: String,
    /// Its verdict for cats.
    pub cats: Toxicity,
    /// Its verdict for dogs.
    pub dogs: Toxicity,
}

/// What a plant does to an animal that eats it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PetEffect {
    /// Pain and irritation of mouth, tongue and lips.
    OralIrritation,
    /// Drooling.
    Drooling,
    /// Vomiting, diarrhoea, loss of appetite.
    Gastrointestinal,
    /// Irritation of the skin from sap or latex.
    SkinIrritation,
    /// Dilated pupils.
    DilatedPupils,
    /// Depression, weakness, incoordination.
    Lethargy,
    /// Destruction of red blood cells.
    Hemolysis,
    /// Slowed heart and breathing.
    CardiacRespiratory,
}

/// A part of a plant.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlantPart {
    /// Every part.
    WholePlant,
    /// Leaves.
    Leaves,
    /// Stems.
    Stems,
    /// Sap, latex or juice.
    Sap,
    /// Flowers.
    Flowers,
    /// Fruits.
    Fruits,
    /// Seeds.
    Seeds,
    /// Roots and rhizomes.
    Roots,
    /// Bark.
    Bark,
    /// Peel of the fruit.
    Peel,
}

/// Cats and dogs.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Pets {
    /// For cats, as [`Toxicity::combine`] gives it over `sources`.
    #[serde(default)]
    pub cats: Toxicity,
    /// For dogs, the same.
    #[serde(default)]
    pub dogs: Toxicity,
    /// What it does, by the sources.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub effects: Vec<PetEffect>,
    /// The parts the sources name.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub parts: Vec<PlantPart>,
    /// The substance the sources name, verbatim.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub principle: Option<String>,
    /// Each source and its verdict.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<PetSource>,
}

/// One source of an entry's recommendations.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Source {
    /// Short id that care blocks refer to, e.g. `ncsu`.
    pub id: String,
    /// Its name.
    pub name: String,
    /// Where it is.
    pub url: String,
    /// When it was read, ISO 8601 date.
    pub checked_at: String,
    /// What was taken from it: `temperature`, `care`, `toxicity`, `names`.
    pub used_for: Vec<String>,
}

impl Pets {
    /// Whether anything other than `unknown` is claimed.
    #[must_use]
    pub fn claims(&self) -> bool {
        self.cats != Toxicity::Unknown || self.dogs != Toxicity::Unknown
    }

    /// The verdicts the sources give together, for cats and for dogs.
    #[must_use]
    pub fn combined(&self) -> (Toxicity, Toxicity) {
        (
            Toxicity::combine(self.sources.iter().map(|s| s.cats)),
            Toxicity::combine(self.sources.iter().map(|s| s.dogs)),
        )
    }
}

impl PlantPreset {
    /// Whether the entry matches a free-text query by name or synonym.
    #[must_use]
    pub fn matches(&self, query: &str) -> bool {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() {
            return true;
        }
        self.preset_id.to_lowercase().contains(&needle)
            || self.display_name.to_lowercase().contains(&needle)
            || self.scientific_name.to_lowercase().contains(&needle)
            || self
                .synonyms
                .iter()
                .chain(self.names.values())
                .any(|s| s.to_lowercase().contains(&needle))
    }

    /// The preference for one kind, if the entry has one.
    #[must_use]
    pub fn preference(&self, kind: &MeasurementKind) -> Option<&MeasurementPreference> {
        self.measurements.iter().find(|m| &m.kind == kind)
    }
}

/// The embedded catalogue.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Catalogue {
    /// Versioned with the binary, so a release always produces the same
    /// starting configuration.
    pub catalogue_version: u32,
    /// Light scales of the sources, so a category reads as a figure.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub light_scales: Vec<LightScale>,
    /// The curated entries.
    pub presets: Vec<PlantPreset>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_species_has_a_name_in_each_language() {
        for preset in catalogue::list() {
            for language in ["ru", "de", "es"] {
                let name = preset.names.get(language).map(|n| n.trim());
                assert!(
                    name.is_some_and(|n| !n.is_empty()),
                    "{}: {language}",
                    preset.preset_id
                );
            }
        }
    }

    #[test]
    fn a_value_without_a_provenance_tag_does_not_exist() {
        let untagged = r#"{"value": 28.0}"#;
        assert!(
            serde_json::from_str::<ProvenancedValue>(untagged).is_err(),
            "there is no third, unlabelled case"
        );
        let fact: ProvenancedValue = serde_json::from_str(
            r#"{"provenance":"source_fact","value":6.0,"units":"1-10 soil humidity","source_ref":"a vendor scale"}"#,
        )
        .unwrap();
        assert!(fact.is_source_fact());
        assert_eq!(fact.value(), 6.0);
        let derived: ProvenancedValue = serde_json::from_str(
            r#"{"provenance":"rhizo_default","value":28.0,"derived_from":"the vendor scale, converted"}"#,
        )
        .unwrap();
        assert!(!derived.is_source_fact());
        assert_eq!(derived.value(), 28.0);
    }

    #[test]
    fn a_dose_class_is_resolved_against_the_pot_and_never_clamped() {
        assert!((DoseClass::Moderate.dose_ml(2_000.0) - 50.0).abs() < 1e-4);
        assert!((DoseClass::Light.dose_ml(2_000.0) - 30.0).abs() < 1e-4);
        // A large pot produces a dose above the firmware ceiling. That is the
        // catalogue being an input rather than an authority: profile validation
        // refuses it, and nothing here quietly shrinks it.
        assert!(DoseClass::Generous.dose_ml(4_000.0) > 80.0);
    }

    #[test]
    fn cooldown_classes_are_minimum_spacings() {
        assert!(CooldownClass::Frequent.hours() < CooldownClass::Standard.hours());
        assert!(CooldownClass::Standard.hours() < CooldownClass::Infrequent.hours());
    }
}
