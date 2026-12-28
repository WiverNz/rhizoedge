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

// The parts of planning, one module each (MOD-13); this module keeps the
// types, storage, reconciliation and the REST handlers.
mod checks;
mod configuration;
mod diff;
mod observed;
mod usb;
use checks::*;
use configuration::*;
use diff::*;
use observed::*;
use usb::*;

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
/// The block of one stored version, if it carried one.
async fn version_block(
    db: &HubDb,
    node_id: &str,
    version: i64,
) -> Result<Option<rhizo_mqtt_contract::payload::PeripheralConfig>, sqlx::Error> {
    let payload: Option<String> = sqlx::query_scalar(
        "SELECT payload_json FROM node_config_versions WHERE node_id=? AND version=? AND peripherals=1",
    )
    .bind(node_id)
    .bind(version)
    .fetch_optional(db.pool())
    .await?;
    Ok(payload
        .and_then(|p| serde_json::from_str::<rhizo_mqtt_contract::payload::NodeConfig>(&p).ok())
        .and_then(|c| c.peripherals))
}

/// Whether `applied` holds every field `sent` sets, with the same value.
fn covers(
    applied: &rhizo_mqtt_contract::payload::PeripheralConfig,
    sent: &rhizo_mqtt_contract::payload::PeripheralConfig,
) -> bool {
    let (a, b) = (json!(applied), json!(sent));
    b.as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .all(|(k, v)| a[k] == *v)
}

/// Brings a sent plan up to date with what the Node did (MOD-11).
///
/// The plan is applied only when the newest version the Node applied with a
/// block holds every field of the block this plan sent (review P1): a block
/// that was cut down to fewer fields for a Node that lists fewer features,
/// or a later version without the field, leaves the plan pending. A refusal
/// is the one kept on a version from this plan's on (`watering` and
/// `too_often` are refusals for now and leave it pending). The plan row is
/// written only over the revision and sent version read here, with its
/// history in the same transaction; a plan changed meanwhile is read again.
async fn reconcile(
    state: &ApiState,
    node_id: &str,
    node: &Value,
    s: &mut Stored,
) -> Result<(), sqlx::Error> {
    let (Some(version), Some(sent_at)) = (s.sent_version, s.sent_at) else {
        return Ok(());
    };
    let expected = (s.revision, s.sent_version);
    let confirmed: i64 = sqlx::query_scalar(
        "SELECT coalesce(peripherals_confirmed_version,0) FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_optional(state.db.pool())
    .await?
    .unwrap_or(0);
    // The block the plan expects: kept with the plan; else, for a plan sent
    // before it was kept, its own version's payload. Without either there is
    // no evidence, and a plan is never taken as applied without it (review P1).
    let kept: Option<String> =
        sqlx::query_scalar("SELECT sent_block_json FROM node_component_plans WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(state.db.pool())
            .await?
            .flatten();
    let wanted = match kept.and_then(|j| serde_json::from_str(&j).ok()) {
        Some(block) => Some(block),
        None => version_block(&state.db, node_id, version).await?,
    };
    let delivered = confirmed >= version
        && match (wanted, version_block(&state.db, node_id, confirmed).await?) {
            (Some(sent), Some(applied)) => covers(&applied, &sent),
            _ => false,
        };
    let refusal: Option<String> = sqlx::query_scalar(
        "SELECT rejection FROM node_config_versions WHERE node_id=? AND version>=? AND peripherals=1 AND state='rejected' AND rejection NOT IN ('watering','too_often') ORDER BY version DESC LIMIT 1",
    )
    .bind(node_id)
    .bind(version)
    .fetch_optional(state.db.pool())
    .await?
    .flatten();
    let now = state.clock.now().timestamp_millis();
    let mut history: Vec<(&str, Option<Plan>, Option<String>)> = Vec::new();
    if delivered {
        // Confirmed: what was sent is applied, and what was applied before is
        // kept to go back to.
        s.previous = s.applied.take().or_else(|| Some(observed_plan(node)));
        s.applied = s.sent.take();
        s.applied_at = Some(now);
        s.sent_version = None;
        s.sent_at = None;
        s.problem = None;
        history.push(("applied", s.applied.clone(), None));
    } else if let Some(reason) = refusal {
        // The Node said why it kept what it had (mqtt-v1 §5.7).
        if s.problem.as_deref() == Some("rejected") {
            return Ok(());
        }
        s.problem = Some("rejected".into());
        history.push(("rejected", s.sent.clone(), Some(reason)));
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
            history.push(("failed", s.sent.clone(), Some(p.to_owned())));
        }
    }
    let mut tx = state.db.pool().begin().await?;
    let done = sqlx::query("UPDATE node_component_plans SET sent_version=?1,sent_json=?2,sent_at=?3,applied_json=?4,applied_at=?5,previous_json=?6,problem=?7,sent_block_json=CASE WHEN ?1 IS NULL THEN NULL ELSE sent_block_json END WHERE node_id=?8 AND revision=?9 AND sent_version IS ?10")
        .bind(s.sent_version)
        .bind(s.sent.as_ref().map(text))
        .bind(s.sent_at)
        .bind(s.applied.as_ref().map(text))
        .bind(s.applied_at)
        .bind(s.previous.as_ref().map(text))
        .bind(&s.problem)
        .bind(node_id)
        .bind(expected.0)
        .bind(expected.1)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() != 1 {
        // Another request saved or sent this plan meanwhile: its state wins.
        drop(tx);
        if let Some(fresh) = stored(&state.db, node_id).await? {
            *s = fresh;
        }
        return Ok(());
    }
    for (event, plan, detail) in history {
        sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,?,?,?,?,?)")
            .bind(node_id)
            .bind(now)
            .bind(event)
            .bind(expected.0)
            .bind(version)
            .bind(plan.as_ref().map(text))
            .bind(detail)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM node_config_history WHERE node_id=?1 AND id NOT IN (SELECT id FROM node_config_history WHERE node_id=?1 ORDER BY id DESC LIMIT 200)")
        .bind(node_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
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
    // The driver of every model a form can choose, built-in or the owner's:
    // the form follows the model chosen in a row, saved or not (review P2).
    let mut model_drivers = serde_json::Map::new();
    for (kind, id, e) in catalog::shown() {
        if kind != "board"
            && let Some(d) = e["driver_model"].as_str()
        {
            model_drivers.insert(id.to_owned(), Value::String(d.to_owned()));
        }
    }
    let own: Vec<(String, String)> = sqlx::query_as(
        "SELECT model_id, driver_model FROM hardware_models WHERE deleted_at IS NULL AND driver_model IS NOT NULL",
    )
    .fetch_all(state.db.pool())
    .await?;
    for (id, _) in own {
        let key = model_key(&state.db, &id).await?;
        model_drivers.insert(id, Value::String(key));
    }
    Ok(Some(json!({
        "drivers": drivers,
        "model_drivers": model_drivers,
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
    // Written only over the revision just read (MOD-11): two saves that read
    // the same revision cannot both win.
    let done = sqlx::query(
        "INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at) VALUES(?,?,?,?)
         ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision, desired_json=excluded.desired_json, desired_at=excluded.desired_at
         WHERE node_component_plans.revision=?",
    )
    .bind(node_id)
    .bind(now_rev + 1)
    .bind(text(plan))
    .bind(now)
    .bind(now_rev)
    .execute(state.db.pool())
    .await?;
    if done.rows_affected() != 1 {
        return Ok(Err(error_with(
            StatusCode::CONFLICT,
            "plan_changed",
            "the plan was changed elsewhere; load it again",
            json!({"revision": now_rev}),
        )));
    }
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
        // The plan's sent revision and history are written with the version,
        // before it is published (MOD-11): refused when the plan changed.
        let sent = text(&reached);
        let plan = config::PlanSent {
            revision: s.as_ref().map_or(0, |s| s.revision),
            sent_json: &sent,
        };
        match config::set_peripherals(
            &state.commander,
            node_id,
            block,
            Some(plan),
            state.clock.now(),
        )
        .await
        {
            Ok(Ok(_)) => {}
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
            Err(crate::error::HubError::Conflict(_)) => {
                return error(
                    StatusCode::CONFLICT,
                    "plan_changed",
                    "the plan was changed elsewhere; load it again",
                );
            }
            Err(crate::error::HubError::Mqtt(_)) => {
                return error(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "broker_unavailable",
                    "the broker is unavailable; the change is kept and sent when it is back",
                );
            }
            Err(_) => return storage_error(),
        }
    }
    // Out-of-service marks only once the configuration, if any, is committed
    // over the plan revision it was built from (review P1).
    if apply_service(state, node_id, &node, &desired, &there)
        .await
        .is_err()
    {
        return storage_error();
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
    match save(&state, &id, &target, None, "rollback", None).await {
        Ok(Ok(())) => {}
        // A save that lost to another one is reported, not sent over it.
        Ok(Err(r)) => return r,
        Err(_) => return storage_error(),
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
        Ok(Ok(())) => {
            // A hardware change of the discarded plan that has not reached the
            // Node is not repeated by later changes (review P1).
            if config::discard_pending_hardware(&state.commander, &id, state.clock.now())
                .await
                .is_err()
            {
                return storage_error();
            }
            get(State(state), Path(id)).await
        }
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

    /// Follow-up review P1: a reconciliation working from a snapshot read
    /// before another request changed the plan does not overwrite that
    /// change; it reads the plan again instead.
    #[tokio::test]
    async fn a_stale_reconciliation_does_not_overwrite_a_newer_plan() {
        let a = crate::api::testsupport::TestApi::start().await;
        a.with_node().await;
        let empty = json!({"components": []}).to_string();
        sqlx::query("INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at,sent_version,sent_json,sent_at) VALUES('node-01',1,?,1,8,?,1)")
            .bind(&empty)
            .bind(&empty)
            .execute(a.db.pool())
            .await
            .unwrap();
        let mut old = stored(&a.db, "node-01").await.unwrap().unwrap();
        // Another request sends revision 2 meanwhile.
        sqlx::query("UPDATE node_component_plans SET revision=2,sent_version=9,sent_at=2 WHERE node_id='node-01'")
            .execute(a.db.pool())
            .await
            .unwrap();
        let node = json!({"config": {"rejected": null}, "reported_at": null});
        // Long after the old sending: the old snapshot would record a failure.
        a.clock.advance(chrono::Duration::hours(1));
        reconcile(&a.state, "node-01", &node, &mut old)
            .await
            .unwrap();
        let (revision, sent, problem): (i64, Option<i64>, Option<String>) = sqlx::query_as(
            "SELECT revision,sent_version,problem FROM node_component_plans WHERE node_id='node-01'",
        )
        .fetch_one(a.db.pool())
        .await
        .unwrap();
        assert_eq!((revision, sent, problem), (2, Some(9), None));
        assert_eq!((old.revision, old.sent_version), (2, Some(9)), "read again");
        let history: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM node_config_history WHERE node_id='node-01' AND event='failed'",
        )
        .fetch_one(a.db.pool())
        .await
        .unwrap();
        assert_eq!(history, 0, "no history for a write that did not happen");
    }

    /// Follow-up review P1: a plan is applied only when the Node applied a
    /// block holding every field the plan sent. Version 9 carried the plan's
    /// block cut down to the SHT45 (the Node listed fewer features); the Node
    /// applying it leaves the plan sending. Version 10 with the whole block
    /// confirms it.
    #[tokio::test]
    async fn a_cut_down_block_does_not_confirm_the_plan() {
        let a = crate::api::testsupport::TestApi::start().await;
        a.with_node().await;
        let empty = json!({"components": []}).to_string();
        sqlx::query("INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at,sent_version,sent_json,sent_at) VALUES('node-01',1,?,1,8,?,?)")
            .bind(&empty)
            .bind(&empty)
            .bind(a.clock.now().timestamp_millis())
            .execute(a.db.pool())
            .await
            .unwrap();
        let version = |v: i64, block: Value| {
            let payload = json!({
                "config_version": v, "telemetry_interval_seconds": 300,
                "pump": {"ml_per_second": 1.0, "enabled": false},
                "tank": {"min_percent": 15.0},
                "sensors": {"soil": true, "weight": false, "tank": true, "leak": true},
                "peripherals": block,
            });
            sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,created_at) VALUES('node-01',?,?,1,'change','enqueued',1)")
                .bind(v)
                .bind(payload.to_string())
        };
        for (v, block) in [
            (8, json!({"sht45": true, "rain": true})),
            (9, json!({"sht45": true})),
            (10, json!({"sht45": true, "rain": true})),
        ] {
            version(v, block).execute(a.db.pool()).await.unwrap();
        }
        let applied = |v: i64| {
            sqlx::query("UPDATE nodes SET applied_config_version=? WHERE node_id='node-01'").bind(v)
        };
        applied(9).execute(a.db.pool()).await.unwrap();
        let (_, v) = a.get("/api/v1/nodes/node-01/components/plan").await;
        assert_eq!(v["status"], "applying", "{v}");
        applied(10).execute(a.db.pool()).await.unwrap();
        let (_, v) = a.get("/api/v1/nodes/node-01/components/plan").await;
        assert!(v["sent"].is_null(), "{v}");
        assert_eq!(v["applied"], json!({"components": []}));
    }

    #[test]
    fn covers_compares_every_field_the_plan_set() {
        use rhizo_mqtt_contract::payload::PeripheralConfig;
        let sent = PeripheralConfig {
            sht45: Some(true),
            rain: Some(true),
            ..PeripheralConfig::default()
        };
        let cut = PeripheralConfig {
            sht45: Some(true),
            ..PeripheralConfig::default()
        };
        let more = PeripheralConfig {
            veml7700: Some(true),
            ..sent
        };
        assert!(!covers(&cut, &sent));
        assert!(covers(&sent, &sent) && covers(&more, &sent));
        let changed = PeripheralConfig {
            rain: Some(false),
            ..sent
        };
        assert!(!covers(&changed, &sent));
    }

    /// Review P2: the plan view names the driver of every model a form can
    /// choose, so a row whose model was just changed shows that driver's
    /// fields before the plan is saved.
    #[tokio::test]
    async fn the_plan_view_names_the_driver_of_every_choosable_model() {
        let a = crate::api::testsupport::TestApi::start().await;
        a.with_node().await;
        let (_, made) = a
            .json(
                "POST",
                "/api/v1/hardware/models",
                json!({"name": "Shelf scale", "category": "sensor", "interfaces": ["i2c"],
                       "driver_model": "nau7802"}),
            )
            .await;
        let own = made["model_id"].as_str().unwrap().to_owned();
        let (_, v) = a.get("/api/v1/nodes/node-01/components/plan").await;
        assert_eq!(v["model_drivers"][own.as_str()], "nau7802");
        assert_eq!(v["model_drivers"]["dfr0563"], "max17043");
        assert!(v["model_drivers"]["sht45"].is_null(), "its own driver");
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
