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
use rhizo_mqtt_contract::payload::{PERIPHERALS_FEATURE, PeripheralConfig};
use rhizo_storage::HubDb;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::BTreeMap;

const MAX_COMPONENTS: usize = 32;
/// How long a Node may take to confirm before the plan says so.
const CONFIRM_MS: i64 = 10 * 60_000;
/// Models whose setup the Hub may send without USB.
const REMOTE: [&str; 4] = ["sht45", "veml7700", "sen0641", "sh1106"];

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
    let from = |key: &str, e: &Value| Model {
        known: true,
        class: e["class"].as_str().unwrap_or("part").to_owned(),
        bus: e["bus"].as_str().map(str::to_owned),
        driver: e["driver"].is_string()
            && e["support"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "implemented")),
        bench_type: e["bench_type"].as_str().map(str::to_owned),
        key: key.to_owned(),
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

/// The I2C addresses a model may have, and the one it has when none is given.
fn i2c_addresses(model: &str) -> Option<(&'static [u16], u16)> {
    match model {
        "sht45" => Some((&[0x44], 0x44)),
        "veml7700" => Some((&[0x10], 0x10)),
        "sh1106" => Some((&[0x3C, 0x3D], 0x3C)),
        "ina260" => Some((
            &[
                0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D,
                0x4E, 0x4F,
            ],
            0x40,
        )),
        _ => None,
    }
}

/// How many of a model one Node can have.
fn limit(model: &str) -> Option<usize> {
    match model {
        "sht45" | "veml7700" | "sh1106" | "dfr0523" | "sen0641" => Some(1),
        "ina260" | "dfr0457" => Some(4),
        _ => None,
    }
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
        *counts.entry(m.key.clone()).or_default() += 1;
        if let Some(max) = limit(&m.key)
            && counts.get(m.key.as_str()).copied().unwrap_or(0) == max + 1
        {
            issues.push(issue(
                "error",
                "interface_limit",
                Some(id),
                json!({"model": m.key, "max": max}),
            ));
        }
        for p in &w.pins {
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
        match m.bus.as_deref() {
            Some("i2c") => {
                if let Some((allowed, default)) = i2c_addresses(&m.key) {
                    let at = w.address.unwrap_or(default);
                    if !allowed.contains(&at) {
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
            issues.push(issue(
                "warning",
                "actuator_usb",
                Some(id),
                json!({"model": m.key}),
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
            .map(|c| Wanted {
                id: c["id"].as_str().unwrap_or_default().to_owned(),
                model: c["model"].as_str().unwrap_or("unknown").to_owned(),
                address: None,
                pins: Vec::new(),
                point: c["point"].as_str().map(str::to_owned),
                enabled: c["in_service"] != false,
            })
            .collect(),
    }
}

/// Pairs each wanted Component with one that is there: the same id, or else
/// one of the same model that nothing else claimed. A Node chooses the ids of
/// what is provisioned over USB, so a new one may arrive under another id.
fn pair<'a>(plan: &'a Plan, there: &'a Plan) -> Vec<(Option<&'a Wanted>, Option<&'a Wanted>)> {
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
            .position(|(i, o)| !taken[i] && o.model == w.model);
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
        "sen0601" => vec!["provision soil sen0601 <every soil address, for example 1 2>".into()],
        "dfr0457" => vec![format!("provision light <1|2> {on}")],
        "dfr0523" if add => vec!["provision pump-rate <min ml/min> <max ml/min>".into()],
        "dfr0523" => vec!["provision pump-rate none".into()],
        "sen0368" => vec![format!(
            "provision tank-high {}",
            if add { "fitted" } else { "none" }
        )],
        _ => Vec::new(),
    }
}

/// What has to happen to get from what is there to what is wanted, and how.
async fn changes(
    db: &HubDb,
    plan: &Plan,
    there: &Plan,
    applied: &Plan,
    remote: bool,
) -> Result<Vec<Value>, sqlx::Error> {
    let mut out = Vec::new();
    for (w, o) in pair(plan, there) {
        let (kind, subject) = match (w, o) {
            (Some(w), None) => ("add", w),
            (None, Some(o)) => ("remove", o),
            (Some(w), Some(o)) if w.model != o.model => ("change_model", w),
            (Some(w), Some(seen)) => {
                let before = applied.components.iter().find(|a| a.id == w.id);
                if before.is_some_and(|b| {
                    b.address != w.address || b.pins != w.pins || b.point != w.point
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
        let how = match kind {
            "enable" | "disable" => "hub",
            _ if !m.known || !m.driver => "firmware",
            _ if REMOTE.contains(&m.key.as_str()) && remote => "node_config",
            _ => "usb",
        };
        let mut lines = Vec::new();
        if how == "usb" {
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
    let waits = |c: &&Value| c["how"] == "usb" || c["how"] == "firmware";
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

/// The peripherals block of a plan.
fn peripherals(plan: &Plan) -> PeripheralConfig {
    let find = |m: &str| plan.components.iter().find(|w| w.model == m);
    let addr = |m: &str, none: u8| {
        find(m).map_or(0, |w| {
            w.address.map_or(none, |a| u8::try_from(a).unwrap_or(0))
        })
    };
    PeripheralConfig {
        sht45: Some(find("sht45").is_some()),
        veml7700: Some(find("veml7700").is_some()),
        par: Some(addr("sen0641", 0)),
        oled: Some(addr("sh1106", 0x3C)),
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
    if applied >= version {
        // Confirmed: what was sent is applied, and what was applied before is
        // kept to go back to.
        s.previous = s.applied.take().or_else(|| Some(observed_plan(node)));
        s.applied = s.sent.take();
        s.applied_at = Some(now);
        s.sent_version = None;
        s.sent_at = None;
        s.problem = None;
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

fn remote(node: &Value) -> bool {
    node["commands"]
        .as_array()
        .is_some_and(|c| c.iter().any(|v| v == PERIPHERALS_FEATURE))
}

async fn view(state: &ApiState, node_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(node) = hardware::one(state, node_id).await? else {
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
    Ok(Some(json!({
        "node_id": node_id,
        "board": {"id": node["board"]["id"], "name": node["board"]["name"], "buses": board.map(|b| &b["buses"])},
        "remote_peripherals": remote,
        "remote_models": REMOTE,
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

async fn save(
    state: &ApiState,
    node_id: &str,
    plan: &Plan,
    revision: Option<i64>,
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
    match hardware::one(&state, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    match save(&state, &id, &plan, body.revision).await {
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
    for (w, o) in pair(plan, there) {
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
        (Ok(None), _) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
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
    if s.is_none() && save(state, node_id, &desired, None).await.is_err() {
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
        match config::set_peripherals(
            &state.commander,
            node_id,
            peripherals(&desired),
            state.clock.now(),
        )
        .await
        {
            Ok(Ok(version)) => {
                let now = state.clock.now().timestamp_millis();
                let done = sqlx::query("UPDATE node_component_plans SET sent_version=?,sent_json=?,sent_at=?,problem=NULL WHERE node_id=?")
                    .bind(i64::from(version))
                    .bind(text(&reached))
                    .bind(now)
                    .bind(node_id)
                    .execute(state.db.pool())
                    .await;
                if done.is_err() {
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
    if save(&state, &id, &target, None).await.is_err() {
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
    match save(&state, &id, &observed_plan(&node), None).await {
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
        let pairs = pair(&plan, &there);
        assert_eq!(pairs.len(), 3);
        assert_eq!(pairs[1].1.unwrap().id, "air-0");
        assert_eq!(pairs[2], (None, Some(&there.components[2])));
    }

    #[test]
    fn only_monitoring_peripherals_go_into_the_config() {
        let mut par = w("par-0", "sen0641");
        par.address = Some(12);
        let p = peripherals(&Plan {
            components: vec![w("air-0", "sht45"), par],
        });
        assert_eq!(
            p,
            PeripheralConfig {
                sht45: Some(true),
                veml7700: Some(false),
                par: Some(12),
                oled: Some(0)
            }
        );
        assert!(p.is_valid());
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
}
