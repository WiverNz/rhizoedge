//! The plan a Node reports: what is there, named as the firmware names it (ADR-025: no model is guessed).
#![allow(missing_docs)]
use crate::hardware::plan::{Plan, Wanted};
use rhizo_mqtt_contract::payload::PERIPHERALS_FEATURE;
use serde_json::Value;

/// One Component as its Node reports it.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ObservedComponent {
    pub id: String,
    /// The model the firmware names, if it names one.
    pub model: Option<String>,
    pub kinds: Vec<String>,
    pub point: Option<String>,
    /// `sensor`, `actuator`, ... as the Node view classes it.
    pub class: Option<String>,
    pub in_service: bool,
    /// The plants that use it, as the Node view lists them.
    pub plants: Vec<Value>,
}

/// What the hardware service reads of a Node (MOD-13): its Components, its
/// board, the configuration features it lists, and whether it is only
/// expected so far. Read once from the Node view (`api::nodes`), so the
/// checks, the diff, the placements and the service never look into JSON.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ObservedNode {
    pub board: Option<String>,
    /// Registered by hand, not connected yet.
    pub expected: bool,
    pub commands: Vec<String>,
    pub components: Vec<ObservedComponent>,
}

impl ObservedNode {
    /// Reads the Node view. Fields that are absent or of another type read
    /// as absent, as the JSON accesses did.
    pub(crate) fn from_view(node: &Value) -> Self {
        let strings = |v: &Value| -> Vec<String> {
            v.as_array()
                .into_iter()
                .flatten()
                .filter_map(|s| s.as_str().map(str::to_owned))
                .collect()
        };
        let text = |v: &Value| v.as_str().map(str::to_owned);
        Self {
            board: text(&node["board"]["id"]),
            expected: node["expected"] == true,
            commands: strings(&node["commands"]),
            components: node["components"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|c| ObservedComponent {
                    id: c["id"].as_str().unwrap_or_default().to_owned(),
                    model: text(&c["model"]),
                    kinds: strings(&c["kinds"]),
                    point: text(&c["point"]),
                    class: text(&c["class"]),
                    in_service: c["in_service"] != false,
                    plants: c["plants"].as_array().cloned().unwrap_or_default(),
                })
                .collect(),
        }
    }

    /// Whether it lists a configuration feature.
    pub(crate) fn lists(&self, feature: &str) -> bool {
        self.commands.iter().any(|c| c == feature)
    }
}

pub(crate) fn observed_ids(node: &ObservedNode) -> Vec<&str> {
    node.components.iter().map(|c| c.id.as_str()).collect()
}

/// The plan of what is there now.
pub(crate) fn observed_plan(node: &ObservedNode) -> Plan {
    Plan {
        components: node
            .components
            .iter()
            .map(|c| {
                let id = c.id.clone();
                let (model, channel, role) = observed_model(c, &id);
                Wanted {
                    address: soil_address(&model, &id)
                        .or_else(|| kit_address(&model, &id))
                        .map(u16::from),
                    id,
                    model,
                    pins: Vec::new(),
                    point: c.point.clone(),
                    channel,
                    role,
                    scale: None,
                    gauge: None,
                    enabled: c.in_service,
                }
            })
            .collect(),
    }
}

/// The catalog model of a Component its Node does not name: a contact or a
/// light channel says what it is by its kind (ADR-025: no model is guessed
/// beyond that).
pub(crate) fn observed_model(
    c: &ObservedComponent,
    id: &str,
) -> (String, Option<u8>, Option<String>) {
    if let Some(model) = c.model.as_deref() {
        // `scale-1` is the NAU7802's channel B, as the firmware names it.
        let channel = (model == "nau7802" && id == "scale-1").then_some(2);
        return (model.to_owned(), channel, None);
    }
    let has = |k: &str| c.kinds.iter().any(|v| v == k);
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
pub(crate) fn kit_address(model: &str, id: &str) -> Option<u8> {
    (model == "kit0176")
        .then(|| u8::from_str_radix(id.strip_prefix("scale-")?, 16).ok())
        .flatten()
        .filter(|a| (0x64..=0x67).contains(a))
}

pub(crate) fn soil_address(model: &str, id: &str) -> Option<u8> {
    (model == "sen0601")
        .then(|| id.strip_prefix("soil-")?.parse::<u8>().ok())
        .flatten()
        .filter(|a| *a > 0)
}

/// What a Node can take without USB.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Remote {
    /// `config.peripherals`: the monitoring parts.
    pub(crate) peripherals: bool,
    /// `config.hardware`: the models classed [`models::Remote::Hardware`].
    pub(crate) hardware: bool,
    /// `config.gauge` as well: battery fuel gauges.
    pub(crate) gauge: bool,
}

/// What the Node lists it can take without USB.
pub(crate) fn remote(node: &ObservedNode) -> Remote {
    // Not connected yet: planned for the firmware it will have; nothing is
    // sent before it reports its own list.
    if node.expected {
        return Remote {
            peripherals: true,
            hardware: true,
            gauge: true,
        };
    }
    let lists = |f: &str| node.lists(f);
    Remote {
        peripherals: lists(PERIPHERALS_FEATURE),
        hardware: lists(PERIPHERALS_FEATURE)
            && lists(rhizo_mqtt_contract::payload::HARDWARE_FEATURE),
        gauge: lists(PERIPHERALS_FEATURE)
            && lists(rhizo_mqtt_contract::payload::HARDWARE_FEATURE)
            && lists(rhizo_mqtt_contract::payload::GAUGE_FEATURE),
    }
}
