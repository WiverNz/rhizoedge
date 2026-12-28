//! Plan checks before anything is sent: models, buses, limits, pins, addresses, the board table, the NAU7802 excitation and fuel gauges.
#![allow(missing_docs)]
use crate::hardware::board::{board_table, group_pins, resource_check};
use crate::hardware::catalog;
use crate::hardware::models::{Models, battery_profile, key, module_facts};
use crate::hardware::observed::{observed_ids, remote};
use crate::hardware::plan::{Plan, Wanted};
use rhizo_board_resources::models;
use rhizo_storage::HubDb;
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// The I2C addresses a model may have, and the one it has when none is given,
/// from the table the firmware and the simulator share.
pub(crate) fn i2c_addresses(model: &str) -> Option<(&'static [u8], u8)> {
    match models::spec(model)?.need {
        models::Need::I2c { allowed, default } => Some((allowed, default)),
        _ => None,
    }
}

/// How many of a model one Node can have.
pub(crate) fn limit(model: &str) -> Option<usize> {
    models::spec(model)?.max_per_node.map(usize::from)
}

/// How much a plan issue matters: an `error` keeps the plan from being sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Severity {
    Error,
    Warning,
    Info,
}

/// One finding of the plan checks (MOD-13: typed, serialised as before:
/// `severity`, `code`, `component_id`, `detail`).
#[derive(Clone, Debug, PartialEq, Serialize)]
pub(crate) struct PlanIssue {
    pub severity: Severity,
    pub code: String,
    pub component_id: Option<String>,
    pub detail: Value,
}

pub(crate) fn issue(
    severity: &str,
    code: &str,
    component: Option<&str>,
    detail: Value,
) -> PlanIssue {
    PlanIssue {
        severity: match severity {
            "error" => Severity::Error,
            "warning" => Severity::Warning,
            _ => Severity::Info,
        },
        code: code.to_owned(),
        component_id: component.map(str::to_owned),
        detail,
    }
}

/// Checks a plan against the board, the drivers, addresses, pins and limits
/// (tests; an operation resolves its models once and calls [`check_with`]).
#[cfg(test)]
pub(crate) async fn check(
    db: &HubDb,
    plan: &Plan,
    node: &Value,
) -> Result<Vec<PlanIssue>, sqlx::Error> {
    let models = Models::resolve(db, &[plan]).await?;
    check_with(db, &models, plan, node).await
}

/// [`check`] with the models of the operation resolved already.
pub(crate) async fn check_with(
    db: &HubDb,
    resolved: &Models,
    plan: &Plan,
    node: &Value,
) -> Result<Vec<PlanIssue>, sqlx::Error> {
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
        let m = resolved.get(&w.model);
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
        let m = resolved.get(&w.model);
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

/// The Modbus address of a SEN0601 the firmware names `soil-<address>`.
/// A gauge and its battery, before anything is sent (ADR-036): what the
/// domain refuses blocks the plan, what needs a bench check warns. A module
/// whose board charges is checked against the battery's limits too.
pub(crate) fn gauge_issues(plan: &Plan, keys: &[(String, String)], issues: &mut Vec<PlanIssue>) {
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
pub(crate) fn excitation(plan: &Plan, keys: &[(String, String)], issues: &mut Vec<PlanIssue>) {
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

/// Whether any issue is an error, which stops a plan from being sent.
pub(crate) fn blocks(issues: &[PlanIssue]) -> bool {
    issues.iter().any(|i| i.severity == Severity::Error)
}
