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
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_board_resources::models;
use rhizo_storage::HubDb;
use serde::Deserialize;
use serde_json::{Value, json};

// The parts of planning, one module each (MOD-13); this module keeps the
// types, storage, reconciliation and the REST handlers.
pub use crate::hardware::plan::{GaugeWanted, Plan, ScaleWanted, Wanted};
#[cfg(test)]
use crate::hardware::store::covers;
pub(crate) use crate::hardware::store::record;
use crate::hardware::store::{self as plan_store, Observation, Stored, stored};

// Planning itself lives in `crate::hardware` (MOD-13): model resolution,
// what is there, validation, the diff and the block for the Node. This
// module keeps the REST handlers and the views.
use crate::hardware::board::*;
use crate::hardware::checks::*;
use crate::hardware::diff::*;
pub(crate) use crate::hardware::models::battery_profile;
use crate::hardware::models::*;
use crate::hardware::observed::*;
use crate::hardware::service;

/// The wanted plan of a Node: stored, or what is there now.
pub(super) async fn desired(
    state: &ApiState,
    node_id: &str,
    node: &Value,
) -> Result<Plan, sqlx::Error> {
    Ok(stored(&state.db, node_id).await?.map_or_else(
        || observed_plan(&ObservedNode::from_view(node)),
        |s| s.desired,
    ))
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
fn plan_status(s: Option<&Stored>, changes: &[PlanChange]) -> &'static str {
    match s {
        Some(s) if s.sent_version.is_some() => match s.problem.as_deref() {
            Some("rejected") => "rejected",
            Some(_) => "failed",
            None => "applying",
        },
        _ if changes.iter().any(|c| c.how != Delivery::Hub) => "pending",
        _ => "applied",
    }
}

async fn view(state: &ApiState, node_id: &str) -> Result<Option<Value>, sqlx::Error> {
    let Some(node) = node_or_expected(state, node_id).await? else {
        return Ok(None);
    };
    // What the Node reports, read once (MOD-13); `node` stays for the
    // view's own fields (reported time, refusal).
    let observed = ObservedNode::from_view(&node);
    let there = observed_plan(&observed);
    let mut s = stored(&state.db, node_id).await?;
    if let Some(s) = s.as_mut() {
        let seen = Observation {
            observed: there.clone(),
            reported_at: node["reported_at"]
                .as_str()
                .and_then(super::support::parse_timestamp),
        };
        plan_store::reconcile(
            &state.db,
            node_id,
            &seen,
            state.clock.now().timestamp_millis(),
            s,
        )
        .await?;
    }
    let desired = s
        .as_ref()
        .map_or_else(|| there.clone(), |s| s.desired.clone());
    let applied = s.as_ref().and_then(|s| s.applied.clone());
    let remote = remote(&observed);
    let before = applied.as_ref().unwrap_or(&there);
    // Every model of this view, resolved once (MOD-13).
    let resolved = Models::load(&state.db).await?;
    let changes = changes_with(&resolved, &desired, &there, before, remote);
    let issues = check_with(&state.db, &resolved, &desired, &observed).await?;
    let board = catalog::entry("board", observed.board.as_deref());
    let status = plan_status(s.as_ref(), &changes);
    let rejection = (status == "rejected").then(|| node["config"]["rejected"].clone());
    let placements = placements_with(&resolved, &desired, &observed);
    let table = board_table(&observed);
    // The driver each wanted Component stands for, so a form shows a linked
    // owner model the settings of its driver (MOD-02).
    let drivers: serde_json::Map<String, Value> = resolved
        .keys(&desired)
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
    // The owner's models from the same resolution as the rest of the view.
    for id in resolved.own_ids() {
        let m = resolved.get(id);
        if m.key != id {
            model_drivers.insert(id.to_owned(), Value::String(m.key));
        }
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
        "ready": !blocks(&issues),
    })))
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
) -> Result<Result<i64, Response>, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    Ok(
        match plan_store::save(&state.db, node_id, plan, revision, (event, detail), now).await? {
            Ok(saved) => Ok(saved),
            Err(changed) => Err(error_with(
                StatusCode::CONFLICT,
                "plan_changed",
                "the plan was changed elsewhere; load it again",
                json!({"revision": changed.revision}),
            )),
        },
    )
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
        Ok(Ok(saved)) => saved_view(&state, &id, saved).await,
        Ok(Err(r)) => r,
        Err(_) => storage_error(),
    }
}

/// The plan view after a save, with `saved_revision`: the revision this
/// request committed (sixth review P1-04). The view itself is read after
/// the save, so another save in between shows in `revision`; a page applies
/// `saved_revision`, which is then refused as changed instead of sending
/// the other operator's plan.
pub(super) async fn saved_view(state: &ApiState, id: &str, saved: i64) -> Response {
    match view(state, id).await {
        Ok(Some(mut v)) => {
            v["saved_revision"] = json!(saved);
            Json(v).into_response()
        }
        Ok(None) => error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => storage_error(),
    }
}

/// The plan revision a mutating request was made against (fifth review
/// P2-03): a plan saved since makes it a conflict, so a page that shows an
/// older plan never applies, rolls back or discards a newer one. 0 when no
/// plan is stored.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expect {
    revision: i64,
}

fn plan_changed(revision: i64) -> Response {
    error_with(
        StatusCode::CONFLICT,
        "plan_changed",
        "the plan was changed elsewhere; load it again",
        json!({"revision": revision}),
    )
}

/// The plan operations' refusals as the documented error envelope.
fn refused(r: service::Refusal) -> Response {
    use service::Refusal as R;
    match r {
        R::Changed(revision) => plan_changed(revision),
        R::Invalid(issues) => error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "plan_invalid",
            "the plan has errors; nothing was sent",
            json!({"issues": issues}),
        ),
        R::Watering => error(
            StatusCode::CONFLICT,
            "watering_in_progress",
            "a watering command of this Node is open; nothing was sent",
        ),
        R::SoilAddress(component) => error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "soil_address_needed",
            "a soil probe needs its Modbus address; nothing was sent",
            json!({"component_id": component}),
        ),
        R::Contract(rejection) => error(
            StatusCode::UNPROCESSABLE_ENTITY,
            rejection.code(),
            &rejection.message(),
        ),
        R::PumpNotReleased(n) => super::support::pump_not_released(&n),
        R::Broker => error(
            StatusCode::SERVICE_UNAVAILABLE,
            "broker_unavailable",
            "the broker is unavailable; the change is kept and sent when it is back",
        ),
        R::Storage => storage_error(),
    }
}

/// The connected Node a plan operation acts on, or its refusal.
async fn connected(state: &ApiState, id: &str) -> Result<Value, Response> {
    match hardware::one(state, id).await {
        Ok(Some(n)) => Ok(n),
        Ok(None) => Err(match node_or_expected(state, id).await {
            Ok(Some(_)) => error(
                StatusCode::CONFLICT,
                "node_not_connected",
                "the Node has not connected yet; the plan is kept for it",
            ),
            Ok(None) => error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
            Err(_) => storage_error(),
        }),
        Err(_) => Err(storage_error()),
    }
}

fn ctx(state: &ApiState) -> service::Ctx<'_> {
    service::Ctx {
        db: &state.db,
        commander: &state.commander,
        now: state.clock.now(),
    }
}

/// Runs one plan operation on a connected Node and answers with the plan.
async fn operate<'a, F, Fut>(state: &'a ApiState, id: &'a str, op: F) -> Response
where
    F: FnOnce(service::Ctx<'a>, ObservedNode) -> Fut,
    Fut: std::future::Future<Output = Result<(), service::Refusal>>,
{
    let node = match connected(state, id).await {
        Ok(n) => n,
        Err(r) => return r,
    };
    match op(ctx(state), ObservedNode::from_view(&node)).await {
        Ok(()) => get(State(state.clone()), Path(id.to_owned())).await,
        Err(r) => refused(r),
    }
}

/// `POST /nodes/{id}/components/plan/apply` with `{"revision"}`
/// ([`service::apply`]).
pub async fn apply(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(expect): Json<Expect>,
) -> Response {
    let node_id = id.clone();
    operate(&state, &id, |c, node| async move {
        service::apply(&c, &node_id, &node, expect.revision).await
    })
    .await
}

/// `POST /nodes/{id}/components/plan/rollback` with `{"revision"}`
/// ([`service::rollback`]).
pub async fn rollback(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(expect): Json<Expect>,
) -> Response {
    let node_id = id.clone();
    operate(&state, &id, |c, node| async move {
        service::rollback(&c, &node_id, &node, expect.revision).await
    })
    .await
}

/// `POST /nodes/{id}/components/plan/discard` with `{"revision"}`
/// ([`service::discard`]).
pub async fn discard(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(expect): Json<Expect>,
) -> Response {
    let node_id = id.clone();
    operate(&state, &id, |c, node| async move {
        service::discard(&c, &node_id, &node, expect.revision).await
    })
    .await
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
    if !service::is_sensor(&ObservedNode::from_view(&node), &component) {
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
    use crate::hardware::checks::{PlanIssue, Severity};
    use crate::hardware::configuration::{gauge_block, peripherals};
    use crate::hardware::usb::provision;
    use rhizo_board_resources::boards;
    use rhizo_mqtt_contract::payload::PeripheralConfig;

    /// Changes written as the plan view shows them.
    fn typed(list: Vec<Value>) -> Vec<PlanChange> {
        list.into_iter()
            .map(|c| serde_json::from_value(c).unwrap())
            .collect()
    }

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
        let pending: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "leak-1", "model": "sen0454", "how": "node_config"}),
        ]);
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
        let pending: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "soil-1", "model": "sen0601", "how": "node_config"}),
            json!({"kind": "add", "component_id": "light-2", "model": "dfr0457", "how": "node_config"}),
            json!({"kind": "remove", "component_id": "pump-0", "model": "dfr0523", "how": "node_config"}),
        ]);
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
        let pending: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "scale-1", "model": "nau7802", "how": "node_config"}),
            json!({"kind": "add", "component_id": "kit-1", "model": "kit0176", "how": "node_config"}),
        ]);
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
        let seen = observed_plan(&ObservedNode::from_view(&node));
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
            !issues.iter().any(|i| i.severity == Severity::Error),
            "{issues:?}"
        );
        let two = Plan {
            components: vec![w("scale-0", "nau7802"), w("scale-2", "nau7802")],
        };
        let issues = check(&a.db, &two, &node).await.unwrap();
        assert!(
            issues
                .iter()
                .any(|i| i.code == "i2c_conflict" || i.code == "interface_limit"),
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

    /// MOD-07: the catalog and the model and board tables agree on what
    /// each part is, in both directions: the bus, the I2C addresses a part
    /// may have, whether and with which Node feature `node.config` changes
    /// it, and every board with its chip. Physical evidence stays in the
    /// catalog's `support` and is not compared.
    #[test]
    fn the_catalog_and_the_tables_agree_on_every_fact() {
        use rhizo_board_resources::models::{Need, Remote};
        for m in models::MODELS {
            let Some((_, e)) = catalog::known(m.key) else {
                continue; // `fake`: listed, never shown.
            };
            let setup = &e["setup"];
            let (how, feature) = (setup["how"].as_str(), setup["feature"].as_str());
            let expected = match m.remote {
                Remote::Peripherals => (Some("node_config"), Some("config.peripherals")),
                Remote::Hardware => (Some("node_config"), Some("config.hardware")),
                Remote::Gauge => (Some("node_config"), Some("config.gauge")),
                Remote::Local | Remote::RemovalOnly => (how.filter(|h| *h != "node_config"), None),
            };
            assert_eq!((how, feature), expected, "{}: remote {:?}", m.key, m.remote);
            match m.need {
                Need::I2c { allowed, default } => {
                    assert_eq!(e["bus"], "i2c", "{}", m.key);
                    let address = setup["parameters"]
                        .as_array()
                        .and_then(|p| p.iter().find(|p| p["key"] == "address"))
                        .unwrap_or_else(|| panic!("{} lists no address", m.key));
                    let listed: Vec<u64> = address["allowed"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .filter_map(Value::as_u64)
                        .collect();
                    let table: Vec<u64> = allowed.iter().map(|a| u64::from(*a)).collect();
                    assert_eq!(listed, table, "{}: addresses", m.key);
                    assert_eq!(address["default"], u64::from(default), "{}", m.key);
                }
                Need::Rs485 => assert_eq!(e["bus"], "rs485_modbus", "{}", m.key),
                _ => {}
            }
        }
        // The other direction: a catalog part sent over `node.config` has
        // its row, with the same class.
        for (kind, id, e) in catalog::shown() {
            if kind == "board" || e["setup"]["how"] != "node_config" {
                continue;
            }
            let key = e["driver_model"].as_str().unwrap_or(id);
            let spec = models::spec(key).unwrap_or_else(|| panic!("{id}: no row for {key}"));
            // The exact class, also for a commercial module that names its
            // driver: the feature it takes is the driver's.
            let class = match e["setup"]["feature"].as_str() {
                Some("config.peripherals") => Remote::Peripherals,
                Some("config.hardware") => Remote::Hardware,
                Some("config.gauge") => Remote::Gauge,
                other => panic!("{id}: sent remotely with feature {other:?}"),
            };
            assert_eq!(spec.remote, class, "{id} (driver {key})");
        }
        // Boards: every board with a firmware table is in the catalog with
        // its chip and marked implemented, and every implemented board has
        // a table.
        let catalog: Value =
            serde_json::from_str(include_str!("../../../../../docs/hardware/catalog.json"))
                .unwrap();
        let listed = catalog["boards"].as_array().unwrap();
        for b in rhizo_board_resources::boards::ALL {
            let entry = listed
                .iter()
                .find(|e| e["board"] == b.id)
                .unwrap_or_else(|| panic!("{} is not in the catalog", b.id));
            assert_eq!(entry["chip"], b.chip.as_str(), "{}", b.id);
            // A board with a firmware table says how far it is: implemented,
            // or planned (the ESP32-S3 boards, M13-046), never nothing.
            let support: Vec<&str> = entry["support"]
                .as_array()
                .map(|l| l.iter().filter_map(Value::as_str).collect())
                .unwrap_or_default();
            assert!(
                support.contains(&"implemented") || support.contains(&"planned"),
                "{}: no support status ({support:?})",
                b.id
            );
        }
        for e in listed {
            let implemented = e["support"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "implemented"));
            let id = e["board"].as_str().unwrap();
            if implemented {
                assert!(
                    rhizo_board_resources::boards::by_id(id).is_some(),
                    "{id} is implemented but has no board table"
                );
            }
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
        // Long after the old sending: the old snapshot would record a failure.
        a.clock.advance(chrono::Duration::hours(1));
        plan_store::reconcile(
            &a.db,
            "node-01",
            &Observation::default(),
            a.clock.now().timestamp_millis(),
            &mut old,
        )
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
        let resolved = crate::hardware::models::Models::load(&a.db).await.unwrap();
        assert_eq!(resolved.get(&own).key, "nau7802");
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
        let codes = |issues: Vec<PlanIssue>| {
            let mut c: Vec<String> = issues
                .iter()
                .filter(|i| i.severity == Severity::Error)
                .map(|i| i.code.clone())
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
                .map(|i| i.code.clone())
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
        let pending: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "air-0", "how": "node_config", "observed_id": null}),
            json!({"kind": "add", "component_id": "pwr-0", "how": "usb", "observed_id": null}),
            json!({"kind": "remove", "component_id": "soil-0", "how": "usb", "observed_id": "soil-0"}),
        ]);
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
        let pending: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "gauge-0", "model": "sparkfun-battery-babysitter", "how": "node_config"}),
        ]);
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
        let gone: Vec<PlanChange> = typed(vec![
            json!({"kind": "remove", "component_id": "gauge-0", "model": "bq27441-g1a", "how": "node_config"}),
        ]);
        let empty = Plan::default();
        assert_eq!(
            peripherals(&empty, &[], &gone, true).unwrap().battery_gauge,
            Some(rhizo_mqtt_contract::payload::GaugeConfig::default())
        );
        let other: Vec<PlanChange> = typed(vec![
            json!({"kind": "add", "component_id": "air-0", "model": "sht45", "how": "node_config"}),
        ]);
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
                .any(|i| i.severity == Severity::Error
                    && i.detail["code"] == "gauge_chemistry_mismatch"),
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
            issues.iter().all(|i| i.severity != Severity::Error),
            "{issues:?}"
        );
        assert!(
            issues
                .iter()
                .any(|i| i.detail["code"] == "connector_polarity_check")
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
        assert_eq!(issues[0].code, "gauge_battery_missing");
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
                .any(|i| i.code == "gauge_address_moved_on_bench")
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
