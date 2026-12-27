//! The Component setup of a Node: what the owner wants, what the Node
//! confirmed, and what is there (PRD 132, M13-032).
//!
//! - **Desired**: the list the owner edits. Stored on the Hub, sent nowhere
//!   by itself.
//! - **Applied**: the last list a Node confirmed by reporting the
//!   `config_version` that carried it. Nothing counts as applied before that.
//! - **Observed**: the manifest the Node reports now, with the Hub's own
//!   out-of-service marks.
//!
//! Only monitoring-only peripherals travel over MQTT, and only to a Node that
//! lists `config.peripherals` (`PeripheralConfig`). Taking a sensor out of
//! service is a mark on the Hub. Everything else needs USB provisioning or
//! new firmware, and the plan says so; no path here drives a GPIO, and the
//! limits compiled into the Node stay where they are.
#![allow(missing_docs)]
use super::{
    ApiState, catalog, hardware,
    support::{error, error_with, storage_error, timestamp},
};
use crate::control::config;
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_board_resources::{Unit, boards, models};
use rhizo_mqtt_contract::payload::{PERIPHERALS_FEATURE, PeripheralConfig};
use rhizo_storage::HubDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_COMPONENTS: usize = 32;
/// How long a Node may take to confirm before the plan says so.
const CONFIRM_MS: i64 = 10 * 60_000;
/// What `node.config` may change of a driver-level model, from the shared
/// model table (MOD-07): `Local` for a model the table does not list.
fn remote_class(key: &str) -> models::Remote {
    models::spec(key).map_or(models::Remote::Local, |s| s.remote)
}

/// Whether a driver-level model is a battery fuel gauge, sent to a Node that
/// also lists `config.gauge` (ADR-036). The list is the shared gauge table, so
/// a new family needs no edit here and a new module on a known chip none at all.
fn is_gauge(key: &str) -> bool {
    rhizo_board_resources::gauges::gauge(key).is_some()
}

/// The battery a gauge watches, sent to its Node as BQ27441 parameters; a
/// gauge without parameters (MAX17043, DFR0528) takes only `low_power`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaugeWanted {
    /// Battery profile, a catalog part key (`laskakit-lipol-6060100-5000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<String>,
    /// The owner's capacity, mAh, over the profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_mah: Option<f64>,
    /// The charge current the module is set to, mA (Babysitter S2), for the
    /// Taper Rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_ma: Option<f64>,
    /// Sleep between readings where the gauge can (MAX17043).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power: Option<bool>,
}

/// The module facts of a catalog model (its `gauge` block).
fn module_facts(model: &str) -> Option<rhizo_domain::battery::ModuleFacts> {
    let (_, e) = catalog::known(model)?;
    serde_json::from_value(e.get("gauge")?.clone()).ok()
}

/// A battery profile of the catalog.
pub(crate) fn battery_profile(id: &str) -> Option<rhizo_domain::battery::BatteryProfile> {
    let (_, e) = catalog::known(id)?;
    let mut p: rhizo_domain::battery::BatteryProfile =
        serde_json::from_value(e.get("battery")?.clone()).ok()?;
    p.id = id.to_owned();
    p.name = e["name"].as_str().unwrap_or(id).to_owned();
    Some(p)
}

/// The `battery_gauge` block for a gauge Component, from its module and its
/// battery. `None` when the model is no gauge.
fn gauge_block(w: &Wanted, key: &str) -> Option<rhizo_mqtt_contract::payload::GaugeConfig> {
    let mut facts = module_facts(&w.model).or_else(|| module_facts(key))?;
    facts.gauge = key.to_owned();
    let g = w.gauge.clone().unwrap_or_default();
    let battery = g.battery.as_deref().and_then(battery_profile);
    let mut block = rhizo_domain::battery::gauge_parameters(
        &facts,
        battery.as_ref(),
        g.capacity_mah,
        g.charge_ma,
        g.low_power.unwrap_or(false),
    )?;
    if let Some(a) = w.address.and_then(|a| u8::try_from(a).ok()) {
        block.address = a;
    }
    Some(block)
}

/// Converter settings of a NAU7802 scale, sent to its Node with the plan.
/// Absent fields keep what the Node has. The scale's role and calibration
/// are the Hub's own (`/scales`), never sent; `load_cell` and `bridge_ohm`
/// only feed the excitation check before anything is sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleWanted {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ldo_mv: Option<u16>,
    /// The load cell on this channel, a catalog key, for the excitation check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_cell: Option<String>,
    /// The bridge's input resistance (E+ to E-) measured on the bench, ohms,
    /// for a cell whose datasheet gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_ohm: Option<f64>,
}

/// One Component as the owner wants it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    pub id: String,
    pub model: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<u16>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
    /// The light channel of a DFR0457, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// `pump_switch` for a DFR0457 in the pump supply, `tank_high` for a
    /// full-tank contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// A NAU7802's converter settings; `channel` 2 is its channel B.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleWanted>,
    /// A fuel gauge's battery (ADR-036).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge: Option<GaugeWanted>,
    #[serde(default = "yes")]
    pub enabled: bool,
}
const fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub components: Vec<Wanted>,
}

/// What is known of a model, from the built-in catalog or the owner's models.
#[derive(Clone, Debug, Default)]
struct Model {
    known: bool,
    class: String,
    bus: Option<String>,
    driver: bool,
    bench_type: Option<String>,
    /// The built-in model it stands for.
    key: String,
}

async fn model(db: &HubDb, id: &str) -> Result<Model, sqlx::Error> {
    // A commercial module on a known chip (DFR0563 on the MAX17043) stands
    // for that chip's driver: `driver_model` in its catalog entry.
    let from = |key: &str, e: &Value| Model {
        key: e["driver_model"].as_str().unwrap_or(key).to_owned(),
        known: true,
        class: e["class"].as_str().unwrap_or("part").to_owned(),
        bus: e["bus"].as_str().map(str::to_owned),
        driver: e["driver"].is_string()
            && e["support"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "implemented")),
        bench_type: e["bench_type"].as_str().map(str::to_owned),
    };
    if let Some((_, e)) = catalog::known(id) {
        return Ok(from(id, e));
    }
    let row: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT driver_model, interfaces_json FROM hardware_models WHERE model_id=? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db.pool())
    .await?;
    Ok(match row {
        None => Model::default(),
        Some((Some(driver), _)) if catalog::known(&driver).is_some() => {
            let (_, e) = catalog::known(&driver).unwrap_or(("", &Value::Null));
            from(&driver, e)
        }
        Some((_, interfaces)) => Model {
            known: true,
            class: "part".into(),
            bus: serde_json::from_str::<Vec<String>>(&interfaces)
                .ok()
                .and_then(|i| i.into_iter().next()),
            key: id.to_owned(),
            ..Model::default()
        },
    })
}

/// The built-in model a model stands for: itself, or the driver an own model
/// links to.
pub(super) async fn model_key(db: &HubDb, id: &str) -> Result<String, sqlx::Error> {
    Ok(model(db, id).await?.key)
}

/// The resolved driver-level key of every Component of a plan, by id, for
/// [`key`]: resolved once, used by every driver-specific decision.
async fn keys_of(db: &HubDb, plan: &Plan) -> Result<Vec<(String, String)>, sqlx::Error> {
    let mut keys = Vec::with_capacity(plan.components.len());
    for w in &plan.components {
        keys.push((w.id.clone(), model(db, &w.model).await?.key));
    }
    Ok(keys)
}

/// The wanted plan of a Node: stored, or what is there now.
pub(super) async fn desired(
    state: &ApiState,
    node_id: &str,
    node: &Value,
) -> Result<Plan, sqlx::Error> {
    Ok(stored(&state.db, node_id)
        .await?
        .map_or_else(|| observed_plan(node), |s| s.desired))
}

/// The I2C addresses a model may have, and the one it has when none is given,
/// from the table the firmware and the simulator share.
fn i2c_addresses(model: &str) -> Option<(&'static [u8], u8)> {
    match models::spec(model)?.need {
        models::Need::I2c { allowed, default } => Some((allowed, default)),
        _ => None,
    }
}

/// How many of a model one Node can have.
fn limit(model: &str) -> Option<usize> {
    models::spec(model)?.max_per_node.map(usize::from)
}

/// The board table a Node runs, by the board it reports.
pub(super) fn board_table(node: &Value) -> Option<&'static boards::Board> {
    node["board"]["id"].as_str().and_then(boards::by_id)
}

/// The driver-level model a wanted Component stands for, from the keys
/// [`model`] resolved per Component id: an owner's model linked to a built-in
/// driver gets every check that driver needs (MOD-02). Without a resolved key
/// the model id itself.
fn key<'a>(keys: &'a [(String, String)], w: &'a Wanted) -> &'a str {
    keys.iter()
        .find(|(id, _)| *id == w.id)
        .map_or(w.model.as_str(), |(_, k)| k.as_str())
}

/// The shared check of a plan against a board, as the Node checks it at boot.
pub(super) fn resource_check(
    board: &boards::Board,
    plan: &Plan,
    keys: &[(String, String)],
    fill: bool,
) -> models::Checked {
    let uses: Vec<models::Use<'_>> = plan
        .components
        .iter()
        .filter(|w| models::spec(key(keys, w)).is_some())
        // A NAU7802's channel B is the same chip at the same address.
        .filter(|w| !(key(keys, w) == "nau7802" && w.channel == Some(2)))
        .map(|w| models::Use {
            id: &w.id,
            model: key(keys, w),
            address: w.address.and_then(|a| u8::try_from(a).ok()),
            channel: w.channel,
            role: w.role.as_deref(),
        })
        .collect();
    models::check(board.resources, &uses, fill)
}

/// Where each wanted Component goes on the board: its group, pins and the
/// address it ends up with. Empty without a board table.
pub(super) async fn placements(
    db: &HubDb,
    plan: &Plan,
    node: &Value,
) -> Result<Vec<Value>, sqlx::Error> {
    let Some(table) = board_table(node) else {
        return Ok(Vec::new());
    };
    let keys = keys_of(db, plan).await?;
    let checked = resource_check(table, plan, &keys, false);
    Ok(checked
        .placements
        .iter()
        .map(|p| {
            json!({
                "component_id": p.id, "group": p.group, "address": p.address, "channel": p.channel,
                "pins": p.group.map(|g| group_pins(table, g)).unwrap_or_default(),
            })
        })
        .collect())
}

/// The pins a placed Component gets, with what each does and what to know.
pub(super) fn group_pins(board: &boards::Board, group: &str) -> Vec<Value> {
    let Some(g) = board
        .resources
        .always
        .iter()
        .chain(board.resources.optional)
        .find(|g| g.name == group)
    else {
        return Vec::new();
    };
    let roles = boards::roles(group);
    g.units
        .iter()
        .filter_map(|u| match u {
            Unit::Pin(p) => Some(*p),
            _ => None,
        })
        .enumerate()
        .map(|(i, pin)| {
            let notes: Vec<&str> = rhizo_board_resources::pins::notes(board.chip, pin)
                .into_iter()
                .map(rhizo_board_resources::pins::PinNote::code)
                .collect();
            json!({"pin": pin, "role": roles.get(i), "notes": notes})
        })
        .collect()
}

fn issue(severity: &str, code: &str, component: Option<&str>, detail: Value) -> Value {
    json!({"severity": severity, "code": code, "component_id": component, "detail": detail})
}

/// Checks a plan against the board, the drivers, addresses, pins and limits.
async fn check(db: &HubDb, plan: &Plan, node: &Value) -> Result<Vec<Value>, sqlx::Error> {
    let mut issues = Vec::new();
    let board = node["board"]["id"]
        .as_str()
        .and_then(|b| catalog::entry("board", Some(b)));
    if board.is_none() {
        issues.push(issue("warning", "board_unknown", None, Value::Null));
    }
    let table = board_table(node);
    if board.is_some() && table.is_none() {
        issues.push(issue("info", "resources_unknown", None, Value::Null));
    }
    let mut keys: Vec<(String, String)> = Vec::new();
    let mut ids = Vec::new();
    let mut pins: BTreeMap<u8, &str> = BTreeMap::new();
    let mut i2c: BTreeMap<u16, &str> = BTreeMap::new();
    let mut modbus: BTreeMap<u16, &str> = BTreeMap::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    for w in &plan.components {
        let id = w.id.as_str();
        if ids.contains(&id) {
            issues.push(issue("error", "duplicate_id", Some(id), Value::Null));
        }
        ids.push(id);
        // A Component that is there but whose Node does not name its model.
        if w.model == "unknown" && observed_ids(node).contains(&id) {
            continue;
        }
        let m = model(db, &w.model).await?;
        if !m.known {
            issues.push(issue(
                "error",
                "unknown_model",
                Some(id),
                json!({"model": w.model}),
            ));
            continue;
        }
        if !m.driver {
            issues.push(issue(
                "warning",
                "no_driver",
                Some(id),
                json!({"model": w.model}),
            ));
        }
        if let (Some(board), Some(bus)) = (board, m.bus.as_deref())
            && board["buses"]
                .as_array()
                .is_some_and(|b| !b.iter().any(|x| x == bus))
        {
            issues.push(issue(
                "error",
                "board_incompatible",
                Some(id),
                json!({"bus": bus}),
            ));
        }
        // A NAU7802's channel B is the same chip: no second instance, no
        // second address.
        let channel_b = m.key == "nau7802" && w.channel == Some(2);
        if !channel_b {
            *counts.entry(m.key.clone()).or_default() += 1;
        }
        if let Some(max) = limit(&m.key).filter(|_| table.is_none() && !channel_b)
            && counts.get(m.key.as_str()).copied().unwrap_or(0) == max + 1
        {
            issues.push(issue(
                "error",
                "interface_limit",
                Some(id),
                json!({"model": m.key, "max": max}),
            ));
        }
        if table.is_some() {
            // The image fixes the pins; the shared check below places it.
        } else if !w.pins.is_empty() {
            issues.push(issue(
                "info",
                "pins_stated",
                Some(id),
                json!({"pins": w.pins}),
            ));
        }
        for p in w.pins.iter().filter(|_| table.is_none()) {
            if *p > 48 {
                issues.push(issue("error", "pin_range", Some(id), json!({"pin": p})));
            } else if let Some(other) = pins.insert(*p, id) {
                issues.push(issue(
                    "error",
                    "gpio_conflict",
                    Some(id),
                    json!({"pin": p, "with": other}),
                ));
            }
        }
        keys.push((w.id.clone(), m.key.clone()));
        match m.bus.as_deref() {
            Some("i2c") if table.is_none() && !channel_b => {
                if let Some((allowed, default)) = i2c_addresses(&m.key) {
                    let at = w.address.unwrap_or(u16::from(default));
                    if !u8::try_from(at).is_ok_and(|a| allowed.contains(&a)) {
                        issues.push(issue(
                            "error",
                            "address_range",
                            Some(id),
                            json!({"address": at}),
                        ));
                    } else if let Some(other) = i2c.insert(at, id) {
                        issues.push(issue(
                            "error",
                            "i2c_conflict",
                            Some(id),
                            json!({"address": at, "with": other}),
                        ));
                    }
                }
            }
            Some("rs485_modbus") => match w.address {
                Some(a) if !(1..=247).contains(&a) => {
                    issues.push(issue(
                        "error",
                        "address_range",
                        Some(id),
                        json!({"address": a}),
                    ));
                }
                Some(a) => {
                    if let Some(other) = modbus.insert(a, id) {
                        issues.push(issue(
                            "error",
                            "modbus_conflict",
                            Some(id),
                            json!({"address": a, "with": other}),
                        ));
                    }
                }
                None => {}
            },
            _ => {}
        }
        if m.class == "actuator" || m.key == "dfr0457" {
            // Through the Hub a new switch or light starts off; a pump is
            // fitted over USB, its range being a Node limit (SAFETY-007).
            let code = if m.key != "dfr0523" && remote(node).hardware {
                "actuator_off"
            } else {
                "actuator_usb"
            };
            issues.push(issue("warning", code, Some(id), json!({"model": m.key})));
        }
    }
    excitation(plan, &keys, &mut issues);
    gauge_issues(plan, &keys, &mut issues);
    // The board's own table, as the Node checks its provisioning at boot.
    if let Some(table) = table {
        let enabled = Plan {
            components: plan
                .components
                .iter()
                .filter(|w| w.enabled)
                .cloned()
                .collect(),
        };
        let checked = resource_check(table, &enabled, &keys, false);
        for f in &checked.found {
            let (code, id, detail) = match f {
                models::Found::UnknownModel { id } => ("resources_unknown", id, Value::Null),
                models::Found::Missing { id, group } => {
                    ("board_missing_group", id, json!({"group": group}))
                }
                models::Found::Shared { id, with } => {
                    ("resource_conflict", id, json!({"with": with}))
                }
                models::Found::Address { id, with, address } => (
                    "i2c_conflict",
                    id,
                    json!({"address": address, "with": with}),
                ),
                models::Found::AddressRange { id, address } => {
                    ("address_range", id, json!({"address": address}))
                }
                models::Found::Limit { id, model, max } => {
                    ("interface_limit", id, json!({"model": model, "max": max}))
                }
            };
            let severity = if code == "resources_unknown" {
                "info"
            } else {
                "error"
            };
            issues.push(issue(severity, code, Some(id), detail));
        }
        for p in &checked.placements {
            let Some(group) = p.group else { continue };
            for pin in group_pins(table, group) {
                for note in pin["notes"].as_array().into_iter().flatten() {
                    if note != "flash" {
                        issues.push(issue(
                            "info",
                            "pin_note",
                            Some(&p.id),
                            json!({"pin": pin["pin"], "note": note}),
                        ));
                    }
                }
            }
        }
        if !table.pins_verified {
            issues.push(issue(
                "info",
                "pins_unverified",
                None,
                json!({"board": table.id}),
            ));
        }
    }
    // Known supply needs of what is added, from Bench Wiring.
    let observed: Vec<&str> = observed_ids(node);
    for w in plan
        .components
        .iter()
        .filter(|w| !observed.contains(&w.id.as_str()))
    {
        let m = model(db, &w.model).await?;
        let Some(bench) = m.bench_type else { continue };
        let supply: Option<String> = sqlx::query_scalar(
            "SELECT json_extract(details_json,'$.supply.text') FROM part_details WHERE bench_type=?",
        )
        .bind(&bench)
        .fetch_optional(db.pool())
        .await?
        .flatten();
        if let Some(supply) = supply {
            issues.push(issue(
                "info",
                "power_check",
                Some(&w.id),
                json!({"supply": supply}),
            ));
        }
    }
    // A sensor that a plant needs for watering, removed or out of service.
    for c in node["components"].as_array().into_iter().flatten() {
        let id = c["id"].as_str().unwrap_or_default();
        let wanted = plan.components.iter().find(|w| w.id == id);
        if wanted.is_some_and(|w| w.enabled) || c["plants"].as_array().is_none_or(Vec::is_empty) {
            continue;
        }
        issues.push(issue(
            "warning",
            "plants_affected",
            Some(id),
            json!({"plants": c["plants"]}),
        ));
    }
    Ok(issues)
}

fn observed_ids(node: &Value) -> Vec<&str> {
    node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str())
        .collect()
}

/// The plan of what is there now.
fn observed_plan(node: &Value) -> Plan {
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
fn observed_model(c: &Value, id: &str) -> (String, Option<u8>, Option<String>) {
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

/// The Modbus address of a SEN0601 the firmware names `soil-<address>`.
/// A gauge and its battery, before anything is sent (ADR-036): what the
/// domain refuses blocks the plan, what needs a bench check warns. A module
/// whose board charges is checked against the battery's limits too.
fn gauge_issues(plan: &Plan, keys: &[(String, String)], issues: &mut Vec<Value>) {
    for w in plan.components.iter().filter(|w| w.enabled) {
        // An owner's model linked to a gauge driver has the driver's facts,
        // as in the block sent to the Node (MOD-02).
        let Some(facts) = module_facts(&w.model).or_else(|| module_facts(key(keys, w))) else {
            continue;
        };
        // A DFR0528 answers off its factory 0x10 only after the bench
        // procedure; the Node never moves it.
        if facts.gauge == "dfr0528" && w.address.is_some_and(|a| a != 0x10) {
            issues.push(issue(
                "warning",
                "gauge_address_moved_on_bench",
                Some(&w.id),
                json!({"address": w.address}),
            ));
        }
        let Some(g) = w.gauge.as_ref() else {
            if rhizo_board_resources::gauges::gauge(&facts.gauge).is_some_and(|f| f.configurable) {
                issues.push(issue(
                    "warning",
                    "gauge_battery_missing",
                    Some(&w.id),
                    Value::Null,
                ));
            }
            continue;
        };
        let Some(battery) = g.battery.as_deref() else {
            continue;
        };
        let Some(profile) = battery_profile(battery) else {
            issues.push(issue(
                "error",
                "gauge_battery_unknown",
                Some(&w.id),
                json!({"battery": battery}),
            ));
            continue;
        };
        for c in rhizo_domain::battery::compatibility(&profile, &facts, g.capacity_mah) {
            let severity = match c.level {
                rhizo_domain::battery::Level::Refuse => "error",
                rhizo_domain::battery::Level::Warn => "warning",
                rhizo_domain::battery::Level::Info => continue,
            };
            issues.push(issue(
                severity,
                "gauge_battery",
                Some(&w.id),
                json!({"code": c.code, "detail": c.detail}),
            ));
        }
    }
}

/// The NAU7802's excitation (E+, its LDO) feeds every bridge on the board:
/// with two load cells their current must stay within 10 mA, and a cell
/// with a rated minimum excitation must get it. A bridge whose resistance is
/// neither published nor measured blocks a second channel until measured.
fn excitation(plan: &Plan, keys: &[(String, String)], issues: &mut Vec<Value>) {
    let chans: Vec<&Wanted> = plan
        .components
        .iter()
        .filter(|w| w.enabled && key(keys, w) == "nau7802")
        .collect();
    let a = chans.iter().find(|w| w.channel != Some(2));
    let mv = a
        .and_then(|w| w.scale.as_ref())
        .and_then(|s| s.ldo_mv)
        .unwrap_or(3_000);
    let cell = |w: &Wanted| {
        w.scale
            .as_ref()
            .and_then(|s| s.load_cell.as_deref())
            .and_then(crate::scale::load_cell)
    };
    for w in &chans {
        if let Some(min) = cell(w).and_then(|c| c.min_excitation_mv)
            && mv < min
        {
            issues.push(issue(
                "error",
                "excitation_below_rating",
                Some(&w.id),
                json!({"excitation_mv": mv, "min_mv": min}),
            ));
        }
    }
    let Some(b) = chans.iter().find(|w| w.channel == Some(2)) else {
        return;
    };
    let ohm = |w: &Wanted| {
        w.scale
            .as_ref()
            .and_then(|s| s.bridge_ohm)
            .filter(|r| r.is_finite() && *r > 0.0)
            .or_else(|| cell(w).and_then(|c| c.input_ohm))
    };
    let bridges = [a.and_then(|w| ohm(w)), ohm(b)];
    match crate::scale::excitation_ma(mv, &bridges) {
        None => issues.push(issue(
            "error",
            "excitation_unknown",
            Some(&b.id),
            json!({"excitation_mv": mv, "max_ma": crate::scale::EXCITATION_MAX_MA}),
        )),
        Some(ma) if ma > crate::scale::EXCITATION_MAX_MA => issues.push(issue(
            "error",
            "excitation_overload",
            Some(&b.id),
            json!({"excitation_mv": mv, "current_ma": (ma * 10.0).round() / 10.0, "max_ma": crate::scale::EXCITATION_MAX_MA}),
        )),
        Some(_) => {}
    }
}

/// The address of a KIT0176 from its id, `scale-64` for 0x64.
fn kit_address(model: &str, id: &str) -> Option<u8> {
    (model == "kit0176")
        .then(|| u8::from_str_radix(id.strip_prefix("scale-")?, 16).ok())
        .flatten()
        .filter(|a| (0x64..=0x67).contains(a))
}

fn soil_address(model: &str, id: &str) -> Option<u8> {
    (model == "sen0601")
        .then(|| id.strip_prefix("soil-")?.parse::<u8>().ok())
        .flatten()
        .filter(|a| *a > 0)
}

/// Pairs each wanted Component with one that is there: the same id, or else
/// one of the same model that nothing else claimed. A Node chooses the ids of
/// what is provisioned over USB, so a new one may arrive under another id.
/// The model compares by its resolved driver key, which is what a Node
/// reports, so an owner's linked model pairs with it (MOD-02).
fn pair<'a>(
    plan: &'a Plan,
    there: &'a Plan,
    keys: &[(String, String)],
) -> Vec<(Option<&'a Wanted>, Option<&'a Wanted>)> {
    let mut taken = vec![false; there.components.len()];
    let mut out = Vec::new();
    let mut open = Vec::new();
    for w in &plan.components {
        match there.components.iter().position(|o| o.id == w.id) {
            Some(i) if !taken[i] => {
                taken[i] = true;
                out.push((Some(w), Some(&there.components[i])));
            }
            _ => open.push(w),
        }
    }
    for w in open {
        let i = there
            .components
            .iter()
            .enumerate()
            .position(|(i, o)| !taken[i] && (o.model == w.model || o.model == key(keys, w)));
        if let Some(i) = i {
            taken[i] = true;
            out.push((Some(w), Some(&there.components[i])));
        } else {
            out.push((Some(w), None));
        }
    }
    for (i, o) in there.components.iter().enumerate() {
        if !taken[i] {
            out.push((None, Some(o)));
        }
    }
    out
}

/// The `provision` lines that make a change over USB.
fn provision(model: &str, w: Option<&Wanted>, add: bool) -> Vec<String> {
    let addr = |d: &str| {
        w.and_then(|w| w.address)
            .map_or_else(|| d.to_owned(), |a| format!("0x{a:02x}"))
    };
    let modbus = |d: &str| {
        w.and_then(|w| w.address)
            .map_or_else(|| d.to_owned(), |a| a.to_string())
    };
    let point = w
        .and_then(|w| w.point.clone())
        .unwrap_or_else(|| "<point>".into());
    let on = if add { "on" } else { "off" };
    match model {
        "sht45" => vec![format!("provision sht45 {on}")],
        "veml7700" => vec![format!("provision veml7700 {on}")],
        "sen0641" if add => vec![format!("provision par {}", modbus("<address>"))],
        "sen0641" => vec!["provision par off".into()],
        "sh1106" if add => vec![format!("provision oled {}", addr("0x3c"))],
        "sh1106" => vec!["provision oled off".into()],
        "ina260" if add => vec![format!("provision ina260 {} {point}", addr("0x40"))],
        "ina260" => vec![format!("provision ina260 {} clear", addr("<address>"))],
        "sen0601" => vec![format!(
            "provision soil sen0601 {}",
            w.and_then(|w| w.address).map_or_else(
                || "<every soil address, for example 1 2>".to_owned(),
                |a| format!("<all addresses, with {a}>")
            )
        )],
        "dfr0457" if w.and_then(|w| w.role.as_deref()) == Some("pump_switch") => {
            vec![format!(
                "provision pump-switch {}",
                if add { "dfr0457" } else { "none" }
            )]
        }
        "dfr0457" => vec![format!(
            "provision light {} {on}",
            w.and_then(|w| w.channel)
                .map_or_else(|| "<1|2>".to_owned(), |c| c.to_string())
        )],
        "dfr0523" if add => vec!["provision pump-rate <min ml/min> <max ml/min>".into()],
        "dfr0523" => vec!["provision pump-rate none".into()],
        "sen0368" if w.and_then(|w| w.role.as_deref()) == Some("tank_high") => vec![format!(
            "provision tank-high {}",
            if add { "fitted" } else { "none" }
        )],
        "sen0368" | "ls03" => vec![format!(
            "provision tank {}",
            if add { "fitted" } else { "none" }
        )],
        "sen0454" => vec![format!(
            "provision leak {}",
            if add { "fitted" } else { "none" }
        )],
        "husb238" => vec![format!("provision husb238 {on}")],
        "nau7802" if w.and_then(|w| w.channel) == Some(2) => vec![if add {
            "provision scale on channel-b".into()
        } else {
            "provision scale on".into()
        }],
        "nau7802" => vec![format!(
            "provision scale {on}{}",
            if add && w.and_then(|w| w.scale.as_ref()).and_then(|s| s.low_power) == Some(true) {
                " low-power"
            } else {
                ""
            }
        )],
        "kit0176" if add => vec![format!(
            "provision kit0176 <every kit address, with {}>",
            addr("0x64")
        )],
        "kit0176" => vec!["provision kit0176 <the kit addresses that stay>|off".into()],
        "sen0575" => vec![if add {
            "provision rain on".into()
        } else {
            "provision rain off".into()
        }],
        k if is_gauge(k) && !add => vec!["provision gauge off".into()],
        k if is_gauge(k) => {
            let g = w.and_then(|w| gauge_block(w, k)).unwrap_or_default();
            let mut line = format!("provision gauge {}", g.driver.as_str());
            for (word, v) in [
                ("chem", g.chem_id),
                ("capacity", g.design_capacity_mah),
                ("energy", g.design_energy_mwh),
                ("terminate", g.terminate_mv),
                ("taper", g.taper_rate),
            ] {
                if v != 0 {
                    line.push_str(&if word == "chem" {
                        format!(" chem {v:#06x}")
                    } else {
                        format!(" {word} {v}")
                    });
                }
            }
            if g.low_power {
                line.push_str(" low-power");
            }
            vec![line]
        }
        _ => Vec::new(),
    }
}

/// What has to happen to get from what is there to what is wanted, and how.
async fn changes(
    db: &HubDb,
    plan: &Plan,
    there: &Plan,
    applied: &Plan,
    remote: Remote,
) -> Result<Vec<Value>, sqlx::Error> {
    let mut out = Vec::new();
    // A simulator with `--legacy-soil-ids` declares one SEN0601 as two
    // sensors, `soil-0` and its EC channel `ec-0`; the firmware and today's
    // simulator as one. The channel is no part of its own.
    // A light channel's output reading `out-light-N` belongs to its channel.
    let companion = |w: &Wanted| {
        (w.model == "sen0601" && w.id.starts_with("ec-")) || w.id.starts_with("out-light-")
    };
    let there = Plan {
        components: there
            .components
            .iter()
            .filter(|o| !companion(o) || plan.components.iter().any(|w| w.id == o.id))
            .cloned()
            .collect(),
    };
    let there = &there;
    let keys = keys_of(db, plan).await?;
    for (w, o) in pair(plan, there, &keys) {
        // A module and the chip its Node reports (DFR0563 and `max17043`)
        // are the same part.
        let same = match (w, o) {
            (Some(w), Some(o)) if w.model != o.model => {
                model(db, &w.model).await?.key == model(db, &o.model).await?.key
            }
            _ => true,
        };
        let (kind, subject) = match (w, o) {
            (Some(w), None) => ("add", w),
            (None, Some(o)) => ("remove", o),
            // A plan saved before the Node named the part is no change.
            (Some(w), Some(_)) if !same && w.model != "unknown" => ("change_model", w),
            (Some(w), Some(seen)) => {
                let before = applied.components.iter().find(|a| a.id == w.id);
                if before.is_some_and(|b| {
                    b.address != w.address
                        || b.pins != w.pins
                        || b.point != w.point
                        || b.channel != w.channel
                        || b.role != w.role
                        || b.scale != w.scale
                        || b.gauge != w.gauge
                }) {
                    ("change_settings", w)
                } else if w.enabled != seen.enabled {
                    (if w.enabled { "enable" } else { "disable" }, w)
                } else {
                    continue;
                }
            }
            (None, None) => continue,
        };
        let m = model(db, &subject.model).await?;
        let how = match (kind, remote_class(&m.key)) {
            ("enable" | "disable", _) => "hub",
            _ if !m.known || !m.driver => "firmware",
            (_, models::Remote::Peripherals) if remote.peripherals => "node_config",
            (_, models::Remote::Hardware) if remote.hardware => "node_config",
            (_, models::Remote::Gauge) if remote.gauge => "node_config",
            // Removing a pump narrows what the Node may do; fitting one needs
            // its local range over USB.
            ("remove", models::Remote::RemovalOnly) if remote.hardware => "node_config",
            // The part is supported, the Node's firmware is too old for it.
            (_, models::Remote::Hardware | models::Remote::Gauge)
            | ("remove", models::Remote::RemovalOnly) => "firmware_update",
            _ => "usb",
        };
        let mut lines = Vec::new();
        if how == "usb" || how == "firmware_update" {
            if kind == "change_model" {
                lines.extend(provision(
                    &o.map_or(String::new(), |o| o.model.clone()),
                    o,
                    false,
                ));
            }
            lines.extend(provision(&m.key, Some(subject), kind != "remove"));
            if !lines.is_empty() {
                lines.push("provision commit".into());
            }
        }
        out.push(json!({
            "kind": kind, "component_id": subject.id, "model": subject.model,
            "observed_id": o.map(|o| &o.id), "how": how, "provision": lines,
        }));
    }
    Ok(out)
}

/// What the Node can confirm of a plan: the wanted setup without the changes
/// that still need USB or new firmware, which keep what is there.
fn reachable(desired: &Plan, there: &Plan, pending: &[Value]) -> Plan {
    let waits =
        |c: &&Value| c["how"] == "usb" || c["how"] == "firmware" || c["how"] == "firmware_update";
    let mut out: Vec<Wanted> = desired
        .components
        .iter()
        .filter(|w| {
            !pending
                .iter()
                .filter(waits)
                .any(|c| c["component_id"] == w.id.as_str() && c["kind"] != "remove")
        })
        .cloned()
        .collect();
    for c in pending.iter().filter(waits) {
        let seen = c["observed_id"].as_str().or(if c["kind"] == "remove" {
            c["component_id"].as_str()
        } else {
            None
        });
        if let Some(o) = seen.and_then(|id| there.components.iter().find(|o| o.id == id))
            && !out.iter().any(|w| w.id == o.id)
        {
            out.push(o.clone());
        }
    }
    Plan { components: out }
}

/// What a Node can take without USB.
#[derive(Clone, Copy, Debug, Default)]
struct Remote {
    /// `config.peripherals`: the monitoring parts.
    peripherals: bool,
    /// `config.hardware`: the models classed [`models::Remote::Hardware`].
    hardware: bool,
    /// `config.gauge` as well: battery fuel gauges.
    gauge: bool,
}

/// The peripherals block of a plan. The fields of 2026-12-23 always go; the
/// rest only for a Node with `config.hardware`, and each only when a pending
/// change concerns it, so a part the Hub knows less about than the Node keeps
/// what the Node has. `Err` names a soil probe without a known address.
fn peripherals(
    plan: &Plan,
    keys: &[(String, String)],
    pending: &[Value],
    hardware: bool,
) -> Result<PeripheralConfig, String> {
    let key = |w: &Wanted| key(keys, w).to_owned();
    let on: Vec<&Wanted> = plan.components.iter().filter(|w| w.enabled).collect();
    let find = |m: &str| on.iter().copied().find(|w| key(w) == m);
    let addr = |m: &str, none: u8| {
        find(m).map_or(0, |w| {
            w.address.map_or(none, |a| u8::try_from(a).unwrap_or(0))
        })
    };
    let mut out = PeripheralConfig {
        sht45: Some(find("sht45").is_some()),
        veml7700: Some(find("veml7700").is_some()),
        par: Some(addr("sen0641", 0)),
        oled: Some(addr("sh1106", 0x3C)),
        ..PeripheralConfig::default()
    };
    if !hardware {
        return Ok(out);
    }
    let touched = |models: &[&str]| {
        pending.iter().any(|c| {
            c["how"] == "node_config"
                && plan
                    .components
                    .iter()
                    .find(|w| c["component_id"] == w.id.as_str())
                    .map_or_else(
                        || models.iter().any(|m| c["model"] == *m),
                        |w| models.contains(&key(w).as_str()),
                    )
        })
    };
    let all = |m: &'static str| on.iter().copied().filter(move |w| key(w) == m);
    if touched(&["sen0601"]) {
        let mut addresses: Vec<u8> = Vec::new();
        for w in all("sen0601").filter(|w| !w.id.starts_with("ec-")) {
            let a = w
                .address
                .and_then(|a| u8::try_from(a).ok())
                .or_else(|| soil_address("sen0601", &w.id))
                .ok_or_else(|| w.id.clone())?;
            if !addresses.contains(&a) {
                addresses.push(a);
            }
        }
        let mut soil = [0u8; 3];
        for (i, a) in addresses.iter().take(3).enumerate() {
            soil[i] = *a;
        }
        out.soil = Some(soil);
    }
    if touched(&["sen0454", "ls03", "sen0368"]) {
        let high = |w: &&Wanted| w.role.as_deref() == Some("tank_high");
        out.leak = Some(all("sen0454").next().is_some());
        out.tank = Some(all("ls03").next().is_some() || all("sen0368").any(|w| !high(&w)));
        out.tank_high = Some(all("sen0368").any(|w| high(&w)));
    }
    if touched(&["dfr0457"]) {
        let mut mask = 0u8;
        let mut switch = false;
        for w in all("dfr0457") {
            if w.role.as_deref() == Some("pump_switch") {
                switch = true;
            } else if let Some(ch) = w
                .channel
                .or_else(|| w.id.strip_prefix("light-").and_then(|n| n.parse().ok()))
                .filter(|c| (1..=4).contains(c))
            {
                mask |= 1 << (ch - 1);
            }
        }
        out.lights = Some(mask);
        out.pump_switch = Some(switch);
    }
    if touched(&["ina260"]) {
        let mut list = [rhizo_mqtt_contract::payload::PowerMonitorConfig::default(); 4];
        for (i, w) in all("ina260").take(4).enumerate() {
            list[i] = rhizo_mqtt_contract::payload::PowerMonitorConfig {
                address: w
                    .address
                    .and_then(|a| u8::try_from(a).ok())
                    .unwrap_or(0x40 + u8::try_from(i).unwrap_or(0)),
                point: w
                    .point
                    .as_deref()
                    .and_then(rhizo_mqtt_contract::payload::PowerPoint::parse)
                    .unwrap_or_default(),
            };
        }
        out.ina260 = Some(list);
    }
    if touched(&["husb238"]) {
        out.husb238 = Some(find("husb238").is_some());
    }
    if touched(&["sen0575"]) {
        out.rain = Some(find("sen0575").is_some());
    }
    if touched(&["nau7802", "kit0176"]) {
        // Presence, the channel and the converter settings. The scale's role,
        // load cell and calibration stay in the Hub.
        let a = all("nau7802").find(|w| w.channel != Some(2));
        let b = all("nau7802").find(|w| w.channel == Some(2));
        out.scale = Some(a.is_some() || b.is_some());
        out.scale_channel_b = Some(b.is_some());
        if let Some(p) = a.or(b).and_then(|w| w.scale.as_ref()) {
            out.scale_low_power = p.low_power;
            out.scale_gain = p.gain;
            out.scale_rate = p.rate;
            out.scale_ldo_mv = p.ldo_mv;
        }
        let mut kits = [0u8; 4];
        for (i, w) in all("kit0176").take(4).enumerate() {
            kits[i] = w
                .address
                .and_then(|a| u8::try_from(a).ok())
                .or_else(|| kit_address("kit0176", &w.id))
                .ok_or_else(|| w.id.clone())?;
        }
        out.kit0176 = Some(kits);
    }
    if pending
        .iter()
        .any(|c| c["how"] == "node_config" && c["kind"] == "remove" && c["model"] == "dfr0523")
    {
        out.pump_rate = Some([0, 0]);
    }
    // A gauge only when one is concerned: `none` removes it.
    let gauges: Vec<&str> = rhizo_board_resources::gauges::GAUGES
        .iter()
        .map(|g| g.key)
        .collect();
    if touched(&gauges) {
        out.battery_gauge = Some(
            on.iter()
                .copied()
                .find_map(|w| gauge_block(w, &key(w)))
                .unwrap_or_default(),
        );
    }
    Ok(out)
}

/// Writes one row of the setup history, keeping the newest 200 per Node.
#[allow(clippy::too_many_arguments)] // one column each
pub(super) async fn record(
    db: &HubDb,
    node: &str,
    at: i64,
    event: &str,
    revision: Option<i64>,
    version: Option<i64>,
    plan: Option<&Plan>,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,?,?,?,?,?)")
        .bind(node)
        .bind(at)
        .bind(event)
        .bind(revision)
        .bind(version)
        .bind(plan.map(text))
        .bind(detail)
        .execute(db.pool())
        .await?;
    sqlx::query("DELETE FROM node_config_history WHERE node_id=?1 AND id NOT IN (SELECT id FROM node_config_history WHERE node_id=?1 ORDER BY id DESC LIMIT 200)")
        .bind(node)
        .execute(db.pool())
        .await?;
    Ok(())
}

/// A Node the Hub knows, or one registered by hand that has not connected
/// yet: then only its board is known and nothing can be sent.
pub(super) async fn node_or_expected(
    state: &ApiState,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    if let Some(n) = hardware::one(state, id).await? {
        return Ok(Some(n));
    }
    let row: Option<(Option<String>, Option<String>)> =
        sqlx::query_as("SELECT board, name FROM node_setup WHERE node_id=? AND expected=1")
            .bind(id)
            .fetch_optional(state.db.pool())
            .await?;
    Ok(row.map(|(board, name)| {
        let entry = board
            .as_deref()
            .and_then(|b| catalog::entry("board", Some(b)));
        json!({
            "node_id": id, "name": name, "state": "expected", "expected": true,
            "board": board.map(|b| json!({"id": b, "name": entry.map(|e| &e["name"])})),
            "components": [], "commands": null, "config": {"applied_version": null},
        })
    }))
}

/// Where the setup stands, for people: `applied`, `pending` (changes not
/// sent), `applying` (sent, not confirmed), `rejected` (the Node said no)
/// or `failed` (no confirmation in time, or the Node kept the old one).
fn plan_status(s: Option<&Stored>, changes: &[Value]) -> &'static str {
    match s {
        Some(s) if s.sent_version.is_some() => match s.problem.as_deref() {
            Some("rejected") => "rejected",
            Some(_) => "failed",
            None => "applying",
        },
        _ if changes.iter().any(|c| c["how"] != "hub") => "pending",
        _ => "applied",
    }
}

struct Stored {
    revision: i64,
    desired: Plan,
    desired_at: i64,
    sent_version: Option<i64>,
    sent: Option<Plan>,
    sent_at: Option<i64>,
    applied: Option<Plan>,
    applied_at: Option<i64>,
    previous: Option<Plan>,
    problem: Option<String>,
}

async fn stored(db: &HubDb, node: &str) -> Result<Option<Stored>, sqlx::Error> {
    use sqlx::Row as _;
    let row = sqlx::query("SELECT * FROM node_component_plans WHERE node_id=?")
        .bind(node)
        .fetch_optional(db.pool())
        .await?;
    let plan = |r: &sqlx::sqlite::SqliteRow, c: &str| {
        r.get::<Option<String>, _>(c)
            .and_then(|t| serde_json::from_str::<Plan>(&t).ok())
    };
    Ok(row.map(|r| Stored {
        revision: r.get("revision"),
        desired: plan(&r, "desired_json").unwrap_or_default(),
        desired_at: r.get("desired_at"),
        sent_version: r.get("sent_version"),
        sent: plan(&r, "sent_json"),
        sent_at: r.get("sent_at"),
        applied: plan(&r, "applied_json"),
        applied_at: r.get("applied_at"),
        previous: plan(&r, "previous_json"),
        problem: r.get("problem"),
    }))
}

fn text(plan: &Plan) -> String {
    serde_json::to_string(plan).unwrap_or_else(|_| "{\"components\":[]}".into())
}

/// Takes a confirmation or a refusal of the Node into the stored plan.
async fn reconcile(
    state: &ApiState,
    node_id: &str,
    node: &Value,
    s: &mut Stored,
) -> Result<(), sqlx::Error> {
    let (Some(version), Some(sent_at)) = (s.sent_version, s.sent_at) else {
        return Ok(());
    };
    let applied = node["config"]["applied_version"].as_i64().unwrap_or(0);
    let now = state.clock.now().timestamp_millis();
    let refused = &node["config"]["rejected"];
    if applied >= version {
        // Confirmed: what was sent is applied, and what was applied before is
        // kept to go back to.
        s.previous = s.applied.take().or_else(|| Some(observed_plan(node)));
        s.applied = s.sent.take();
        s.applied_at = Some(now);
        s.sent_version = None;
        s.sent_at = None;
        s.problem = None;
        record(
            &state.db,
            node_id,
            now,
            "applied",
            Some(s.revision),
            Some(version),
            s.applied.as_ref(),
            None,
        )
        .await?;
    } else if refused["config_version"].as_i64() == Some(version) {
        // The Node said why it kept what it had (mqtt-v1 §5.7).
        if s.problem.as_deref() == Some("rejected") {
            return Ok(());
        }
        s.problem = Some("rejected".into());
        record(
            &state.db,
            node_id,
            now,
            "rejected",
            Some(s.revision),
            Some(version),
            s.sent.as_ref(),
            refused["reason"].as_str(),
        )
        .await?;
    } else {
        let reported = node["reported_at"]
            .as_str()
            .and_then(super::support::parse_timestamp)
            .unwrap_or(0);
        let problem = if reported > sent_at + 60_000 {
            // A status long after the configuration still names the old
            // version: the Node refused it and kept what it had (§5.7).
            Some("node_kept_previous")
        } else if now > sent_at + CONFIRM_MS {
            Some("not_confirmed")
        } else {
            None
        };
        if problem.map(str::to_owned) == s.problem {
            return Ok(());
        }
        s.problem = problem.map(str::to_owned);
        if let Some(p) = problem {
            record(
                &state.db,
                node_id,
                now,
                "failed",
                Some(s.revision),
                Some(version),
                s.sent.as_ref(),
                Some(p),
            )
            .await?;
        }
    }
    sqlx::query("UPDATE node_component_plans SET sent_version=?,sent_json=?,sent_at=?,applied_json=?,applied_at=?,previous_json=?,problem=? WHERE node_id=?")
        .bind(s.sent_version)
        .bind(s.sent.as_ref().map(text))
        .bind(s.sent_at)
        .bind(s.applied.as_ref().map(text))
        .bind(s.applied_at)
        .bind(s.previous.as_ref().map(text))
        .bind(&s.problem)
        .bind(node_id)
        .execute(state.db.pool())
        .await?;
    Ok(())
}

fn remote(node: &Value) -> Remote {
    // Not connected yet: planned for the firmware it will have; nothing is
    // sent before it reports its own list.
    if node["expected"] == true {
        return Remote {
            peripherals: true,
            hardware: true,
            gauge: true,
        };
    }
    let lists = |f: &str| {
        node["commands"]
            .as_array()
            .is_some_and(|c| c.iter().any(|v| v == f))
    };
    Remote {
        peripherals: lists(PERIPHERALS_FEATURE),
        hardware: lists(PERIPHERALS_FEATURE)
            && lists(rhizo_mqtt_contract::payload::HARDWARE_FEATURE),
        gauge: lists(PERIPHERALS_FEATURE)
            && lists(rhizo_mqtt_contract::payload::HARDWARE_FEATURE)
            && lists(rhizo_mqtt_contract::payload::GAUGE_FEATURE),
    }
}

async fn view(state: &ApiState, node_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(node) = node_or_expected(state, node_id).await? else {
        return Ok(None);
    };
    let there = observed_plan(&node);
    let mut s = stored(&state.db, node_id).await?;
    if let Some(s) = s.as_mut() {
        reconcile(state, node_id, &node, s).await?;
    }
    let desired = s
        .as_ref()
        .map_or_else(|| there.clone(), |s| s.desired.clone());
    let applied = s.as_ref().and_then(|s| s.applied.clone());
    let remote = remote(&node);
    let changes = changes(
        &state.db,
        &desired,
        &there,
        applied.as_ref().unwrap_or(&there),
        remote,
    )
    .await?;
    let issues = check(&state.db, &desired, &node).await?;
    let board = node["board"]["id"]
        .as_str()
        .and_then(|b| catalog::entry("board", Some(b)));
    let status = plan_status(s.as_ref(), &changes);
    let rejection = (status == "rejected").then(|| node["config"]["rejected"].clone());
    let placements = placements(&state.db, &desired, &node).await?;
    let table = board_table(&node);
    // The driver each wanted Component stands for, so a form shows a linked
    // owner model the settings of its driver (MOD-02).
    let drivers: serde_json::Map<String, Value> = keys_of(&state.db, &desired)
        .await?
        .into_iter()
        .map(|(id, k)| (id, Value::String(k)))
        .collect();
    Ok(Some(json!({
        "drivers": drivers,
        // The load cells the Hub knows, each with the modules it fits: the
        // same list calibration uses, so setup offers no other (MOD-06).
        "load_cells": crate::scale::LOAD_CELLS,
        "status": status,
        "rejection": rejection,
        "expected": node["expected"] == true,
        "placements": placements,
        "board_resources": table.map(|t| json!({
            "board": t.id, "chip": t.chip.as_str(), "pins_verified": t.pins_verified,
        })),
        "node_id": node_id,
        "board": {"id": node["board"]["id"], "name": node["board"]["name"], "buses": board.map(|b| &b["buses"])},
        "remote_peripherals": remote.peripherals,
        "remote_hardware": remote.hardware,
        "remote_models": models::MODELS.iter().filter(|s| s.remote == models::Remote::Peripherals).map(|s| s.key).collect::<Vec<_>>(),
        "node_state": node["state"],
        "observed": node["components"],
        "desired": desired,
        "revision": s.as_ref().map_or(0, |s| s.revision),
        "desired_at": s.as_ref().and_then(|s| timestamp(s.desired_at)),
        "applied": applied,
        "applied_at": s.as_ref().and_then(|s| s.applied_at.and_then(timestamp)),
        "previous": s.as_ref().and_then(|s| s.previous.clone()),
        "sent": s.as_ref().and_then(|s| s.sent_version.map(|v| json!({
            "config_version": v, "at": s.sent_at.and_then(timestamp), "plan": s.sent,
        }))),
        "problem": s.as_ref().and_then(|s| s.problem.clone()),
        "config": node["config"],
        "changes": changes,
        "issues": issues,
        "ready": !issues_block(&issues),
    })))
}

fn issues_block(issues: &[Value]) -> bool {
    issues.iter().any(|i| i["severity"] == "error")
}

/// `GET /nodes/{id}/components/plan`.
pub async fn get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match view(&state, &id).await {
        Ok(Some(v)) => Json(v).into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => storage_error(),
    }
}

fn shape(plan: &Plan) -> Result<(), Box<Response>> {
    let bad = |m: &str| {
        Err(Box::new(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_plan",
            m,
        )))
    };
    if plan.components.len() > MAX_COMPONENTS {
        return bad("at most 32 Components");
    }
    for w in &plan.components {
        if w.id.is_empty()
            || w.id.len() > 32
            || !w
                .id
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        {
            return bad("a Component id has 1 to 32 letters, digits, '-' or '_'");
        }
        if w.model.is_empty() || w.model.len() > 64 || w.model.chars().any(char::is_control) {
            return bad("a model is named by its catalog id");
        }
        if w.address.is_some_and(|a| a > 255) || w.pins.len() > 8 {
            return bad("an address is 0 to 255, and at most 8 pins");
        }
        if w.point.as_ref().is_some_and(|p| {
            p.is_empty()
                || p.len() > 32
                || !p
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        }) {
            return bad("a point has 1 to 32 letters, digits, '-' or '_'");
        }
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PutPlan {
    components: Vec<Wanted>,
    /// The revision this edit started from; a later one refuses it.
    #[serde(default)]
    revision: Option<i64>,
}

pub(super) async fn save(
    state: &ApiState,
    node_id: &str,
    plan: &Plan,
    revision: Option<i64>,
    event: &str,
    detail: Option<&str>,
) -> Result<Result<(), Response>, sqlx::Error> {
    let current = stored(&state.db, node_id).await?;
    let now_rev = current.as_ref().map_or(0, |s| s.revision);
    if revision.is_some_and(|r| r != now_rev) {
        return Ok(Err(error_with(
            StatusCode::CONFLICT,
            "plan_changed",
            "the plan was changed elsewhere; load it again",
            json!({"revision": now_rev}),
        )));
    }
    let now = state.clock.now().timestamp_millis();
    sqlx::query(
        "INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at) VALUES(?,?,?,?)
         ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision, desired_json=excluded.desired_json, desired_at=excluded.desired_at",
    )
    .bind(node_id)
    .bind(now_rev + 1)
    .bind(text(plan))
    .bind(now)
    .execute(state.db.pool())
    .await?;
    record(
        &state.db,
        node_id,
        now,
        event,
        Some(now_rev + 1),
        None,
        Some(plan),
        detail,
    )
    .await?;
    Ok(Ok(()))
}

/// `PUT /nodes/{id}/components/plan`: stores the wanted setup; sends nothing.
pub async fn put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<PutPlan>,
) -> Response {
    let plan = Plan {
        components: body.components,
    };
    if let Err(r) = shape(&plan) {
        return *r;
    }
    match node_or_expected(&state, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    match save(&state, &id, &plan, body.revision, "saved", None).await {
        Ok(Ok(())) => get(State(state), Path(id)).await,
        Ok(Err(r)) => r,
        Err(_) => storage_error(),
    }
}

/// Marks or clears out of service, as the plan wants, for sensors only.
async fn apply_service(
    state: &ApiState,
    node_id: &str,
    node: &Value,
    plan: &Plan,
    there: &Plan,
) -> Result<usize, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let mut done = 0;
    let keys = keys_of(&state.db, plan).await?;
    for (w, o) in pair(plan, there, &keys) {
        let (Some(w), Some(o)) = (w, o) else { continue };
        if w.enabled == o.enabled || !is_sensor(node, &o.id) {
            continue;
        }
        if w.enabled {
            sqlx::query("DELETE FROM component_service WHERE node_id=? AND component_id=?")
                .bind(node_id)
                .bind(&o.id)
                .execute(state.db.pool())
                .await?;
        } else {
            sqlx::query("INSERT OR IGNORE INTO component_service(node_id,component_id,since,source) VALUES(?,?,?,'plan')")
                .bind(node_id)
                .bind(&o.id)
                .bind(now)
                .execute(state.db.pool())
                .await?;
        }
        done += 1;
    }
    Ok(done)
}

fn is_sensor(node: &Value, id: &str) -> bool {
    node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| c["id"] == id && c["class"] == "sensor")
}

/// Sends what can be sent: out-of-service marks at once, monitoring-only
/// peripherals as a retained `node.config`. The rest stays pending.
async fn send(state: &ApiState, node_id: &str) -> Response {
    let (node, s) = match (
        hardware::one(state, node_id).await,
        stored(&state.db, node_id).await,
    ) {
        (Ok(Some(n)), Ok(s)) => (n, s),
        (Ok(None), _) => {
            return match node_or_expected(state, node_id).await {
                Ok(Some(_)) => error(
                    StatusCode::CONFLICT,
                    "node_not_connected",
                    "the Node has not connected yet; the plan is kept for it",
                ),
                Ok(None) => error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
                Err(_) => storage_error(),
            };
        }
        _ => return storage_error(),
    };
    let there = observed_plan(&node);
    let desired = s
        .as_ref()
        .map_or_else(|| there.clone(), |s| s.desired.clone());
    let issues = match check(&state.db, &desired, &node).await {
        Ok(i) => i,
        Err(_) => return storage_error(),
    };
    if issues_block(&issues) {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "plan_invalid",
            "the plan has errors; nothing was sent",
            json!({"issues": issues}),
        );
    }
    // Nothing is changed while a dose of this Node is open: a configuration
    // switches the pump off and may restart the Node (M13-057).
    match crate::firmware::watering_open(&state.db, node_id).await {
        Ok(false) => {}
        Ok(true) => {
            return error(
                StatusCode::CONFLICT,
                "watering_in_progress",
                "a watering command of this Node is open; nothing was sent",
            );
        }
        Err(_) => return storage_error(),
    }
    if s.is_none()
        && save(state, node_id, &desired, None, "saved", None)
            .await
            .is_err()
    {
        return storage_error();
    }
    if apply_service(state, node_id, &node, &desired, &there)
        .await
        .is_err()
    {
        return storage_error();
    }
    let applied = s
        .as_ref()
        .and_then(|s| s.applied.clone())
        .unwrap_or_else(|| there.clone());
    let pending = match changes(&state.db, &desired, &there, &applied, remote(&node)).await {
        Ok(c) => c,
        Err(_) => return storage_error(),
    };
    let reached = reachable(&desired, &there, &pending);
    if pending.iter().any(|c| c["how"] == "node_config") {
        let Ok(keys) = keys_of(&state.db, &desired).await else {
            return storage_error();
        };
        let block = match peripherals(&desired, &keys, &pending, remote(&node).hardware) {
            Ok(b) => b,
            Err(component) => {
                return error_with(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "soil_address_needed",
                    "a soil probe needs its Modbus address; nothing was sent",
                    json!({"component_id": component}),
                );
            }
        };
        match config::set_peripherals(&state.commander, node_id, block, state.clock.now()).await {
            Ok(Ok(version)) => {
                let now = state.clock.now().timestamp_millis();
                let done = sqlx::query("UPDATE node_component_plans SET sent_version=?,sent_json=?,sent_at=?,problem=NULL WHERE node_id=?")
                    .bind(i64::from(version))
                    .bind(text(&reached))
                    .bind(now)
                    .bind(node_id)
                    .execute(state.db.pool())
                    .await;
                let revision = s.as_ref().map(|s| s.revision);
                if done.is_err()
                    || record(
                        &state.db,
                        node_id,
                        now,
                        "sent",
                        revision,
                        Some(i64::from(version)),
                        Some(&reached),
                        None,
                    )
                    .await
                    .is_err()
                {
                    return storage_error();
                }
            }
            Ok(Err(rejection)) => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    rejection.code(),
                    &rejection.message(),
                );
            }
            Err(crate::error::HubError::PumpNotReleased(n)) => {
                return super::support::pump_not_released(&n);
            }
            Err(_) => {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "broker_unavailable",
                    "the configuration could not be published; nothing changed on the Node",
                );
            }
        }
    }
    get(State(state.clone()), Path(node_id.to_owned())).await
}

/// `POST /nodes/{id}/components/plan/apply`.
pub async fn apply(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    send(&state, &id).await
}

/// `POST /nodes/{id}/components/plan/rollback`: wants the last confirmed setup
/// again and sends it. Without one, what is there now.
pub async fn rollback(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let (node, s) = match (
        hardware::one(&state, &id).await,
        stored(&state.db, &id).await,
    ) {
        (Ok(Some(n)), Ok(s)) => (n, s),
        (Ok(None), _) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        _ => return storage_error(),
    };
    let target = s
        .as_ref()
        .and_then(|s| s.applied.clone().or_else(|| s.previous.clone()))
        .unwrap_or_else(|| observed_plan(&node));
    if save(&state, &id, &target, None, "rollback", None)
        .await
        .is_err()
    {
        return storage_error();
    }
    send(&state, &id).await
}

/// `POST /nodes/{id}/components/plan/discard`: forgets pending wishes.
pub async fn discard(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    match save(&state, &id, &observed_plan(&node), None, "discarded", None).await {
        Ok(Ok(())) => get(State(state), Path(id)).await,
        Ok(Err(r)) => r,
        Err(_) => storage_error(),
    }
}

/// Marks Components out of service in node descriptions, and drops their faults.
pub(super) async fn mark_service(db: &HubDb, nodes: &mut [Value]) -> Result<(), sqlx::Error> {
    let rows: Vec<(String, String, i64)> =
        sqlx::query_as("SELECT node_id,component_id,since FROM component_service")
            .fetch_all(db.pool())
            .await?;
    for node in nodes {
        let id = node["node_id"].as_str().unwrap_or_default().to_owned();
        let out: Vec<&(String, String, i64)> = rows.iter().filter(|r| r.0 == id).collect();
        for c in node["components"].as_array_mut().into_iter().flatten() {
            let since = out.iter().find(|r| c["id"] == r.1.as_str()).map(|r| r.2);
            c["in_service"] = json!(since.is_none());
            c["out_of_service_since"] = json!(since.and_then(timestamp));
        }
        if out.is_empty() {
            continue;
        }
        if let Some(problems) = node["problems"].as_array_mut() {
            problems.retain(|p| !out.iter().any(|r| p["component_id"] == r.1.as_str()));
            let faulted = problems
                .iter()
                .any(|p| p["code"] == "component_fault" || p["code"] == "component_silent");
            node["faulted"] = json!(faulted);
        }
    }
    Ok(())
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ServiceBody {
    #[serde(default)]
    note: Option<String>,
}

/// `PUT /nodes/{id}/components/{component}/service`: out of service. Only a
/// sensor: a pump or light out of service would need its own stop rules.
pub async fn take_out(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
    body: Option<Json<ServiceBody>>,
) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    if !is_sensor(&node, &component) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "not_a_sensor",
            "only a sensor can be taken out of service",
        );
    }
    let note = body
        .and_then(|b| b.0.note)
        .map(|n| n.chars().take(200).collect::<String>());
    let done = sqlx::query("INSERT OR IGNORE INTO component_service(node_id,component_id,since,source,note) VALUES(?,?,?,'user',?)")
        .bind(&id)
        .bind(&component)
        .bind(state.clock.now().timestamp_millis())
        .bind(note)
        .execute(state.db.pool())
        .await;
    match done {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

/// `DELETE /nodes/{id}/components/{component}/service`: back in service, with
/// its name and bindings as before.
pub async fn put_back(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
) -> Response {
    match sqlx::query("DELETE FROM component_service WHERE node_id=? AND component_id=?")
        .bind(&id)
        .bind(&component)
        .execute(state.db.pool())
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn w(id: &str, model: &str) -> Wanted {
        Wanted {
            id: id.into(),
            model: model.into(),
            address: None,
            pins: Vec::new(),
            point: None,
            channel: None,
            role: None,
            scale: None,
            gauge: None,
            enabled: true,
        }
    }

    #[test]
    fn a_new_component_pairs_with_one_of_its_model() {
        let plan = Plan {
            components: vec![w("soil-0", "sen0601"), w("air-1", "sht45")],
        };
        let there = Plan {
            components: vec![
                w("soil-0", "sen0601"),
                w("air-0", "sht45"),
                w("lux-0", "veml7700"),
            ],
        };
        let pairs = pair(&plan, &there, &[]);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[1].1.unwrap().id, "air-0");
        assert_eq!(pairs[2], (None, Some(&there.components[2])));
    }

    #[test]
    fn only_monitoring_peripherals_go_to_an_older_node() {
        let mut par = w("par-0", "sen0641");
        par.address = Some(12);
        let plan = Plan {
            components: vec![w("air-0", "sht45"), par, w("leak-1", "sen0454")],
        };
        let pending = vec![
            json!({"kind": "add", "component_id": "leak-1", "model": "sen0454", "how": "node_config"}),
        ];
        let p = peripherals(&plan, &[], &pending, false).unwrap();
        assert_eq!(
            p,
            PeripheralConfig {
                sht45: Some(true),
                veml7700: Some(false),
                par: Some(12),
                oled: Some(0),
                ..PeripheralConfig::default()
            }
        );
        assert!(p.is_valid());
        // A Node with config.hardware also gets the contacts it is asked to change.
        let p = peripherals(&plan, &[], &pending, true).unwrap();
        assert_eq!((p.leak, p.tank, p.soil), (Some(true), Some(false), None));
    }

    /// Soil addresses come from the plan or from the firmware's ids; a probe
    /// without either stops the send. Lights and the pump switch travel as a
    /// mask; removing the pump is the only pump field.
    #[test]
    fn hardware_fields_are_built_from_the_plan() {
        let mut lamp = w("light-2", "dfr0457");
        lamp.channel = Some(2);
        let mut switch = w("switch", "dfr0457");
        switch.role = Some("pump_switch".into());
        let plan = Plan {
            components: vec![w("soil-1", "sen0601"), w("ec-1", "sen0601"), lamp, switch],
        };
        let pending = vec![
            json!({"kind": "add", "component_id": "soil-1", "model": "sen0601", "how": "node_config"}),
            json!({"kind": "add", "component_id": "light-2", "model": "dfr0457", "how": "node_config"}),
            json!({"kind": "remove", "component_id": "pump-0", "model": "dfr0523", "how": "node_config"}),
        ];
        let p = peripherals(&plan, &[], &pending, true).unwrap();
        assert_eq!(p.soil, Some([1, 0, 0]));
        assert_eq!((p.lights, p.pump_switch), (Some(0b10), Some(true)));
        assert_eq!(p.pump_rate, Some([0, 0]));
        let unknown = Plan {
            components: vec![w("probe", "sen0601")],
        };
        assert_eq!(
            peripherals(&unknown, &[], &pending, true),
            Err("probe".into())
        );
    }

    /// Both NAU7802 channels, two KIT0176 and the converter settings go in
    /// one block; channel B takes no second I2C address; four kits fill
    /// 0x64-0x67 and a fifth has no address left.
    #[test]
    fn scales_of_every_model_are_built_from_the_plan() {
        let mut a = w("scale-0", "nau7802");
        a.scale = Some(ScaleWanted {
            low_power: Some(true),
            gain: Some(64),
            rate: Some(10),
            ldo_mv: Some(2700),
            ..ScaleWanted::default()
        });
        let mut b = w("scale-1", "nau7802");
        b.channel = Some(2);
        let mut k1 = w("kit-1", "kit0176");
        k1.address = Some(0x66);
        let k2 = w("scale-64", "kit0176");
        let plan = Plan {
            components: vec![a, b, k1, k2],
        };
        let pending = vec![
            json!({"kind": "add", "component_id": "scale-1", "model": "nau7802", "how": "node_config"}),
            json!({"kind": "add", "component_id": "kit-1", "model": "kit0176", "how": "node_config"}),
        ];
        let p = peripherals(&plan, &[], &pending, true).unwrap();
        assert_eq!(
            (
                p.scale,
                p.scale_channel_b,
                p.scale_low_power,
                p.scale_gain,
                p.scale_ldo_mv
            ),
            (Some(true), Some(true), Some(true), Some(64), Some(2700))
        );
        assert_eq!(p.kit0176, Some([0x66, 0x64, 0, 0]));
        assert!(p.is_valid());
        let table = rhizo_board_resources::boards::by_id("devkitm1").unwrap();
        let c = resource_check(table, &plan, &[], true);
        assert!(c.found.is_empty(), "{:?}", c.found);
        let five = Plan {
            components: (0..5).map(|i| w(&format!("kit-{i}"), "kit0176")).collect(),
        };
        assert!(!resource_check(table, &five, &[], true).found.is_empty());
        // What a Node reports names its channel B and its kits' addresses.
        let node = json!({"components": [
            {"id": "scale-1", "model": "nau7802", "kinds": ["scale_raw"]},
            {"id": "scale-67", "model": "kit0176", "kinds": ["scale_raw"]}
        ]});
        let seen = observed_plan(&node);
        assert_eq!(seen.components[0].channel, Some(2));
        assert_eq!(seen.components[1].address, Some(0x67));
    }

    /// Without a board table (the simulator) the plan check counts chips and
    /// addresses itself: channel B is no second NAU7802, a second chip is.
    #[tokio::test]
    async fn a_nau7802_channel_b_is_no_second_chip() {
        let a = crate::api::testsupport::TestApi::start().await;
        let node = json!({"board": null, "components": []});
        // Two TAL220B (990 ohm at least each): 6.1 mA at 3.0 V.
        let tal = Some(ScaleWanted {
            load_cell: Some("sparkfun-tal220b".into()),
            ..ScaleWanted::default()
        });
        let mut a0 = w("scale-0", "nau7802");
        a0.scale = tal.clone();
        let mut b = w("scale-1", "nau7802");
        b.channel = Some(2);
        b.scale = tal;
        let ok = Plan {
            components: vec![a0, b, w("kit-1", "kit0176")],
        };
        let issues = check(&a.db, &ok, &node).await.unwrap();
        assert!(
            !issues.iter().any(|i| i["severity"] == "error"),
            "{issues:?}"
        );
        let two = Plan {
            components: vec![w("scale-0", "nau7802"), w("scale-2", "nau7802")],
        };
        let issues = check(&a.db, &two, &node).await.unwrap();
        assert!(
            issues
                .iter()
                .any(|i| i["code"] == "i2c_conflict" || i["code"] == "interface_limit"),
            "{issues:?}"
        );
    }

    /// MOD-07: the catalog and the shared model table agree in both
    /// directions. Every model row has a catalog entry; every catalog entry
    /// with an implemented driver has a row itself or links (`driver_model`)
    /// to one, so the Hub never plans a driver the allocator cannot place.
    /// Planned, passive and board entries carry no driver and are exempt.
    #[test]
    fn the_catalog_and_the_model_table_agree() {
        for m in models::MODELS {
            // `fake`, the built-in test sensor, is listed but not shown.
            let listed =
                catalog::known(m.key).is_some() || catalog::entry("model", Some(m.key)).is_some();
            assert!(listed, "{} has no catalog entry", m.key);
        }
        for (kind, id, e) in catalog::shown() {
            let implemented = e["support"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "implemented"));
            if kind == "board" || !implemented || !e["driver"].is_string() {
                continue;
            }
            let key = e["driver_model"].as_str().unwrap_or(id);
            assert!(models::spec(key).is_some(), "{id}: no model row for {key}");
        }
    }

    /// MOD-06: the catalog's `load_cell` choices of each scale module, the
    /// Hub's load cell table and the catalog's part entries name the same
    /// cells, so setup, calibration and the catalog offer one list.
    #[test]
    fn load_cells_match_the_catalog_in_both_directions() {
        for module in crate::scale::MODELS {
            let (_, e) = catalog::known(module).unwrap();
            let params = e["setup"]["parameters"].as_array().unwrap();
            let p = params.iter().find(|p| p["key"] == "load_cell").unwrap();
            let mut listed: Vec<&str> = p["allowed"]
                .as_array()
                .unwrap()
                .iter()
                .filter_map(Value::as_str)
                .filter(|k| *k != "other")
                .collect();
            let mut table: Vec<&str> = crate::scale::LOAD_CELLS
                .iter()
                .filter(|c| c.modules.contains(&module))
                .map(|c| c.key)
                .collect();
            listed.sort_unstable();
            table.sort_unstable();
            assert_eq!(listed, table, "{module}");
        }
        for cell in crate::scale::LOAD_CELLS {
            // The KIT0176's cell comes with the kit and has no entry of its own.
            if cell.key != "kit0176-cell" {
                assert!(catalog::known(cell.key).is_some(), "{}", cell.key);
            }
        }
    }

    /// MOD-02: an owner's model linked to the NAU7802 driver gets the same
    /// excitation, channel and resource checks as the built-in model, alone
    /// and mixed with it, and an unresolved model is refused, not skipped.
    #[tokio::test]
    async fn an_owner_model_linked_to_the_nau7802_is_checked_like_it() {
        let a = crate::api::testsupport::TestApi::start().await;
        let (status, made) = a
            .json(
                "POST",
                "/api/v1/hardware/models",
                json!({"name": "Shelf scale", "category": "sensor", "interfaces": ["i2c"],
                       "driver_model": "nau7802"}),
            )
            .await;
        assert_eq!(status, axum::http::StatusCode::CREATED, "{made}");
        let own = made["model_id"].as_str().unwrap().to_owned();
        assert_eq!(model_key(&a.db, &own).await.unwrap(), "nau7802");
        let node = json!({"board": null, "components": []});
        let chan = |id: &str, model: &str, ch: Option<u8>, cell: &str, mv: Option<u16>| {
            let mut x = w(id, model);
            x.channel = ch;
            x.scale = Some(ScaleWanted {
                load_cell: Some(cell.into()),
                ldo_mv: mv,
                ..ScaleWanted::default()
            });
            x
        };
        let codes = |issues: Vec<Value>| {
            let mut c: Vec<String> = issues
                .iter()
                .filter(|i| i["severity"] == "error")
                .map(|i| i["code"].as_str().unwrap().to_owned())
                .collect();
            c.sort();
            c
        };
        for (first, second) in [
            ("nau7802", "nau7802"),
            (own.as_str(), own.as_str()),
            ("nau7802", own.as_str()),
            (own.as_str(), "nau7802"),
        ] {
            // Unpublished bridge resistance on channel B: refused until measured.
            let unknown = Plan {
                components: vec![
                    chan("scale-0", first, None, "adafruit-4540", None),
                    chan("scale-1", second, Some(2), "adafruit-4540", None),
                ],
            };
            assert_eq!(
                codes(check(&a.db, &unknown, &node).await.unwrap()),
                ["excitation_unknown"],
                "{first} + {second}"
            );
            // A TAL220B needs 3.0 V; 2.7 V is below its rating on both channels.
            let low = Plan {
                components: vec![
                    chan("scale-0", first, None, "sparkfun-tal220b", Some(2700)),
                    chan("scale-1", second, Some(2), "sparkfun-tal220b", None),
                ],
            };
            assert_eq!(
                codes(check(&a.db, &low, &node).await.unwrap()),
                ["excitation_below_rating", "excitation_below_rating"],
                "{first} + {second}"
            );
            // Two chips, not two channels: the same limit for either identity.
            let two = Plan {
                components: vec![
                    chan("scale-0", first, None, "sparkfun-tal220b", None),
                    chan("scale-2", second, None, "sparkfun-tal220b", None),
                ],
            };
            assert!(
                !codes(check(&a.db, &two, &node).await.unwrap()).is_empty(),
                "{first} + {second}"
            );
        }
        // A model nobody knows is an error, whatever its scale settings say.
        let lost = Plan {
            components: vec![chan(
                "scale-0",
                "no-such-model",
                None,
                "adafruit-4540",
                None,
            )],
        };
        assert!(codes(check(&a.db, &lost, &node).await.unwrap()).contains(&"unknown_model".into()));
    }

    /// Two bridges on one NAU7802 share E+: within 10 mA with known or
    /// measured resistances, refused otherwise; a TAL220B needs 3.0 V.
    #[test]
    fn two_load_cells_on_one_nau7802_need_a_known_excitation_load() {
        let chan =
            |id: &str, ch: Option<u8>, cell: Option<&str>, ohm: Option<f64>, mv: Option<u16>| {
                let mut x = w(id, "nau7802");
                x.channel = ch;
                x.scale = Some(ScaleWanted {
                    load_cell: cell.map(str::to_owned),
                    bridge_ohm: ohm,
                    ldo_mv: mv,
                    ..ScaleWanted::default()
                });
                x
            };
        let codes = |plan: Plan| {
            let mut issues = Vec::new();
            excitation(&plan, &[], &mut issues);
            issues
                .into_iter()
                .map(|i| i["code"].as_str().unwrap().to_owned())
                .collect::<Vec<_>>()
        };
        let tal = Some("sparkfun-tal220b");
        // 2 x 990 ohm in parallel at 3.0 V: 6.1 mA.
        assert!(
            codes(Plan {
                components: vec![
                    chan("a", None, tal, None, None),
                    chan("b", Some(2), tal, None, None)
                ]
            })
            .is_empty()
        );
        // The Adafruit cells publish no resistance: a measurement is needed.
        let unknown = Plan {
            components: vec![
                chan("a", None, Some("adafruit-4541"), None, None),
                chan("b", Some(2), tal, None, None),
            ],
        };
        assert_eq!(codes(unknown), ["excitation_unknown"]);
        let measured = Plan {
            components: vec![
                chan("a", None, Some("adafruit-4541"), Some(1010.0), None),
                chan("b", Some(2), Some("adafruit-4540"), Some(1000.0), None),
            ],
        };
        assert!(codes(measured).is_empty());
        // 2 x 350 ohm at 3.0 V is 17 mA: refused.
        let low = Plan {
            components: vec![
                chan("a", None, None, Some(350.0), None),
                chan("b", Some(2), None, Some(350.0), None),
            ],
        };
        assert_eq!(codes(low), ["excitation_overload"]);
        // One channel alone needs no measurement; a TAL220B below 3.0 V is refused.
        assert!(
            codes(Plan {
                components: vec![chan("a", None, Some("adafruit-4540"), None, None)]
            })
            .is_empty()
        );
        assert_eq!(
            codes(Plan {
                components: vec![chan("a", None, tal, None, Some(2700))]
            }),
            ["excitation_below_rating"]
        );
        assert!(
            (crate::scale::excitation_ma(3000, &[Some(990.0), Some(990.0)]).unwrap() - 6.06).abs()
                < 0.01
        );
    }

    #[test]
    fn only_what_the_node_can_confirm_is_sent_as_applied() {
        let desired = Plan {
            components: vec![w("air-0", "sht45"), w("pwr-0", "ina260")],
        };
        let there = Plan {
            components: vec![w("soil-0", "sen0601")],
        };
        let pending = vec![
            json!({"kind": "add", "component_id": "air-0", "how": "node_config", "observed_id": null}),
            json!({"kind": "add", "component_id": "pwr-0", "how": "usb", "observed_id": null}),
            json!({"kind": "remove", "component_id": "soil-0", "how": "usb", "observed_id": "soil-0"}),
        ];
        let ids: Vec<String> = reachable(&desired, &there, &pending)
            .components
            .into_iter()
            .map(|w| w.id)
            .collect();
        assert_eq!(ids, ["air-0", "soil-0"]);
    }

    #[test]
    fn usb_changes_come_with_their_provision_lines() {
        assert_eq!(provision("sht45", None, true), ["provision sht45 on"]);
        let mut monitor = w("pwr-1", "ina260");
        monitor.address = Some(0x41);
        monitor.point = Some("pump".into());
        assert_eq!(
            provision("ina260", Some(&monitor), true),
            ["provision ina260 0x41 pump"]
        );
        assert!(provision("unknown-part", None, true).is_empty());
    }

    fn babysitter() -> Wanted {
        let mut g = w("gauge-0", "sparkfun-battery-babysitter");
        g.gauge = Some(GaugeWanted {
            battery: Some("laskakit-lipol-6060100-5000".into()),
            charge_ma: Some(500.0),
            ..GaugeWanted::default()
        });
        g
    }

    #[test]
    fn a_gauge_module_sends_its_chip_and_its_battery_parameters() {
        use rhizo_mqtt_contract::payload::GaugeDriver;
        let plan = Plan {
            components: vec![babysitter()],
        };
        let keys = vec![("gauge-0".to_owned(), "bq27441-g1a".to_owned())];
        let pending = vec![
            json!({"kind": "add", "component_id": "gauge-0", "model": "sparkfun-battery-babysitter", "how": "node_config"}),
        ];
        let g = peripherals(&plan, &keys, &pending, true)
            .unwrap()
            .battery_gauge
            .unwrap();
        assert_eq!(g.driver, GaugeDriver::Bq27441);
        assert_eq!(
            (
                g.chem_id,
                g.design_capacity_mah,
                g.design_energy_mwh,
                g.terminate_mv,
                g.taper_rate
            ),
            (0x0128, 5000, 18_500, 3200, 301)
        );
        assert!(g.is_valid());
        // Removing it sends `none`; nothing about a gauge when none is concerned.
        let gone = vec![
            json!({"kind": "remove", "component_id": "gauge-0", "model": "bq27441-g1a", "how": "node_config"}),
        ];
        let empty = Plan::default();
        assert_eq!(
            peripherals(&empty, &[], &gone, true).unwrap().battery_gauge,
            Some(rhizo_mqtt_contract::payload::GaugeConfig::default())
        );
        let other = vec![
            json!({"kind": "add", "component_id": "air-0", "model": "sht45", "how": "node_config"}),
        ];
        assert!(
            peripherals(&plan, &keys, &other, true)
                .unwrap()
                .battery_gauge
                .is_none()
        );
        assert_eq!(
            provision("bq27441-g1a", Some(&babysitter()), true),
            [
                "provision gauge bq27441 chem 0x0128 capacity 5000 energy 18500 terminate 3200 taper 301"
            ]
        );
        assert_eq!(provision("dfr0528", None, false), ["provision gauge off"]);
    }

    #[test]
    fn a_battery_the_gauge_does_not_suit_blocks_the_plan() {
        let mut g = babysitter();
        g.model = "bq27441-g1b".into();
        let mut issues = Vec::new();
        gauge_issues(
            &Plan {
                components: vec![g],
            },
            &[],
            &mut issues,
        );
        assert!(
            issues
                .iter()
                .any(|i| i["severity"] == "error"
                    && i["detail"]["code"] == "gauge_chemistry_mismatch"),
            "{issues:?}"
        );
        let mut issues = Vec::new();
        gauge_issues(
            &Plan {
                components: vec![babysitter()],
            },
            &[],
            &mut issues,
        );
        assert!(
            issues.iter().all(|i| i["severity"] != "error"),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i["detail"]["code"] == "connector_polarity_check")
        );
        // A configurable gauge without a battery warns.
        let mut issues = Vec::new();
        gauge_issues(
            &Plan {
                components: vec![w("gauge-0", "bq27441-g1a")],
            },
            &[],
            &mut issues,
        );
        assert_eq!(issues[0]["code"], "gauge_battery_missing");
    }

    #[test]
    fn a_dfr0528_and_a_veml7700_are_refused_on_one_bus() {
        let board = boards::by_id("devkitm1").unwrap();
        let plan = Plan {
            components: vec![w("lux-0", "veml7700"), w("gauge-0", "dfr0528")],
        };
        let keys = vec![
            ("lux-0".to_owned(), "veml7700".to_owned()),
            ("gauge-0".to_owned(), "dfr0528".to_owned()),
        ];
        let found = resource_check(board, &plan, &keys, false);
        assert!(
            found
                .found
                .iter()
                .any(|f| matches!(f, models::Found::Address { address: 0x10, .. })),
            "the shared allocator refuses 0x10 twice: {:?}",
            found.found
        );
    }

    #[test]
    fn a_dfr0528_moved_to_0x11_shares_the_bus_with_a_veml7700() {
        let board = boards::by_id("devkitm1").unwrap();
        let mut hat = w("gauge-0", "dfr0528");
        hat.address = Some(0x11);
        let plan = Plan {
            components: vec![w("lux-0", "veml7700"), hat.clone()],
        };
        let keys = vec![
            ("lux-0".to_owned(), "veml7700".to_owned()),
            ("gauge-0".to_owned(), "dfr0528".to_owned()),
        ];
        assert!(resource_check(board, &plan, &keys, true).found.is_empty());
        // The Node is told where to read it, and never asked to move it.
        let g = gauge_block(&hat, "dfr0528").unwrap();
        assert_eq!(g.address, 0x11);
        let mut issues = Vec::new();
        gauge_issues(&plan, &keys, &mut issues);
        assert!(
            issues
                .iter()
                .any(|i| i["code"] == "gauge_address_moved_on_bench")
        );
        // An address the table does not offer is refused by the plan check.
        hat.address = Some(0x30);
        let plan = Plan {
            components: vec![hat],
        };
        let found = resource_check(board, &plan, &keys[1..], true).found;
        assert!(
            found
                .iter()
                .any(|f| matches!(f, models::Found::AddressRange { address: 0x30, .. }))
        );
    }
}
