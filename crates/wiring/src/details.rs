//! What Bench Wiring knows about one type of part, cut down to what a person
//! wants to read. The Hub keeps the last copy, so the hardware catalog works
//! while Bench Wiring is off. Nothing is filled in here: a value that Bench
//! Wiring does not have stays empty, and its own doubts come along.
use crate::export::{text, texts};
use crate::{Texts, Wiring, is_id};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

/// Languages that Bench Wiring describes parts in.
pub const LANGUAGES: [&str; 4] = ["en", "ru", "de", "es"];
/// A longer list of contacts, such as the holes of a breadboard, is only counted.
const MAX_PINS: usize = 80;

/// One type of part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Details {
    /// Product name.
    pub name: String,
    /// Who makes it.
    pub manufacturer: Option<String>,
    /// Model number.
    pub model: Option<String>,
    /// The chip that does the work.
    pub chip: Option<String>,
    /// Width and height in millimetres, and how sure they are.
    pub size_mm: Option<([f64; 2], String)>,
    /// What it is.
    pub description: Texts,
    /// What it does.
    pub summary: Texts,
    /// What it is used for.
    pub uses: Texts,
    /// What to look out for while wiring.
    pub care: Texts,
    /// Warnings.
    pub warnings: Vec<Texts>,
    /// Limitations, in English.
    pub limitations: Option<String>,
    /// What nobody has checked, in English.
    pub unverified: Vec<String>,
    /// Interfaces, such as `I2C`.
    pub interfaces: Vec<String>,
    /// Supply, in English.
    pub supply: Option<Fact>,
    /// Electrical limits of contacts.
    pub limits: Vec<Limit>,
    /// Rules for wiring, in English.
    pub requirements: Vec<String>,
    /// How many contacts it has.
    pub pin_count: u32,
    /// The contacts, unless there are too many to read.
    pub pins: Vec<Contact>,
    /// Bus addresses and speeds, in order.
    pub protocols: Vec<Protocol>,
    /// Documents of the maker.
    pub documents: Vec<Document>,
    /// Example wirings.
    pub examples: Vec<Example>,
    /// Stored drawings that use this part.
    pub diagrams: Vec<Diagram>,
}

/// A text and how sure it is: `sourced`, `recorded`, `estimated` or `unverified`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Fact {
    /// The text.
    pub text: String,
    /// How sure it is.
    pub status: String,
}

/// A range for some contacts.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Limit {
    /// Names of the contacts.
    pub contacts: Vec<String>,
    /// What is limited, in English.
    pub quantity: String,
    /// Lowest value.
    pub min: Option<f64>,
    /// Highest value.
    pub max: Option<f64>,
    /// Unit.
    pub unit: String,
    /// How sure it is.
    pub status: String,
}

/// One contact.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Contact {
    /// Id in Bench Wiring, often the number on the board.
    pub id: String,
    /// Printed name.
    pub name: String,
    /// `gpio`, `ground`, `supply-input` and so on.
    pub role: String,
    /// What it carries, in English.
    pub signal: String,
    /// Other functions and names.
    pub functions: Vec<String>,
}

/// How a part is spoken to on a bus.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Protocol {
    /// Name.
    pub name: String,
    /// Address as delivered.
    pub address: Option<String>,
    /// Addresses that can be set.
    pub addresses: Option<String>,
    /// Speed as delivered.
    pub baud: Option<u32>,
    /// How sure it is.
    pub status: String,
}

/// A document.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Document {
    /// Title.
    pub title: String,
    /// Address, `https` only.
    pub url: String,
    /// `page`, `datasheet`, `schematic` and so on.
    pub kind: String,
}

/// An example that can be drawn.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Example {
    /// Title.
    pub title: Texts,
    /// The wiring, with a board or this part in the middle.
    pub drawing: Wiring,
}

/// A stored drawing.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Diagram {
    /// Its name in Bench Wiring.
    pub id: String,
    /// Title.
    pub title: Texts,
}

fn list(value: &Value) -> impl Iterator<Item = &Value> {
    value.as_array().into_iter().flatten()
}

fn maybe(value: &Value) -> Option<String> {
    value.as_str().filter(|t| !t.is_empty()).map(str::to_owned)
}

fn lines(value: &Value) -> Vec<String> {
    list(value).filter_map(maybe).collect()
}

/// A web address that is safe to offer as a link.
#[must_use]
pub fn is_web(url: &str) -> bool {
    url.len() <= 500
        && url.strip_prefix("https://").is_some_and(|rest| {
            let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
            host.contains('.')
                && host
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b".-".contains(&c))
        })
        && !url.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Condenses the answers of `/api/catalog/components/{type}?pins=all`, one for
/// each language. `answers` needs `en`. `examples` are already exported.
#[must_use]
pub fn details(answers: &BTreeMap<String, Value>, examples: Vec<Example>) -> Details {
    let null = Value::Null;
    let en = answers.get("en").unwrap_or(&null);
    let spoken = |pick: &dyn Fn(&Value) -> &Value| -> Texts {
        answers
            .iter()
            .filter_map(|(lang, a)| Some((lang.clone(), maybe(pick(a))?)))
            .collect()
    };
    let warnings = list(&en["warnings"]).count();
    let pins = list(&en["pins"]["list"]);
    let size = &en["dimensions"];
    Details {
        name: text(&en["name"]),
        manufacturer: maybe(&en["manufacturer"]),
        model: maybe(&en["model"]),
        chip: maybe(&en["mainChip"]),
        size_mm: size["widthMm"]
            .as_f64()
            .zip(size["heightMm"].as_f64())
            .map(|(w, h)| ([w, h], text(&size["status"]))),
        description: spoken(&|a| &a["description"]),
        summary: spoken(&|a| &a["summary"]),
        uses: spoken(&|a| &a["uses"]),
        care: spoken(&|a| &a["wiring"]["care"]),
        warnings: (0..warnings)
            .map(|i| spoken(&|a| &a["warnings"][i]))
            .collect(),
        limitations: maybe(&en["limitations"]),
        unverified: lines(&en["unverified"]),
        interfaces: lines(&en["interfaces"]),
        supply: maybe(&en["electrical"]["supply"]["text"]).map(|supply| Fact {
            text: supply,
            status: text(&en["electrical"]["supply"]["status"]),
        }),
        limits: list(&en["electrical"]["limits"])
            .map(|l| Limit {
                contacts: lines(&l["contacts"]),
                quantity: text(&l["quantity"]),
                min: l["min"].as_f64(),
                max: l["max"].as_f64(),
                unit: text(&l["unit"]),
                status: text(&l["status"]),
            })
            .collect(),
        requirements: list(&en["wiring"]["requirements"])
            .filter_map(|r| maybe(&r["text"]))
            .collect(),
        pin_count: en["pins"]["count"]
            .as_u64()
            .and_then(|n| u32::try_from(n).ok())
            .unwrap_or_default(),
        pins: if list(&en["pins"]["list"]).count() > MAX_PINS {
            Vec::new()
        } else {
            pins.map(|p| Contact {
                id: text(&p["id"]),
                name: text(&p["name"]),
                role: text(&p["role"]),
                signal: text(&p["signal"]),
                functions: lines(&p["aliases"]),
            })
            .collect()
        },
        protocols: list(&en["protocols"])
            .map(|p| {
                let hex = lines(&p["addressesHex"]);
                let range = &p["addressRange"];
                Protocol {
                    name: text(&p["protocol"]),
                    address: maybe(&p["defaultAddressHex"])
                        .or_else(|| p["defaultAddress"].as_u64().map(|n| n.to_string())),
                    addresses: if hex.is_empty() {
                        range[0]
                            .as_u64()
                            .zip(range[1].as_u64())
                            .map(|(a, b)| format!("{a}-{b}"))
                    } else {
                        Some(hex.join(", "))
                    },
                    baud: p["defaultBaud"]
                        .as_u64()
                        .and_then(|n| u32::try_from(n).ok()),
                    status: text(&p["status"]),
                }
            })
            .collect(),
        documents: list(&en["documents"])
            .filter_map(|d| {
                let url = maybe(&d["url"]).filter(|u| is_web(u))?;
                Some(Document {
                    title: text(&d["title"]),
                    url,
                    kind: text(&d["kind"]),
                })
            })
            .collect(),
        examples,
        diagrams: list(&en["wiring"]["savedDiagrams"])
            .filter_map(|d| {
                Some(Diagram {
                    id: maybe(&d["slug"]).filter(|s| is_id(s))?,
                    title: texts(&d["title"]),
                })
            })
            .collect(),
    }
}

impl Details {
    /// What is wrong with details from outside.
    ///
    /// # Errors
    ///
    /// Names the first problem.
    pub fn check(&self) -> Result<(), &'static str> {
        if self.name.is_empty() {
            return Err("no name");
        }
        if self.documents.iter().any(|d| !is_web(&d.url)) {
            return Err("a document has no https address");
        }
        if self.diagrams.iter().any(|d| !is_id(&d.id)) {
            return Err("invalid name of a drawing");
        }
        if self.pins.len() > MAX_PINS || self.examples.len() > 50 {
            return Err("too many contacts or examples");
        }
        self.examples.iter().try_for_each(|e| e.drawing.check())
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn answer(lang: &str) -> Value {
        json!({
            "name": "Probe", "manufacturer": "Maker", "mainChip": null, "summary": format!("in {lang}"),
            "warnings": [format!("one {lang}")], "limitations": "", "interfaces": ["I2C"],
            "dimensions": {"widthMm": 10, "heightMm": null, "status": "sourced"},
            "electrical": {"supply": {"text": "3-5 V", "status": "recorded"},
                "limits": [{"contacts": ["VIN"], "quantity": "voltage", "min": 3, "max": 5, "unit": "V", "status": "sourced"}]},
            "pins": {"count": 1, "list": [{"id": "1", "name": "VIN", "role": "supply-input", "signal": "3-5 V", "aliases": ["V+"]}]},
            "protocols": [{"protocol": "I2C", "defaultAddress": 68, "defaultAddressHex": "0x44", "addressesHex": ["0x44"], "status": "sourced"},
                          {"protocol": "Modbus RTU", "defaultAddress": 1, "addressRange": [1, 254], "defaultBaud": 9600, "status": "sourced"}],
            "documents": [{"title": "Page", "url": "https://maker.example/p?a=1", "kind": "page"},
                          {"title": "Bad", "url": "javascript:alert(1)", "kind": "page"}],
            "wiring": {"savedDiagrams": [{"slug": "bench", "title": {"en": "Bench"}}, {"slug": "../x"}]},
        })
    }

    fn sample() -> Details {
        let answers = ["en", "ru"].map(|l| (l.to_owned(), answer(l))).into();
        details(&answers, Vec::new())
    }

    #[test]
    fn nothing_is_filled_in_and_languages_stay_together() {
        let d = sample();
        d.check().unwrap();
        assert_eq!(d.summary["ru"], "in ru");
        assert_eq!(
            d.warnings,
            [Texts::from([
                ("en".into(), "one en".into()),
                ("ru".into(), "one ru".into())
            ])]
        );
        assert_eq!((d.chip, d.size_mm, d.limitations), (None, None, None));
        assert!(d.uses.is_empty() && d.unverified.is_empty());
        assert_eq!(d.protocols[0].address.as_deref(), Some("0x44"));
        assert_eq!(d.protocols[1].addresses.as_deref(), Some("1-254"));
        assert_eq!((d.documents.len(), d.diagrams.len()), (1, 1));
    }

    #[test]
    fn a_link_cannot_be_anything_but_a_web_page() {
        for bad in [
            "http://a.example/",
            "https://localhost/",
            "https://a.example@evil.example/",
            "https://a.example:1/",
            "https://a.example/ b",
            "data:text/html,x",
        ] {
            assert!(!is_web(bad), "{bad}");
            let mut d = sample();
            d.documents[0].url = bad.into();
            assert!(d.check().is_err());
        }
        assert!(is_web("https://wiki.dfrobot.com/dfr0523/"));
    }
}
