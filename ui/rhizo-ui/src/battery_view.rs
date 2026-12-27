//! Batteries and fuel gauges (ADR-036) on the energy pages.
//!
//! Everything comes from the Hub: what a gauge family can measure, what it
//! reported, what each battery and module pairing means. A reading the gauge
//! does not have is shown as "not measured by this gauge", a reading it has
//! but did not send recently as "no recent reading", never as 0. Energy left
//! is always labelled an estimate.
use crate::dashboard::Ctx;
use crate::grow::figure;
use crate::i18n::{coded, t};
use crate::manage::Live;
use crate::measurements::bounded;
use crate::model::quantity_title;
use leptos::prelude::*;
use serde_json::Value;

/// Unit and digits of a gauge reading as shown.
fn shown(kind: &str, v: f64) -> String {
    match kind {
        "battery_voltage" => figure(Some(v), 3, "V"),
        "battery_percent" | "battery_health" => figure(Some(v), 0, "%"),
        "battery_current" => figure(Some(v * 1000.0), 0, "mA"),
        "battery_power" => figure(Some(v * 1000.0), 0, "mW"),
        "battery_remaining_capacity" | "battery_full_capacity" => figure(Some(v), 0, "mAh"),
        "battery_temperature" => figure(Some(v), 1, "°C"),
        _ => figure(Some(v), 0, ""),
    }
}

const ORDER: [&str; 8] = [
    "battery_voltage",
    "battery_percent",
    "battery_current",
    "battery_power",
    "battery_remaining_capacity",
    "battery_full_capacity",
    "battery_temperature",
    "battery_health",
];

/// The gauge block of `GET /nodes/{id}/energy`.
pub fn gauge_view(v: &Value) -> AnyView {
    let g = &v["gauge"];
    if g.is_null() {
        return view! { <p class="muted">{t("bt_none")}</p> }.into_any();
    }
    let unavailable: Vec<String> = g["unavailable"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|k| k.as_str().map(str::to_owned))
        .collect();
    let rows = ORDER
        .iter()
        .map(|kind| {
            let value = if unavailable.iter().any(|u| u == kind) {
                view! { <span class="muted">{t("bt_unavailable")}</span> }.into_any()
            } else {
                let r = &g["readings"][*kind];
                match r["value"].as_f64() {
                    None => view! { <span class="muted">{t("bt_missing")}</span> }.into_any(),
                    Some(x) => {
                        let suspect = r["quality"] != "ok";
                        view! { <span>{shown(kind, x)}{suspect.then(|| view! { " "<small class="muted">{coded("h_q", r["quality"].as_str().unwrap_or("suspect"))}</small> })}</span> }.into_any()
                    }
                }
            };
            view! { <tr><td>{quantity_title(kind)}</td><td>{value}</td></tr> }
        })
        .collect_view();
    let event = g["event"]
        .as_f64()
        .map(|e| coded("bt_ev", &format!("{}", e as i64)));
    let remaining = g["remaining"].as_object().map(|r| {
        format!(
            "{} · {}",
            figure(r.get("wh").and_then(Value::as_f64), 2, "Wh"),
            coded(
                "bt_basis",
                r.get("basis").and_then(Value::as_str).unwrap_or("")
            )
        )
    });
    let cutoff = g["cutoff"].as_object().map(|c| {
        let restart = c
            .get("restart")
            .and_then(Value::as_str)
            .unwrap_or("undocumented");
        let version = c
            .get("version")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        let note = if version == "unknown" {
            t("bt_version_unknown").to_owned()
        } else if c.get("version_documented") == Some(&Value::Bool(false)) {
            format!("{version}, {}", t("bt_version_inferred"))
        } else {
            version.to_owned()
        };
        crate::i18n::message(
            "bt_cutoff_text",
            &[
                &c.get("off_below_percent")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
                &note,
                &coded("bt_restart", restart),
                &figure(c.get("critical_at_least").and_then(Value::as_f64), 0, ""),
            ],
        )
    });
    let self_current = {
        let s = &g["self_current_ua"];
        if s["active"].is_null() && s["sleep"].is_null() {
            t("bt_self_unknown").to_owned()
        } else {
            crate::i18n::message(
                "bt_self_value",
                &[
                    &figure(s["active"].as_f64(), 0, ""),
                    &figure(s["sleep"].as_f64(), 0, ""),
                ],
            )
        }
    };
    view! {
        <dl class="facts">
            <dt>{t("bt_model")}</dt><dd>{bounded(g["model"].as_str().unwrap_or(""))}</dd>
            {g["firmware"].as_str().map(|f| view! { <dt>{t("bt_firmware")}</dt><dd>{bounded(f)}</dd> })}
            <dt>{t("bt_event")}</dt><dd>{event.unwrap_or_else(|| "-".into())}</dd>
            <dt>{t("bt_share")}</dt><dd>{figure(v["remaining_percent"].as_f64(), 0, "%")}" · "{coded("en_basis", v["remaining_basis"].as_str().unwrap_or("none"))}</dd>
            <dt>{t("bt_remaining")}</dt><dd>{remaining.unwrap_or_else(|| "-".into())}</dd>
            <dt>{t("bt_runtime_now")}</dt><dd>{figure(g["runtime_hours_at_present_current"].as_f64(), 1, "h")}</dd>
            <dt>{t("bt_self")}</dt><dd>{self_current}</dd>
        </dl>
        <table class="list"><tbody>{rows}</tbody></table>
        {cutoff.map(|c| view! { <p class="banner" role="status"><b>{t("bt_cutoff")}": "</b>{c}</p> })}
    }
    .into_any()
}

/// Battery profiles, gauge modules and their pairings, on the Energy page.
#[component]
pub fn Batteries(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/energy/batteries".to_owned()));
    let body = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            let batteries = v["batteries"].as_array().cloned().unwrap_or_default();
            let modules = v["modules"].as_array().cloned().unwrap_or_default();
            let pairs = v["pairs"].as_array().cloned().unwrap_or_default();
            Some(view! {
                <table class="list">
                    <thead><tr><th>{t("bt_battery")}</th><th>{t("bt_rated")}</th><th>{t("bt_terminate")}</th></tr></thead>
                    <tbody>{batteries.iter().map(|b| {
                        let p = &b["profile"];
                        view! { <tr>
                            <td>{bounded(b["name"].as_str().unwrap_or(""))}" "<small class="muted">{t("bt_planned")}</small></td>
                            <td>{figure(p["capacity_mah"].as_f64(), 0, "mAh")}" · "{figure(b["rated_wh"]["wh"].as_f64(), 1, "Wh")}" · "
                                {figure(p["nominal_v"].as_f64(), 1, "V")}" / "{figure(p["max_charge_v"].as_f64(), 2, "V")}</td>
                            <td>{figure(b["terminate_mv"].as_f64(), 0, "mV")}</td>
                        </tr> }
                    }).collect_view()}</tbody>
                </table>
                <table class="list">
                    <thead><tr><th>{t("bt_battery")}</th><th>{t("bt_module")}</th><th>{t("bt_pairing")}</th></tr></thead>
                    <tbody>{pairs.iter().map(|p| {
                        let module = modules.iter().find(|m| m["model"] == p["module"]).and_then(|m| m["name"].as_str()).unwrap_or("").to_owned();
                        let ok = p["allowed"] == true;
                        let checks = p["checks"].as_array().cloned().unwrap_or_default();
                        view! { <tr>
                            <td>{bounded(p["battery"].as_str().unwrap_or(""))}</td>
                            <td>{bounded(&module)}</td>
                            <td><b class=if ok { "badge late" } else { "badge bad" }>{if ok { t("bt_allowed") } else { t("bt_refused") }}</b>
                                {p["preferred_charge_ma"].as_f64().map(|ma| view! { " "<small class="muted">{crate::i18n::message("bt_preferred", &[&ma])}</small> })}
                                <ul class="issues">{checks.iter().filter(|c| c["level"] != "info").map(|c| view! {
                                    <li>{coded("bt_chk", c["code"].as_str().unwrap_or(""))}</li>
                                }).collect_view()}</ul></td>
                        </tr> }
                    }).collect_view()}</tbody>
                </table>
            })
        })
    };
    view! {
        <section class="panel block">
            <h3>{t("bt_batteries")}</h3>
            <p class="note">{t("bt_batteries_note")}</p>
            {live.notice()}
            {body}
        </section>
    }
}
