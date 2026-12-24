//! The activity log: what people, the Hub and the Nodes did.
use crate::hardware::label;
use crate::i18n::coded;
use crate::measurements::bounded;
use serde::Deserialize;
use serde_json::Value;

pub const KINDS: [&str; 4] = ["user", "hub", "node", "error"];
pub const GROUPS: [&str; 9] = [
    "watering",
    "names",
    "settings",
    "plants",
    "wiring",
    "firmware",
    "connection",
    "data",
    "other",
];
pub const RESULTS: [&str; 5] = ["ok", "refused", "failed", "unknown", "warning"];
/// Entries on one page.
pub const PAGE: usize = 50;

#[derive(Clone, PartialEq, Deserialize)]
pub struct Log {
    pub entries: Vec<Entry>,
    /// Where older entries go on.
    pub next: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Entry {
    pub id: String,
    pub at: Option<String>,
    pub kind: String,
    pub operation: String,
    pub result: Option<String>,
    pub code: Option<String>,
    pub source: Option<String>,
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub component_id: Option<String>,
    pub component_name: Option<String>,
    pub plant_id: Option<String>,
    pub plant_name: Option<String>,
    pub details: Value,
}

impl Entry {
    pub fn what(&self) -> String {
        coded("a", &self.operation.replace('.', "_"))
    }
    /// Why it went wrong, in words if there are any.
    pub fn why(&self) -> Option<String> {
        let code = self.code.as_deref()?;
        if let Some(text) = crate::i18n::refusal(code, None) {
            return Some(text);
        }
        let text = coded("h_why", code);
        Some(if text == code { bounded(code) } else { text })
    }
    pub fn node(&self) -> Option<(String, String)> {
        let id = self.node_id.clone()?;
        let name = label(self.node_name.as_deref(), &id);
        Some((id, name))
    }
    pub fn component(&self) -> Option<(String, String)> {
        let id = self.component_id.clone()?;
        let name = label(self.component_name.as_deref(), &id);
        Some((id, name))
    }
    pub fn plant(&self) -> Option<(String, String)> {
        let id = self.plant_id.clone()?;
        let name = label(self.plant_name.as_deref(), &id);
        Some((id, name))
    }
    /// What was sent and answered, for whoever wants to know exactly.
    pub fn technical(&self) -> String {
        serde_json::to_string_pretty(&self.details).unwrap_or_default()
    }
}

pub fn result_tone(result: &str) -> &'static str {
    match result {
        "ok" => "good",
        "refused" | "failed" => "bad",
        "warning" => "late",
        _ => "unknown",
    }
}

/// Filters of the log. Empty means everything.
#[derive(Clone, Default, PartialEq)]
pub struct Sieve {
    pub node: String,
    pub component: String,
    pub plant: String,
    pub kind: String,
    pub operation: String,
    pub result: String,
    pub text: String,
    /// Days back, or `custom`. Decides the two below and is not sent itself.
    pub period: String,
    pub from: Option<i64>,
    pub to: Option<i64>,
}

impl Sieve {
    /// `encode` is the browser's, so any text can be searched.
    pub fn query(
        &self,
        limit: usize,
        before: Option<&str>,
        encode: impl Fn(&str) -> String,
    ) -> String {
        let mut query = format!("/activity?limit={limit}");
        for (name, value) in [
            ("node", self.node.as_str()),
            ("component", &self.component),
            ("plant", &self.plant),
            ("kind", &self.kind),
            ("operation", &self.operation),
            ("result", &self.result),
            ("q", self.text.trim()),
            ("before", before.unwrap_or_default()),
        ] {
            if !value.is_empty() {
                query.push_str(&format!("&{name}={}", encode(value)));
            }
        }
        for (name, value) in [("from", self.from), ("to", self.to)] {
            if let Some(value) = value {
                query.push_str(&format!("&{name}={value}"));
            }
        }
        query
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_set_filters_are_sent() {
        let plain = |s: &str| s.replace(' ', "%20");
        assert_eq!(
            Sieve::default().query(50, None, plain),
            "/activity?limit=50"
        );
        let sieve = Sieve {
            node: "node-01".into(),
            text: " a b ".into(),
            from: Some(5),
            ..Sieve::default()
        };
        assert_eq!(
            sieve.query(10, Some("9-x"), plain),
            "/activity?limit=10&node=node-01&q=a%20b&before=9-x&from=5"
        );
    }

    #[test]
    fn a_new_operation_keeps_its_name_and_details_stay_readable() {
        let entry: Entry = serde_json::from_value(json!({
            "id": "x-1", "at": null, "kind": "user", "operation": "brand_new", "group": "other",
            "result": "refused", "code": "no_words_for_this", "source": null, "node_id": "node-01",
            "node_name": null, "component_id": null, "component_name": null, "plant_id": null,
            "plant_name": null, "details": {"path": "/api/v1/x"}
        }))
        .unwrap();
        assert_eq!(entry.what(), "brand_new");
        assert_eq!(entry.why().as_deref(), Some("no_words_for_this"));
        assert_eq!(entry.node().unwrap().1, "node-01");
        assert!(entry.technical().contains("/api/v1/x"));
    }

    /// Every operation the Hub names has words, and none of them is an address.
    #[test]
    fn every_operation_of_the_hub_is_translated() {
        let source = include_str!("../../../crates/hub/src/api/activity.rs");
        let table = source.split("fn group(").nth(1).unwrap();
        let table = table.split("\n}").next().unwrap();
        let mut found = 0;
        for name in table.split('"').skip(1).step_by(2).chain(["clock_step"]) {
            if GROUPS.contains(&name) {
                assert_ne!(coded("a_group", name), name);
                continue;
            }
            let key = name.replace('.', "_");
            assert_ne!(coded("a", &key), key, "{name}");
            found += 1;
        }
        assert!(found > 40, "{found}");
    }
}
