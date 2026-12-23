//! A plant as the Hub describes it, and what can be bound to it.
use crate::hardware::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Deserialize)]
pub struct PlantPage {
    pub plants: Vec<PlantInfo>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct PlantInfo {
    pub plant_id: String,
    /// The owner's own picture for its card (PRD 132).
    #[serde(default)]
    pub cover_photo_id: Option<String>,
    pub name: String,
    pub species: Option<String>,
    pub state: Option<String>,
    pub auto_watering_enabled: bool,
    pub actuator: Option<Bound>,
    #[serde(default)]
    pub lockouts: Vec<Lockout>,
    #[serde(default)]
    pub latest: BTreeMap<String, Reading>,
    pub moisture_index: Option<Index>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    pub water_budget: Budget,
    pub last_watering: Option<Dose>,
    pub applied_preset_id: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Bound {
    pub node_id: String,
    pub actuator_id: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Lockout {
    pub reason: String,
    pub hold_until: Option<String>,
    pub operator_clearable: bool,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Reading {
    pub value: Option<f64>,
    pub unit: String,
    pub quality: String,
    pub measured_at: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Index {
    pub ready: bool,
    pub index: Option<f64>,
    pub water_below: f64,
    pub needs_water_raw: Option<f64>,
    pub watered_raw: Option<f64>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Binding {
    pub binding_id: String,
    pub node_id: String,
    pub sensor_id: String,
    pub point: String,
    pub kind: String,
    pub role: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Budget {
    pub delivered_last_24h_ml: f64,
    pub max_daily_ml: f64,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Dose {
    pub completed_at: Option<String>,
    pub delivered_ml: Option<f64>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Presets {
    pub presets: Vec<Preset>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Preset {
    pub preset_id: String,
    /// In English.
    pub display_name: String,
    #[serde(default)]
    pub names: BTreeMap<String, String>,
    pub scientific_name: String,
    #[serde(default)]
    pub synonyms: Vec<String>,
    #[serde(default)]
    pub pets: Pets,
}
/// Whether cats and dogs are harmed, by the sources. Only `non_toxic` is
/// ever counted as harmless; `unknown` and `conflicting` never are.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Pets {
    #[serde(default = "unknown")]
    pub cats: String,
    #[serde(default = "unknown")]
    pub dogs: String,
    #[serde(default)]
    pub effects: Vec<String>,
    #[serde(default)]
    pub parts: Vec<String>,
    pub principle: Option<String>,
    #[serde(default)]
    pub sources: Vec<PetSource>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct PetSource {
    pub name: String,
    pub entry: String,
    pub url: String,
    pub checked_at: String,
    pub cats: String,
    pub dogs: String,
}
fn unknown() -> String {
    "unknown".into()
}
impl Default for Pets {
    fn default() -> Self {
        Self {
            cats: unknown(),
            dogs: unknown(),
            effects: Vec::new(),
            parts: Vec::new(),
            principle: None,
            sources: Vec::new(),
        }
    }
}
impl Pets {
    pub fn non_toxic_to_cats(&self) -> bool {
        self.cats == "non_toxic"
    }
    pub fn non_toxic_to_dogs(&self) -> bool {
        self.dogs == "non_toxic"
    }
}
/// One source of the recommendations.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Reference {
    #[serde(default)]
    pub id: String,
    pub name: String,
    pub url: String,
    pub checked_at: String,
    #[serde(default)]
    pub used_for: Vec<String>,
}
/// One entry with its values and where they come from.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Species {
    pub provenance: Provenance,
    pub measurements: Vec<Preference>,
    #[serde(default)]
    pub care: Care,
    #[serde(default)]
    pub sources: Vec<Reference>,
    #[serde(default)]
    pub pets: Pets,
}
/// Care recommendations: codes from the catalog's vocabulary, each block
/// with the id of its source.
#[derive(Clone, PartialEq, Deserialize, Default)]
pub struct Care {
    pub light: Option<Light>,
    pub watering: Option<Watering>,
    pub air_humidity: Option<Air>,
    pub soil: Option<Soil>,
    pub fertilizer: Option<Notes>,
    pub seasons: Option<Notes>,
    pub grow_lights: Option<Notes>,
    pub signs: Option<Signs>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Light {
    pub levels: Vec<String>,
    pub direct_sun: Option<String>,
    #[serde(default)]
    pub notes: Vec<String>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Watering {
    pub level: String,
    #[serde(default)]
    pub overwatering_sensitive: bool,
    #[serde(default)]
    pub drought_tolerant: bool,
    #[serde(default)]
    pub notes: Vec<String>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Air {
    pub level: String,
    pub min_percent: Option<f64>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Soil {
    #[serde(default)]
    pub textures: Vec<String>,
    #[serde(default)]
    pub drainage: Vec<String>,
    #[serde(default)]
    pub ph_classes: Vec<String>,
    pub ph_low: Option<f64>,
    pub ph_high: Option<f64>,
    #[serde(default)]
    pub notes: Vec<String>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Notes {
    pub notes: Vec<String>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Signs {
    #[serde(default)]
    pub underwatering: Vec<String>,
    #[serde(default)]
    pub overwatering: Vec<String>,
    #[serde(default)]
    pub low_light: Vec<String>,
    #[serde(default)]
    pub high_light: Vec<String>,
    #[serde(default)]
    pub low_humidity: Vec<String>,
    #[serde(default)]
    pub other: Vec<String>,
    pub source: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Provenance {
    pub source: String,
    pub source_ref: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Preference {
    pub kind: String,
    pub target_low: Option<Claim>,
    pub target_high: Option<Claim>,
    pub warning_low: Option<Claim>,
    pub warning_high: Option<Claim>,
    pub critical_low: Option<Claim>,
    pub critical_high: Option<Claim>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Claim {
    pub value: f64,
    pub provenance: String,
    pub units: Option<String>,
    pub source_ref: Option<String>,
}

impl Preset {
    pub fn name(&self, language: &str) -> &str {
        self.names.get(language).unwrap_or(&self.display_name)
    }
    /// Whether every word is somewhere in its names, in any language.
    pub fn matches(&self, text: &str) -> bool {
        let names = [&self.display_name, &self.scientific_name];
        let names = names
            .into_iter()
            .chain(self.names.values())
            .chain(&self.synonyms);
        let all = names
            .map(|n| n.to_lowercase())
            .collect::<Vec<_>>()
            .join(" ");
        text.to_lowercase()
            .split_whitespace()
            .all(|w| all.contains(w))
    }
    /// Whether this is what a person wrote as the species of a plant.
    pub fn is(&self, species: &str) -> bool {
        let same = |n: &String| n.to_lowercase() == species.trim().to_lowercase();
        same(&self.scientific_name) || same(&self.display_name) || self.names.values().any(same)
    }
}

impl Care {
    /// (heading key, in words, source id) for each recommendation a source
    /// gave, in a fixed order.
    pub fn rows(&self) -> Vec<(&'static str, String, String)> {
        use crate::i18n::{coded, t};
        let words = |codes: &[String], prefix: &str| {
            codes.iter().map(|c| coded(prefix, c)).collect::<Vec<_>>()
        };
        let mut rows = Vec::new();
        let mut push = |key: &'static str, parts: Vec<String>, source: &str| {
            if !parts.is_empty() {
                rows.push((key, parts.join(", "), source.to_owned()));
            }
        };
        if let Some(l) = &self.light {
            let mut parts = words(&l.levels, "pl_light");
            parts.extend(l.direct_sun.iter().map(|v| coded("pl_sun", v)));
            parts.extend(words(&l.notes, "pl_c"));
            push("pl_light", parts, &l.source);
        }
        if let Some(w) = &self.watering {
            let mut parts = vec![coded("pl_soil", &w.level)];
            if w.overwatering_sensitive {
                parts.push(t("pl_c_overwatering_sensitive").into());
            }
            if w.drought_tolerant {
                parts.push(t("pl_c_drought_tolerant").into());
            }
            parts.extend(words(&w.notes, "pl_c"));
            push("pl_watering_care", parts, &w.source);
        }
        if let Some(a) = &self.air_humidity {
            let mut parts = vec![coded("pl_air", &a.level)];
            parts.extend(a.min_percent.map(|p| format!("{} {p} %", t("pl_air_min"))));
            push("pl_air", parts, &a.source);
        }
        if let Some(s) = &self.soil {
            let mut parts = words(&s.textures, "pl_c");
            parts.extend(words(&s.drainage, "pl_c"));
            if let (Some(l), Some(h)) = (s.ph_low, s.ph_high) {
                let n = |v: f64| crate::i18n::decimal(v.to_string());
                parts.push(format!("pH {} - {}", n(l), n(h)));
            } else if !s.ph_classes.is_empty() {
                parts.push(format!("pH: {}", words(&s.ph_classes, "pl_c").join(" / ")));
            }
            parts.extend(words(&s.notes, "pl_c"));
            push("pl_soil", parts, &s.source);
        }
        for (key, block) in [
            ("pl_fertilizer", &self.fertilizer),
            ("pl_seasons", &self.seasons),
            ("pl_grow_lights", &self.grow_lights),
        ] {
            if let Some(b) = block {
                push(key, words(&b.notes, "pl_c"), &b.source);
            }
        }
        if let Some(g) = &self.signs {
            for (key, list) in [
                ("pl_signs_underwatering", &g.underwatering),
                ("pl_signs_overwatering", &g.overwatering),
                ("pl_signs_low_light", &g.low_light),
                ("pl_signs_high_light", &g.high_light),
                ("pl_signs_low_humidity", &g.low_humidity),
                ("pl_signs_other", &g.other),
            ] {
                push(key, words(list, "pl_c"), &g.source);
            }
        }
        rows
    }
}

impl Species {
    /// What a source gives for the place of the plant, as (kind, band, text,
    /// source), the band being `pl_optimal`, `pl_tolerated` or `pl_critical`.
    /// Soil moisture is left out: such a number means nothing for a sensor
    /// and a soil that were never compared. A value Rhizo chose is left out.
    pub fn climate(&self) -> Vec<(String, &'static str, String, String)> {
        let mut out = Vec::new();
        for p in self
            .measurements
            .iter()
            .filter(|p| p.kind != "soil_moisture")
        {
            let fact = |c: &Option<Claim>| c.clone().filter(|c| c.provenance == "source_fact");
            for (band, low, high) in [
                ("pl_optimal", fact(&p.target_low), fact(&p.target_high)),
                ("pl_tolerated", fact(&p.warning_low), fact(&p.warning_high)),
                ("pl_critical", fact(&p.critical_low), fact(&p.critical_high)),
            ] {
                let Some(any) = low.as_ref().or(high.as_ref()) else {
                    continue;
                };
                let n = |c: &Claim| crate::i18n::decimal(c.value.to_string());
                let unit =
                    crate::measurements::unit_label(any.units.as_deref().unwrap_or_default());
                let text = match (&low, &high, band) {
                    (Some(l), Some(h), _) => format!("{} - {} {unit}", n(l), n(h)),
                    (Some(l), None, "pl_critical") => {
                        msg!("pl_t_below", format!("{} {unit}", n(l)))
                    }
                    (Some(l), None, _) => msg!("pl_t_from", format!("{} {unit}", n(l))),
                    (None, Some(h), "pl_critical") => {
                        msg!("pl_t_above", format!("{} {unit}", n(h)))
                    }
                    (None, Some(h), _) => msg!("pl_t_up_to", format!("{} {unit}", n(h))),
                    (None, None, _) => continue,
                };
                let source = [&low, &high]
                    .into_iter()
                    .flatten()
                    .filter_map(|c| c.source_ref.clone())
                    .collect::<Vec<_>>();
                let mut source = source;
                source.dedup();
                out.push((kind_name(&p.kind), band, text, source.join("; ")));
            }
        }
        out
    }
}

impl PlantInfo {
    /// Its Nodes, each once.
    pub fn nodes(&self) -> Vec<String> {
        let sensors = self.bindings.iter().map(|b| b.node_id.clone());
        let mut all: Vec<_> = sensors
            .chain(self.actuator.iter().map(|a| a.node_id.clone()))
            .collect();
        all.sort();
        all.dedup();
        all
    }
    pub fn title(&self) -> String {
        label(Some(&self.name), &self.plant_id)
    }
    pub fn readings(&self) -> Vec<(String, Latest)> {
        self.latest
            .iter()
            .map(|(kind, r)| {
                // The plant answer carries yes and no as numbers.
                let value = r.value.map(|v| match r.unit.as_str() {
                    "boolean" => Value::Bool(v != 0.),
                    _ => json!(v),
                });
                let row = Latest {
                    kind: kind.clone(),
                    unit: r.unit.clone(),
                    quality: r.quality.clone(),
                    value,
                    received_at: r.measured_at.clone(),
                };
                (kind_name(kind), row)
            })
            .collect()
    }
}

/// What a sensor is used for unless a person says otherwise. The Hub checks it.
pub fn usual_role(kind: &str) -> &'static str {
    match kind {
        "soil_moisture" => "control",
        "tank_level" | "leak_state" => "required",
        _ => "advisory",
    }
}
pub const ROLES: [&str; 3] = ["control", "required", "advisory"];

/// One thing that can be bound: a measurement of a sensor, or a pump.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub node: String,
    pub part: String,
    pub point: String,
    pub kind: String,
    pub text: String,
}
pub fn sources(nodes: &[NodeInfo], pumps: bool) -> Vec<Source> {
    let mut out = Vec::new();
    for n in nodes {
        for p in &n.components {
            let wanted = if pumps { p.pump() } else { p.class == "sensor" };
            for kind in p.kinds.iter().filter(|_| wanted) {
                out.push(Source {
                    node: n.node_id.clone(),
                    part: p.id.clone(),
                    point: p.point.clone().unwrap_or_else(|| "default".into()),
                    kind: kind.clone(),
                    text: format!("{} · {} · {}", n.title(), p.title(), kind_name(kind)),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> NodeInfo {
        let part = |id: &str, class: &str, kinds: &[&str], point: Option<&str>| {
            json!({"id": id, "name": null, "class": class, "kinds": kinds, "point": point,
                "model": null, "product": null, "in_catalog": false, "bus": null, "state": "working",
                "last_state": "working", "evidence": "responding", "calibrated": null, "errors": 0, "actions": []})
        };
        serde_json::from_value(json!({
            "node_id": "node-01", "state": "online", "faulted": false, "problems": [], "manifest": true,
            "firmware": {}, "power_mode": "always_on", "telemetry_interval_seconds": 10,
            "config": {"desired_version": 0}, "actions": [],
            "components": [
                part("soil-1", "sensor", &["soil_moisture", "brand_new"], Some("soil-1")),
                part("soil-2", "sensor", &["soil_moisture"], None),
                part("pump-0", "actuator", &["irrigation_pump"], None),
                part("light-0", "actuator", &["grow_light"], None),
            ]
        }))
        .unwrap()
    }

    fn preset() -> Preset {
        serde_json::from_value(json!({"preset_id": "aloe-vera", "display_name": "Aloe vera",
            "names": {"ru": "Алоэ вера"}, "scientific_name": "Aloe barbadensis", "synonyms": ["true aloe"]}))
        .unwrap()
    }

    #[test]
    fn a_plant_is_found_by_any_of_its_names() {
        let p = preset();
        for text in ["алоэ", "ALOE", "barbadensis", "true", "вера aloe", ""] {
            assert!(p.matches(text), "{text}");
        }
        assert!(!p.matches("rose"));
        assert!(p.is("aloe barbadensis ") && p.is("алоэ вера") && !p.is("aloe"));
        assert_eq!((p.name("ru"), p.name("de")), ("Алоэ вера", "Aloe vera"));
    }

    /// Soil moisture and guesses of this project never look like advice.
    #[test]
    fn only_sourced_ranges_are_shown() {
        let claim = |v: f64, sure: &str| json!({"value": v, "provenance": sure, "units": "degC", "source_ref": "RHS"});
        let row = |kind: &str, sure: &str| json!({"kind": kind, "target_low": claim(18., sure), "target_high": claim(27., sure)});
        let species: Species = serde_json::from_value(json!({
            "provenance": {"source": "x", "source_ref": "y"},
            "measurements": [row("soil_moisture", "source_fact"), row("ambient_temperature", "source_fact"),
                row("ambient_humidity", "rhizo_default")]
        }))
        .unwrap();
        let shown = species.climate();
        assert_eq!(shown.len(), 1);
        assert_eq!(shown[0].1, "pl_optimal");
        assert!(shown[0].2.starts_with("18 - 27"), "{}", shown[0].2);
    }

    #[test]
    fn everything_a_node_declares_can_be_bound_without_a_list_here() {
        let nodes = [node()];
        let found: Vec<_> = sources(&nodes, false)
            .into_iter()
            .map(|s| (s.part, s.point, s.kind))
            .collect();
        let row = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            found,
            [
                row("soil-1", "soil-1", "soil_moisture"),
                row("soil-1", "soil-1", "brand_new"),
                row("soil-2", "default", "soil_moisture"),
            ]
        );
        let pumps = sources(&nodes, true);
        assert_eq!((pumps.len(), pumps[0].part.as_str()), (1, "pump-0"));
        assert_eq!(usual_role("brand_new"), "advisory");
    }

    #[test]
    fn yes_and_no_are_not_shown_as_numbers() {
        let plant: PlantInfo = serde_json::from_value(json!({
            "plant_id": "a", "name": "A", "auto_watering_enabled": false,
            "latest": {"leak_state": {"value": 0.0, "unit": "boolean", "quality": "ok"}},
            "water_budget": {"delivered_last_24h_ml": 0.0, "max_daily_ml": 300.0}
        }))
        .unwrap();
        assert_eq!(plant.readings()[0].1.value, Some(Value::Bool(false)));
    }

    #[test]
    fn unknown_toxicity_is_never_safe_and_care_is_told_in_words() {
        let unchecked: Preset = serde_json::from_value(json!({
            "preset_id": "ficus-lyrata", "display_name": "Fiddle-leaf fig",
            "scientific_name": "Ficus lyrata", "pets": {"cats": "unknown", "dogs": "unknown"}
        }))
        .unwrap();
        assert!(!unchecked.pets.non_toxic_to_cats() && !unchecked.pets.non_toxic_to_dogs());
        let disputed: Pets =
            serde_json::from_value(json!({"cats": "conflicting", "dogs": "non_toxic"})).unwrap();
        assert!(!disputed.non_toxic_to_cats() && disputed.non_toxic_to_dogs());
        let peace: Species = serde_json::from_value(json!({
            "provenance": {"source": "s", "source_ref": "r"},
            "measurements": [{"kind": "ambient_temperature",
                "target_low": {"provenance": "source_fact", "value": 20.0, "units": "degC", "source_ref": "a"},
                "target_high": {"provenance": "source_fact", "value": 29.4, "units": "degC", "source_ref": "a"},
                "warning_low": {"provenance": "source_fact", "value": 15.6, "units": "degC", "source_ref": "b"},
                "critical_low": {"provenance": "source_fact", "value": 4.4, "units": "degC", "source_ref": "c"}}]
        }))
        .unwrap();
        let bands: Vec<_> = peace
            .climate()
            .into_iter()
            .map(|(_, band, text, _)| (band, text))
            .collect();
        assert_eq!(
            bands.len(),
            3,
            "optimal, tolerated and damage are kept apart"
        );
        assert_eq!(bands[0].0, "pl_optimal");
        assert!(bands[2].1.contains("4"), "{:?}", bands[2]);
        let old: Preset = serde_json::from_value(json!({
            "preset_id": "x", "display_name": "X", "scientific_name": "X x"
        }))
        .unwrap();
        assert_eq!(
            old.pets.cats, "unknown",
            "a Hub that sends nothing claims nothing"
        );
        // Every recommendation of every catalog entry reads as words, in
        // every language, with a source the entry lists.
        let catalog: Value =
            serde_json::from_str(include_str!("../../../crates/domain/data/presets.v1.json"))
                .unwrap();
        let locales: Vec<Value> = [
            include_str!("locales/en.json"),
            include_str!("locales/ru.json"),
            include_str!("locales/de.json"),
            include_str!("locales/es.json"),
        ]
        .iter()
        .map(|f| serde_json::from_str(f).unwrap())
        .collect();
        let entries = catalog["presets"].as_array().unwrap();
        assert!(entries.len() >= 24);
        for entry in entries {
            let species: Species = serde_json::from_value(json!({
                "provenance": {"source": "s", "source_ref": "r"},
                "measurements": [],
                "care": entry["care"], "sources": entry["sources"], "pets": entry["pets"]
            }))
            .unwrap();
            let rows = species.care.rows();
            assert!(rows.len() >= 2, "{}", entry["preset_id"]);
            for (key, text, source) in &rows {
                assert!(
                    !text.contains('_'),
                    "{}: untranslated {text}",
                    entry["preset_id"]
                );
                assert!(species.sources.iter().any(|s| &s.id == source), "{source}");
                for words in &locales {
                    assert!(words[*key].is_string(), "{key}");
                }
            }
            let mut codes = Vec::new();
            let care = &entry["care"];
            for (block, prefix) in [
                ("light", "pl_c"),
                ("watering", "pl_c"),
                ("soil", "pl_c"),
                ("fertilizer", "pl_c"),
                ("seasons", "pl_c"),
                ("grow_lights", "pl_c"),
                ("signs", "pl_c"),
            ] {
                if let Some(obj) = care[block].as_object() {
                    for (field, v) in obj {
                        if let Some(list) = v.as_array().filter(|_| field != "levels") {
                            codes.extend(
                                list.iter()
                                    .filter_map(Value::as_str)
                                    .map(|c| format!("{prefix}_{c}")),
                            );
                        }
                    }
                }
            }
            for (block, prefix) in [("light", "pl_light")] {
                for level in care[block]["levels"].as_array().into_iter().flatten() {
                    codes.push(format!("{prefix}_{}", level.as_str().unwrap()));
                }
            }
            if let Some(level) = care["watering"]["level"].as_str() {
                codes.push(format!("pl_soil_{level}"));
            }
            for code in codes {
                for words in &locales {
                    assert!(words[&code].is_string(), "{code}");
                }
            }
        }
        for file in [
            include_str!("locales/en.json"),
            include_str!("locales/ru.json"),
            include_str!("locales/de.json"),
            include_str!("locales/es.json"),
        ] {
            let words: serde_json::Value = serde_json::from_str(file).unwrap();
            for code in ["non_toxic", "mild", "toxic", "conflicting", "unknown"] {
                assert!(words[format!("pl_tox_{code}")].is_string(), "{code}");
            }
        }
    }
}
