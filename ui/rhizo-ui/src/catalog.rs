//! The hardware catalog as the Hub sends it, and its filters.
//!
//! The Hub says what is known, what this project did with it and where it is
//! used. A value that nobody gave stays `None` and is shown as such.
use crate::hardware::kind_name;
use crate::i18n::{coded, t};
use crate::measurements::bounded;
use crate::topology::Drawing;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};

pub type Texts = BTreeMap<String, String>;

/// Headings in the order they are shown. A new category of the Hub comes last.
pub const CATEGORIES: [&str; 16] = [
    "microcontrollers",
    "soil_sensors",
    "air_sensors",
    "light_sensors",
    "level_sensors",
    "leak_sensors",
    "weight_sensors",
    "weather_sensors",
    "pumps",
    "drivers",
    "displays",
    "power",
    "communication",
    "lighting",
    "cameras",
    "other",
];
/// What this project did with a part, the least first.
pub const SUPPORT: [&str; 5] = [
    "known",
    "planned",
    "implemented",
    "simulator_tested",
    "hardware_verified",
];

#[derive(Clone, PartialEq, Deserialize)]
pub struct Catalog {
    pub items: Vec<Item>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Item {
    pub id: String,
    pub kind: String,
    pub entry: Entry,
    pub description: Option<Texts>,
    pub interfaces: Option<Vec<String>>,
    pub configured: usize,
    pub detected: usize,
    pub drawn: usize,
}
/// What this project says about a part.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Entry {
    pub name: String,
    pub category: String,
    pub manufacturer: Option<String>,
    pub chip: Option<String>,
    pub class: Option<String>,
    pub bus: Option<String>,
    #[serde(default)]
    pub buses: Vec<String>,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub bench_type: Option<String>,
    #[serde(default)]
    support: Vec<String>,
    pub driver: Option<String>,
    pub evidence: Option<Evidence>,
    #[serde(default)]
    pub notes: Vec<Texts>,
    /// How it is set up, wired, calibrated and checked (M13-057).
    #[serde(default)]
    pub setup: Option<serde_json::Value>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Evidence {
    pub document: String,
    pub date: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Page {
    pub id: String,
    pub kind: String,
    pub entry: Entry,
    pub details: Option<Details>,
    pub partners: Vec<Partner>,
    pub uses: Vec<Use>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Partner {
    pub id: String,
    pub name: String,
    pub verified: bool,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Use {
    pub node_id: String,
    pub node_name: Option<String>,
    pub component_id: Option<String>,
    pub component_name: Option<String>,
    pub state: Option<String>,
    pub configured: bool,
    pub detected: bool,
    pub drawn: bool,
}

/// The part itself, as Bench Wiring describes it.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Details {
    pub manufacturer: Option<String>,
    pub model: Option<String>,
    pub chip: Option<String>,
    pub size_mm: Option<([f64; 2], String)>,
    pub description: Texts,
    pub summary: Texts,
    pub uses: Texts,
    pub care: Texts,
    pub warnings: Vec<Texts>,
    pub limitations: Option<String>,
    pub unverified: Vec<String>,
    pub interfaces: Vec<String>,
    pub supply: Option<Fact>,
    pub limits: Vec<Limit>,
    pub requirements: Vec<String>,
    pub pin_count: u32,
    pub pins: Vec<Pin>,
    pub protocols: Vec<Protocol>,
    pub documents: Vec<Document>,
    pub examples: Vec<Example>,
    pub diagrams: Vec<Diagram>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Fact {
    pub text: String,
    pub status: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Limit {
    pub contacts: Vec<String>,
    pub quantity: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub unit: String,
    pub status: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Pin {
    pub id: String,
    pub name: String,
    pub role: String,
    pub signal: String,
    pub functions: Vec<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Protocol {
    pub name: String,
    pub address: Option<String>,
    pub addresses: Option<String>,
    pub baud: Option<u32>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Document {
    pub title: String,
    pub url: String,
    pub kind: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Example {
    pub title: Texts,
    pub drawing: Drawing,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Diagram {
    pub id: String,
    pub title: Texts,
}

/// The text in this language, or in English.
pub fn say(texts: &Texts, language: &str) -> Option<String> {
    let text = texts.get(language).or_else(|| texts.get("en"));
    text.filter(|t| !t.is_empty()).cloned()
}

impl Limit {
    pub fn range(&self) -> String {
        let n = |v: f64| crate::i18n::decimal(v.to_string());
        let range = match (self.min, self.max) {
            (Some(a), Some(b)) => format!("{} - {}", n(a), n(b)),
            (Some(a), None) => format!("≥ {}", n(a)),
            (None, Some(b)) => format!("≤ {}", n(b)),
            (None, None) => return "-".into(),
        };
        format!("{range} {}", bounded(&self.unit))
    }
}

impl Entry {
    /// Without a word about it, a part is only known.
    pub fn support(&self) -> Vec<&str> {
        if self.support.is_empty() {
            vec!["known"]
        } else {
            self.support.iter().map(String::as_str).collect()
        }
    }
    /// The furthest step.
    pub fn best(&self) -> &str {
        let step = |s: &&str| SUPPORT.iter().position(|x| x == s);
        self.support()
            .into_iter()
            .max_by_key(step)
            .unwrap_or("known")
    }
    pub fn acts(&self) -> bool {
        matches!(self.class.as_deref(), Some("actuator" | "display"))
    }
    pub fn kind_names(&self) -> String {
        let names: Vec<_> = self.kinds.iter().map(|k| kind_name(k)).collect();
        names.join(", ")
    }
    fn buses(&self) -> Vec<String> {
        let all = self.buses.iter().chain(&self.bus);
        all.map(|b| coded("h_bus", b)).collect()
    }
}

/// Badge class for a step of support. Only a check on real hardware is green.
pub fn support_tone(step: &str) -> &'static str {
    match step {
        "hardware_verified" => "good",
        "implemented" | "simulator_tested" => "late",
        _ => "unknown",
    }
}

impl Item {
    /// As Bench Wiring names them, or the bus this project uses.
    pub fn interfaces(&self) -> Vec<String> {
        match &self.interfaces {
            Some(all) if !all.is_empty() => all.iter().map(|i| bounded(i)).collect(),
            _ => self.entry.buses(),
        }
    }
    pub fn category(&self) -> String {
        coded("c_cat", &self.entry.category)
    }
    pub fn used(&self) -> bool {
        self.configured + self.drawn > 0
    }
}

/// Filters of the catalog page. Empty means everything.
#[derive(Clone, Default, PartialEq)]
pub struct Shelf {
    pub text: String,
    pub category: String,
    pub maker: String,
    pub interface: String,
    pub support: String,
    pub used: bool,
}

impl Shelf {
    pub fn takes(&self, item: &Item, language: &str) -> bool {
        let e = &item.entry;
        let is = |wanted: &str, has: Option<&str>| wanted.is_empty() || has == Some(wanted);
        let about = item.description.as_ref().and_then(|d| say(d, language));
        let words = [
            item.id.clone(),
            e.name.clone(),
            e.manufacturer.clone().unwrap_or_default(),
            e.chip.clone().unwrap_or_default(),
            item.category(),
            e.kind_names(),
            about.unwrap_or_default(),
        ]
        .join(" ")
        .to_lowercase();
        is(&self.category, Some(&e.category))
            && is(&self.maker, e.manufacturer.as_deref())
            && (self.interface.is_empty() || item.interfaces().contains(&self.interface))
            && (self.support.is_empty() || e.support().contains(&self.support.as_str()))
            && (!self.used || item.used())
            && self
                .text
                .to_lowercase()
                .split_whitespace()
                .all(|word| words.contains(word))
    }
}

impl Catalog {
    pub fn makers(&self) -> Vec<String> {
        let all = self
            .items
            .iter()
            .filter_map(|i| i.entry.manufacturer.clone());
        all.collect::<BTreeSet<_>>().into_iter().collect()
    }
    pub fn interfaces(&self) -> Vec<String> {
        let all = self.items.iter().flat_map(Item::interfaces);
        all.collect::<BTreeSet<_>>().into_iter().collect()
    }
    /// What passes the filter, under its headings.
    pub fn groups(&self, shelf: &Shelf, language: &str) -> Vec<(String, Vec<Item>)> {
        let mut groups: Vec<(String, Vec<Item>)> = Vec::new();
        for item in self.items.iter().filter(|i| shelf.takes(i, language)) {
            let name = &item.entry.category;
            match groups.iter_mut().find(|g| g.0 == *name) {
                Some(group) => group.1.push(item.clone()),
                None => groups.push((name.clone(), vec![item.clone()])),
            }
        }
        groups.sort_by_key(|g| CATEGORIES.iter().position(|c| *c == g.0).unwrap_or(99));
        groups
    }
}

/// How sure Bench Wiring is of a value.
pub fn certainty(status: &str) -> String {
    coded("c_sure", status)
}

/// What a contact is for.
pub fn role(role: &str) -> String {
    coded("c_role", &role.replace('-', "_"))
}

/// Bench Wiring has no page for a part, only its data.
pub fn bench_data(kind: &str) -> String {
    format!("http://localhost:8765/api/catalog/components/{kind}")
}
pub fn bench_drawing(id: &str) -> String {
    format!("http://localhost:8765/documents/{id}")
}

/// `X.Y.Z[-dev.<commit>[.dirty]]` as version, commit and whether the source
/// differed from it. A release has no commit in its name.
pub fn build_parts(version: &str) -> (String, Option<String>, bool) {
    match version.split_once("-dev.") {
        None => (version.into(), None, false),
        Some((base, rest)) => {
            let commit = rest.strip_suffix(".dirty");
            let known = commit.unwrap_or(rest);
            let known = (known != "unknown").then(|| known.to_owned());
            (base.into(), known, commit.is_some())
        }
    }
}

pub fn missing() -> String {
    t("c_no_data").into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn item(id: &str, category: &str, support: &[&str]) -> Item {
        serde_json::from_value(json!({
            "id": id, "kind": "model", "configured": 0, "detected": 0, "drawn": 0,
            "description": {"en": "Probe", "ru": "Датчик почвы"}, "interfaces": null,
            "entry": {"name": format!("Maker {id}"), "category": category, "manufacturer": "Maker",
                "bus": "i2c", "kinds": ["illuminance"], "support": support}
        }))
        .unwrap()
    }

    /// The Hub embeds the same file, so every word in it needs a text here.
    #[test]
    fn every_word_of_the_catalog_is_translated() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/hardware/catalog.json")).unwrap();
        let mut found = 0;
        for list in ["boards", "components", "parts"] {
            for e in file[list].as_array().unwrap() {
                if !e["category"].is_string() {
                    continue;
                }
                let e: Entry = serde_json::from_value(e.clone()).unwrap();
                assert!(CATEGORIES.contains(&e.category.as_str()), "{}", e.category);
                for step in e.support() {
                    assert!(SUPPORT.contains(&step), "{step}");
                    assert_ne!(coded("c_sup", step), step);
                }
                for bus in e.buses.iter().chain(&e.bus) {
                    assert_ne!(coded("h_bus", bus), *bus);
                }
                for kind in &e.kinds {
                    assert_ne!(kind_name(kind), *kind);
                }
                found += 1;
            }
        }
        assert!(found > 40, "{found}");
        for category in CATEGORIES {
            assert_ne!(coded("c_cat", category), category);
        }
    }

    #[test]
    fn filters_work_together_and_groups_keep_their_order() {
        let catalog = Catalog {
            items: vec![
                item("b", "pumps", &["planned"]),
                item("a", "light_sensors", &["implemented", "hardware_verified"]),
                item("c", "new_things", &[]),
            ],
        };
        let ids = |shelf: Shelf, language: &str| -> Vec<String> {
            let groups = catalog.groups(&shelf, language);
            groups.into_iter().flat_map(|g| g.1).map(|i| i.id).collect()
        };
        assert_eq!(ids(Shelf::default(), "en"), ["a", "b", "c"]);
        let text = |text: &str| Shelf {
            text: text.into(),
            ..Shelf::default()
        };
        assert_eq!(ids(text("maker PUMPS"), "en"), ["b"]);
        assert_eq!(ids(text("почвы"), "ru").len(), 3);
        assert_eq!(ids(text("почвы"), "en").len(), 0);
        let support = |support: &str| Shelf {
            support: support.into(),
            ..Shelf::default()
        };
        assert_eq!(ids(support("known"), "en"), ["c"]);
        assert_eq!(ids(support("implemented"), "en"), ["a"]);
        assert_eq!(catalog.items[1].entry.best(), "hardware_verified");
        assert_eq!(catalog.interfaces(), ["I2C"]);
        let used = Shelf {
            used: true,
            ..Shelf::default()
        };
        assert!(ids(used, "en").is_empty());
    }

    /// Only real hardware may look finished.
    #[test]
    fn a_build_or_a_simulator_is_never_green() {
        for step in SUPPORT {
            assert_eq!(support_tone(step) == "good", step == "hardware_verified");
        }
    }

    #[test]
    fn versions_are_taken_apart() {
        for (version, base, commit, dirty) in [
            ("0.1.2", "0.1.2", None, false),
            (
                "0.1.2-dev.45a7fdedfd25",
                "0.1.2",
                Some("45a7fdedfd25"),
                false,
            ),
            (
                "0.1.2-dev.45a7fdedfd25.dirty",
                "0.1.2",
                Some("45a7fdedfd25"),
                true,
            ),
            ("0.1.2-dev.unknown", "0.1.2", None, false),
        ] {
            assert_eq!(
                build_parts(version),
                (base.into(), commit.map(Into::into), dirty)
            );
        }
    }
}
