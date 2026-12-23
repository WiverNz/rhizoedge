//! Loading, validating, and searching the embedded catalogue.
//!
//! **Offline is not a feature here, it is the architecture.** The README puts
//! the cloud at optional and absent-for-a-week; a catalogue behind an HTTP call
//! would make creating a plant the one operation that needs the internet.
//! Embedding it also means the catalogue is versioned with the binary, so a
//! given release always produces the same starting configuration.
//!
//! The JSON is compiled in with [`include_str!`], so nothing here performs I/O
//! and `rhizo-domain` stays pure. Parsing happens once, lazily, into a
//! process-lifetime value.
use std::sync::OnceLock;

use super::{Catalogue, PlantPreset};

/// The catalogue data, compiled into the binary.
const CATALOGUE_JSON: &str = include_str!("../../data/presets.v1.json");

/// A structurally invalid catalogue.
#[derive(Clone, Debug, PartialEq)]
pub enum CatalogueError {
    /// The embedded JSON did not parse.
    Malformed(String),
    /// Two entries share a `preset_id`.
    DuplicateId(String),
    /// An entry is missing provenance metadata.
    MissingProvenanceMetadata {
        /// The offending entry.
        preset_id: String,
        /// The missing field.
        field: &'static str,
    },
    /// A range is inverted.
    InvertedRange {
        /// The offending entry.
        preset_id: String,
        /// The offending kind.
        kind: String,
        /// Which pair.
        detail: &'static str,
    },
    /// A value was not a finite number.
    NotFinite {
        /// The offending entry.
        preset_id: String,
        /// The offending kind.
        kind: String,
    },
    /// An entry names a kind this contract version does not recognise.
    UnknownKind {
        /// The offending entry.
        preset_id: String,
        /// The kind as written.
        kind: String,
    },
}

/// Parses and validates the embedded catalogue.
///
/// # Errors
///
/// Returns the first structural defect found.
pub fn parse(json: &str) -> Result<Catalogue, CatalogueError> {
    let catalogue: Catalogue =
        serde_json::from_str(json).map_err(|e| CatalogueError::Malformed(e.to_string()))?;
    validate(&catalogue)?;
    Ok(catalogue)
}

/// Checks the rules a catalogue entry must satisfy to be usable.
///
/// # Errors
///
/// Returns the first structural defect found.
pub fn validate(catalogue: &Catalogue) -> Result<(), CatalogueError> {
    let mut seen: Vec<&str> = Vec::new();
    for preset in &catalogue.presets {
        if seen.contains(&preset.preset_id.as_str()) {
            return Err(CatalogueError::DuplicateId(preset.preset_id.clone()));
        }
        seen.push(&preset.preset_id);
        for (field, value) in [
            ("source", &preset.source),
            ("source_ref", &preset.source_ref),
            ("license", &preset.license),
            ("retrieved_at", &preset.retrieved_at),
            ("display_name", &preset.display_name),
            ("scientific_name", &preset.scientific_name),
        ] {
            if value.trim().is_empty() {
                return Err(CatalogueError::MissingProvenanceMetadata {
                    preset_id: preset.preset_id.clone(),
                    field,
                });
            }
        }
        let pets = &preset.pets;
        let sourced = pets.sources.iter().all(|s| {
            !s.name.trim().is_empty()
                && !s.entry.trim().is_empty()
                && s.url.starts_with("https://")
                && !s.checked_at.trim().is_empty()
        });
        if !sourced || pets.combined() != (pets.cats, pets.dogs) {
            return Err(CatalogueError::MissingProvenanceMetadata {
                preset_id: preset.preset_id.clone(),
                field: "pets",
            });
        }
        if preset.sources.iter().any(|s| {
            s.id.trim().is_empty()
                || s.name.trim().is_empty()
                || !s.url.starts_with("https://")
                || s.used_for.is_empty()
        }) {
            return Err(CatalogueError::MissingProvenanceMetadata {
                preset_id: preset.preset_id.clone(),
                field: "sources",
            });
        }
        let known = |id: &str| preset.sources.iter().any(|s| s.id == id);
        let words = super::vocabulary();
        let in_vocabulary = |(group, code): (&str, &str)| {
            words
                .iter()
                .any(|(g, codes)| *g == group && codes.contains(&code))
        };
        let scale_has = |source: &str, code: &str| {
            catalogue
                .light_scales
                .iter()
                .any(|s| s.id == source && s.categories.iter().any(|c| c.code == code))
        };
        for care in &preset.care {
            let bad = !known(&care.source)
                || care.is_empty()
                || !care.codes().into_iter().all(in_vocabulary)
                || care
                    .light
                    .as_ref()
                    .and_then(|l| l.category.as_deref())
                    .is_some_and(|c| !scale_has(&care.source, c))
                || care
                    .air_humidity
                    .as_ref()
                    .and_then(|h| h.min_percent)
                    .is_some_and(|p| !(0.0..=100.0).contains(&p))
                || care.temperature.as_ref().is_some_and(|t| {
                    !t.ordered() || t.values().iter().any(|v| !(-40.0..=50.0).contains(v))
                })
                || care
                    .soil
                    .as_ref()
                    .is_some_and(|s| matches!((s.ph_low, s.ph_high), (Some(l), Some(h)) if l > h));
            if bad {
                return Err(CatalogueError::MissingProvenanceMetadata {
                    preset_id: preset.preset_id.clone(),
                    field: "care",
                });
            }
        }
        for preference in &preset.measurements {
            let kind = preference.kind.as_str().to_owned();
            if !preference.kind.is_known() {
                return Err(CatalogueError::UnknownKind {
                    preset_id: preset.preset_id.clone(),
                    kind,
                });
            }
            if preference.values().iter().any(|v| !v.value().is_finite()) {
                return Err(CatalogueError::NotFinite {
                    preset_id: preset.preset_id.clone(),
                    kind,
                });
            }
            let inverted = |detail: &'static str| CatalogueError::InvertedRange {
                preset_id: preset.preset_id.clone(),
                kind: kind.clone(),
                detail,
            };
            if preference.values().is_empty() {
                return Err(inverted("no bound at all"));
            }
            let value = |v: &Option<super::ProvenancedValue>| {
                v.as_ref().map(super::ProvenancedValue::value)
            };
            // Lowest to highest, each where given: critical, tolerated, optimal.
            let ladder = [
                value(&preference.critical_low),
                value(&preference.warning_low),
                value(&preference.target_low),
                value(&preference.target_high),
                value(&preference.warning_high),
                value(&preference.critical_high),
            ];
            let given: Vec<f64> = ladder.into_iter().flatten().collect();
            if given.windows(2).any(|w| w[0] > w[1]) {
                return Err(inverted("bounds out of order"));
            }
        }
    }
    Ok(())
}

/// The embedded catalogue, parsed once.
///
/// # Panics
///
/// Panics if the compiled-in catalogue is malformed. That is a build defect
/// rather than a runtime condition: the data is a `const` in this binary, and
/// [`tests::the_embedded_catalogue_is_valid`] fails the build's own test suite
/// before anything ships.
#[must_use]
pub fn catalogue() -> &'static Catalogue {
    static PARSED: OnceLock<Catalogue> = OnceLock::new();
    PARSED.get_or_init(|| match parse(CATALOGUE_JSON) {
        Ok(catalogue) => catalogue,
        Err(e) => panic!("the embedded preset catalogue is malformed: {e:?}"),
    })
}

/// The raw embedded JSON, for the assertions that must read the data itself.
#[must_use]
pub const fn raw_json() -> &'static str {
    CATALOGUE_JSON
}

/// Every entry, in catalogue order.
#[must_use]
pub fn list() -> &'static [PlantPreset] {
    &catalogue().presets
}

/// One entry by id.
#[must_use]
pub fn get(preset_id: &str) -> Option<&'static PlantPreset> {
    catalogue()
        .presets
        .iter()
        .find(|p| p.preset_id == preset_id)
}

/// Entries matching a free-text query by display name, botanical name, id, or
/// synonym. An empty query lists everything.
#[must_use]
pub fn search(query: &str) -> Vec<&'static PlantPreset> {
    catalogue()
        .presets
        .iter()
        .filter(|p| p.matches(query))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;

    /// Recursively collects every object key in the catalogue.
    fn keys(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Object(map) => {
                for (k, v) in map {
                    into.push(k.clone());
                    keys(v, into);
                }
            }
            Value::Array(items) => {
                for item in items {
                    keys(item, into);
                }
            }
            _ => {}
        }
    }

    fn strings(value: &Value, into: &mut Vec<String>) {
        match value {
            Value::Object(map) => map.values().for_each(|v| strings(v, into)),
            Value::Array(items) => items.iter().for_each(|v| strings(v, into)),
            Value::String(s) => into.push(s.clone()),
            _ => {}
        }
    }

    #[test]
    fn the_embedded_catalogue_is_valid() {
        let catalogue = catalogue();
        assert_eq!(catalogue.catalogue_version, 1);
        assert!(
            catalogue.presets.len() >= 20,
            "the first catalogue is twenty genuinely curated entries, not four hundred scraped ones"
        );
        assert_eq!(validate(catalogue), Ok(()));
    }

    /// It needs no network and no database: the data is a compile-time constant.
    #[test]
    fn the_catalogue_is_queryable_with_no_network_and_no_database() {
        assert!(!raw_json().is_empty());
        assert_eq!(parse(raw_json()).unwrap().presets.len(), list().len());
    }

    #[test]
    fn every_entry_carries_its_provenance_metadata() {
        for preset in list() {
            for (field, value) in [
                ("source", &preset.source),
                ("source_ref", &preset.source_ref),
                ("license", &preset.license),
                ("retrieved_at", &preset.retrieved_at),
            ] {
                assert!(
                    !value.trim().is_empty(),
                    "{}: {field} is empty",
                    preset.preset_id
                );
            }
            assert!(
                preset.retrieved_at.len() >= 10,
                "{}: retrieved_at must be an ISO 8601 date",
                preset.preset_id
            );
        }
    }

    /// Every preference value is labelled, and both labels are actually used -
    /// a catalogue where everything was one kind of claim would make the
    /// distinction untested.
    #[test]
    fn every_value_is_labelled_and_both_labels_are_used() {
        let mut facts = 0;
        let mut defaults = 0;
        for preset in list() {
            for preference in &preset.measurements {
                for value in preference.values() {
                    if value.is_source_fact() {
                        facts += 1;
                    } else {
                        defaults += 1;
                    }
                }
            }
        }
        assert!(facts > 0, "no value is attributed to a cited source");
        assert!(defaults > 0, "no value is labelled as Rhizo-derived");
    }

    /// **No catalogue field is an interval, a frequency, or a schedule.** A
    /// timer would be a second actuation authority no lockout could contradict.
    #[test]
    fn no_catalogue_field_is_a_schedule() {
        let value: Value = serde_json::from_str(raw_json()).unwrap();
        let mut found = Vec::new();
        keys(&value, &mut found);
        for key in &found {
            let lower = key.to_lowercase();
            for forbidden in [
                "interval",
                "frequency",
                "schedule",
                "every",
                "period",
                "cadence",
                "timer",
                "days",
                "weekly",
                "daily",
                "cron",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "catalogue field {key:?} looks like a schedule ({forbidden})"
                );
            }
        }
        assert!(found.contains(&"cooldown_class".to_owned()));
        assert!(found.contains(&"pets".to_owned()));
    }

    /// **No catalogue field names a Node, sensor, point, or capability.** A
    /// preset describes a plant; a binding describes an installation.
    #[test]
    fn no_catalogue_field_names_physical_hardware() {
        let value: Value = serde_json::from_str(raw_json()).unwrap();
        let mut found = Vec::new();
        keys(&value, &mut found);
        for key in &found {
            let lower = key.to_lowercase();
            for forbidden in [
                "node",
                "sensor",
                "point",
                "capability",
                "actuator",
                "probe",
                "pump",
                "channel",
                "gpio",
            ] {
                assert!(
                    !lower.contains(forbidden),
                    "catalogue field {key:?} names hardware ({forbidden})"
                );
            }
        }
        // A value cannot smuggle one in either.
        let mut literals = Vec::new();
        strings(&value, &mut literals);
        for literal in &literals {
            for forbidden in ["node_id", "sensor_id", "actuator_id", "capability_id"] {
                assert!(
                    !literal.contains(forbidden),
                    "catalogue value {literal:?} names {forbidden}"
                );
            }
        }
    }

    #[test]
    fn search_finds_a_species_by_name_and_by_synonym() {
        assert!(
            search("monstera")
                .iter()
                .any(|p| p.preset_id == "monstera-deliciosa")
        );
        assert!(
            search("swiss cheese")
                .iter()
                .any(|p| p.preset_id == "monstera-deliciosa"),
            "search must find a species by a common name nobody spells botanically"
        );
        assert!(
            search("Sansevieria")
                .iter()
                .any(|p| p.preset_id == "sansevieria-trifasciata"),
            "search is case-insensitive"
        );
        assert!(
            search("triffid").is_empty(),
            "an unlisted species is a miss, not a guess"
        );
        assert_eq!(search("").len(), list().len());
        assert!(get("monstera-deliciosa").is_some());
        assert_eq!(get("nothing-like-this"), None);
    }

    /// Old, common and other-language names find one entry each, and no
    /// species is listed twice under another id.
    #[test]
    fn every_name_finds_one_species_and_none_is_listed_twice() {
        for (query, id) in [
            ("Green Lady", "nephrolepis-exaltata"),
            ("нефролепис", "nephrolepis-exaltata"),
            ("Calathea orbifolia", "calathea-orbifolia"),
            ("калатея орбифолия", "calathea-orbifolia"),
            ("Calathea lancifolia", "goeppertia-insignis"),
            ("калатея лансифолия", "goeppertia-insignis"),
            ("Klapperschlangenpflanze", "goeppertia-insignis"),
            ("Fittonia verschaffeltii", "fittonia-albivenis"),
            ("фиттония", "fittonia-albivenis"),
            ("Silbernetzblatt", "fittonia-albivenis"),
            ("planta mosaico", "fittonia-albivenis"),
        ] {
            let found: Vec<_> = search(query).iter().map(|p| p.preset_id.as_str()).collect();
            assert_eq!(found, [id], "{query}");
        }
        let mut names: Vec<String> = list()
            .iter()
            .map(|p| p.scientific_name.to_lowercase())
            .collect();
        names.sort();
        let all = names.len();
        names.dedup();
        assert_eq!(names.len(), all, "a species is listed twice");
    }

    /// Unknown is the default and never a claim of safety. Each verdict is
    /// what the listed sources give together, and a disagreement is reported.
    #[test]
    fn toxicity_follows_its_sources_and_disagreement_is_never_safe() {
        use super::super::{Pets, Toxicity};
        use Toxicity::{Conflicting, Mild, NonToxic, Toxic, Unknown};
        assert_eq!(Pets::default().cats, Unknown);
        assert!(!Pets::default().claims());
        assert_eq!(Toxicity::combine([]), Unknown);
        assert_eq!(Toxicity::combine([NonToxic, Unknown]), NonToxic);
        assert_eq!(Toxicity::combine([Mild, Toxic]), Toxic);
        assert_eq!(Toxicity::combine([NonToxic, Mild]), Conflicting);
        for preset in list() {
            assert_eq!(
                preset.pets.combined(),
                (preset.pets.cats, preset.pets.dogs),
                "{}",
                preset.preset_id
            );
            if preset.pets.claims() {
                assert!(!preset.pets.sources.is_empty(), "{}", preset.preset_id);
            }
            if [preset.pets.cats, preset.pets.dogs]
                .iter()
                .any(|t| matches!(t, Mild | Toxic))
            {
                assert!(!preset.pets.effects.is_empty(), "{}", preset.preset_id);
            }
        }
        let pets = |id: &str| get(id).unwrap().pets.clone();
        assert_eq!(pets("fittonia-albivenis").cats, NonToxic);
        assert_eq!(pets("monstera-deliciosa").dogs, Toxic);
        for (id, expected) in [
            ("ficus-lyrata", Mild),
            ("ficus-elastica", Mild),
            ("zamioculcas-zamiifolia", Toxic),
            ("capsicum-annuum", Mild),
        ] {
            assert_eq!((pets(id).cats, pets(id).dogs), (expected, expected), "{id}");
        }
        // ASPCA and NC State say non-toxic, Merck reports signs in cats.
        assert_eq!(pets("chlorophytum-comosum").cats, Conflicting);
        assert_eq!(pets("chlorophytum-comosum").dogs, NonToxic);
        // No source gives a dose or a spacing for these, so none is set.
        let fittonia = get("fittonia-albivenis").unwrap();
        assert!(fittonia.dose_class.is_none() && fittonia.cooldown_class.is_none());

        let mut broken = catalogue().clone();
        broken.presets[0].pets.cats = NonToxic;
        assert!(matches!(
            validate(&broken),
            Err(CatalogueError::MissingProvenanceMetadata { field: "pets", .. })
        ));
    }

    /// Only temperatures a cited source states are kept, each in its place:
    /// optimal, tolerated, damaging.
    #[test]
    fn every_temperature_is_a_cited_fact_in_its_order() {
        use super::super::MeasurementKind;
        for preset in list() {
            let Some(t) = preset.preference(&MeasurementKind::AmbientTemperature) else {
                continue;
            };
            assert!(
                t.values().iter().all(|v| v.is_source_fact()),
                "{}",
                preset.preset_id
            );
            assert!(
                preset
                    .sources
                    .iter()
                    .any(|s| s.used_for.iter().any(|u| u == "temperature")),
                "{}",
                preset.preset_id
            );
        }
        let peace = get("spathiphyllum-wallisii").unwrap();
        let t = peace
            .preference(&MeasurementKind::AmbientTemperature)
            .unwrap();
        assert_eq!(t.critical_low.as_ref().map(|v| v.value()), Some(4.4));
        assert_eq!(t.warning_low.as_ref().map(|v| v.value()), Some(15.6));
        assert_eq!(t.target_low.as_ref().map(|v| v.value()), Some(20.0));
        let fig = get("ficus-lyrata").unwrap();
        let t = fig
            .preference(&MeasurementKind::AmbientTemperature)
            .unwrap();
        assert!(t.target_high.is_none(), "no source gives an upper bound");
        assert!(
            get("aloe-vera")
                .unwrap()
                .preference(&MeasurementKind::AmbientTemperature)
                .is_none()
        );
    }

    /// Every entry has the same core of care recommendations, each from a
    /// source the entry lists; the rest is there where a source gives it.
    #[test]
    fn every_entry_has_sourced_care_recommendations() {
        for preset in list() {
            let id = &preset.preset_id;
            assert!(preset.care.iter().any(|c| c.light.is_some()), "{id}: light");
            assert!(preset.care.iter().any(|c| c.soil.is_some()), "{id}: soil");
            let mut ids: Vec<&str> = preset.sources.iter().map(|s| s.id.as_str()).collect();
            ids.sort_unstable();
            let all = ids.len();
            ids.dedup();
            assert_eq!(ids.len(), all, "{id}: two sources share an id");
            for care in &preset.care {
                let source = preset.sources.iter().find(|s| s.id == care.source);
                assert!(
                    source.is_some_and(|s| s.used_for.iter().any(|u| u == "care" || u == "light")),
                    "{id}: {} is not listed as a source of care",
                    care.source
                );
            }
        }
        let mut broken = catalogue().clone();
        if let Some(light) = broken.presets[0].care[0].light.as_mut() {
            light.notes.push("made_up".into());
        }
        assert!(matches!(
            validate(&broken),
            Err(CatalogueError::MissingProvenanceMetadata { field: "care", .. })
        ));
    }

    /// Sources that disagree are kept apart, not merged into one answer.
    #[test]
    fn disagreeing_sources_are_both_kept() {
        use super::super::SoilMoistureLevel;
        let pothos = get("epipremnum-aureum").unwrap();
        let levels: Vec<_> = pothos
            .care
            .iter()
            .filter_map(|c| c.watering.as_ref().and_then(|w| w.level))
            .collect();
        assert!(levels.contains(&SoilMoistureLevel::DryBetween));
        assert!(levels.contains(&SoilMoistureLevel::EvenlyMoist));
        // One sign under two causes, by two sources.
        let nerve = get("fittonia-albivenis").unwrap();
        let withering = |pick: fn(&super::super::Signs) -> &Vec<String>| {
            nerve
                .care
                .iter()
                .filter_map(|c| c.signs.as_ref())
                .any(|s| pick(s).iter().any(|c| c == "withering"))
        };
        assert!(withering(|s| &s.low_humidity) && withering(|s| &s.high_humidity));
    }

    /// A malformed entry fails validation rather than shipping.
    #[test]
    fn a_malformed_entry_fails_validation() {
        let mut broken = catalogue().clone();
        let first = broken.presets[0].clone();
        broken.presets.push(first);
        assert!(matches!(
            validate(&broken),
            Err(CatalogueError::DuplicateId(_))
        ));

        let mut broken = catalogue().clone();
        broken.presets[0].license = String::new();
        assert!(matches!(
            validate(&broken),
            Err(CatalogueError::MissingProvenanceMetadata { .. })
        ));

        let mut broken = catalogue().clone();
        let preference = &mut broken.presets[0].measurements[0];
        preference.target_low = Some(super::super::ProvenancedValue::RhizoDefault {
            value: 99.0,
            derived_from: None,
        });
        assert!(matches!(
            validate(&broken),
            Err(CatalogueError::InvertedRange { .. })
        ));

        assert!(matches!(parse("{"), Err(CatalogueError::Malformed(_))));
    }

    /// Materialised rows must satisfy exactly the validation a hand-configured
    /// row satisfies, or a preset would be a way to write a policy an operator
    /// could not.
    #[test]
    fn every_entry_materialises_into_a_valid_measurement_policy() {
        use crate::measurement_policy::MeasurementPolicyRules as _;
        for preset in list() {
            for preference in &preset.measurements {
                let policy = preference.to_policy(900_000, None);
                assert_eq!(
                    policy.validate(),
                    Ok(()),
                    "{} / {}",
                    preset.preset_id,
                    preference.kind.as_str()
                );
            }
        }
    }
}
