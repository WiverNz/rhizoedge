//! The built-in hardware catalog, `docs/hardware/catalog.json`, as the
//! hardware service and the API both read it (sixth review P2-03: the
//! service no longer reaches into `crate::api` for it). Lookups only; the
//! catalog pages and the Bench Wiring descriptions stay in `api::catalog`.
use serde_json::Value;
use std::collections::HashMap;
use std::sync::LazyLock;

/// The lists of the catalog and the key of each entry. Only the first two can
/// be named by a Node.
const LISTS: [(&str, &str); 3] = [
    ("boards", "board"),
    ("components", "model"),
    ("parts", "part"),
];

pub(crate) static CATALOG: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../docs/hardware/catalog.json"))
        .unwrap_or(Value::Null)
});
static BY_KEY: LazyLock<HashMap<&str, HashMap<&str, &Value>>> = LazyLock::new(|| {
    LISTS
        .iter()
        .map(|(list, key)| {
            let entries = CATALOG[*list].as_array().into_iter().flatten();
            let entries = entries.filter_map(|e| Some((e[*key].as_str()?, e)));
            (*key, entries.collect())
        })
        .collect()
});

/// The entry of a `board` or a `model`.
pub(crate) fn entry(key: &str, id: Option<&str>) -> Option<&'static Value> {
    BY_KEY.get(key)?.get(id?).copied()
}

/// An entry of the built-in catalog by its id, with its kind.
pub(crate) fn known(id: &str) -> Option<(&'static str, &'static Value)> {
    shown()
        .find(|(_, name, _)| *name == id)
        .map(|(kind, _, e)| (kind, e))
}

/// One word for how far an entry is: `hardware_verified`, `simulator_tested`,
/// `implemented`, `planned` or `unsupported`. Being listed is not a driver.
pub(crate) fn status(entry: &Value) -> &'static str {
    let has = |s: &str| {
        entry["support"]
            .as_array()
            .is_some_and(|l| l.iter().any(|v| v == s))
    };
    if has("hardware_verified") {
        "hardware_verified"
    } else if has("simulator_tested") {
        "simulator_tested"
    } else if has("implemented") {
        "implemented"
    } else if has("planned") {
        "planned"
    } else {
        "unsupported"
    }
}

/// Whether a type of Bench Wiring is a Component that a Node can report.
pub(crate) fn reportable(bench_type: &str) -> bool {
    let models = CATALOG["components"].as_array();
    models.is_some_and(|m| m.iter().any(|e| e["bench_type"] == bench_type))
}

/// What the pages show, as (kind, id, entry). The simulator and its test sensor
/// are not hardware and have no category.
pub(crate) fn shown() -> impl Iterator<Item = (&'static str, &'static str, &'static Value)> {
    LISTS.iter().flat_map(|(list, key)| {
        let entries = CATALOG[*list].as_array().into_iter().flatten();
        entries
            .filter(|e| e["category"].is_string())
            .filter_map(move |e| Some((*key, e[*key].as_str()?, e)))
    })
}
