//! Hardware setup through the Hub (PRD 132, M13-057).
//!
//! Everything here builds on the Component plan of [`super::components`]: the
//! board tables the firmware checks at boot, Nodes registered by hand before
//! they first connect, where a Node stands and what it is for, an automatic
//! suggestion for a plan, the wiring guide of a plan, the history of setups,
//! the calibration of one physical Component and its diagnostics.
//!
//! Nothing here drives an output. A calibration run is the existing
//! `command.calibrate` through the Node's full gate; the result only becomes a
//! pump rate when a person sends the complete pump settings, which is how the
//! pump is enabled anyway (M11-001). A plan restored from the history is only
//! wanted, never sent, and carries no pump permission.
#![allow(missing_docs)]
// Rows are read as plain tuples, one per query, next to the query itself.
#![allow(clippy::type_complexity)]
use super::{
    ApiState, catalog,
    components::{self, Plan, Wanted},
    hardware,
    support::{error, error_with, storage_error, timestamp},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::{HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use rhizo_board_resources::{Unit, boards, pins};
use serde::Deserialize;
use serde_json::{Value, json};

/// Roles a Node can be given.
const ROLES: [&str; 5] = ["watering", "monitoring", "lighting", "camera", "mixed"];

fn bad(code: &str, message: &str) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, code, message)
}

fn short(text: Option<String>, max: usize) -> Option<String> {
    text.map(|t| {
        t.trim()
            .chars()
            .filter(|c| !c.is_control())
            .take(max)
            .collect::<String>()
    })
    .filter(|t| !t.is_empty())
}

// ------------------------------------------------------------------ boards

fn board_json(b: &boards::Board) -> Value {
    let entry = catalog::entry("board", Some(b.id));
    let group = |g: &rhizo_board_resources::Group, always: bool| {
        let other: Vec<String> = g
            .units
            .iter()
            .filter(|u| !matches!(u, Unit::Pin(_)))
            .map(|u| format!("{u:?}"))
            .collect();
        json!({
            "name": g.name, "always": always, "pins": crate::hardware::board::group_pins(b, g.name),
            "units": other, "i2c_addresses": g.i2c_addresses,
        })
    };
    let f = pins::facts(b.chip);
    json!({
        "id": b.id, "name": entry.map(|e| &e["name"]), "chip": b.chip.as_str(),
        "pins_verified": b.pins_verified, "psram_kib": b.resources.psram_kib,
        "status": entry.map_or("unsupported", |e| catalog::status(e)),
        "groups": b.resources.always.iter().map(|g| group(g, true))
            .chain(b.resources.optional.iter().map(|g| group(g, false))).collect::<Vec<_>>(),
        "facts": {"strapping": f.strapping, "usb": f.usb, "flash": f.flash, "adc": f.adc,
            "console": f.console, "source": f.source},
    })
}

/// `GET /hardware/boards`: every board table the firmware has.
pub async fn boards_list() -> Response {
    Json(json!({"boards": boards::ALL.iter().map(board_json).collect::<Vec<_>>()})).into_response()
}

/// `GET /hardware/boards/{id}`.
pub async fn board(Path(id): Path<String>) -> Response {
    boards::by_id(&id).map_or_else(
        || {
            error(
                StatusCode::NOT_FOUND,
                "board_not_found",
                "no resource table for this board",
            )
        },
        |b| Json(board_json(b)).into_response(),
    )
}

// --------------------------------------------------- Nodes and their setup

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Expected {
    node_id: String,
    #[serde(default)]
    name: Option<String>,
    board: String,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    role: Option<String>,
}

/// `GET /nodes/expected`: Nodes registered by hand, and whether they came.
pub async fn expected_list(State(state): State<ApiState>) -> Response {
    let rows: Result<
        Vec<(
            String,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            i64,
            Option<i64>,
        )>,
        _,
    > = sqlx::query_as(
        "SELECT s.node_id, s.name, s.board, s.location, s.role, s.created_at, n.last_seen_at
         FROM node_setup s LEFT JOIN nodes n ON n.node_id = s.node_id
         WHERE s.expected = 1 ORDER BY s.created_at",
    )
    .fetch_all(state.db.pool())
    .await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(id, name, board, location, role, created, seen)| {
            json!({"node_id": id, "name": name, "board": board, "location": location, "role": role,
                "registered_at": timestamp(created), "connected": seen.is_some(),
                "first_seen_at": seen.and_then(timestamp)})
        })
        .collect();
    Json(json!({"nodes": items})).into_response()
}

/// `POST /nodes/expected`: registers a Node before its first connection, so
/// its plan and wiring can be prepared. It still needs its own broker account
/// and provisioning over USB (ADR-012); nothing here creates trust.
pub async fn expected_add(State(state): State<ApiState>, Json(body): Json<Expected>) -> Response {
    if rhizo_mqtt_contract::NodeId::parse(&body.node_id).is_err() {
        return bad(
            "invalid_node_id",
            "a Node id follows the grammar of mqtt-v1 §2",
        );
    }
    if catalog::entry("board", Some(&body.board)).is_none() {
        return bad("unknown_board", "the board is not in the hardware catalog");
    }
    if body.role.as_deref().is_some_and(|r| !ROLES.contains(&r)) {
        return bad("invalid_role", "unknown role");
    }
    let known: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT node_id FROM nodes WHERE node_id=?")
            .bind(&body.node_id)
            .fetch_optional(state.db.pool())
            .await;
    match known {
        Ok(Some(_)) => {
            return error(
                StatusCode::CONFLICT,
                "node_known",
                "this Node is already connected; set it up directly",
            );
        }
        Ok(None) => {}
        Err(_) => return storage_error(),
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query(
        "INSERT INTO node_setup(node_id,name,board,location,role,expected,created_at,updated_at) VALUES(?,?,?,?,?,1,?,?)
         ON CONFLICT(node_id) DO UPDATE SET name=excluded.name, board=excluded.board, location=excluded.location,
             role=excluded.role, expected=1, updated_at=excluded.updated_at",
    )
    .bind(&body.node_id)
    .bind(short(body.name, 60))
    .bind(&body.board)
    .bind(short(body.location, 80))
    .bind(&body.role)
    .bind(now)
    .bind(now)
    .execute(state.db.pool())
    .await;
    if done.is_err() {
        return storage_error();
    }
    (StatusCode::CREATED, Json(json!({"node_id": body.node_id}))).into_response()
}

/// `DELETE /nodes/expected/{id}`.
pub async fn expected_remove(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match sqlx::query("DELETE FROM node_setup WHERE node_id=? AND expected=1")
        .bind(&id)
        .execute(state.db.pool())
        .await
    {
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

/// `GET /nodes/{id}/setup`: where the Node is, its role and how far setup got.
pub async fn setup_get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let node = match components::node_or_expected(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let row: Result<
        Option<(
            Option<String>,
            Option<String>,
            Option<String>,
            Option<String>,
            Option<i64>,
        )>,
        _,
    > = sqlx::query_as(
        "SELECT location, role, notes, name, setup_done_at FROM node_setup WHERE node_id=?",
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await;
    let Ok(row) = row else { return storage_error() };
    // A name given at registration becomes the Node's name when it connects.
    if node["expected"] != true
        && let Some((_, _, _, Some(name), _)) = &row
        && node["name"].is_null()
    {
        let _ = sqlx::query("UPDATE nodes SET name=? WHERE node_id=? AND name IS NULL")
            .bind(name)
            .bind(&id)
            .execute(state.db.pool())
            .await;
        let _ = sqlx::query("UPDATE node_setup SET expected=0 WHERE node_id=?")
            .bind(&id)
            .execute(state.db.pool())
            .await;
    }
    let (location, role, notes, _, done) = row.unwrap_or_default();
    Json(json!({
        "node_id": id, "expected": node["expected"] == true, "state": node["state"],
        "name": node["name"], "board": node["board"], "firmware": node["firmware"],
        "simulated": node["simulated"], "commands": node["commands"],
        "location": location, "role": role, "notes": notes,
        "setup_done_at": done.and_then(timestamp), "roles": ROLES,
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetupBody {
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    role: Option<String>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    setup_done: Option<bool>,
}

/// `PUT /nodes/{id}/setup`.
pub async fn setup_put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<SetupBody>,
) -> Response {
    if body.role.as_deref().is_some_and(|r| !ROLES.contains(&r)) {
        return bad("invalid_role", "unknown role");
    }
    match components::node_or_expected(&state, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    }
    let now = state.clock.now().timestamp_millis();
    let done = body.setup_done.map(|d| d.then_some(now));
    let result = sqlx::query(
        "INSERT INTO node_setup(node_id,location,role,notes,setup_done_at,created_at,updated_at) VALUES(?1,?2,?3,?4,?5,?6,?6)
         ON CONFLICT(node_id) DO UPDATE SET location=excluded.location, role=excluded.role, notes=excluded.notes,
             setup_done_at=CASE WHEN ?7 THEN excluded.setup_done_at ELSE node_setup.setup_done_at END,
             updated_at=excluded.updated_at",
    )
    .bind(&id)
    .bind(short(body.location, 80))
    .bind(&body.role)
    .bind(short(body.notes, 500))
    .bind(done.flatten())
    .bind(now)
    .bind(done.is_some())
    .execute(state.db.pool())
    .await;
    if result.is_err() {
        return storage_error();
    }
    setup_get(State(state), Path(id)).await
}

// ----------------------------------------------------------- suggestions

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SuggestBody {
    /// The plan to complete; the stored wanted one when absent.
    #[serde(default)]
    components: Option<Vec<Wanted>>,
    /// Models to add, each with a new id.
    #[serde(default)]
    add: Vec<String>,
}

fn fresh_id(model: &str, taken: &[String]) -> String {
    let base: String = model
        .split(['-', '_'])
        .next()
        .unwrap_or("part")
        .chars()
        .filter(char::is_ascii_alphanumeric)
        .take(12)
        .collect();
    let base = if base.is_empty() {
        "part".to_owned()
    } else {
        base
    };
    (1..)
        .map(|n| format!("{base}-{n}"))
        .find(|id| !taken.contains(id))
        .unwrap_or(base)
}

/// `POST /nodes/{id}/components/plan/suggest`: fills in what a person did not
/// choose: ids, I2C and Modbus addresses and light channels, from the board's
/// table. Stores nothing; the answer is a plan to look at and change.
pub async fn suggest(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<SuggestBody>,
) -> Response {
    let node = match components::node_or_expected(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let mut list = match body.components {
        Some(c) => c,
        None => match components::desired(&state, &id, &node).await {
            Ok(p) => p.components,
            Err(_) => return storage_error(),
        },
    };
    if body.add.len() > 16 || list.len() + body.add.len() > 32 {
        return bad("invalid_plan", "at most 32 Components");
    }
    for model in body.add {
        let taken: Vec<String> = list.iter().map(|w| w.id.clone()).collect();
        list.push(Wanted {
            id: fresh_id(&model, &taken),
            model,
            address: None,
            pins: Vec::new(),
            point: None,
            channel: None,
            role: None,
            scale: None,
            gauge: None,
            enabled: true,
        });
    }
    let mut plan = Plan { components: list };
    let Ok(resolved) = crate::hardware::models::Models::load(&state.db).await else {
        return storage_error();
    };
    let keys = resolved.keys(&plan);
    let mut notes: Vec<Value> = Vec::new();
    let observed = crate::hardware::observed::ObservedNode::from_view(&node);
    if let Some(table) = crate::hardware::board::board_table(&observed) {
        let checked = crate::hardware::board::resource_check(table, &plan, &keys, true);
        for p in &checked.placements {
            if let Some(w) = plan
                .components
                .iter_mut()
                .find(|w| w.id == p.id && !seen_ids(&node).contains(&w.id))
            {
                if w.address.is_none() && p.group == Some("i2c") {
                    w.address = p.address.map(u16::from);
                }
                if w.channel.is_none() {
                    w.channel = p.channel;
                }
            }
        }
        for f in &checked.found {
            notes.push(json!({"code": "not_placed", "detail": format!("{f:?}")}));
        }
    } else {
        notes.push(json!({"code": "resources_unknown"}));
    }
    // Only what is new gets a value: what the Node reports keeps its own.
    let seen: Vec<&str> = node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str())
        .collect();
    // Modbus: the lowest free address for each new RS485 part without one.
    let mut used: Vec<u16> = plan.components.iter().filter_map(|w| w.address).collect();
    for (w, (_, key)) in plan.components.iter_mut().zip(&keys) {
        let rs485 = rhizo_board_resources::models::spec(key)
            .is_some_and(|s| s.need == rhizo_board_resources::models::Need::Rs485);
        if rs485 && w.address.is_none() && !seen.contains(&w.id.as_str()) {
            let start = if key == "sen0641" { 10 } else { 1 };
            if let Some(a) = (start..=247).find(|a| !used.contains(a)) {
                w.address = Some(a);
                used.push(a);
            }
        }
    }
    Json(json!({"components": plan.components, "notes": notes})).into_response()
}

fn seen_ids(node: &Value) -> Vec<String> {
    node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .collect()
}

// ----------------------------------------------------------- the history

/// `GET /nodes/{id}/components/plan/history`: newest first.
pub async fn history(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let rows: Result<Vec<(i64, i64, String, Option<i64>, Option<i64>, Option<String>, Option<String>)>, _> = sqlx::query_as(
        "SELECT id, at, event, revision, config_version, plan_json, detail FROM node_config_history WHERE node_id=? ORDER BY id DESC LIMIT 100",
    )
    .bind(&id)
    .fetch_all(state.db.pool())
    .await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|(hid, at, event, revision, version, plan, detail)| {
            json!({"id": hid, "at": timestamp(at), "event": event, "revision": revision,
                "config_version": version, "detail": detail,
                "plan": plan.and_then(|p| serde_json::from_str::<Value>(&p).ok())})
        })
        .collect();
    Json(json!({"node_id": id, "history": items})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RestoreBody {
    history_id: i64,
    #[serde(default)]
    revision: Option<i64>,
}

/// `POST /nodes/{id}/components/plan/restore`: makes the plan of a history
/// row the wanted one again. It is checked like any plan and sent only by
/// `apply`; a pump stays as it is, so no earlier permission comes back.
pub async fn restore(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<RestoreBody>,
) -> Response {
    let plan: Result<Option<Option<String>>, _> =
        sqlx::query_scalar("SELECT plan_json FROM node_config_history WHERE node_id=? AND id=?")
            .bind(&id)
            .bind(body.history_id)
            .fetch_optional(state.db.pool())
            .await;
    let plan = match plan {
        Ok(Some(Some(p))) => serde_json::from_str::<Plan>(&p).ok(),
        Ok(_) => None,
        Err(_) => return storage_error(),
    };
    let Some(plan) = plan else {
        return error(
            StatusCode::NOT_FOUND,
            "history_not_found",
            "no plan in this history row",
        );
    };
    let detail = body.history_id.to_string();
    match components::save(&state, &id, &plan, body.revision, "restored", Some(&detail)).await {
        Ok(Ok(saved)) => components::saved_view(&state, &id, saved).await,
        Ok(Err(r)) => r,
        Err(_) => storage_error(),
    }
}

// ------------------------------------------------------------ the wiring

#[derive(Deserialize, Default)]
pub struct WiringQuery {
    /// `1` for a file to save.
    #[serde(default)]
    download: Option<String>,
}

/// Where a part contact goes, in words the guide shows.
fn target(to: &str, pins: &[Value]) -> Value {
    match pins.iter().find(|p| p["role"] == to) {
        Some(p) => json!({"kind": "board_pin", "pin": p["pin"], "role": to, "notes": p["notes"]}),
        None => match to {
            "3v3" | "gnd" => json!({"kind": "board_rail", "rail": to}),
            "supply" | "supply_gnd" | "load_supply" | "load" | "motor" | "battery"
            | "battery_gnd" | "vsys" => {
                json!({"kind": "supply", "rail": to})
            }
            t if t.starts_with("via:") => json!({"kind": "via", "pin": &t[4..]}),
            other => json!({"kind": "board_pin", "role": other, "pin": null}),
        },
    }
}

/// `GET /nodes/{id}/components/plan/wiring`: how to connect the wanted
/// setup, step by step. Generated from the board table, the catalog and the
/// Bench Wiring part descriptions; **never verified** by being generated.
pub async fn wiring(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(q): Query<WiringQuery>,
) -> Response {
    let node = match components::node_or_expected(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let Ok(plan) = components::desired(&state, &id, &node).await else {
        return storage_error();
    };
    // One resolution for the whole page (MOD-13): placements and steps.
    let Ok(resolved) = crate::hardware::models::Models::load(&state.db).await else {
        return storage_error();
    };
    let observed = crate::hardware::observed::ObservedNode::from_view(&node);
    let placements = crate::hardware::board::placements_with(&resolved, &plan, &observed);
    let table = crate::hardware::board::board_table(&observed);
    let mut steps = Vec::new();
    let mut extra: Vec<String> = Vec::new();
    let mut generic: Vec<String> = Vec::new();
    let mut warnings: Vec<Value> = Vec::new();
    for w in plan.components.iter().filter(|w| w.enabled) {
        let key = resolved.get(&w.model).key;
        let entry = catalog::known(&key).map(|(_, e)| e);
        let setup = entry.map_or(&Value::Null, |e| &e["setup"]);
        let placed = placements
            .iter()
            .find(|p| p["component_id"] == w.id.as_str());
        let pins: Vec<Value> = placed
            .and_then(|p| p["pins"].as_array().cloned())
            .unwrap_or_default();
        let details: Option<Value> = match entry.and_then(|e| e["bench_type"].as_str()) {
            Some(bench) => sqlx::query_scalar::<_, String>(
                "SELECT details_json FROM part_details WHERE bench_type=?",
            )
            .bind(bench)
            .fetch_optional(state.db.pool())
            .await
            .ok()
            .flatten()
            .and_then(|t| serde_json::from_str(&t).ok()),
            None => None,
        };
        let connections: Vec<Value> = setup["connections"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|c| {
                let part_pin = c["part"].as_str().unwrap_or_default();
                let known = details.as_ref().map(|d| {
                    d["pins"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .any(|p| p["name"] == part_pin || p["id"] == part_pin)
                });
                // `label` when the printed name is ambiguous, as two GNDs.
                json!({"part_pin": c["label"].as_str().unwrap_or(part_pin),
                    "to": target(c["to"].as_str().unwrap_or_default(), &pins),
                    "part_pin_known": known})
            })
            .collect();
        // Resistors, supplies and fuses the part needs, by kind: never a
        // catalog entry, always named in the guide.
        for x in setup["extras"].as_array().into_iter().flatten() {
            if let Some(x) = x.as_str()
                && !generic.iter().any(|g| g == x)
            {
                generic.push(x.to_owned());
            }
        }
        for r in setup["requires"].as_array().into_iter().flatten() {
            if let Some(r) = r.as_str()
                && !extra.iter().any(|e| e == r)
                && !plan.components.iter().any(|o| o.model == r)
            {
                extra.push(r.to_owned());
                // A converter between the board and the part sits on the
                // part's own pins: its board side is wired to them.
                if setup["via"] == r
                    && let Some((_, e)) = catalog::known(r)
                {
                    let module: Vec<Value> = e["setup"]["connections"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(|c| {
                            json!({"part_pin": c["part"], "to": target(c["to"].as_str().unwrap_or_default(), &pins),
                                "part_pin_known": null})
                        })
                        .collect();
                    steps.push(json!({
                        "component_id": format!("{}-{r}", w.id), "model": r, "name": e["name"],
                        "status": catalog::status(e), "group": placed.map(|p| &p["group"]),
                        "board_pins": pins, "connections": module, "how": e["setup"]["how"],
                        "provision": [], "walkthrough": e["setup"]["walkthrough"], "converter_for": w.id,
                    }));
                }
            }
        }
        if setup["logic"] == "unknown" {
            warnings.push(json!({"component_id": w.id, "code": "logic_unknown"}));
        }
        if setup["safety"] == "actuator" {
            warnings.push(json!({"component_id": w.id, "code": "actuator_power_last"}));
        }
        if pins.iter().any(|p| {
            p["notes"]
                .as_array()
                .is_some_and(|n| n.iter().any(|x| x == "strapping"))
        }) {
            warnings.push(json!({"component_id": w.id, "code": "strapping_pin"}));
        }
        steps.push(json!({
            "component_id": w.id, "model": w.model, "name": entry.map(|e| &e["name"]),
            "status": entry.map_or("unsupported", |e| catalog::status(e)),
            "group": placed.map(|p| &p["group"]), "address": placed.map(|p| &p["address"]),
            "channel": placed.map(|p| &p["channel"]),
            "board_pins": pins, "connections": connections,
            "via": setup["via"], "how": setup["how"], "provision": setup["provision"],
            "supply": details.as_ref().map(|d| &d["supply"]),
            "part_warnings": details.as_ref().map(|d| &d["warnings"]),
            "requirements": details.as_ref().map(|d| &d["requirements"]),
            "walkthrough": setup["walkthrough"],
            // How sure the pinout is, and where sources disagree: both go to
            // the person, never resolved by guessing (M13-057).
            "pinout": setup["pinout"], "conflicts": setup["conflicts"], "checks": setup["checks"],
        }));
    }
    let drawing: Option<(String, i64)> =
        sqlx::query_as("SELECT revision, synced_at FROM node_wiring WHERE node_id=?")
            .bind(&id)
            .fetch_optional(state.db.pool())
            .await
            .ok()
            .flatten();
    let guide = json!({
        "kind": "rhizo-wiring-guide", "version": 1,
        "node_id": id, "board": node["board"], "generated_at": timestamp(state.clock.now().timestamp_millis()),
        "verified": false,
        "pins_verified": table.map(|t| t.pins_verified),
        "board_resources": table.is_some(),
        "common_ground": true,
        "power_last": true,
        "steps": steps,
    "extra_parts": extra.iter().map(|p| json!({"part": p, "name": catalog::known(p).map(|(_, e)| &e["name"])}))
            .chain(generic.iter().map(|g| json!({"part": g, "name": null, "generic": true})))
            .collect::<Vec<_>>(),
        "warnings": warnings,
        "drawing": drawing.map(|(revision, at)| json!({"revision": revision, "synced_at": timestamp(at)})),
        "walkthrough_base": "http://localhost:8765/documents/",
    });
    let mut response = Json(guide).into_response();
    if q.download.as_deref() == Some("1") {
        let name = format!(
            "attachment; filename=\"wiring-{}.json\"",
            id.replace(|c: char| !c.is_ascii_alphanumeric() && c != '-', "_")
        );
        if let Ok(v) = HeaderValue::from_str(&name) {
            response
                .headers_mut()
                .insert(header::CONTENT_DISPOSITION, v);
        }
    }
    response
}

// ------------------------------------------------------------ calibration

/// The piece a Component is now.
async fn unit(
    state: &ApiState,
    node: &str,
    component: &str,
) -> Result<(i64, Option<i64>), sqlx::Error> {
    let row: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT unit, replaced_at FROM component_units WHERE node_id=? AND component_id=?",
    )
    .bind(node)
    .bind(component)
    .fetch_optional(state.db.pool())
    .await?;
    Ok(row.unwrap_or((1, None)))
}

fn find_component<'a>(node: &'a Value, id: &str) -> Option<&'a Value> {
    node["components"]
        .as_array()?
        .iter()
        .find(|c| c["id"] == id)
}

/// The kind of calibration a Component has, from its catalog entry.
fn calibration_kind(c: &Value) -> Option<&'static str> {
    let model = c["model"].as_str()?;
    match catalog::known(model)?.1["setup"]["calibration"].as_str()? {
        "pump_rate" => Some("pump_rate"),
        "soil_reference" => Some("soil_reference"),
        "scale_factor" => Some("scale_factor"),
        _ => None,
    }
}

type CalRow = (
    String,
    String,
    Option<String>,
    i64,
    String,
    String,
    String,
    Option<String>,
    i64,
    i64,
);

fn cal_json(r: &CalRow, current_unit: i64, model: Option<&str>) -> Value {
    let (cid, kind, m, u, source, st, samples, result, created, updated) = r;
    json!({
        "calibration_id": cid, "kind": kind, "model": m, "unit": u, "source": source, "state": st,
        "samples": serde_json::from_str::<Value>(samples).unwrap_or(Value::Null),
        "result": result.as_ref().and_then(|t| serde_json::from_str::<Value>(t).ok()),
        "created_at": timestamp(*created), "updated_at": timestamp(*updated),
        // Another piece, or another model: never used for this one.
        "applies": *u == current_unit && m.as_deref() == model,
    })
}

async fn rows(state: &ApiState, node: &str, component: &str) -> Result<Vec<CalRow>, sqlx::Error> {
    sqlx::query_as("SELECT calibration_id,kind,model,unit,source,state,samples_json,result_json,created_at,updated_at FROM component_calibrations WHERE node_id=? AND component_id=? ORDER BY created_at DESC LIMIT 50")
        .bind(node)
        .bind(component)
        .fetch_all(state.db.pool())
        .await
}

fn cup_runs(samples: &Value) -> Vec<rhizo_domain::calibration::CupRun> {
    samples
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|s| {
            Some(rhizo_domain::calibration::CupRun {
                measured_ml: s["measured_ml"].as_f64()?,
                run_ms: s["run_ms"].as_u64()?,
            })
        })
        .collect()
}

fn estimate(samples: &Value, range: Option<[u16; 2]>) -> Value {
    let runs = cup_runs(samples);
    let show = |r: &rhizo_domain::calibration::Rate| {
        json!({"ml_per_second": r.ml_per_second, "ml_per_minute": r.ml_per_second * 60.0,
            "runs": r.runs.n, "stdev": r.runs.stdev, "relative_spread": r.runs.relative(),
            "min": r.runs.min, "max": r.runs.max})
    };
    match rhizo_domain::calibration::pump_rate(&runs, range) {
        Ok(r) => json!({"ok": true, "estimate": show(&r), "problem": null}),
        Err((p, r)) => json!({"ok": false, "estimate": r.as_ref().map(show), "problem": p.code()}),
    }
}

/// Raw readings of a sensor, newest first, with their spread.
async fn readings(state: &ApiState, node: &str, sensor: &str) -> Result<Value, sqlx::Error> {
    let rows: Vec<(String, Option<f64>, String, i64)> = sqlx::query_as(
        "SELECT kind, value_num, quality, received_at FROM measurements WHERE node_id=? AND sensor_id=? ORDER BY received_at DESC LIMIT 60",
    )
    .bind(node)
    .bind(sensor)
    .fetch_all(state.db.pool())
    .await?;
    let mut kinds: std::collections::BTreeMap<String, Vec<(Option<f64>, String, i64)>> =
        std::collections::BTreeMap::new();
    for (k, v, q, at) in rows {
        kinds.entry(k).or_default().push((v, q, at));
    }
    Ok(kinds
        .into_iter()
        .map(|(k, list)| {
            let values: Vec<f64> = list.iter().take(12).filter_map(|r| r.0).collect();
            let s = rhizo_domain::calibration::stability(&values);
            (k, json!({
                "latest": list.first().map(|r| json!({"value": r.0, "quality": r.1, "at": timestamp(r.2)})),
                "recent": list.iter().take(12).map(|r| json!({"value": r.0, "quality": r.1, "at": timestamp(r.2)})).collect::<Vec<_>>(),
                "stability": s.map(|s| json!({"n": s.n, "mean": s.mean, "stdev": s.stdev, "min": s.min, "max": s.max, "relative_spread": s.relative()})),
            }))
        })
        .collect::<serde_json::Map<String, Value>>()
        .into())
}

/// `GET /nodes/{id}/components/{component}/calibration`.
pub async fn calibration(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let Some(c) = find_component(&node, &component) else {
        return error(
            StatusCode::NOT_FOUND,
            "component_not_found",
            "the Node does not report this Component",
        );
    };
    let kind = calibration_kind(c);
    let model = c["model"].as_str();
    let (Ok((current, replaced_at)), Ok(list), Ok(raw)) = (
        unit(&state, &id, &component).await,
        rows(&state, &id, &component).await,
        readings(&state, &id, &component).await,
    ) else {
        return storage_error();
    };
    let range = node["water_usage"]["pump_rate_ml_per_min"]
        .as_array()
        .and_then(|a| {
            Some([
                u16::try_from(a.first()?.as_u64()?).ok()?,
                u16::try_from(a.get(1)?.as_u64()?).ok()?,
            ])
        });
    let draft = list.iter().find(|r| r.5 == "draft" && r.3 == current);
    let accepted = list
        .iter()
        .find(|r| r.5 == "accepted" && r.3 == current && r.2.as_deref() == model);
    // Soil references belong to plants; one taken before a replacement is stale.
    let references: Vec<(String, Option<f64>, Option<i64>, Option<f64>, Option<i64>)> = if kind
        == Some("soil_reference")
    {
        match sqlx::query_as("SELECT plant_id, dry_raw, dry_at, wet_raw, wet_at FROM plant_moisture_reference WHERE node_id=? AND sensor_id=?")
            .bind(&id)
            .bind(&component)
            .fetch_all(state.db.pool())
            .await
        {
            Ok(r) => r,
            Err(_) => return storage_error(),
        }
    } else {
        Vec::new()
    };
    let simulated = node["simulated"] == true;
    // Scales of this Node that can weigh a run instead of a measuring cup.
    let mut scales = Vec::new();
    if kind == Some("pump_rate") {
        let rows: Vec<(String, String)> = sqlx::query_as("SELECT component_id, role FROM scale_settings WHERE node_id=? AND role IN ('calibration','dose','reservoir')")
            .bind(&id).fetch_all(state.db.pool()).await.unwrap_or_default();
        for (scale_id, role) in rows {
            if crate::scale::calibration(state.db.pool(), &id, &scale_id)
                .await
                .ok()
                .flatten()
                .is_some()
            {
                scales.push(json!({"component_id": scale_id, "role": role}));
            }
        }
    }
    Json(json!({
        "node_id": id, "component_id": component, "model": model, "class": c["class"],
        "kind": kind, "unit": current, "replaced_at": replaced_at.and_then(timestamp),
        "source": if simulated { "simulated" } else { "real" },
        "readings": raw,
        "pump": (kind == Some("pump_rate")).then(|| json!({
            "rate_range_ml_per_min": range,
            "min_runs": rhizo_domain::calibration::MIN_RUNS,
            "max_relative_spread": rhizo_domain::calibration::MAX_RELATIVE_SPREAD,
            "pump_blocks": node["pump_blocks"],
            "draft_estimate": draft.map(|d| estimate(&serde_json::from_str(&d.6).unwrap_or(Value::Null), range)),
            "scales": scales,
        })),
        "draft": draft.map(|r| cal_json(r, current, model)),
        "current": accepted.map(|r| cal_json(r, current, model)),
        "history": list.iter().map(|r| cal_json(r, current, model)).collect::<Vec<_>>(),
        "references": references.into_iter().map(|(plant, dry, dry_at, wet, wet_at)| {
            let stale = |at: Option<i64>| at.zip(replaced_at).is_some_and(|(a, r)| a < r);
            json!({"plant_id": plant, "dry_raw": dry, "dry_at": dry_at.and_then(timestamp), "wet_raw": wet,
                "wet_at": wet_at.and_then(timestamp), "stale": stale(dry_at) || stale(wet_at)})
        }).collect::<Vec<_>>(),
    }))
    .into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBody {
    /// The calibration command whose run was measured.
    command_id: String,
    /// What the person measured in the cup.
    #[serde(default)]
    measured_ml: Option<f64>,
    /// Or: a calibrated scale of this Node that weighed the run (a receiving
    /// container, or the reservoir it was drawn from).
    #[serde(default)]
    scale: Option<String>,
}

/// Test access to [`weighed`] without a whole run series.
#[cfg(test)]
pub(crate) async fn tests_weighed(
    a: &super::testsupport::TestApi,
    command: &str,
) -> Result<f64, u16> {
    weighed(&a.state, "node-01", "scale-0", command)
        .await
        .map(|(ml, _)| ml)
        .map_err(|r| r.status().as_u16())
}

/// Millilitres a scale weighed for one completed run: the still mass in the
/// two minutes before the command against the still mass after it settled.
/// `Err` is the reason as an API answer.
async fn weighed(
    state: &ApiState,
    node: &str,
    scale_id: &str,
    command_id: &str,
) -> Result<(f64, Value), Response> {
    let pool = state.db.pool();
    let fail = |code: &'static str, text: &'static str| error(StatusCode::CONFLICT, code, text);
    let times: Option<(i64, Option<i64>)> = sqlx::query_as(
        "SELECT issued_at, settled_at FROM commands WHERE command_id=? AND node_id=?",
    )
    .bind(command_id)
    .bind(node)
    .fetch_optional(pool)
    .await
    .map_err(|_| storage_error())?;
    let Some((issued, Some(settled))) = times else {
        return Err(fail("run_not_finished", "the run has not finished"));
    };
    let cal = crate::scale::calibration(pool, node, scale_id)
        .await
        .map_err(|_| storage_error())?
        .ok_or_else(|| fail("scale_not_calibrated", "calibrate the scale first"))?;
    let (s, tare, _) = crate::scale::settings(pool, node, scale_id)
        .await
        .map_err(|_| storage_error())?;
    if !matches!(s.role.as_str(), "calibration" | "dose" | "reservoir") {
        return Err(fail(
            "scale_role",
            "use a calibration, dose or reservoir scale",
        ));
    }
    let unit = crate::scale::unit(pool, node, scale_id)
        .await
        .map_err(|_| storage_error())?;
    let raws = crate::scale::raws(pool, node, scale_id, issued - 120_000, 200)
        .await
        .map_err(|_| storage_error())?;
    let ms = crate::scale::masses(
        &raws,
        &cal,
        &s,
        tare.filter(|(_, u)| *u == unit).map(|(g, _)| g),
    );
    let before = crate::scale::steady(&ms, issued - 120_000, issued);
    let after = crate::scale::steady(&ms, settled + 5_000, settled + 180_000);
    let (Some(b), Some(a)) = (before, after) else {
        return Err(fail(
            "scale_not_settled",
            "wait until the scale has still readings after the run",
        ));
    };
    let grams = if s.role == "reservoir" {
        b.0 - a.0
    } else {
        a.0 - b.0
    };
    let floor = cal.min_detectable_g() + 2.0 * b.1.max(a.1);
    if grams < 2.0 * floor {
        return Err(error_with(
            StatusCode::CONFLICT,
            "below_resolution",
            "the run is too small for this scale",
            json!({"weighed_g": grams, "min_detectable_g": floor}),
        ));
    }
    let ml = grams / s.density;
    Ok((
        ml,
        json!({"source": "scale", "scale": scale_id, "role": s.role, "before_g": b.0, "after_g": a.0, "weighed_g": grams, "density": s.density, "min_detectable_g": floor}),
    ))
}

/// `POST /nodes/{id}/components/{component}/calibration/runs`: one measured
/// run of `command.calibrate`. Only the time the Node reports counts, never a
/// time the client says.
pub async fn add_run(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
    Json(body): Json<RunBody>,
) -> Response {
    if body.measured_ml.is_some() == body.scale.is_some() {
        return bad("invalid_volume", "give either measured_ml or a scale");
    }
    if body
        .measured_ml
        .is_some_and(|ml| !(ml.is_finite() && ml > 0.0 && ml < 10_000.0))
    {
        return bad(
            "invalid_volume",
            "a measured volume is above 0 and below 10 l",
        );
    }
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let Some(c) = find_component(&node, &component) else {
        return error(
            StatusCode::NOT_FOUND,
            "component_not_found",
            "the Node does not report this Component",
        );
    };
    if calibration_kind(c) != Some("pump_rate") {
        return bad("not_calibratable", "this Component has no cup calibration");
    }
    let result: Result<Option<(String, Option<i64>, Option<String>)>, _> = sqlx::query_as(
        "SELECT c.kind, json_extract(r.result_json,'$.duration_ms'), json_extract(r.result_json,'$.status')
         FROM commands c LEFT JOIN command_results r ON r.command_id=c.command_id WHERE c.command_id=? AND c.node_id=?",
    )
    .bind(&body.command_id)
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await;
    let (kind, ms, status) = match result {
        Ok(Some(r)) => r,
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "command_not_found",
                "no such command of this Node",
            );
        }
        Err(_) => return storage_error(),
    };
    if kind != "calibrate" {
        return bad(
            "not_a_calibration",
            "only a calibration run can be measured",
        );
    }
    let Some(ms) = ms.filter(|ms| *ms > 0) else {
        return error(
            StatusCode::CONFLICT,
            "run_not_finished",
            "the Node has not reported how long the pump ran",
        );
    };
    if status.as_deref() != Some("completed") {
        return error_with(
            StatusCode::CONFLICT,
            "run_not_completed",
            "the run did not complete",
            json!({"status": status}),
        );
    }
    let Ok((current, _)) = unit(&state, &id, &component).await else {
        return storage_error();
    };
    let Ok(list) = rows(&state, &id, &component).await else {
        return storage_error();
    };
    let now = state.clock.now().timestamp_millis();
    let (measured_ml, evidence) = match (&body.scale, body.measured_ml) {
        (Some(scale_id), _) => match weighed(&state, &id, scale_id, &body.command_id).await {
            Ok(v) => v,
            Err(response) => return response,
        },
        (None, Some(ml)) => (ml, json!({"source": "cup"})),
        (None, None) => return bad("invalid_volume", "give either measured_ml or a scale"),
    };
    let sample = json!({"command_id": body.command_id, "measured_ml": measured_ml, "run_ms": ms, "at": timestamp(now), "evidence": evidence});
    let done = if let Some(d) = list.iter().find(|r| r.5 == "draft" && r.3 == current) {
        let mut samples: Vec<Value> = serde_json::from_str(&d.6).unwrap_or_default();
        if samples
            .iter()
            .any(|s| s["command_id"] == body.command_id.as_str())
        {
            return error(
                StatusCode::CONFLICT,
                "run_already_measured",
                "this run is already in the series",
            );
        }
        samples.push(sample);
        sqlx::query(
            "UPDATE component_calibrations SET samples_json=?, updated_at=? WHERE calibration_id=?",
        )
        .bind(Value::Array(samples).to_string())
        .bind(now)
        .bind(&d.0)
        .execute(state.db.pool())
        .await
    } else {
        sqlx::query("INSERT INTO component_calibrations(calibration_id,node_id,component_id,kind,model,unit,source,state,samples_json,created_at,updated_at) VALUES(?,?,?,'pump_rate',?,?,?,'draft',?,?,?)")
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(&id)
            .bind(&component)
            .bind(c["model"].as_str())
            .bind(current)
            .bind(if node["simulated"] == true { "simulated" } else { "real" })
            .bind(Value::Array(vec![sample]).to_string())
            .bind(now)
            .bind(now)
            .execute(state.db.pool())
            .await
    };
    if done.is_err() {
        return storage_error();
    }
    calibration(State(state), Path((id, component))).await
}

/// `DELETE /nodes/{id}/components/{component}/calibration/runs`: drops the
/// series being measured; accepted calibrations stay in the history.
pub async fn discard_runs(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    match sqlx::query("UPDATE component_calibrations SET state='discarded', updated_at=? WHERE node_id=? AND component_id=? AND state='draft'")
        .bind(now)
        .bind(&id)
        .bind(&component)
        .execute(state.db.pool())
        .await
    {
        Ok(_) => calibration(State(state), Path((id, component))).await,
        Err(_) => storage_error(),
    }
}

/// `POST /nodes/{id}/components/{component}/calibration/accept`: accepts the
/// series if the shared checks pass. The rate reaches the Node only with the
/// pump settings a person sends next.
pub async fn accept(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let (Ok((current, _)), Ok(list)) = (
        unit(&state, &id, &component).await,
        rows(&state, &id, &component).await,
    ) else {
        return storage_error();
    };
    let Some(d) = list.iter().find(|r| r.5 == "draft" && r.3 == current) else {
        return error(StatusCode::CONFLICT, "no_series", "measure runs first");
    };
    let range = node["water_usage"]["pump_rate_ml_per_min"]
        .as_array()
        .and_then(|a| {
            Some([
                u16::try_from(a.first()?.as_u64()?).ok()?,
                u16::try_from(a.get(1)?.as_u64()?).ok()?,
            ])
        });
    let result = estimate(&serde_json::from_str(&d.6).unwrap_or(Value::Null), range);
    if result["ok"] != true {
        return error_with(
            StatusCode::UNPROCESSABLE_ENTITY,
            "calibration_invalid",
            "the series does not give a usable rate",
            result,
        );
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query("UPDATE component_calibrations SET state='accepted', result_json=?, updated_at=? WHERE calibration_id=?")
        .bind(result.to_string())
        .bind(now)
        .bind(&d.0)
        .execute(state.db.pool())
        .await;
    if done.is_err() {
        return storage_error();
    }
    calibration(State(state), Path((id, component))).await
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReplacedBody {
    #[serde(default)]
    note: Option<String>,
}

/// `POST /nodes/{id}/components/{component}/replaced`: a new physical piece
/// in the same place. Its calibrations start empty; for a pump the Hub also
/// switches the pump off, so the old rate cannot time a dose of the new one.
pub async fn replaced(
    State(state): State<ApiState>,
    Path((id, component)): Path<(String, String)>,
    body: Option<Json<ReplacedBody>>,
) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let Some(c) = find_component(&node, &component) else {
        return error(
            StatusCode::NOT_FOUND,
            "component_not_found",
            "the Node does not report this Component",
        );
    };
    match crate::firmware::watering_open(&state.db, &id).await {
        Ok(false) => {}
        Ok(true) => {
            return error(
                StatusCode::CONFLICT,
                "watering_in_progress",
                "a watering command of this Node is open",
            );
        }
        Err(_) => return storage_error(),
    }
    let now = state.clock.now().timestamp_millis();
    let note = short(body.and_then(|b| b.0.note), 200);
    let done = sqlx::query(
        "INSERT INTO component_units(node_id,component_id,unit,model,replaced_at,note) VALUES(?1,?2,2,?3,?4,?5)
         ON CONFLICT(node_id,component_id) DO UPDATE SET unit=unit+1, model=excluded.model, replaced_at=excluded.replaced_at, note=excluded.note",
    )
    .bind(&id)
    .bind(&component)
    .bind(c["model"].as_str())
    .bind(now)
    .bind(&note)
    .execute(state.db.pool())
    .await;
    if done.is_err() {
        return storage_error();
    }
    let _ = components::record(
        &state.db,
        &id,
        now,
        "replaced",
        None,
        None,
        None,
        Some(&component),
    )
    .await;
    if c["class"] == "actuator"
        && c["kinds"]
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == "irrigation_pump"))
    {
        // Off, with no operator input needed; enabling again takes the full
        // pump settings with a new rate.
        if crate::control::config::stop_pump(&state.commander, &id, state.clock.now())
            .await
            .is_err()
        {
            return error(
                StatusCode::SERVICE_UNAVAILABLE,
                "broker_unavailable",
                "recorded, but the pump could not be switched off; stop it",
            );
        }
    }
    calibration(State(state), Path((id, component))).await
}

// ------------------------------------------------------------ diagnostics

/// `GET /nodes/{id}/components/diagnostics`: what the Hub knows of each
/// Component and of the Node, in one answer. What a Component cannot report
/// is said, never filled in.
pub async fn diagnostics(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let node = match hardware::one(&state, &id).await {
        Ok(Some(n)) => n,
        Ok(None) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Err(_) => return storage_error(),
    };
    let report: Option<(i64, String)> = match sqlx::query_as(
        "SELECT received_at, payload_json FROM node_diagnostics WHERE node_id=?",
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return storage_error(),
    };
    let payload: Value = report
        .as_ref()
        .and_then(|(_, p)| serde_json::from_str(p).ok())
        .unwrap_or(Value::Null);
    let mut parts = Vec::new();
    for c in node["components"].as_array().into_iter().flatten() {
        let cid = c["id"].as_str().unwrap_or_default();
        let Ok(raw) = readings(&state, &id, cid).await else {
            return storage_error();
        };
        let actuator = c["class"] == "actuator";
        // What the Node last said it drives: a command it carries out, not a
        // measurement of the output.
        let last_state: Option<(String, i64)> = if actuator {
            match sqlx::query_as(
                "SELECT state_json, received_at FROM actuator_states WHERE node_id=? AND actuator_id=? ORDER BY received_at DESC LIMIT 1",
            )
            .bind(&id)
            .bind(cid)
            .fetch_optional(state.db.pool())
            .await
            {
                Ok(r) => r,
                Err(_) => return storage_error(),
            }
        } else {
            None
        };
        let bus = payload["components"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|h| h["id"] == cid)
            .map(|h| h["bus"].clone())
            .filter(|b| !b.is_null());
        let entry = c["model"].as_str().and_then(catalog::known).map(|(_, e)| e);
        let offered: Vec<Value> = entry
            .map(|e| e["setup"]["diagnostics"].clone())
            .and_then(|d| d.as_array().cloned())
            .unwrap_or_default();
        let pump = c["kinds"]
            .as_array()
            .is_some_and(|k| k.iter().any(|k| k == "irrigation_pump"));
        // How it is known: `reported` readings of the part, `commanded` output
        // of an actuator (no proof of a voltage at its contact), or nothing
        // the Node can check.
        let knowledge = if actuator {
            "commanded"
        } else if c["evidence"] == "not_verifiable" {
            "not_verifiable"
        } else {
            "reported"
        };
        parts.push(json!({
            "component_id": cid, "name": c["name"], "model": c["model"], "class": c["class"],
            "kinds": c["kinds"], "state": c["state"], "evidence": c["evidence"],
            "errors": c["errors"], "product": c["product"],
            "in_service": c["in_service"], "calibrated": c["calibrated"],
            "readings": raw, "diagnostics": offered,
            "calibration": entry.map(|e| &e["setup"]["calibration"]),
            "pump_blocks": pump.then(|| &node["pump_blocks"]),
            "verifiable": c["evidence"] != "not_verifiable",
            "knowledge": knowledge, "bus": bus, "supply_switch": c["supply_switch"],
            "last_state": last_state.map(|(st, at)| json!({
                "state": serde_json::from_str::<Value>(&st).ok(), "at": timestamp(at),
            })),
        }));
    }
    let events: Vec<(String, String, Option<String>, i64)> = match sqlx::query_as(
        "SELECT kind, severity, detail_json, occurred_at FROM node_events WHERE node_id=? ORDER BY occurred_at DESC LIMIT 15",
    )
    .bind(&id)
    .fetch_all(state.db.pool())
    .await
    {
        Ok(r) => r,
        Err(_) => return storage_error(),
    };
    Json(json!({
        "node_id": id, "state": node["state"], "simulated": node["simulated"],
        "last_seen_at": node["last_seen_at"], "reported_at": node["reported_at"],
        "rssi_dbm": node["rssi_dbm"], "uptime_ms": node["uptime_ms"],
        "free_heap_bytes": node["free_heap_bytes"], "memory": node["memory"],
        "wake_reason": node["wake_reason"], "boot_generation": node["boot_generation"],
        "firmware": node["firmware"], "config": node["config"], "problems": node["problems"],
        "pump_blocks": node["pump_blocks"], "water_usage": node["water_usage"],
        "commands": node["commands"],
        "components": parts,
        "events": events.into_iter().map(|(k, s, d, at)| json!({"kind": k, "severity": s, "at": timestamp(at),
            "detail": d.and_then(|d| serde_json::from_str::<Value>(&d).ok())})).collect::<Vec<_>>(),
        "report": report.map(|(at, p)| json!({"received_at": timestamp(at), "payload": serde_json::from_str::<Value>(&p).ok()})),
        "i2c_found": payload["i2c_found"],
        // A probe of every address and the level of a pin are not offered: a
        // probe can disturb a bus, and a pin level proves no voltage.
        "not_available": ["full_bus_scan", "gpio_state"],
    }))
    .into_response()
}
