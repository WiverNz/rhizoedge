//! Hardware as the Hub describes it, and the rules that do not need a browser.
//!
//! Nothing here lists what a Node can have. Components, readings and actions
//! come from the Hub, and a kind or model this page has never heard of keeps
//! the name the Node gave it.
use crate::i18n::{coded, t};
use crate::measurements::bounded;
use serde::Deserialize;
use serde_json::{Value, json};

/// The page shown, kept in the address after `#`.
#[derive(Clone, Debug, PartialEq)]
pub enum Route {
    Telemetry,
    Plants,
    Plant(String),
    Hub,
    Nodes,
    Firmware,
    /// All hardware that Rhizo Edge knows, and one entry of it.
    Catalog,
    Hardware(String),
    Activity,
    Notifications,
    /// The plant catalog, to add a plant from.
    NewPlant,
    Settings,
    Node(String),
    Component(String, String),
    /// Every Node with its Components, and the diagram of one Node.
    Diagrams,
    Diagram(String),
    /// Hardware registered by hand, one piece, or a new one.
    Equipment,
    EquipmentItem(String),
    /// The owner's own hardware model, or a new one.
    Model(String),
    /// The Component setup of a Node.
    NodeConfig(String),
    /// One of the owner's own species.
    Species(String),
    /// Every grow light, and one of them (PRD 170).
    GrowLights,
    GrowLight(String),
    /// Plant cameras and photo settings (PRD 180).
    Cameras,
    /// Rain gauges (PRD 190).
    Rain,
    /// Energy and autonomy of every Node, and of one (PRD 210).
    Energy,
    NodeEnergy(String),
    /// Adding a Node, its guided setup, wiring, diagnostics and calibration
    /// (M13-057).
    AddNode,
    NodeSetup(String),
    Wiring(String),
    NodeDiagnostics(String),
    Calibration(String, String),
}

impl Route {
    pub fn parse(hash: &str) -> Self {
        let parts: Vec<_> = hash.trim_start_matches(['#', '/']).split('/').collect();
        // Only ids the Hub can have, so nothing else ends up in a request.
        let id = |s: &str| {
            (!s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)))
            .then(|| s.to_owned())
        };
        match parts[..] {
            ["plants", "species", species] if id(species).is_some() => {
                Self::Species(species.into())
            }
            ["plants", plant] if id(plant).is_some() => Self::Plant(plant.into()),
            ["plants", ..] => Self::Plants,
            ["settings"] => Self::Settings,
            ["notifications"] => Self::Notifications,
            ["activity"] => Self::Activity,
            ["new-plant"] => Self::NewPlant,
            ["hardware"] => Self::Hub,
            ["hardware", "firmware"] => Self::Firmware,
            ["hardware", "diagram"] => Self::Diagrams,
            ["hardware", "equipment"] => Self::Equipment,
            ["hardware", "lights"] => Self::GrowLights,
            ["hardware", "lights", lamp] if id(lamp).is_some() => Self::GrowLight(lamp.into()),
            ["hardware", "cameras"] => Self::Cameras,
            ["hardware", "rain"] => Self::Rain,
            ["hardware", "energy"] => Self::Energy,
            ["hardware", "nodes", node, "energy"] if id(node).is_some() => {
                Self::NodeEnergy(node.into())
            }
            ["hardware", "equipment", item] if id(item).is_some() => {
                Self::EquipmentItem(item.into())
            }
            ["hardware", "models", model] if id(model).is_some() => Self::Model(model.into()),
            ["hardware", "nodes", node, "config"] if id(node).is_some() => {
                Self::NodeConfig(node.into())
            }
            ["hardware", "add"] => Self::AddNode,
            ["hardware", "nodes", node, "setup"] if id(node).is_some() => {
                Self::NodeSetup(node.into())
            }
            ["hardware", "nodes", node, "wiring"] if id(node).is_some() => {
                Self::Wiring(node.into())
            }
            ["hardware", "nodes", node, "diagnostics"] if id(node).is_some() => {
                Self::NodeDiagnostics(node.into())
            }
            ["hardware", "nodes", node, "components", part, "calibration"]
                if id(node).is_some() && id(part).is_some() =>
            {
                Self::Calibration(node.into(), part.into())
            }
            ["hardware", "catalog", entry] if id(entry).is_some() => Self::Hardware(entry.into()),
            ["hardware", "catalog", ..] => Self::Catalog,
            ["hardware", "nodes", node, "diagram"] if id(node).is_some() => {
                Self::Diagram(node.into())
            }
            ["hardware", "nodes", node] if id(node).is_some() => Self::Node(node.into()),
            ["hardware", "nodes", node, "components", part]
                if id(node).is_some() && id(part).is_some() =>
            {
                Self::Component(node.into(), part.into())
            }
            ["hardware", "nodes", ..] => Self::Nodes,
            _ => Self::Telemetry,
        }
    }

    pub fn href(&self) -> String {
        match self {
            Self::Telemetry => "#/".into(),
            Self::Plants => "#/plants".into(),
            Self::Plant(plant) => format!("#/plants/{plant}"),
            Self::Settings => "#/settings".into(),
            Self::Notifications => "#/notifications".into(),
            Self::Activity => "#/activity".into(),
            Self::NewPlant => "#/new-plant".into(),
            Self::Catalog => "#/hardware/catalog".into(),
            Self::Hardware(id) => format!("#/hardware/catalog/{id}"),
            Self::Hub => "#/hardware".into(),
            Self::Nodes => "#/hardware/nodes".into(),
            Self::Firmware => "#/hardware/firmware".into(),
            Self::Diagrams => "#/hardware/diagram".into(),
            Self::Diagram(node) => format!("#/hardware/nodes/{node}/diagram"),
            Self::Equipment => "#/hardware/equipment".into(),
            Self::GrowLights => "#/hardware/lights".into(),
            Self::GrowLight(id) => format!("#/hardware/lights/{id}"),
            Self::Cameras => "#/hardware/cameras".into(),
            Self::Rain => "#/hardware/rain".into(),
            Self::Energy => "#/hardware/energy".into(),
            Self::NodeEnergy(node) => format!("#/hardware/nodes/{node}/energy"),
            Self::EquipmentItem(id) => format!("#/hardware/equipment/{id}"),
            Self::Model(id) => format!("#/hardware/models/{id}"),
            Self::NodeConfig(node) => format!("#/hardware/nodes/{node}/config"),
            Self::Species(id) => format!("#/plants/species/{id}"),
            Self::Node(node) => format!("#/hardware/nodes/{node}"),
            Self::Component(node, part) => format!("#/hardware/nodes/{node}/components/{part}"),
            Self::AddNode => "#/hardware/add".into(),
            Self::NodeSetup(node) => format!("#/hardware/nodes/{node}/setup"),
            Self::Wiring(node) => format!("#/hardware/nodes/{node}/wiring"),
            Self::NodeDiagnostics(node) => format!("#/hardware/nodes/{node}/diagnostics"),
            Self::Calibration(node, part) => {
                format!("#/hardware/nodes/{node}/components/{part}/calibration")
            }
        }
    }

    /// The entry of the menu this page belongs to, and the entry below it for
    /// a page of the devices.
    pub fn menu(&self) -> (Self, Option<Self>) {
        let below = match self {
            Self::Plant(_) | Self::NewPlant | Self::Species(_) => return (Self::Plants, None),
            Self::Telemetry
            | Self::Plants
            | Self::Activity
            | Self::Notifications
            | Self::Settings => {
                return (self.clone(), None);
            }
            Self::Hardware(_) | Self::Model(_) => Self::Catalog,
            Self::Node(_)
            | Self::Component(..)
            | Self::NodeConfig(_)
            | Self::AddNode
            | Self::NodeSetup(_)
            | Self::Wiring(_)
            | Self::NodeDiagnostics(_)
            | Self::Calibration(..) => Self::Nodes,
            Self::EquipmentItem(_) => Self::Equipment,
            Self::GrowLight(_) | Self::Cameras => Self::GrowLights,
            Self::Diagram(_) => Self::Diagrams,
            Self::NodeEnergy(_) => Self::Energy,
            Self::Hub
            | Self::Nodes
            | Self::Firmware
            | Self::Diagrams
            | Self::Catalog
            | Self::Equipment
            | Self::GrowLights
            | Self::Rain
            | Self::Energy => self.clone(),
        };
        (Self::Hub, Some(below))
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct HubStatus {
    pub as_of: String,
    pub hub: HubInfo,
    pub state: String,
    pub uptime_seconds: i64,
    pub mqtt: Mqtt,
    pub database: Database,
    pub disk: Disk,
    pub nodes: Counts,
    pub problems: Vec<Problem>,
    pub problem_count: usize,
    pub firmware_updates: Option<u64>,
    /// Absent from an older Hub.
    #[serde(default)]
    pub build: Option<Build>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Build {
    pub version: String,
    pub debug: bool,
    pub protocol_version: i64,
    pub platform: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct HubInfo {
    pub hub_id: String,
    pub name: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Mqtt {
    pub connected: bool,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Database {
    pub used_bytes: f64,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Disk {
    pub free_bytes: Option<f64>,
    pub total_bytes: Option<f64>,
    pub ok: bool,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct Counts {
    pub total: u64,
    pub online: u64,
    pub offline: u64,
    pub sleeping: u64,
    pub faulted: u64,
    pub sensors: u64,
    pub actuators: u64,
    pub displays: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Problem {
    pub code: String,
    pub severity: String,
    pub component_id: Option<String>,
    /// Only in the list of the whole Hub.
    pub node_id: Option<String>,
    pub node_name: Option<String>,
    pub component_name: Option<String>,
}

impl Problem {
    pub fn error(&self) -> bool {
        self.severity == "error"
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct NodePage {
    pub as_of: String,
    pub nodes: Vec<NodeInfo>,
    pub total: usize,
    pub counts: Counts,
    pub boards: Vec<BoardName>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct BoardName {
    pub id: String,
    pub name: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct NodeInfo {
    /// In the answer for one Node.
    pub as_of: Option<String>,
    pub node_id: String,
    pub name: Option<String>,
    pub state: String,
    pub faulted: bool,
    pub problems: Vec<Problem>,
    pub last_seen_at: Option<String>,
    pub reported_at: Option<String>,
    pub expected_wake_at: Option<String>,
    pub manifest: bool,
    /// Marked by the owner to take experimental firmware.
    #[serde(default)]
    pub experimental: bool,
    pub board: Option<Board>,
    pub firmware: Firmware,
    pub uptime_ms: Option<i64>,
    pub free_heap_bytes: Option<f64>,
    pub rssi_dbm: Option<i64>,
    pub boot_generation: Option<i64>,
    pub power_mode: String,
    pub wake_interval_seconds: Option<u32>,
    pub wake_reason: Option<String>,
    pub battery_mv: Option<f64>,
    pub telemetry_interval_seconds: i64,
    pub config: Config,
    pub limits: Option<Limits>,
    pub water_usage: Option<WaterUsage>,
    pub sleep_limits: Option<SleepLimits>,
    pub memory: Option<Memory>,
    pub actions: Vec<Action>,
    pub components: Vec<Part>,
    /// In the answer for one Node, if the Hub ever got a drawing.
    #[serde(default)]
    pub wiring: Option<crate::topology::Wiring>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Board {
    pub id: String,
    pub name: Option<String>,
    pub revision: Option<String>,
    pub chip: String,
    /// The same board in Bench Wiring.
    #[serde(default)]
    pub bench_type: Option<String>,
    pub chip_revision: Option<String>,
    pub flash_bytes: Option<f64>,
    pub heap_bytes: Option<f64>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Firmware {
    pub version: Option<String>,
    pub protocol_version: Option<i64>,
    pub slots: Option<String>,
    pub active_slot: Option<String>,
    /// Absent for a firmware that cannot name them.
    #[serde(default)]
    pub slot_list: Option<Vec<Slot>>,
    /// The newest update or rollback the Node reports.
    #[serde(default)]
    pub update: Option<serde_json::Value>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Slot {
    pub slot: String,
    pub size_bytes: f64,
    pub has_image: bool,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Memory {
    pub min_free_heap_bytes: Option<f64>,
    pub min_free_stack_bytes: Option<f64>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct SleepLimits {
    pub max_sleep_seconds: i64,
    pub min_awake_seconds_per_day: i64,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Config {
    pub desired_version: i64,
    pub applied_version: Option<i64>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Limits {
    pub max_run_seconds: f64,
    pub max_ml_per_run: f64,
    pub max_daily_ml: f64,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct WaterUsage {
    pub delivered_24h_ml: f64,
    pub remaining_ml: f64,
    pub pump_rate_ml_per_min: Option<[u16; 2]>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Action {
    pub action: String,
    pub available: bool,
    pub reason: Option<String>,
}

/// One Component.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Part {
    pub id: String,
    pub name: Option<String>,
    pub class: String,
    pub kinds: Vec<String>,
    pub point: Option<String>,
    /// The same model in Bench Wiring.
    #[serde(default)]
    pub bench_type: Option<String>,
    pub model: Option<String>,
    pub product: Option<String>,
    pub in_catalog: bool,
    pub bus: Option<String>,
    pub state: String,
    pub last_state: String,
    pub evidence: String,
    pub calibrated: Option<bool>,
    pub errors: u64,
    /// A switch the Node turns on only while the actuator runs (M11-019).
    #[serde(default)]
    pub supply_switch: Option<String>,
    #[serde(default)]
    pub supply_switch_product: Option<String>,
    pub actions: Vec<Action>,
    #[serde(default)]
    pub plants: Vec<Plant>,
    /// False while the owner has taken it out of service (M13-032).
    #[serde(default = "in_service")]
    pub in_service: bool,
    /// The three below are only in the answer for one Node.
    #[serde(default)]
    pub latest: Vec<Latest>,
    pub run: Option<Run>,
    #[serde(default)]
    pub blocked: Vec<Block>,
}
fn in_service() -> bool {
    true
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Plant {
    pub plant_id: String,
    pub name: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Latest {
    pub kind: String,
    pub unit: String,
    pub quality: String,
    pub value: Option<Value>,
    pub received_at: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Run {
    pub active: Option<bool>,
    pub faulted: Option<bool>,
    pub last_run_ms: Option<i64>,
    pub delivered_today_ml: Option<f64>,
    pub received_at: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Block {
    pub code: String,
    pub plant_id: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Commands {
    pub commands: Vec<Command>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Command {
    pub id: String,
    pub kind: String,
    pub mode: String,
    pub plant_id: Option<String>,
    pub state: String,
    pub requested_ml: Option<f64>,
    pub delivered_ml: Option<f64>,
    pub reason: Option<String>,
    pub issued_at: Option<String>,
    pub issued_at_ms: i64,
    pub settled_at: Option<String>,
}

/// The name a person gave, or the id.
pub fn label(name: Option<&str>, id: &str) -> String {
    bounded(name.filter(|n| !n.is_empty()).unwrap_or(id))
}

impl NodeInfo {
    pub fn title(&self) -> String {
        label(self.name.as_deref(), &self.node_id)
    }
    pub fn part(&self, id: &str) -> Option<&Part> {
        self.components.iter().find(|c| c.id == id)
    }
    pub fn board_label(&self) -> String {
        self.board.as_ref().map_or_else(
            || t("h_not_reported").into(),
            |b| b.name.as_deref().map_or_else(|| bounded(&b.id), bounded),
        )
    }
    pub fn has_pump(&self) -> bool {
        self.components.iter().any(Part::pump)
    }
    /// Seconds between wakes, 0 when always on.
    pub fn sleep_seconds(&self) -> u32 {
        if self.power_mode == "battery" {
            self.wake_interval_seconds.unwrap_or(0)
        } else {
            0
        }
    }
}

impl Part {
    pub fn title(&self) -> String {
        label(self.name.as_deref(), &self.id)
    }
    pub fn pump(&self) -> bool {
        self.class == "actuator" && self.kinds.iter().any(|k| k == "irrigation_pump")
    }
    /// What it is: the product, the model the Node named, or its kinds.
    pub fn hardware(&self) -> String {
        match (&self.product, &self.model) {
            (Some(name), _) => bounded(name),
            (None, Some(model)) => format!("{} · {}", bounded(model), t("h_not_in_catalog")),
            _ => t("h_not_reported").into(),
        }
    }
    /// How the actuator gets its power, as the Node declares it.
    pub fn supply(&self) -> Option<String> {
        if self.class != "actuator" {
            return None;
        }
        Some(match (&self.supply_switch_product, &self.supply_switch) {
            (Some(name), _) => format!("{} · {}", t("h_supply_switched"), bounded(name)),
            (None, Some(model)) => format!("{} · {}", t("h_supply_switched"), bounded(model)),
            _ => t("h_supply_direct").into(),
        })
    }
    pub fn kind_names(&self) -> String {
        self.kinds
            .iter()
            .map(|k| kind_name(k))
            .collect::<Vec<_>>()
            .join(", ")
    }
    pub fn can(&self, name: &str) -> bool {
        can(&self.actions, name)
    }
}

pub fn can(actions: &[Action], name: &str) -> bool {
    actions.iter().any(|a| a.action == name && a.available)
}

/// A measured quantity or an actuator kind.
pub fn kind_name(kind: &str) -> String {
    let title = crate::model::quantity_title(kind);
    if title == bounded(kind) {
        coded("h_k", kind)
    } else {
        title
    }
}

/// Badge class for the state of a Node.
pub fn node_tone(state: &str) -> &'static str {
    match state {
        "online" => "good",
        "sleeping" => "sleeping",
        "offline" => "bad",
        _ => "unknown",
    }
}

/// Badge class for the state of a Component. Only a Component that answers is
/// green. One that cannot be checked asks for a look and is not grey.
pub fn part_tone(state: &str) -> &'static str {
    match state {
        "working" => "good",
        "fault" | "not_responding" => "bad",
        "waiting" => "late",
        "not_verifiable" => "check",
        _ => "unknown",
    }
}

pub fn command_tone(state: &str) -> &'static str {
    match state {
        "completed" => "good",
        "rejected" | "failed" | "interrupted" => "bad",
        "expired" => "late",
        _ => "unknown",
    }
}

/// Whether a command can still change.
pub fn open(state: &str) -> bool {
    matches!(state, "queued" | "pending" | "sent" | "executing")
}

pub fn reading(row: &Latest) -> String {
    match &row.value {
        None => "-".into(),
        Some(Value::Bool(true)) => t("yes").into(),
        Some(Value::Bool(false)) => t("no").into(),
        Some(Value::Number(n)) => format!(
            "{} {}",
            crate::model::rounded(&row.kind, n.as_f64().unwrap_or(f64::NAN)),
            crate::measurements::unit_label(&row.unit)
        ),
        Some(other) => bounded(&other.to_string()),
    }
}

pub fn bytes(n: f64) -> String {
    let (n, unit) = match n {
        n if n >= 1e9 => (n / 1e9, "GB"),
        n if n >= 1e6 => (n / 1e6, "MB"),
        n => (n / 1e3, "kB"),
    };
    format!("{} {unit}", crate::i18n::decimal(format!("{n:.1}")))
}

/// A dose typed by a person, within what the Node takes in one run.
pub fn dose(text: &str, most: f64) -> Option<f64> {
    let ml: f64 = text.trim().replace(',', ".").parse().ok()?;
    (ml.is_finite() && ml > 0. && ml <= most).then_some(ml)
}

/// Seconds the contract accepts between two reports.
pub fn interval(text: &str) -> Option<u32> {
    text.trim().parse().ok().filter(|s| (10..=3600).contains(s))
}

pub fn power_body(seconds: u32) -> Value {
    if seconds == 0 {
        json!({"mode": "always_on"})
    } else {
        json!({"mode": "battery", "wake_interval_seconds": seconds})
    }
}

/// Filters of the Node list.
#[derive(Clone, Default, PartialEq)]
pub struct Filter {
    pub text: String,
    pub state: String,
    pub board: String,
    pub sort: String,
    pub offset: usize,
}

pub const PAGE: usize = 50;

impl Filter {
    /// `encode` is the browser's, so any name can be searched.
    pub fn query(&self, encode: impl Fn(&str) -> String) -> String {
        format!(
            "/hardware/nodes?q={}&state={}&board={}&sort={}&offset={}&limit={PAGE}",
            encode(&self.text),
            encode(&self.state),
            encode(&self.board),
            encode(&self.sort),
            self.offset
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_round_trip_and_nonsense_goes_nowhere() {
        for route in [
            Route::Telemetry,
            Route::Plants,
            Route::Plant("plant-1a2b".into()),
            Route::Settings,
            Route::Hub,
            Route::Nodes,
            Route::Firmware,
            Route::Catalog,
            Route::Hardware("tr9cb3000".into()),
            Route::Activity,
            Route::NewPlant,
            Route::Node("node-01".into()),
            Route::Component("node-01".into(), "soil-1".into()),
            Route::Diagrams,
            Route::Diagram("node-01".into()),
        ] {
            assert_eq!(Route::parse(&route.href()), route);
        }
        assert_eq!(Route::parse(""), Route::Telemetry);
        for bad in ["a?b", "a%2f", "", "é"] {
            assert_eq!(
                Route::parse(&format!("#/hardware/nodes/{bad}")),
                Route::Nodes
            );
        }
    }

    #[test]
    fn every_page_has_its_place_in_the_menu() {
        let node = || "node-01".to_owned();
        for (page, below) in [
            (Route::Hub, Route::Hub),
            (Route::Component(node(), node()), Route::Nodes),
            (Route::Diagram(node()), Route::Diagrams),
            (Route::Hardware(node()), Route::Catalog),
        ] {
            assert_eq!(page.menu(), (Route::Hub, Some(below)));
        }
        assert_eq!(Route::Plant(node()).menu(), (Route::Plants, None));
        assert_eq!(Route::Telemetry.menu(), (Route::Telemetry, None));
    }

    fn part(state: &str) -> Part {
        serde_json::from_value(json!({
            "id": "x-0", "name": null, "class": "sensor", "kinds": ["co2"], "point": "air",
            "model": "scd99", "product": null, "in_catalog": false, "bus": "i2c",
            "state": state, "last_state": state, "evidence": "configured",
            "calibrated": null, "errors": 0,
            "actions": [{"action": "tare", "available": false, "reason": "not_supported"}]
        }))
        .unwrap()
    }

    #[test]
    fn an_unknown_component_keeps_its_own_words_and_gets_no_control() {
        let part = part("not_verifiable");
        assert_eq!(part.title(), "x-0");
        assert_eq!(part.kind_names(), "co2");
        assert!(part.hardware().starts_with("scd99"));
        assert!(!part.can("tare") && !part.can("water"));
        assert_eq!(coded("h_part", "brand_new"), "brand_new");
    }

    #[test]
    fn only_a_component_that_answers_is_green() {
        for state in [
            "fault",
            "not_responding",
            "waiting",
            "not_verifiable",
            "unknown",
            "new",
        ] {
            assert_ne!(part_tone(state), "good", "{state}");
        }
        assert_eq!(part_tone("working"), "good");
    }

    #[test]
    fn inputs_are_bounded() {
        assert_eq!(dose("12,5", 80.), Some(12.5));
        for bad in ["", "0", "-1", "81", "NaN", "inf", "x"] {
            assert_eq!(dose(bad, 80.), None, "{bad}");
        }
        assert_eq!(interval("10"), Some(10));
        for bad in ["9", "3601", "1.5", ""] {
            assert_eq!(interval(bad), None, "{bad}");
        }
    }

    /// Every code the Hub can send has words in every language.
    #[test]
    fn every_code_of_the_hub_is_translated() {
        let source = include_str!("../../../crates/hub/src/api/hardware.rs");
        let source = source.split("#[cfg(test)]").next().unwrap();
        let mut found = 0;
        for (prefix, marker) in [
            ("h_p", "report(\""),
            ("h_a", "action(\""),
            ("h_why", "Some(\""),
        ] {
            for piece in source.split(marker).skip(1) {
                let code = piece.split('"').next().unwrap();
                let reason = code.contains('_');
                if prefix == "h_why" && !reason {
                    continue;
                }
                assert_ne!(coded(prefix, code), code, "{prefix}_{code}");
                found += 1;
            }
        }
        assert!(found > 20, "{found}");
    }
}
