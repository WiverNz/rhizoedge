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
    /// Adding a Node, its guided setup, wiring, diagnostics and calibration
    /// (M13-057).
    AddNode,
    NodeSetup(String),
    Wiring(String),
    NodeDiagnostics(String),
    Calibration(String, String),
    /// A page a feature declares (MOD-15, [`crate::features`]): its key and
    /// the ids of its address.
    Feature(&'static str, Vec<String>),
}

/// Every page's address, in the order addresses are matched (MOD-15): a
/// specific address before a general one. `{}` is an id, a final `**` takes
/// whatever follows. A page is one row here; its link comes from the same row.
/// The sections of the devices menu, in menu order, with their title keys
/// (MOD-15): the sub-navigation is built from this, and each section's pages
/// name it in [`Route::menu`].
const BUILT_IN_SECTIONS: [(Route, &str); 7] = [
    (Route::Hub, "h_hub"),
    (Route::Nodes, "h_nodes"),
    (Route::Diagrams, "d_diagram"),
    (Route::Equipment, "o_equipment"),
    (Route::GrowLights, "g_lighting"),
    (Route::Catalog, "c_title"),
    (Route::Firmware, "firmware"),
];

/// The sections of the devices menu, in menu order: the built-in ones, with
/// the feature pages declared as sections after the grow lights, in the order
/// of [`crate::features::PAGES`].
pub fn device_sections() -> Vec<(Route, &'static str)> {
    let features = crate::features::PAGES
        .iter()
        .filter(|p| p.menu == Menu::Section)
        .map(|p| (p.route(&[]), p.label));
    let (before, after) = BUILT_IN_SECTIONS.split_at(5);
    before
        .iter()
        .cloned()
        .chain(features)
        .chain(after.iter().cloned())
        .collect()
}

/// An address pattern and the page it makes from the ids in it.
/// One page: its address pattern, the page it makes from the ids, and where
/// it sits in the menu (MOD-15). Address, link and menu place are one row.
type Page = (&'static str, fn(&[String]) -> Route, Menu);

/// Where a page sits in the menu.
#[derive(Clone, Debug, PartialEq)]
pub enum Menu {
    /// A top-level entry of its own.
    Top,
    /// Under a top-level entry (a plant under Plants).
    Under(Route),
    /// A section of the devices menu ([`DEVICE_SECTIONS`]).
    Section,
    /// A page below a devices section.
    Device(Route),
}

const PAGES: &[Page] = &[
    (
        "plants/species/{}",
        |i| Route::Species(i[0].clone()),
        Menu::Under(Route::Plants),
    ),
    (
        "plants/{}",
        |i| Route::Plant(i[0].clone()),
        Menu::Under(Route::Plants),
    ),
    ("plants", |_| Route::Plants, Menu::Top),
    ("plants/**", |_| Route::Plants, Menu::Top),
    ("settings", |_| Route::Settings, Menu::Top),
    ("notifications", |_| Route::Notifications, Menu::Top),
    ("activity", |_| Route::Activity, Menu::Top),
    ("new-plant", |_| Route::NewPlant, Menu::Under(Route::Plants)),
    ("hardware", |_| Route::Hub, Menu::Section),
    ("hardware/firmware", |_| Route::Firmware, Menu::Section),
    ("hardware/diagram", |_| Route::Diagrams, Menu::Section),
    ("hardware/equipment", |_| Route::Equipment, Menu::Section),
    ("hardware/lights", |_| Route::GrowLights, Menu::Section),
    (
        "hardware/lights/{}",
        |i| Route::GrowLight(i[0].clone()),
        Menu::Device(Route::GrowLights),
    ),
    (
        "hardware/cameras",
        |_| Route::Cameras,
        Menu::Device(Route::GrowLights),
    ),
    (
        "hardware/equipment/{}",
        |i| Route::EquipmentItem(i[0].clone()),
        Menu::Device(Route::Equipment),
    ),
    (
        "hardware/models/{}",
        |i| Route::Model(i[0].clone()),
        Menu::Device(Route::Catalog),
    ),
    (
        "hardware/nodes/{}/config",
        |i| Route::NodeConfig(i[0].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/add",
        |_| Route::AddNode,
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/nodes/{}/setup",
        |i| Route::NodeSetup(i[0].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/nodes/{}/wiring",
        |i| Route::Wiring(i[0].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/nodes/{}/diagnostics",
        |i| Route::NodeDiagnostics(i[0].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/nodes/{}/components/{}/calibration",
        |i| Route::Calibration(i[0].clone(), i[1].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/catalog/{}",
        |i| Route::Hardware(i[0].clone()),
        Menu::Device(Route::Catalog),
    ),
    ("hardware/catalog", |_| Route::Catalog, Menu::Section),
    ("hardware/catalog/**", |_| Route::Catalog, Menu::Section),
    (
        "hardware/nodes/{}/diagram",
        |i| Route::Diagram(i[0].clone()),
        Menu::Device(Route::Diagrams),
    ),
    (
        "hardware/nodes/{}",
        |i| Route::Node(i[0].clone()),
        Menu::Device(Route::Nodes),
    ),
    (
        "hardware/nodes/{}/components/{}",
        |i| Route::Component(i[0].clone(), i[1].clone()),
        Menu::Device(Route::Nodes),
    ),
    ("hardware/nodes", |_| Route::Nodes, Menu::Section),
    ("hardware/nodes/**", |_| Route::Nodes, Menu::Section),
    ("", |_| Route::Telemetry, Menu::Top),
];

impl Route {
    /// The page of an address. Ids are only those the Hub can have, so
    /// nothing else ends up in a request; an address no page owns is the
    /// telemetry page.
    pub fn parse(hash: &str) -> Self {
        let parts: Vec<&str> = hash.trim_start_matches(['#', '/']).split('/').collect();
        let id = |s: &str| {
            !s.is_empty()
                && s.len() <= 64
                && s.bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
        };
        // A feature's page first: each is one declaration (MOD-15).
        let features = crate::features::PAGES.iter().map(|p| {
            let make: Box<dyn Fn(&[String]) -> Self> =
                Box::new(move |ids: &[String]| Self::Feature(p.key, ids.to_vec()));
            (p.address, make)
        });
        let built_in = PAGES.iter().map(|(pattern, make, _)| {
            let make: Box<dyn Fn(&[String]) -> Self> = Box::new(*make);
            (*pattern, make)
        });
        features
            .chain(built_in)
            .find_map(|(pattern, make)| {
                let want: Vec<&str> = pattern.split('/').collect();
                let mut ids = Vec::new();
                if want.last() == Some(&"**") {
                    let fixed = &want[..want.len() - 1];
                    if parts.len() <= fixed.len() || parts[..fixed.len()] != *fixed {
                        return None;
                    }
                } else {
                    if want.len() != parts.len() {
                        return None;
                    }
                    for (w, p) in want.iter().zip(&parts) {
                        if *w == "{}" {
                            if !id(p) {
                                return None;
                            }
                            ids.push((*p).to_owned());
                        } else if w != p {
                            return None;
                        }
                    }
                }
                Some(make(&ids))
            })
            .unwrap_or(Self::Telemetry)
    }

    /// The ids a page carries, in the order of its address.
    fn ids(&self) -> Vec<String> {
        match self {
            Self::Plant(a)
            | Self::Hardware(a)
            | Self::Node(a)
            | Self::Diagram(a)
            | Self::EquipmentItem(a)
            | Self::Model(a)
            | Self::NodeConfig(a)
            | Self::Species(a)
            | Self::GrowLight(a)
            | Self::NodeSetup(a)
            | Self::Wiring(a)
            | Self::NodeDiagnostics(a) => vec![a.clone()],
            Self::Component(a, b) | Self::Calibration(a, b) => vec![a.clone(), b.clone()],
            Self::Feature(_, ids) => ids.clone(),
            _ => Vec::new(),
        }
    }

    /// The address of a page: the first row of [`PAGES`] that makes this
    /// page from its ids, with the ids in place.
    pub fn href(&self) -> String {
        let ids = self.ids();
        let pattern = match self {
            Self::Feature(key, _) => crate::features::page(key).map_or("", |p| p.address),
            _ => PAGES
                .iter()
                .find(|row| self.made_by(row))
                .map_or("", |(p, ..)| *p),
        };
        let mut out = String::from("#/");
        let mut next = ids.iter();
        for (i, part) in pattern.split('/').enumerate() {
            if i > 0 {
                out.push('/');
            }
            out.push_str(if part == "{}" {
                next.next().map_or("", String::as_str)
            } else {
                part
            });
        }
        out
    }

    /// Whether a row of [`PAGES`] makes this page from its ids (fallback
    /// rows ending in `**` make no link).
    fn made_by(&self, (pattern, make, _): &Page) -> bool {
        let ids = self.ids();
        !pattern.ends_with("**")
            && pattern.matches("{}").count() == ids.len()
            && make(&ids) == *self
    }

    /// The entry of the menu this page belongs to, and the entry below it for
    /// a page of the devices: from the page's own row of [`PAGES`].
    pub fn menu(&self) -> (Self, Option<Self>) {
        let place = match self {
            Self::Feature(key, _) => {
                crate::features::page(key).map_or(Menu::Top, |p| p.menu.clone())
            }
            _ => PAGES
                .iter()
                .find(|row| self.made_by(row))
                .map_or(Menu::Top, |(.., m)| m.clone()),
        };
        match place {
            Menu::Top => (self.clone(), None),
            Menu::Under(top) => (top, None),
            Menu::Section => (Self::Hub, Some(self.clone())),
            Menu::Device(section) => (Self::Hub, Some(section)),
        }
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

    /// MOD-15 baseline, written before routes became one table: every page,
    /// its address written out, and the fallbacks for addresses no page owns.
    /// A page declared as a devices section is one, and every section is
    /// declared by a page (what `menu` used to assert at run time).
    #[test]
    fn section_rows_are_the_device_sections() {
        let mut declared: Vec<Route> = PAGES
            .iter()
            .filter(|(p, _, m)| *m == Menu::Section && !p.ends_with("**"))
            .map(|(_, make, _)| make(&[]))
            .collect();
        declared.extend(
            crate::features::PAGES
                .iter()
                .filter(|p| p.menu == Menu::Section)
                .map(|p| p.route(&[])),
        );
        for (route, _) in device_sections() {
            assert!(declared.contains(&route), "{}", route.href());
        }
        assert_eq!(declared.len(), device_sections().len());
    }

    /// MOD-15 baseline, written before the menu moved into `PAGES`: every
    /// page's menu entry and devices section.
    #[test]
    fn every_page_keeps_its_menu_place() {
        let s = || "x".to_owned();
        let top = |r: Route| (r.clone(), None);
        let dev = |r: Route| (Route::Hub, Some(r));
        let cases = [
            (Route::Telemetry, top(Route::Telemetry)),
            (Route::Plants, top(Route::Plants)),
            (Route::Plant(s()), top(Route::Plants)),
            (Route::NewPlant, top(Route::Plants)),
            (Route::Species(s()), top(Route::Plants)),
            (Route::Activity, top(Route::Activity)),
            (Route::Notifications, top(Route::Notifications)),
            (Route::Settings, top(Route::Settings)),
            (Route::Hub, dev(Route::Hub)),
            (Route::Nodes, dev(Route::Nodes)),
            (Route::Firmware, dev(Route::Firmware)),
            (Route::Diagrams, dev(Route::Diagrams)),
            (Route::Catalog, dev(Route::Catalog)),
            (Route::Equipment, dev(Route::Equipment)),
            (Route::GrowLights, dev(Route::GrowLights)),
            (
                crate::features::rain::GAUGES.route(&[]),
                dev(crate::features::rain::GAUGES.route(&[])),
            ),
            (
                crate::features::energy::overview(),
                dev(crate::features::energy::overview()),
            ),
            (Route::Hardware(s()), dev(Route::Catalog)),
            (Route::Model(s()), dev(Route::Catalog)),
            (Route::Node(s()), dev(Route::Nodes)),
            (Route::Component(s(), s()), dev(Route::Nodes)),
            (Route::NodeConfig(s()), dev(Route::Nodes)),
            (Route::AddNode, dev(Route::Nodes)),
            (Route::NodeSetup(s()), dev(Route::Nodes)),
            (Route::Wiring(s()), dev(Route::Nodes)),
            (Route::NodeDiagnostics(s()), dev(Route::Nodes)),
            (Route::Calibration(s(), s()), dev(Route::Nodes)),
            (Route::EquipmentItem(s()), dev(Route::Equipment)),
            (Route::GrowLight(s()), dev(Route::GrowLights)),
            (Route::Cameras, dev(Route::GrowLights)),
            (Route::Diagram(s()), dev(Route::Diagrams)),
            (
                crate::features::energy::of_node(&s()),
                dev(crate::features::energy::overview()),
            ),
        ];
        assert_eq!(cases.len(), 32, "every page");
        for (route, want) in cases {
            assert_eq!(route.menu(), want, "{}", route.href());
        }
    }

    #[test]
    fn every_page_keeps_its_address() {
        let n = || "node-01".to_owned();
        let x = || "x-1".to_owned();
        let pages = [
            (Route::Telemetry, "#/"),
            (Route::Plants, "#/plants"),
            (Route::Plant(x()), "#/plants/x-1"),
            (Route::Hub, "#/hardware"),
            (Route::Nodes, "#/hardware/nodes"),
            (Route::Firmware, "#/hardware/firmware"),
            (Route::Catalog, "#/hardware/catalog"),
            (Route::Hardware(x()), "#/hardware/catalog/x-1"),
            (Route::Activity, "#/activity"),
            (Route::Notifications, "#/notifications"),
            (Route::NewPlant, "#/new-plant"),
            (Route::Settings, "#/settings"),
            (Route::Node(n()), "#/hardware/nodes/node-01"),
            (
                Route::Component(n(), x()),
                "#/hardware/nodes/node-01/components/x-1",
            ),
            (Route::Diagrams, "#/hardware/diagram"),
            (Route::Diagram(n()), "#/hardware/nodes/node-01/diagram"),
            (Route::Equipment, "#/hardware/equipment"),
            (Route::EquipmentItem(x()), "#/hardware/equipment/x-1"),
            (Route::Model(x()), "#/hardware/models/x-1"),
            (Route::NodeConfig(n()), "#/hardware/nodes/node-01/config"),
            (Route::Species(x()), "#/plants/species/x-1"),
            (Route::GrowLights, "#/hardware/lights"),
            (Route::GrowLight(x()), "#/hardware/lights/x-1"),
            (Route::Cameras, "#/hardware/cameras"),
            (crate::features::rain::GAUGES.route(&[]), "#/hardware/rain"),
            (crate::features::energy::overview(), "#/hardware/energy"),
            (
                crate::features::energy::of_node(&n()),
                "#/hardware/nodes/node-01/energy",
            ),
            (Route::AddNode, "#/hardware/add"),
            (Route::NodeSetup(n()), "#/hardware/nodes/node-01/setup"),
            (Route::Wiring(n()), "#/hardware/nodes/node-01/wiring"),
            (
                Route::NodeDiagnostics(n()),
                "#/hardware/nodes/node-01/diagnostics",
            ),
            (
                Route::Calibration(n(), x()),
                "#/hardware/nodes/node-01/components/x-1/calibration",
            ),
        ];
        for (route, href) in &pages {
            assert_eq!(route.href(), *href);
            assert_eq!(Route::parse(href), *route, "{href}");
        }
        for (hash, route) in [
            ("#/plants/", Route::Plants),
            ("#/plants/a/b", Route::Plants),
            ("#/hardware/catalog/", Route::Catalog),
            ("#/hardware/catalog/a/b", Route::Catalog),
            ("#/hardware/nodes/node-01/nonsense", Route::Nodes),
            ("#/hardware/lights/a/b", Route::Telemetry),
            ("#/nowhere", Route::Telemetry),
            ("", Route::Telemetry),
            ("#/plants/species/a%2f", Route::Plants),
        ] {
            assert_eq!(Route::parse(hash), route, "{hash}");
        }
    }

    /// Every section of the devices menu is its own entry there, every page
    /// below the devices names one of the sections, and no section is listed
    /// twice.
    #[test]
    fn device_sections_match_the_menu() {
        for (route, _) in device_sections() {
            assert_eq!(route.menu(), (Route::Hub, Some(route.clone())));
        }
        let n = || "node-01".to_owned();
        for page in [
            Route::Node(n()),
            Route::Component(n(), n()),
            Route::NodeConfig(n()),
            Route::AddNode,
            Route::NodeSetup(n()),
            Route::Wiring(n()),
            Route::NodeDiagnostics(n()),
            Route::Calibration(n(), n()),
            Route::Hardware(n()),
            Route::Model(n()),
            Route::EquipmentItem(n()),
            Route::GrowLight(n()),
            Route::Cameras,
            Route::Diagram(n()),
            crate::features::energy::of_node(&n()),
        ] {
            let (top, below) = page.menu();
            assert_eq!(top, Route::Hub);
            assert!(
                device_sections()
                    .iter()
                    .any(|(r, _)| Some(r) == below.as_ref()),
                "{page:?}"
            );
        }
        for (i, (a, _)) in device_sections().iter().enumerate() {
            assert!(device_sections()[i + 1..].iter().all(|(b, _)| a != b));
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

    /// MOD-15: a feature page is one declaration. Its address parses to it,
    /// its link is that address, its menu place is its own, and no feature
    /// address is also a built-in page's (feature pages are matched first).
    #[test]
    fn a_feature_page_is_one_declaration() {
        for p in crate::features::PAGES {
            let ids: Vec<&str> = (0..p.address.matches("{}").count())
                .map(|_| "node-01")
                .collect();
            let route = p.route(&ids);
            let href = route.href();
            assert_eq!(Route::parse(&href), route, "{}", p.key);
            assert_eq!(href, format!("#/{}", p.address.replace("{}", "node-01")));
            let (top, below) = route.menu();
            assert_eq!(top, Route::Hub, "{}: under the devices", p.key);
            assert!(below.is_some(), "{}", p.key);
            // No built-in page claims the address (other than a `**` fallback).
            let claimed = PAGES.iter().any(|(pattern, make, _)| {
                !pattern.ends_with("**")
                    && *pattern == p.address
                    && make(&ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>()) != route
            });
            assert!(!claimed, "{} shadows a built-in page", p.address);
            assert_eq!(
                crate::features::PAGES
                    .iter()
                    .filter(|q| q.key == p.key)
                    .count(),
                1,
                "{} declared twice",
                p.key
            );
        }
        // An unknown feature key links nowhere and renders the Hub page.
        assert!(crate::features::page("nope").is_none());
    }
}
