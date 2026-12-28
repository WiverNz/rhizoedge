//! From what is there to what is wanted: pairing, the changes and how each travels, and what the Node can confirm.
#![allow(missing_docs)]
use crate::hardware::models::{key, keys_of, model, remote_class};
use crate::hardware::observed::Remote;
use crate::hardware::plan::{Plan, Wanted};
use crate::hardware::usb::provision;
use rhizo_board_resources::models;
use rhizo_storage::HubDb;
use serde_json::{Value, json};

/// Pairs each wanted Component with one that is there: the same id, or else
/// one of the same model that nothing else claimed. A Node chooses the ids of
/// what is provisioned over USB, so a new one may arrive under another id.
/// The model compares by its resolved driver key, which is what a Node
/// reports, so an owner's linked model pairs with it (MOD-02).
pub(crate) fn pair<'a>(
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

/// What has to happen to get from what is there to what is wanted, and how.
pub(crate) async fn changes(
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
pub(crate) fn reachable(desired: &Plan, there: &Plan, pending: &[Value]) -> Plan {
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
