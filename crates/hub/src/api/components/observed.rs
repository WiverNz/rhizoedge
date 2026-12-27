//! The plan a Node reports: what is there, named as the firmware names it (ADR-025: no model is guessed).
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn observed_ids(node: &Value) -> Vec<&str> {
    node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str())
        .collect()
}

/// The plan of what is there now.
pub(super) fn observed_plan(node: &Value) -> Plan {
    Plan {
        components: node["components"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let id = c["id"].as_str().unwrap_or_default().to_owned();
                let (model, channel, role) = observed_model(c, &id);
                Wanted {
                    address: soil_address(&model, &id)
                        .or_else(|| kit_address(&model, &id))
                        .map(u16::from),
                    id,
                    model,
                    pins: Vec::new(),
                    point: c["point"].as_str().map(str::to_owned),
                    channel,
                    role,
                    scale: None,
                    gauge: None,
                    enabled: c["in_service"] != false,
                }
            })
            .collect(),
    }
}

/// The catalog model of a Component its Node does not name: a contact or a
/// light channel says what it is by its kind (ADR-025: no model is guessed
/// beyond that).
pub(super) fn observed_model(c: &Value, id: &str) -> (String, Option<u8>, Option<String>) {
    if let Some(model) = c["model"].as_str() {
        // `scale-1` is the NAU7802's channel B, as the firmware names it.
        let channel = (model == "nau7802" && id == "scale-1").then_some(2);
        return (model.to_owned(), channel, None);
    }
    let kinds = c["kinds"].as_array();
    let has = |k: &str| kinds.is_some_and(|l| l.iter().any(|v| v == k));
    if has("leak_state") {
        ("sen0454".into(), None, None)
    } else if has("tank_high") {
        ("sen0368".into(), None, Some("tank_high".into()))
    } else if has("tank_level") {
        ("ls03".into(), None, None)
    } else if has("grow_light") {
        let channel = id.strip_prefix("light-").and_then(|n| n.parse().ok());
        ("dfr0457".into(), channel, None)
    } else {
        ("unknown".into(), None, None)
    }
}

/// The address of a KIT0176 from its id, `scale-64` for 0x64.
pub(super) fn kit_address(model: &str, id: &str) -> Option<u8> {
    (model == "kit0176")
        .then(|| u8::from_str_radix(id.strip_prefix("scale-")?, 16).ok())
        .flatten()
        .filter(|a| (0x64..=0x67).contains(a))
}

pub(super) fn soil_address(model: &str, id: &str) -> Option<u8> {
    (model == "sen0601")
        .then(|| id.strip_prefix("soil-")?.parse::<u8>().ok())
        .flatten()
        .filter(|a| *a > 0)
}
