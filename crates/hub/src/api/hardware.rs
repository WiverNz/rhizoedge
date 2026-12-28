//! Hardware management: what a Node says it has, what the Hub knows about it,
//! and what may be offered to a person (ADR-025).
//!
//! # A manifest is a claim, not a permission
//!
//! Everything here is for display. A Component that cannot be checked is
//! `not_verifiable`, never "working". An action is offered only when the Node
//! accepts its command and the Hub has a safe path for it, and every such path
//! checks again for itself: hiding a button is not a safety measure.
//!
//! Each Node is one row of three bounded queries, whatever the number of Nodes.
use super::catalog::{entry as catalog, reportable};
use super::{ApiState, support::error, support::storage_error, support::timestamp};
use crate::node::connectivity::{self, State as Connectivity};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_mqtt_contract::payload::{Evidence, NodeStatus, PowerConfig, PowerMode, WakeReason};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;
use std::collections::{BTreeMap, HashMap};
use std::sync::OnceLock;
use std::time::Instant;

/// RSSI at which a link is likely to drop messages.
const WEAK_SIGNAL_DBM: i64 = -80;
/// Commands a firmware from before the manifest accepts (ADR-025).
const COMMANDS_BEFORE_MANIFEST: [&str; 4] = ["water", "tare", "calibrate", "light"];
/// Kinds that come from a contact or an output, where nothing answers.
const SILENT_KINDS: [&str; 4] = ["tank_level", "tank_high", "leak_state", "light_output"];

/// When this process started to serve.
pub(super) fn started() -> Instant {
    static STARTED: OnceLock<Instant> = OnceLock::new();
    *STARTED.get_or_init(Instant::now)
}

struct Component {
    id: String,
    class: String,
    kinds: Vec<String>,
    point: Option<String>,
}

/// One Node with everything needed to describe it.
struct Raw {
    row: sqlx::sqlite::SqliteRow,
    status: Option<NodeStatus>,
    components: Vec<Component>,
    names: HashMap<String, String>,
    /// Newest reading of a sensor's first kind: when, and its quality.
    newest: HashMap<String, (i64, String)>,
    /// Plants a Component serves: Component, plant id, plant name.
    plants: Vec<(String, String, String)>,
}

/// Loads one Node, or all of them ordered by id.
async fn load(db: &rhizo_storage::HubDb, id: Option<&str>) -> Result<Vec<Raw>, sqlx::Error> {
    let pool = db.pool();
    let rows = sqlx::query("SELECT n.*, coalesce(r.experimental,0) AS experimental FROM nodes n LEFT JOIN node_roles r ON r.node_id=n.node_id WHERE ?1 IS NULL OR n.node_id=?1 ORDER BY n.node_id")
        .bind(id)
        .fetch_all(pool)
        .await?;
    let components = sqlx::query(
        "SELECT c.node_id,c.capability_id,c.class,c.kinds_json,c.point,n.name,
                (SELECT m.received_at||' '||m.quality FROM measurements m
                 WHERE m.node_id=c.node_id AND m.point=c.point AND m.sensor_id=c.capability_id
                   AND m.kind=json_extract(c.kinds_json,'$[0]')
                 ORDER BY m.received_at DESC LIMIT 1) AS newest
         FROM node_capabilities c
         LEFT JOIN component_names n ON n.node_id=c.node_id AND n.component_id=c.capability_id
         WHERE ?1 IS NULL OR c.node_id=?1 ORDER BY c.class,c.capability_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let plants: Vec<(String, String, String, String)> = sqlx::query_as(
        "SELECT DISTINCT b.node_id,b.part,p.plant_id,p.name FROM (
             SELECT node_id,sensor_id AS part,plant_id FROM sensor_bindings
             UNION ALL SELECT node_id,actuator_id,plant_id FROM actuator_bindings) b
         JOIN plants p ON p.plant_id=b.plant_id AND p.deleted_at IS NULL
         WHERE ?1 IS NULL OR b.node_id=?1 ORDER BY p.plant_id",
    )
    .bind(id)
    .fetch_all(pool)
    .await?;
    let mut nodes: BTreeMap<String, Raw> = rows
        .into_iter()
        .map(|row| {
            let status = row
                .get::<Option<&str>, _>("status_json")
                .and_then(|text| serde_json::from_str(text).ok());
            (
                row.get("node_id"),
                Raw {
                    row,
                    status,
                    components: Vec::new(),
                    names: HashMap::new(),
                    newest: HashMap::new(),
                    plants: Vec::new(),
                },
            )
        })
        .collect();
    for part in components {
        let Some(node) = nodes.get_mut(part.get::<&str, _>("node_id")) else {
            continue;
        };
        let id: String = part.get("capability_id");
        if let Some(name) = part.get("name") {
            node.names.insert(id.clone(), name);
        }
        let newest = part
            .get::<Option<&str>, _>("newest")
            .and_then(|text| text.split_once(' '))
            .and_then(|(at, quality)| Some((at.parse().ok()?, quality.to_owned())));
        if let Some(newest) = newest {
            node.newest.insert(id.clone(), newest);
        }
        node.components.push(Component {
            id,
            class: part.get("class"),
            kinds: serde_json::from_str(part.get::<&str, _>("kinds_json")).unwrap_or_default(),
            point: part.get("point"),
        });
    }
    for (node, part, plant, name) in plants {
        if let Some(node) = nodes.get_mut(&node) {
            node.plants.push((part, plant, name));
        }
    }
    Ok(nodes.into_values().collect())
}

/// What the Node said about one Component.
#[derive(Clone, Default)]
struct Claim {
    present: bool,
    healthy: bool,
    errors: u32,
    calibrated: Option<bool>,
    model: Option<String>,
    bus: Option<String>,
    evidence: Option<Evidence>,
    /// Catalog key of a switch in an actuator's supply line (M11-019).
    supply_switch: Option<String>,
}

fn claim(status: Option<&NodeStatus>, id: &str) -> Option<Claim> {
    let parts = &status?.capabilities;
    let of = |present,
              healthy,
              errors,
              calibrated,
              h: &rhizo_mqtt_contract::payload::ComponentHardware| {
        Claim {
            present,
            healthy,
            errors,
            calibrated,
            model: h.model.clone(),
            bus: h.bus.clone(),
            evidence: h.evidence,
            supply_switch: None,
        }
    };
    if let Some(s) = parts.sensors.iter().find(|s| s.sensor_id.as_str() == id) {
        return Some(of(
            s.present,
            s.healthy,
            s.errors,
            s.calibrated,
            &s.hardware,
        ));
    }
    if let Some(a) = parts
        .actuators
        .iter()
        .find(|a| a.actuator_id.as_str() == id)
    {
        return Some(Claim {
            supply_switch: a.supply_switch.clone(),
            ..of(a.present, a.healthy, 0, None, &a.hardware)
        });
    }
    let d = parts
        .displays
        .iter()
        .find(|d| d.display_id.as_str() == id)?;
    Some(of(d.present, d.healthy, 0, None, &d.hardware))
}

/// The state of a Component while its Node can be reached.
///
/// A reading that arrived after the status says more than the status does: a
/// probe that was unplugged since then stops answering here at once.
fn component_state(
    part: &Component,
    claim: &Claim,
    reported_at: i64,
    newest: Option<&(i64, String)>,
) -> &'static str {
    let answers = match claim.evidence {
        Some(Evidence::NotVerifiable | Evidence::Unknown) => false,
        Some(_) => true,
        // A firmware from before the manifest: only a sensor that is read over
        // a bus can show that it is there.
        None => {
            part.class == "sensor"
                && !part
                    .kinds
                    .iter()
                    .any(|k| SILENT_KINDS.contains(&k.as_str()))
        }
    };
    if !answers {
        return if claim.healthy || !claim.present {
            "not_verifiable"
        } else {
            "fault"
        };
    }
    if let Some((at, quality)) = newest
        && *at >= reported_at
    {
        return if quality == "fault" {
            "not_responding"
        } else {
            "working"
        };
    }
    match (claim.present, claim.healthy) {
        (true, true) => "working",
        (true, false) => "fault",
        // Not read yet since the Node started.
        (false, _) if claim.errors == 0 => "waiting",
        (false, _) => "not_responding",
    }
}

/// One thing a person could ask for. `reason` says why it is not available.
fn action(name: &str, reason: Option<&str>) -> Value {
    json!({"action": name, "available": reason.is_none(), "reason": reason})
}

/// Whether the Node accepts a command, as far as it said.
fn accepts(status: Option<&NodeStatus>, command: &str) -> bool {
    match status.and_then(|s| s.commands.as_ref()) {
        Some(commands) => commands.iter().any(|c| c == command),
        None => COMMANDS_BEFORE_MANIFEST.contains(&command),
    }
}

/// Refuses a command that the Node does not accept, before anything is stored
/// or published. An unknown Node passes: its own check answers 404.
pub(super) async fn require_command(
    db: &rhizo_storage::HubDb,
    node: &str,
    command: &str,
) -> Result<(), Box<Response>> {
    let status: Option<Option<String>> =
        sqlx::query_scalar("SELECT status_json FROM nodes WHERE node_id=?")
            .bind(node)
            .fetch_optional(db.pool())
            .await
            .map_err(|_| Box::new(storage_error()))?;
    let status: Option<NodeStatus> = status
        .flatten()
        .and_then(|text| serde_json::from_str(&text).ok());
    if accepts(status.as_ref(), command) {
        Ok(())
    } else {
        Err(Box::new(error(
            StatusCode::CONFLICT,
            "command_unsupported",
            "this Node does not accept this command",
        )))
    }
}

/// Why this Node may not be put to sleep from here, if so.
///
/// A Node that keeps no limit of its own could be held asleep for good by
/// whoever controls the Hub, so the Hub does not send it to sleep at all
/// (M14-016). Its owner still can, over the cable.
fn sleep_refusal(status: Option<&NodeStatus>) -> Option<&'static str> {
    let hardware = status.and_then(|s| s.hardware.as_deref());
    if hardware
        .and_then(|h| h.power_modes.as_ref())
        .is_some_and(|modes| !modes.contains(&PowerMode::Battery))
    {
        return Some("not_supported");
    }
    hardware
        .and_then(|h| h.sleep_limits)
        .is_none()
        .then_some("no_sleep_limits")
}

/// Refuses a sleep that the Node does not bound itself. Staying awake is always
/// allowed. Both routes that can change the power mode ask here.
pub(super) async fn require_sleep(
    db: &rhizo_storage::HubDb,
    node: &str,
    power: Option<&PowerConfig>,
) -> Result<(), Box<Response>> {
    let Some(power) = power.filter(|p| p.effective_mode() == PowerMode::Battery) else {
        return Ok(());
    };
    let nodes = load(db, Some(node))
        .await
        .map_err(|_| Box::new(storage_error()))?;
    let status = nodes.first().and_then(|n| n.status.as_ref());
    let (code, text) = match sleep_refusal(status) {
        Some("not_supported") => ("power_mode_unsupported", "this Node has no battery mode"),
        Some(_) => (
            "sleep_limits_missing",
            "this Node reports no limits of its own on sleep, so it can be put to sleep \
             only over the cable",
        ),
        None => {
            let longest = status
                .and_then(|s| s.hardware.as_ref()?.sleep_limits)
                .map_or(0, |l| l.max_sleep_seconds);
            if power.wake_interval_seconds.is_none_or(|s| s <= longest) {
                return Ok(());
            }
            (
                "sleep_too_long",
                "the Node allows a longer sleep only over the cable",
            )
        }
    };
    Err(Box::new(error(StatusCode::CONFLICT, code, text)))
}

fn component_actions(
    part: &Component,
    status: Option<&NodeStatus>,
    plant: bool,
    released: bool,
) -> Vec<Value> {
    // The pump may not be powered before the driver check (M11-001). The same
    // rule refuses the requests themselves.
    let blocked = (!released).then_some("pump_check_pending");
    let has = |kind: &str| part.kinds.iter().any(|k| k == kind);
    let supported = |command| (!accepts(status, command)).then_some("not_supported");
    match part.class.as_str() {
        "sensor" => {
            let mut out = Vec::new();
            if has("pot_weight") {
                out.push(action("tare", supported("tare")));
            }
            if has("soil_moisture") {
                // Two reference soils, entered over the cable (M10-005).
                out.push(action("calibrate_sensor", Some("cable_only")));
            }
            out
        }
        "actuator" if has("irrigation_pump") => vec![
            action("stop", None),
            action(
                "water",
                supported("water")
                    .or(blocked)
                    .or((!plant).then_some("no_plant")),
            ),
            action("enable_pump", blocked),
            action("calibrate_pump", supported("calibrate").or(blocked)),
        ],
        "actuator" if has("grow_light") => vec![action("light", supported("light"))],
        "actuator" => vec![action("control", Some("no_control"))],
        _ => Vec::new(),
    }
}

fn node_actions(status: Option<&NodeStatus>) -> Vec<Value> {
    use rhizo_mqtt_contract::payload::UpdateClient;
    // Restart, diagnostics and updates go through `commands/manage`, which
    // carries the Node's own limits (M13-023, M13-027).
    let manage = (!accepts(status, "manage")).then_some("not_supported");
    let client = status
        .and_then(|s| s.firmware.as_ref())
        .and_then(|f| f.update_client);
    let update = match client {
        Some(UpdateClient::SignedV1) => manage,
        Some(UpdateClient::NoTrustStore) => Some("no_trust_store"),
        _ => Some("no_update_client"),
    };
    vec![
        action("rename", None),
        action("telemetry_interval", None),
        action("battery_mode", sleep_refusal(status)),
        action("restart", manage),
        action("diagnostics", manage),
        action(
            "identify",
            (!accepts(status, "identify")).then_some("no_status_led"),
        ),
        // A bus scan needs limits on the Node itself first (M14-016).
        action("scan", Some("needs_node_limits")),
        action("update", update),
    ]
}

/// A Node as the management pages and the list show it.
fn describe(raw: &Raw, now: i64, commander: &crate::control::command::Commander) -> Value {
    let released = commander.pump_released(raw.row.get("node_id"));
    let row = &raw.row;
    let status = raw.status.as_ref();
    let reported_at: Option<i64> = row.get("status_received_at");
    let last_seen: Option<i64> = row.get("last_seen_at");
    let interval: i64 = row.get("telemetry_interval_seconds");
    let power_mode: String = row.get("power_mode");
    let wake: Option<i64> = row.get("wake_interval_seconds");
    let stale = last_seen.is_some_and(|seen| {
        use crate::node::health::{
            liveness_interval_seconds, max_sample_age_seconds, sample_age_seconds,
        };
        sample_age_seconds(now, seen)
            >= max_sample_age_seconds(liveness_interval_seconds(&power_mode, interval, wake))
    });
    let connection = connectivity::from_projection(
        row.get("connectivity_mode"),
        row.get("expected_wake_at"),
        row.get("overdue_at"),
        now,
    );
    // The same rule as the overview: disagreement is "offline". So is a Node
    // that says it is online and has been silent for too long: its Last Will is
    // lost when the broker itself went down. A sleeping Node has its own deadline.
    let state = match connection {
        Connectivity::SleepingExpected { .. } => "sleeping",
        Connectivity::Online | Connectivity::Reconciling
            if row.get::<&str, _>("status") == "online" && !stale =>
        {
            "online"
        }
        _ => "offline",
    };
    let mut problems = Vec::new();
    let mut faulted = false;
    let mut report = |code: &str, severity: &str, component: Option<&str>| {
        problems.push(json!({"code": code, "severity": severity, "component_id": component}));
    };
    let components: Vec<Value> = raw
        .components
        .iter()
        .map(|part| {
            let claim = claim(status, &part.id).unwrap_or_default();
            let newest = raw.newest.get(&part.id);
            let known = component_state(part, &claim, reported_at.unwrap_or(0), newest);
            if matches!(known, "fault" | "not_responding") && state != "offline" {
                faulted = true;
                report(
                    if known == "fault" {
                        "component_fault"
                    } else {
                        "component_silent"
                    },
                    "error",
                    Some(&part.id),
                );
            }
            let evidence = match (known, claim.evidence) {
                ("working", Some(Evidence::Detected)) => "detected",
                ("working", _) => "responding",
                ("not_verifiable", _) => "not_verifiable",
                _ => "configured",
            };
            let product = catalog("model", claim.model.as_deref());
            let plants: Vec<Value> = raw
                .plants
                .iter()
                .filter(|(id, ..)| *id == part.id)
                .map(|(_, plant, name)| json!({"plant_id": plant, "name": name}))
                .collect();
            json!({
                "id": part.id, "name": raw.names.get(&part.id), "class": part.class,
                "kinds": part.kinds, "point": part.point,
                "model": claim.model, "product": product.map(|p| &p["name"]),
                "bench_type": product.map(|p| &p["bench_type"]),
                "in_catalog": product.is_some(), "bus": claim.bus,
                // Nobody knows the state of a Component behind an absent Node.
                "state": if state == "offline" { "unknown" } else { known },
                "last_state": known, "evidence": evidence,
                "calibrated": claim.calibrated, "errors": claim.errors,
                // What the Node says powers the actuator: a claim, not a reading.
                "supply_switch": claim.supply_switch,
                "supply_switch_product": catalog("part", claim.supply_switch.as_deref())
                    .map(|p| &p["name"]),
                "actions": component_actions(part, status, !plants.is_empty(), released),
                "plants": plants,
            })
        })
        .collect();
    if state == "offline" {
        let silent = stale && row.get::<&str, _>("status") == "online";
        report(if silent { "no_data" } else { "offline" }, "error", None);
    }
    let desired: i64 = row.get("desired_config_version");
    let applied: Option<i64> = row.get("applied_config_version");
    let drift = applied != Some(desired)
        && row
            .get::<Option<i64>, _>("drift_since")
            .is_some_and(|since| now.saturating_sub(since) >= interval.saturating_mul(2000));
    if drift {
        report("config_not_applied", "warning", None);
    }
    if state == "online" && row.get::<i64, _>("clock_synced") == 0 {
        report("clock_unsynced", "warning", None);
    }
    if row.get::<i64, _>("missed_wake_count") > 0 {
        report("missed_wakes", "warning", None);
    }
    let rssi: Option<i64> = row.get("rssi_dbm");
    if state != "offline" && rssi.is_some_and(|dbm| dbm <= WEAK_SIGNAL_DBM) {
        report("weak_signal", "warning", None);
    }
    let power = status.and_then(|s| s.power.as_deref());
    if power.and_then(|p| p.wake_reason) == Some(WakeReason::Watchdog) {
        report("watchdog_restart", "warning", None);
    }
    let hardware = status.and_then(|s| s.hardware.as_deref());
    let board = catalog("board", hardware.map(|h| h.board.as_str()));
    let firmware = status.and_then(|s| s.firmware.as_deref());
    let count = |class: &str| raw.components.iter().filter(|c| c.class == class).count();
    json!({
        "node_id": row.get::<&str, _>("node_id"), "name": row.get::<Option<&str>, _>("name"),
        "state": state, "faulted": faulted, "problems": problems,
        "last_seen_at": last_seen.and_then(timestamp),
        "reported_at": reported_at.and_then(timestamp),
        "registered_at": timestamp(row.get("created_at")),
        "expected_wake_at": connection.expected_wake_at().and_then(timestamp),
        "manifest": hardware.is_some(),
        "experimental": row.get::<i64, _>("experimental") == 1,
        "board": hardware.map(|h| json!({
            "id": h.board, "name": board.map(|b| &b["name"]), "bench_type": board.map(|b| &b["bench_type"]), "revision": h.board_revision,
            "chip": h.chip, "chip_revision": h.chip_revision,
            "flash_bytes": h.flash_bytes, "heap_bytes": h.heap_bytes,
        })),
        "firmware": {
            "version": row.get::<Option<&str>, _>("firmware_version"),
            "protocol_version": row.get::<Option<i64>, _>("protocol_version"),
            "slots": firmware.map(|f| f.update), "active_slot": firmware.and_then(|f| f.active_slot.as_ref()),
            "slot_list": firmware.map(|f| &f.slots),
            "release": firmware.and_then(|f| f.release),
            "update_client": firmware.and_then(|f| f.update_client),
            "pending_verify": firmware.is_some_and(|f| f.pending_verify),
            "update": status.and_then(|s| s.update.as_deref()),
        },
        // As of the last status. A Node that is still connected ran on since.
        "uptime_ms": row.get::<Option<i64>, _>("uptime_ms").map(|ms| match reported_at {
            Some(at) if state == "online" => ms.saturating_add(now.saturating_sub(at).max(0)),
            _ => ms,
        }),
        "free_heap_bytes": row.get::<Option<i64>, _>("free_heap_bytes"),
        "rssi_dbm": rssi, "boot_generation": row.get::<Option<i64>, _>("status_boot_generation"),
        "power_mode": power_mode, "wake_interval_seconds": wake,
        "missed_wake_count": row.get::<i64, _>("missed_wake_count"),
        "wake_reason": power.and_then(|p| p.wake_reason),
        "battery_mv": power.and_then(|p| p.battery_mv),
        "telemetry_interval_seconds": interval,
        "config": {"desired_version": desired, "applied_version": applied, "drift": drift,
            "rejected": status.and_then(|s| s.config_rejected.as_ref())},
        "simulated": hardware.is_some_and(|h| h.simulated),
        "limits": status.and_then(|s| s.limits),
        "water_usage": status.and_then(|s| s.water_usage),
        "sleep_limits": hardware.and_then(|h| h.sleep_limits),
        "memory": status.and_then(|s| s.memory),
        // What the Node said it would refuse a dose for. `null`: it did not say.
        "pump_blocks": status.and_then(|s| s.pump_blocks.as_ref()),
        "counts": {"sensors": count("sensor"), "actuators": count("actuator"), "displays": count("display")},
        "actions": node_actions(status),
        "components": components,
    })
}

/// Every Node as `GET /hardware/nodes` describes it.
pub(super) async fn all(state: &ApiState) -> Result<Vec<Value>, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let raw = load(&state.db, None).await?;
    let mut nodes: Vec<Value> = raw
        .iter()
        .map(|r| describe(r, now, &state.commander))
        .collect();
    super::components::mark_service(&state.db, &mut nodes).await?;
    Ok(nodes)
}

/// One Node as the list describes it, with the commands it lists.
/// Where a Node's newest configuration version is (MOD-11): `pending` (not
/// yet handed to the MQTT client), `enqueued` (handed over; the Node's applied
/// version is the confirmation) or `rejected` with the Node's reason. `null`
/// before the Hub committed any.
async fn newest_version(db: &rhizo_storage::HubDb, id: &str) -> Result<Value, sqlx::Error> {
    let newest: Option<(i64, String, String, Option<String>)> = sqlx::query_as(
        "SELECT version,kind,state,rejection FROM node_config_versions WHERE node_id=? ORDER BY version DESC LIMIT 1",
    )
    .bind(id)
    .fetch_optional(db.pool())
    .await?;
    Ok(newest.map_or(Value::Null, |(version, kind, st, rejection)| {
        json!({"version": version, "kind": kind, "state": st, "rejection": rejection})
    }))
}

pub(super) async fn one(state: &ApiState, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let raw = load(&state.db, Some(id)).await?;
    let Some(raw) = raw.first() else {
        return Ok(None);
    };
    let mut node = vec![describe(raw, now, &state.commander)];
    super::components::mark_service(&state.db, &mut node).await?;
    let mut node = node.remove(0);
    node["commands"] = json!(raw.status.as_ref().and_then(|s| s.commands.clone()));
    node["config"]["newest"] = newest_version(&state.db, id).await?;
    Ok(Some(node))
}

/// Filters of `GET /hardware/nodes`.
#[derive(Deserialize)]
pub struct ListQuery {
    /// Part of the name, the id, the board or a Component.
    #[serde(default)]
    q: String,
    /// `online`, `offline`, `sleeping` or `faulted`.
    #[serde(default)]
    state: String,
    #[serde(default)]
    board: String,
    /// `name`, `state`, `last_seen` or `signal`.
    #[serde(default)]
    sort: String,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
}

/// `GET /hardware/nodes`: every registered Node, however long it was silent.
///
/// The state depends on the clock, so it is worked out here and not in SQL. All
/// Nodes are read for each request, which stays cheap for hundreds of them.
pub async fn nodes(State(state): State<ApiState>, Query(query): Query<ListQuery>) -> Response {
    let Ok(raw) = load(&state.db, None).await else {
        return storage_error();
    };
    let now = state.clock.now().timestamp_millis();
    let mut nodes: Vec<Value> = raw
        .iter()
        .map(|r| describe(r, now, &state.commander))
        .collect();
    if super::components::mark_service(&state.db, &mut nodes)
        .await
        .is_err()
    {
        return storage_error();
    }
    let counts = counts(&nodes);
    let mut boards: Vec<&Value> = nodes.iter().map(|n| &n["board"]).collect();
    boards.retain(|b| !b.is_null());
    boards.sort_by_key(|b| b["id"].as_str().map(str::to_owned));
    boards.dedup_by(|a, b| a["id"] == b["id"]);
    let boards: Vec<Value> = boards
        .iter()
        .map(|b| json!({"id": b["id"], "name": b["name"]}))
        .collect();
    let q = query.q.trim().to_lowercase();
    nodes.retain(|n| {
        let text = |v: &Value| v.as_str().unwrap_or_default().to_lowercase();
        let found = q.is_empty()
            || [
                &n["name"],
                &n["node_id"],
                &n["board"]["id"],
                &n["board"]["name"],
            ]
            .into_iter()
            .any(|v| text(v).contains(&q))
            || n["components"].as_array().is_some_and(|parts| {
                parts.iter().any(|p| {
                    [&p["name"], &p["id"], &p["model"], &p["product"]]
                        .into_iter()
                        .any(|v| text(v).contains(&q))
                })
            });
        found
            && (query.board.is_empty() || n["board"]["id"] == query.board.as_str())
            && match query.state.as_str() {
                "" => true,
                "faulted" => n["faulted"] == true,
                wanted => n["state"] == wanted,
            }
    });
    let label = |n: &Value| {
        n["name"]
            .as_str()
            .or(n["node_id"].as_str())
            .unwrap_or_default()
            .to_lowercase()
    };
    match query.sort.as_str() {
        // What needs a person comes first.
        "state" => nodes.sort_by_key(|n| {
            let rank = match n["state"].as_str() {
                _ if n["faulted"] == true => 0,
                Some("offline") => 1,
                Some("sleeping") => 3,
                _ => 2,
            };
            (rank, label(n))
        }),
        "last_seen" => {
            nodes.sort_by_key(|n| std::cmp::Reverse(n["last_seen_at"].as_str().map(str::to_owned)));
        }
        "signal" => nodes.sort_by_key(|n| n["rssi_dbm"].as_i64().unwrap_or(i64::MAX)),
        _ => nodes.sort_by_key(label),
    }
    let total = nodes.len();
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let page: Vec<Value> = nodes.into_iter().skip(query.offset).take(limit).collect();
    Json(json!({
        "nodes": page, "total": total, "offset": query.offset, "limit": limit,
        "counts": counts, "boards": boards, "as_of": timestamp(now),
    }))
    .into_response()
}

fn counts(nodes: &[Value]) -> Value {
    let of = |state: &str| nodes.iter().filter(|n| n["state"] == state).count();
    let parts = |class: &str| -> u64 {
        nodes
            .iter()
            .filter_map(|n| n["counts"][class].as_u64())
            .sum()
    };
    json!({
        "total": nodes.len(), "online": of("online"), "offline": of("offline"),
        "sleeping": of("sleeping"),
        // Beside the connection state, not instead of it.
        "faulted": nodes.iter().filter(|n| n["faulted"] == true).count(),
        "sensors": parts("sensors"), "actuators": parts("actuators"), "displays": parts("displays"),
    })
}

/// `GET /hardware/nodes/{id}`: one Node with its latest readings.
pub async fn node(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let raw = match load(&state.db, Some(&id)).await {
        Ok(raw) => raw,
        Err(_) => return storage_error(),
    };
    let Some(raw) = raw.first() else {
        return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node");
    };
    let now = state.clock.now().timestamp_millis();
    let mut node = vec![describe(raw, now, &state.commander)];
    if super::components::mark_service(&state.db, &mut node)
        .await
        .is_err()
    {
        return storage_error();
    }
    match newest_version(&state.db, &id).await {
        Ok(v) => node[0]["config"]["newest"] = v,
        Err(_) => return storage_error(),
    }
    let mut node = node.remove(0);
    node["as_of"] = json!(timestamp(now));
    let Ok(wiring) = super::wiring::of(&state, &node, reportable).await else {
        return storage_error();
    };
    node["wiring"] = wiring;
    let released = state.commander.pump_released(&id);
    let mut usage = raw.status.as_ref().and_then(|s| s.water_usage);
    let Ok(readings) =
        rhizo_storage::repo::query::latest_measurements_for_node(&state.db, &id).await
    else {
        return storage_error();
    };
    let Ok(runs) = sqlx::query_as::<_, (String, String, i64)>(
        "SELECT actuator_id,state_json,received_at FROM actuator_states WHERE id IN (
             SELECT (SELECT max(a.id) FROM actuator_states a
                     WHERE a.node_id=c.node_id AND a.actuator_id=c.capability_id)
             FROM node_capabilities c WHERE c.node_id=? AND c.class='actuator')",
    )
    .bind(&id)
    .fetch_all(state.db.pool())
    .await
    else {
        return storage_error();
    };
    // A pump report that is newer than the status has the newer total.
    let reported_at: Option<i64> = raw.row.get("status_received_at");
    let total = raw.status.as_ref().and_then(|s| s.limits);
    for (_, text, at) in &runs {
        let run: Value = serde_json::from_str(text).unwrap_or(Value::Null);
        if let (Some(usage), Some(limits), Some(ml)) =
            (&mut usage, total, run["delivered_today_ml"].as_f64())
            && run["kind"] == "irrigation_pump"
            && Some(*at) > reported_at
        {
            usage.delivered_24h_ml = ml as f32;
            usage.remaining_ml = (limits.max_daily_ml - ml as f32).max(0.0);
        }
    }
    node["water_usage"] = json!(usage);
    let said = node["pump_blocks"].clone();
    for part in node["components"].as_array_mut().into_iter().flatten() {
        let latest: Vec<Value> = readings
            .iter()
            .filter(|r| {
                r.sensor_id.as_deref() == part["id"].as_str()
                    && Some(r.point.as_str()) == part["point"].as_str()
            })
            .map(|r| {
                json!({
                    "kind": r.kind, "unit": r.unit, "quality": r.quality,
                    "value": r.value_num.map(Value::from).or(r.value_bool.map(|b| json!(b != 0))),
                    "received_at": timestamp(r.received_at),
                })
            })
            .collect();
        let run = runs
            .iter()
            .find(|(id, ..)| Some(id.as_str()) == part["id"].as_str());
        part["latest"] = latest.into();
        part["run"] = run.map_or(Value::Null, |(_, text, at)| {
            let mut run: Value = serde_json::from_str(text).unwrap_or(Value::Null);
            if run.is_object() {
                run["received_at"] = json!(timestamp(*at));
            }
            run
        });
        if part["kinds"][0] == "irrigation_pump" {
            let Ok(blocked) = pump_blocks(&state, usage, &said, part, !released, now).await else {
                return storage_error();
            };
            part["blocked"] = blocked;
        }
    }
    Json(node).into_response()
}

/// Known reasons why a pump would refuse a dose now. An empty list is no
/// promise: the Hub and the Node check everything again for each dose.
async fn pump_blocks(
    state: &ApiState,
    usage: Option<rhizo_mqtt_contract::payload::WaterUsage>,
    said: &Value,
    pump: &Value,
    part_blocked: bool,
    now: i64,
) -> Result<Value, rhizo_storage::StorageError> {
    let mut blocked = Vec::new();
    if part_blocked {
        blocked.push(json!({"code": "pump_check_pending"}));
    }
    if let Some(usage) = usage {
        if usage.pump_rate_ml_per_min.is_none() {
            blocked.push(json!({"code": "pump_rate_unset"}));
        }
        if usage.remaining_ml <= 0.0 {
            blocked.push(json!({"code": "node_daily_limit"}));
        }
    }
    if pump["run"]["faulted"] == true {
        blocked.push(json!({"code": "pump_fault"}));
    }
    // The Node's own list, for a firmware that sends one.
    for code in said.as_array().into_iter().flatten() {
        if !blocked.iter().any(|b| &b["code"] == code) {
            blocked.push(json!({"code": code}));
        }
    }
    for plant in pump["plants"].as_array().into_iter().flatten() {
        let id = plant["plant_id"].as_str().unwrap_or_default();
        for record in rhizo_storage::repo::lockout::active(&state.db, id, now).await? {
            blocked.push(json!({"code": record.reason, "plant_id": id}));
        }
    }
    Ok(blocked.into())
}

/// `GET /hub/status`: the Hub itself and what needs attention under it.
pub async fn hub_status(State(state): State<ApiState>) -> Response {
    let (Ok(raw), Ok(hub), Ok((used, _))) = (
        load(&state.db, None).await,
        super::names::hub(&state).await,
        crate::retention::database_bytes(&state.db).await,
    ) else {
        return storage_error();
    };
    let now = state.clock.now().timestamp_millis();
    let nodes: Vec<Value> = raw
        .iter()
        .map(|r| describe(r, now, &state.commander))
        .collect();
    let disk = state.db.file().and_then(crate::retention::disk_bytes);
    let pressure = crate::retention::pressure(&state.retention, used, disk.map(|(free, _)| free));
    let disk_ok = pressure == crate::retention::Pressure::None;
    let connected = state.metrics.connection.get() == 3;
    let mut problems = Vec::new();
    if !connected {
        problems.push(json!({"code": "broker_disconnected", "severity": "error"}));
    }
    if !disk_ok {
        problems.push(json!({"code": "storage_low", "severity": "error"}));
    }
    // The Hub's own trouble decides its state. A silent Node does not make the
    // Hub unhealthy.
    let own = if problems.is_empty() {
        "ok"
    } else {
        "degraded"
    };
    for node in &nodes {
        for problem in node["problems"].as_array().into_iter().flatten() {
            let mut problem = problem.clone();
            problem["node_id"] = node["node_id"].clone();
            problem["node_name"] = node["name"].clone();
            problem["component_name"] = node["components"]
                .as_array()
                .into_iter()
                .flatten()
                .find(|c| c["id"] == problem["component_id"])
                .map_or(Value::Null, |c| c["name"].clone());
            problems.push(problem);
        }
    }
    let running_updates: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM firmware_updates WHERE state NOT IN ('confirmed','rolled_back','refused','failed','cancelled','completed','expired','unknown','publish_failed')",
    )
    .fetch_one(state.db.pool())
    .await
    .unwrap_or(0);
    let all = problems.len();
    problems.sort_by_key(|p| p["severity"] != "error");
    problems.truncate(50);
    Json(json!({
        "as_of": timestamp(now), "hub": hub, "build": super::support::build(), "state": own, "uptime_seconds": started().elapsed().as_secs(),
        "mqtt": {"connected": connected},
        "database": {"used_bytes": used},
        "disk": {"free_bytes": disk.map(|d| d.0), "total_bytes": disk.map(|d| d.1), "ok": disk_ok},
        "nodes": counts(&nodes),
        "problems": problems, "problem_count": all,
        // Updates and rollbacks that are not finished (M13-027).
        "firmware_updates": running_updates,
    }))
    .into_response()
}

/// Query of `GET /nodes/{id}/commands`.
#[derive(Deserialize)]
pub struct HistoryQuery {
    limit: Option<i64>,
    /// Epoch milliseconds; entries before it.
    before: Option<i64>,
}

/// `GET /nodes/{id}/commands`: what was asked of a Node and what became of it.
///
/// The states are the ones that are really known. A Node answers a command once,
/// at the end, so there is no "acknowledged" step. "Executing" is shown only
/// while the Node itself reports that its pump runs.
pub async fn commands(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(20).clamp(1, 200);
    let known = sqlx::query_scalar::<_, i64>("SELECT count(*) FROM nodes WHERE node_id=?")
        .bind(&id)
        .fetch_one(state.db.pool())
        .await;
    match known {
        Ok(0) => return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node"),
        Ok(_) => {}
        Err(_) => return storage_error(),
    }
    let rows = sqlx::query(
        "SELECT c.command_id AS id,c.kind,c.mode,c.plant_id,c.status,c.requested_ml,c.issued_at AS at,
                c.expires_at,c.settled_at,c.reason,r.result_json,
                (SELECT json_extract(a.state_json,'$.active') FROM actuator_states a
                 WHERE a.node_id=c.node_id AND a.kind='irrigation_pump' AND c.status='in_flight'
                   AND a.received_at>=c.published_at ORDER BY a.id DESC LIMIT 1) AS running
         FROM commands c LEFT JOIN command_results r ON r.command_id=c.command_id
         WHERE c.node_id=?1 AND c.issued_at<?2
         UNION ALL
         SELECT intent_id,kind,mode,plant_id,state,requested_ml,created_at,intent_expires_at,
                settled_at,refusal_reason,NULL,NULL
         FROM command_intents WHERE node_id=?1 AND created_at<?2 AND command_id IS NULL
         ORDER BY at DESC LIMIT ?3",
    )
    .bind(&id)
    .bind(query.before.unwrap_or(i64::MAX))
    .bind(limit)
    .fetch_all(state.db.pool())
    .await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let now = state.clock.now().timestamp_millis();
    let commands: Vec<Value> = rows
        .iter()
        .map(|r| {
            let result: Value = r
                .get::<Option<&str>, _>("result_json")
                .and_then(|text| serde_json::from_str(text).ok())
                .unwrap_or(Value::Null);
            let status: &str = r.get("status");
            // The control loop keeps such a command open on purpose: a late
            // result still counts its water, and no second dose is sent.
            let unanswered = matches!(status, "in_flight" | "sent")
                && now > crate::control::command::answer_deadline(r.get("at"), r.get("expires_at"));
            let common = match status {
                _ if unanswered => "expired",
                "pending_for_node_wake" => "queued",
                "issued" => "pending",
                "in_flight" if r.get::<Option<i64>, _>("running") == Some(1) => "executing",
                "in_flight" | "sent" => "sent",
                "refused" => "rejected",
                "expired_before_wake" => "expired",
                other => other,
            };
            json!({
                "id": r.get::<&str, _>("id"), "kind": r.get::<&str, _>("kind"),
                "mode": r.get::<&str, _>("mode"), "plant_id": r.get::<Option<&str>, _>("plant_id"),
                "state": common, "requested_ml": r.get::<Option<f64>, _>("requested_ml"),
                "delivered_ml": result["delivered_ml"], "duration_ms": result["duration_ms"],
                "clamped": result["clamped"],
                "reason": if unanswered {
                    json!("no_answer")
                } else {
                    r.get::<Option<&str>, _>("reason").map_or(result["reason"].clone(), Value::from)
                },
                "issued_at": timestamp(r.get("at")), "issued_at_ms": r.get::<i64, _>("at"),
                "expires_at": timestamp(r.get("expires_at")),
                "settled_at": r.get::<Option<i64>, _>("settled_at").and_then(timestamp),
            })
        })
        .collect();
    Json(json!({"node_id": id, "commands": commands})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::{TestApi, base};
    use rhizo_mqtt_contract::Envelope;

    /// Stores a status like a Node would send it. `change` edits its `data`.
    async fn status(api: &TestApi, node: &str, change: impl FnOnce(&mut Value)) {
        let mut envelope: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        envelope["node_id"] = json!(node);
        envelope["message_id"] = json!(uuid::Uuid::now_v7().to_string());
        // Each status is newer than the one before.
        static SEQUENCE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(100);
        envelope["sequence"] = json!(SEQUENCE.fetch_add(1, std::sync::atomic::Ordering::Relaxed));
        change(&mut envelope["data"]);
        let envelope: Envelope<NodeStatus> =
            Envelope::from_json(envelope.to_string().as_bytes()).unwrap();
        rhizo_storage::repo::ingest::persist_status(&api.db, &envelope, base().timestamp_millis())
            .await
            .unwrap();
    }

    async fn set(api: &TestApi, sql: &'static str) {
        sqlx::query(sql).execute(api.db.pool()).await.unwrap();
    }

    fn part<'a>(node: &'a Value, id: &str) -> &'a Value {
        node["components"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
    }

    fn offers(part: &Value, name: &str) -> Option<String> {
        let action = part["actions"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["action"] == name)
            .unwrap();
        action["reason"].as_str().map(str::to_owned)
    }

    const LIST: &str = "/api/v1/hardware/nodes";

    #[tokio::test]
    async fn an_empty_hub_has_nothing_and_no_problem_with_nodes() {
        let _lock = crate::api::health::gauge_lock().lock().await;
        let api = TestApi::start().await;
        api.state.metrics.connection.set(3);
        let (code, hub) = api.get("/api/v1/hub/status").await;
        assert_eq!(code, 200, "{hub}");
        assert_eq!(
            (&hub["state"], &hub["nodes"]["total"]),
            (&json!("ok"), &json!(0))
        );
        assert_eq!(hub["firmware_updates"], 0);
        api.state.metrics.connection.set(0);
        let (_, hub) = api.get("/api/v1/hub/status").await;
        assert_eq!(hub["state"], "degraded");
        assert_eq!(hub["problems"][0]["code"], "broker_disconnected");
        let (_, list) = api.get(LIST).await;
        assert_eq!((&list["total"], &list["nodes"]), (&json!(0), &json!([])));
        assert_eq!(api.get(&format!("{LIST}/node-01")).await.0, 404);
    }

    #[tokio::test]
    async fn a_firmware_without_a_manifest_is_described_carefully() {
        let api = TestApi::start().await;
        status(&api, "node-01", |_| {}).await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(node["manifest"], false);
        assert!(node["board"].is_null() && node["firmware"]["slots"].is_null());
        // The probe answers over a bus. A contact and a pump cannot answer.
        api.sample(base(), 30.0).await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(part(&node, "soil-0")["state"], "working");
        assert_eq!(part(&node, "soil-0")["latest"][0]["value"], 30.0);
        assert_eq!(part(&node, "leak-0")["state"], "not_verifiable");
        let pump = part(&node, "pump-0");
        assert_eq!(pump["state"], "not_verifiable");
        assert_eq!(offers(pump, "stop"), None);
        assert_eq!(offers(pump, "water").as_deref(), Some("no_plant"));
        assert_eq!(offers(pump, "enable_pump"), None);
        assert!(node["components"].to_string().contains(r#""blocked":[]"#));
        // A Node without `commands/manage` cannot be restarted or updated from here.
        assert_eq!(offers(&node, "restart").as_deref(), Some("not_supported"));
        assert_eq!(offers(&node, "update").as_deref(), Some("no_update_client"));
        assert_eq!(offers(&node, "scan").as_deref(), Some("needs_node_limits"));
    }

    /// M11-001: a pump that is not released cannot be started by any request, by
    /// the control loop, or by a policy on the Node. The page only repeats that.
    #[tokio::test]
    async fn a_pump_that_is_not_released_cannot_be_started_in_any_way() {
        let mut api = TestApi::start().await;
        api.waterable("monstera-01").await;
        api.node_connected().await;
        let plant = "/api/v1/plants/monstera-01";
        api.json("PUT", &format!("{plant}/offline-policy"), json!({}))
            .await;
        // Everything was allowed once, and the release is gone after a restart.
        let (code, body) = api
            .json("POST", &format!("{plant}/auto-watering/enable"), json!({}))
            .await;
        assert_eq!(code, 200, "{body}");
        let blocked = api
            .commander
            .clone()
            .with_pump_nodes(vec!["node-02".into(), "sim-*".into()]);
        api.commander = blocked.clone();
        api.state.commander = blocked;
        api.router = crate::api::server::router(api.state.clone(), vec![]);
        api.transport.clear();

        let config = json!({"telemetry_interval_seconds": 60, "pump": {"ml_per_second": 1.0, "enabled": true},
            "tank": {"min_percent": 15.0}, "sensors": {"soil": true}});
        for (method, path, body) in [
            ("POST", format!("{plant}/water"), json!({"ml": 10.0})),
            (
                "POST",
                format!("{plant}/water"),
                json!({"mode": "recommended"}),
            ),
            ("POST", format!("{plant}/auto-watering/enable"), json!({})),
            (
                "PATCH",
                plant.to_owned(),
                json!({"auto_watering_enabled": true}),
            ),
            ("POST", format!("{plant}/offline-policy/enable"), json!({})),
            (
                "POST",
                "/api/v1/nodes/node-01/commands/calibrate".into(),
                json!({"run_seconds": 1.0}),
            ),
            ("PUT", "/api/v1/nodes/node-01/config".into(), config.clone()),
        ] {
            let (code, body) = api.json(method, &path, body).await;
            assert_eq!(
                (code.as_u16(), &body["error"]["code"]),
                (409, &json!("pump_not_released")),
                "{path}"
            );
        }
        // The loop, with a plant that is dry and was set to automatic.
        for _ in 0..5 {
            api.clock.advance(chrono::Duration::minutes(10));
            api.sample(api.clock.now(), 10.0).await;
            crate::control::tick::irrigation_pass(
                &api.commander,
                &api.state.metrics,
                api.clock.now(),
            )
            .await
            .unwrap();
        }
        let commands: i64 = sqlx::query_scalar("SELECT count(*) FROM commands")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert_eq!(commands, 0);
        assert!(
            api.transport.published().is_empty(),
            "nothing reached the broker"
        );

        // Stopping, and a configuration without the pump, need no release.
        let mut off = config;
        off["pump"]["enabled"] = json!(false);
        assert_eq!(
            api.json("PUT", "/api/v1/nodes/node-01/config", off).await.0,
            202
        );
        assert_eq!(
            api.json("POST", "/api/v1/nodes/node-01/pump/stop", json!({}))
                .await
                .0,
            202
        );
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        let pump = part(&node, "pump-0");
        for name in ["water", "enable_pump", "calibrate_pump"] {
            assert_eq!(offers(pump, name).as_deref(), Some("pump_check_pending"));
        }
        assert_eq!(offers(pump, "stop"), None);
        assert_eq!(pump["blocked"][0]["code"], "pump_check_pending");
    }

    #[tokio::test]
    async fn a_node_with_an_update_client_offers_restart_diagnostics_and_update() {
        let api = TestApi::start().await;
        status(&api, "node-01", |data| {
            data["firmware"] =
                json!({"update": "two_slot", "active_slot": "ota_1", "update_client": "signed_v1"});
            data["commands"] = json!(["manage"]);
        })
        .await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        for name in ["restart", "diagnostics", "update"] {
            assert_eq!(offers(&node, name), None, "{name}");
        }
        assert_eq!(node["firmware"]["update_client"], "signed_v1");
        status(&api, "node-01", |data| {
            data["firmware"] = json!({"update": "two_slot", "update_client": "no_trust_store"});
            data["commands"] = json!(["manage"]);
        })
        .await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(offers(&node, "update").as_deref(), Some("no_trust_store"));
        assert_eq!(offers(&node, "restart"), None);
    }

    #[tokio::test]
    async fn an_unplugged_probe_and_unknown_hardware_are_not_shown_as_working() {
        let api = TestApi::start().await;
        status(&api, "node-01", |data| {
            data["hardware"] = json!({"manifest_version": 1, "board": "devkitm1", "chip": "esp32c3", "power_modes": ["always_on"]});
            data["firmware"] = json!({"update": "two_slot", "active_slot": "ota_0"});
            data["commands"] = json!([]);
            data["capabilities"] = json!({
                "sensors": [
                    {"sensor_id":"soil-1","point":"soil-1","kinds":["soil_moisture"],"present":true,"healthy":true,"errors":0,"model":"sen0601","bus":"rs485_modbus","evidence":"responding"},
                    {"sensor_id":"co2-0","point":"air","kinds":["co2"],"present":true,"healthy":true,"errors":0,"model":"scd99","bus":"i2c","evidence":"telepathy"}
                ],
                "actuators": [
                    {"actuator_id":"fan-0","kind":"fan","present":true,"healthy":true},
                    {"actuator_id":"pump-0","kind":"irrigation_pump","present":true,"healthy":true,"model":"dfr0523","bus":"servo_pwm","evidence":"not_verifiable","supply_switch":"dfr0457"}
                ],
                "displays": [{"display_id":"display-0","present":false,"healthy":false,"model":"sh1106","bus":"i2c","evidence":"configured"}]
            });
        })
        .await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        // M11-019: the switched pump supply is shown as the Node declares it.
        let pump = part(&node, "pump-0");
        assert_eq!(
            (&pump["supply_switch"], &pump["supply_switch_product"]),
            (&json!("dfr0457"), &json!("DFRobot DFR0457"))
        );
        assert_eq!(part(&node, "fan-0")["supply_switch"], json!(null));
        assert_eq!(node["board"]["name"], "Espressif ESP32-C3-DevKitM-1");
        assert_eq!(node["board"]["bench_type"], "esp");
        assert_eq!(node["firmware"]["slots"], "two_slot");
        let soil = part(&node, "soil-1");
        assert_eq!(soil["bench_type"], "sen0601");
        assert_eq!(
            (&soil["state"], &soil["product"]),
            (&json!("working"), &json!("DFRobot SEN0601"))
        );
        let unknown = part(&node, "co2-0");
        assert_eq!(
            (&unknown["state"], &unknown["model"]),
            (&json!("not_verifiable"), &json!("scd99"))
        );
        assert_eq!(
            (&unknown["in_catalog"], &unknown["actions"]),
            (&json!(false), &json!([]))
        );
        assert_eq!(
            offers(part(&node, "fan-0"), "control").as_deref(),
            Some("no_control")
        );
        assert_eq!(part(&node, "display-0")["state"], "waiting");
        assert_eq!(
            offers(&node, "battery_mode").as_deref(),
            Some("not_supported")
        );

        // The probe stops answering after the status was sent.
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,unit,quality,received_at,batch_id) VALUES('node-01','soil-1','soil-1','soil_moisture','vwc_percent','fault',?,'b')")
            .bind(base().timestamp_millis() + 1).execute(api.db.pool()).await.unwrap();
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(part(&node, "soil-1")["state"], "not_responding");
        assert_eq!(part(&node, "soil-1")["evidence"], "configured");
        assert_eq!(node["faulted"], true);
        assert_eq!(node["problems"][0]["code"], "component_silent");

        // Behind an absent Node nothing is known, and it is still listed.
        set(
            &api,
            "UPDATE nodes SET status='offline',connectivity_mode='isolated'",
        )
        .await;
        let (_, list) = api.get(&format!("{LIST}?state=offline")).await;
        assert_eq!(list["total"], 1);
        assert_eq!(part(&list["nodes"][0], "soil-1")["state"], "unknown");
        assert_eq!(list["counts"]["faulted"], 0);

        // The Node said it accepts nothing, so nothing is sent.
        let (code, body) = api
            .json("POST", "/api/v1/nodes/node-01/commands/tare", json!({}))
            .await;
        assert_eq!(
            (code.as_u16(), &body["error"]["code"]),
            (409, &json!("command_unsupported"))
        );
        let (code, body) = api
            .json(
                "PUT",
                "/api/v1/nodes/node-01/power",
                json!({"mode": "battery", "wake_interval_seconds": 600}),
            )
            .await;
        assert_eq!(
            (code.as_u16(), &body["error"]["code"]),
            (409, &json!("power_mode_unsupported"))
        );
        assert!(api.transport.commands().is_empty());
    }

    /// M14-016: only a Node that bounds its sleep itself is sent to sleep, by
    /// either route. Staying awake is always allowed.
    #[tokio::test]
    async fn a_node_without_its_own_limits_is_not_sent_to_sleep() {
        let api = TestApi::start().await;
        let power = "/api/v1/nodes/node-01/power";
        let raw = "/api/v1/nodes/node-01/config";
        let config = |mode: Value| {
            json!({"telemetry_interval_seconds": 60, "pump": {"ml_per_second": 1.0, "enabled": false},
                "tank": {"min_percent": 15.0}, "sensors": {"soil": true}, "power": mode})
        };
        let sleep = |s: u32| json!({"mode": "battery", "wake_interval_seconds": s});
        let hardware = json!({"manifest_version": 1, "board": "devkitm1", "chip": "esp32c3", "power_modes": ["always_on", "battery"]});
        // A firmware from before the manifest, then one that has no limits.
        for hardware in [Value::Null, hardware.clone()] {
            status(&api, "node-01", |data| data["hardware"] = hardware).await;
            let (_, node) = api.get(&format!("{LIST}/node-01")).await;
            assert_eq!(
                offers(&node, "battery_mode").as_deref(),
                Some("no_sleep_limits")
            );
            for (path, body) in [(power, sleep(600)), (raw, config(sleep(600)))] {
                let (code, body) = api.json("PUT", path, body).await;
                assert_eq!(
                    (code.as_u16(), &body["error"]["code"]),
                    (409, &json!("sleep_limits_missing")),
                    "{path}"
                );
            }
            let (code, body) = api.json("PUT", power, json!({"mode": "always_on"})).await;
            assert_eq!(code, 202, "{body}");
        }
        status(&api, "node-01", |data| {
            data["hardware"] = hardware;
            data["hardware"]["sleep_limits"] = json!({"max_sleep_seconds": 3600,
                "min_awake_seconds_per_day": 600, "awake_seconds_after_reset": 600});
        })
        .await;
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(offers(&node, "battery_mode"), None);
        assert_eq!(node["sleep_limits"]["max_sleep_seconds"], 3600);
        for (path, body) in [(power, sleep(7200)), (raw, config(sleep(7200)))] {
            let (code, body) = api.json("PUT", path, body).await;
            assert_eq!(
                (code.as_u16(), &body["error"]["code"]),
                (409, &json!("sleep_too_long")),
                "{path}"
            );
        }
        for (path, body) in [(power, sleep(3600)), (raw, config(sleep(600)))] {
            let (code, body) = api.json("PUT", path, body).await;
            assert_eq!(code, 202, "{path}: {body}");
        }
        assert!(api.transport.commands().is_empty());
    }

    #[tokio::test]
    async fn a_last_will_takes_nothing_away() {
        let api = TestApi::start().await;
        status(&api, "node-01", |_| {}).await;
        let (_, before) = api.get(&format!("{LIST}/node-01")).await;
        let mut will: Value = serde_json::from_str(include_str!(
            "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
        ))
        .unwrap();
        will["message_id"] = json!(uuid::Uuid::now_v7().to_string());
        will["sequence"] = json!(0);
        let generation = will["data"]["boot_generation"].clone();
        will["data"] = json!({"boot_generation": generation, "status": "offline", "reason": "connection_lost"});
        let will: Envelope<NodeStatus> = Envelope::from_json(will.to_string().as_bytes()).unwrap();
        rhizo_storage::repo::ingest::persist_status(&api.db, &will, base().timestamp_millis() + 5)
            .await
            .unwrap();
        let (_, after) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(after["state"], "offline");
        for field in ["counts", "firmware", "limits", "uptime_ms", "reported_at"] {
            assert_eq!(after[field], before[field], "{field}");
        }
    }

    #[tokio::test]
    async fn a_hundred_nodes_are_searched_filtered_sorted_and_paged() {
        let api = TestApi::start().await;
        for i in 0..100 {
            let board = if i % 2 == 0 { "devkitm1" } else { "pico2w" };
            status(&api, &format!("node-{i:03}"), |data| {
                data["hardware"] = json!({"manifest_version": 1, "board": board, "chip": "x"});
            })
            .await;
        }
        set(&api, "UPDATE nodes SET status='offline',connectivity_mode='isolated' WHERE node_id='node-007'").await;
        set(&api, "UPDATE nodes SET connectivity_mode='sleeping',status='offline',expected_wake_at=9999999999999,overdue_at=9999999999999 WHERE node_id='node-008'").await;
        api.json("PATCH", "/api/v1/nodes/node-042", json!({"name": "Окно"}))
            .await;
        let (_, list) = api.get(&format!("{LIST}?limit=30&offset=90")).await;
        assert_eq!(
            (list["nodes"].as_array().unwrap().len(), &list["total"]),
            (10, &json!(100))
        );
        assert_eq!(list["counts"]["sleeping"], 1);
        assert_eq!(list["boards"].as_array().unwrap().len(), 2);
        for (query, total) in [
            ("q=%D0%BE%D0%BA%D0%BD%D0%BE", 1),
            ("q=raspberry", 50),
            ("board=devkitm1&state=sleeping", 1),
            ("board=devkitm1&state=offline", 0),
            ("state=online", 98),
        ] {
            let (_, list) = api.get(&format!("{LIST}?{query}")).await;
            assert_eq!(list["total"], total, "{query}");
        }
        let (_, list) = api.get(&format!("{LIST}?sort=state&limit=1")).await;
        assert_eq!(list["nodes"][0]["node_id"], "node-007");
    }

    #[tokio::test]
    async fn history_shows_a_dose_from_sent_to_its_end() {
        let api = TestApi::start().await;
        api.waterable("monstera-01").await;
        api.node_connected().await;
        let (code, sent) = api
            .json(
                "POST",
                "/api/v1/plants/monstera-01/water",
                json!({"ml": 30.0}),
            )
            .await;
        assert_eq!(code, 202, "{sent}");
        let history = "/api/v1/nodes/node-01/commands";
        let (_, body) = api.get(history).await;
        assert_eq!(body["commands"][0]["id"], sent["command_id"]);
        assert_eq!(body["commands"][0]["state"], "sent");
        sqlx::query("INSERT INTO actuator_states(message_id,node_id,actuator_id,kind,state_json,received_at) VALUES('m','node-01','pump-0','irrigation_pump','{\"active\":true}',?)")
            .bind(base().timestamp_millis() + 1).execute(api.db.pool()).await.unwrap();
        let (_, body) = api.get(history).await;
        assert_eq!(body["commands"][0]["state"], "executing");
        set(&api, "UPDATE commands SET expires_at=1").await;
        let (_, body) = api.get(history).await;
        assert_eq!(
            (
                &body["commands"][0]["state"],
                &body["commands"][0]["reason"]
            ),
            (&json!("expired"), &json!("no_answer"))
        );
        set(
            &api,
            "UPDATE commands SET status='rejected',reason='tank_low',settled_at=1",
        )
        .await;
        let (_, body) = api.get(history).await;
        assert_eq!(
            (
                &body["commands"][0]["state"],
                &body["commands"][0]["reason"]
            ),
            (&json!("rejected"), &json!("tank_low"))
        );
        assert_eq!(api.get("/api/v1/nodes/none/commands").await.0, 404);
    }

    #[tokio::test]
    async fn the_interval_changes_and_the_pump_stays_off() {
        let api = TestApi::start().await;
        api.with_node().await;
        let path = "/api/v1/nodes/node-01/telemetry-interval";
        let (code, body) = api.json("PUT", path, json!({"seconds": 30})).await;
        assert_eq!((code.as_u16(), &body["pump_enabled"]), (202, &json!(false)));
        for bad in [json!({"seconds": 5}), json!({"seconds": 30, "pump": true})] {
            assert_eq!(api.json("PUT", path, bad).await.0, 422);
        }
        let (_, node) = api.get(&format!("{LIST}/node-01")).await;
        assert_eq!(node["telemetry_interval_seconds"], 30);
    }
}
