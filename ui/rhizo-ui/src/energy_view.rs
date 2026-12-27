//! Energy and autonomy (PRD 210): every Node's power, one Node's profile,
//! power source, maintenance, estimate and history, and the calculator.
//!
//! Every figure comes from the Hub's shared model (`rhizo_domain::energy`);
//! this page computes nothing itself. Estimates are shown as ranges with
//! their basis, and a missing measurement is shown as missing, never as 0.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::grow::figure;
use crate::hardware::Route;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::measurements::bounded;
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};

const KINDS: [&str; 8] = [
    "usb_power_bank",
    "usb_supply",
    "usb_pd",
    "battery",
    "external_dc",
    "solar",
    "hybrid",
    "unknown",
];
const LOW_LOAD: [&str; 4] = ["unknown", "always_on", "low_current_mode", "auto_off"];
const BASIS: [&str; 4] = ["unknown", "manufacturer", "third_party", "measured"];
/// Number fields of the source form: key, and a factor from the shown unit.
const NUMBERS: [(&str, f64); 12] = [
    ("capacity_mah", 1.0),
    ("cell_voltage", 1.0),
    ("energy_wh", 1.0),
    ("measured_usable_wh", 1.0),
    ("efficiency", 0.01),
    ("auto_off_from_ma", 1.0),
    ("auto_off_below_ma", 1.0),
    ("warn_percent", 1.0),
    ("critical_percent", 1.0),
    ("daily_budget_wh", 1.0),
    ("min_voltage", 1.0),
    ("max_voltage", 1.0),
];

fn text(v: &Value) -> String {
    v.as_str().map(bounded).unwrap_or_default()
}

fn number(raw: &str) -> Result<Option<f64>, ()> {
    let raw = raw.trim().replace(',', ".");
    if raw.is_empty() {
        return Ok(None);
    }
    raw.parse::<f64>().map(Some).map_err(|_| ())
}

/// Hours as hours or days.
fn duration(h: f64) -> String {
    if !h.is_finite() {
        return "-".into();
    }
    if h >= 48.0 {
        figure(Some(h / 24.0), 1, t("en_days"))
    } else {
        figure(Some(h), 1, "h")
    }
}

/// "low - high (typical)" for a range, or "-".
fn range(v: &Value, digits: usize, unit: &str) -> String {
    match (v["low"].as_f64(), v["typical"].as_f64(), v["high"].as_f64()) {
        (Some(lo), Some(ty), Some(hi)) if (hi - lo).abs() < 1e-9 => figure(Some(ty), digits, unit),
        (Some(lo), Some(ty), Some(hi)) => format!(
            "{} - {} ({} {})",
            figure(Some(lo), digits, ""),
            figure(Some(hi), digits, unit),
            t("en_typical"),
            figure(Some(ty), digits, unit)
        ),
        _ => "-".into(),
    }
}

fn hours_range(v: &Value) -> String {
    match (v["low"].as_f64(), v["typical"].as_f64(), v["high"].as_f64()) {
        (Some(lo), Some(ty), Some(hi)) => format!(
            "{} - {} ({} {})",
            duration(lo),
            duration(hi),
            t("en_typical"),
            duration(ty)
        ),
        _ => t("en_unknown").into(),
    }
}

/// An event kind as text: an alert stage (`node.offline.resolved`) is the
/// alert's name and its stage.
fn event_text(kind: &str) -> String {
    const STAGES: [&str; 7] = [
        "detected",
        "active",
        "resolved",
        "cleared",
        "escalated",
        "acknowledged",
        "reminder",
    ];
    match kind.rsplit_once('.') {
        Some((base, stage)) if STAGES.contains(&stage) => {
            format!("{} · {}", coded("notice", base), coded("notice", stage))
        }
        _ => coded("notice", kind),
    }
}

fn availability(a: &str) -> impl IntoView + use<> {
    let tone = match a {
        "online" => "good",
        "sleeping" => "info",
        "wake_late" => "late",
        _ => "bad",
    };
    view! { <b class=format!("badge state {tone}")>{coded("en_av", a)}</b> }
}

fn confidence(c: &Value) -> impl IntoView + use<> {
    let c = c.as_str().unwrap_or("unknown").to_owned();
    view! { <span class="muted">{t("en_basis")}" "{coded("en_q", &c)}</span> }
}

/// What an estimate says, and on what it rests.
fn estimate_view(e: &Value) -> impl IntoView + use<> {
    let assumptions = e["assumptions"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .map(|a| view! { <li>{coded("en_as", a.as_str().unwrap_or(""))}</li> })
        .collect_view();
    view! {
        <dl class="facts">
            <dt>{t("en_daily")}</dt><dd>{range(&e["daily_wh"], 2, "Wh")}</dd>
            <dt>{t("en_average")}</dt><dd>{range(&e["average_w"], 3, "W")}</dd>
            <dt>{t("en_awake_share")}</dt><dd>{figure(e["awake_share"]["typical"].as_f64().map(|v| v * 100.0), 1, "%")}</dd>
            <dt>{t("en_usable")}</dt><dd>{range(&e["usable_wh"], 1, "Wh")}</dd>
            <dt>{t("en_runtime")}</dt><dd>{hours_range(&e["runtime_hours"])}</dd>
            <dt>{t("en_remaining")}</dt><dd>{hours_range(&e["remaining_hours"])}</dd>
        </dl>
        <p>{confidence(&e["confidence"])}</p>
        {e["auto_off_risk"].as_bool().unwrap_or(false).then(|| view! { <p class="banner" role="status">{t("en_auto_off_risk")}</p> })}
        <details><summary>{t("en_assumptions")}</summary><ul>{assumptions}</ul></details>
    }
}

/// Every Node's power and availability, the calculator and the matrix.
#[component]
pub fn Energy(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/energy".to_owned()));
    let rows = move || {
        live.data.with(|d| {
            let nodes = d.as_ref()?["nodes"].as_array()?.clone();
            if nodes.is_empty() {
                return Some(view! { <p class="muted">{t("en_none")}</p> }.into_any());
            }
            Some(view! {
                <table class="list">
                    <thead><tr>
                        <th>{t("node")}</th><th>{t("en_availability")}</th><th>{t("en_profile")}</th>
                        <th>{t("en_source")}</th><th>{t("en_last_seen")}</th><th>{t("en_next_wake_col")}</th>
                        <th>{t("en_power_now")}</th><th>{t("en_day_measured")}</th><th>{t("en_runtime")}</th><th>{t("en_state")}</th>
                    </tr></thead>
                    <tbody>{nodes.into_iter().map(|n| {
                        let id = text(&n["node_id"]);
                        let name = n["name"].as_str().map(bounded).unwrap_or_else(|| id.clone());
                        let href = Route::NodeEnergy(id.clone()).href();
                        let profile = n["profile"].as_str().map_or_else(|| t("en_no_profile").to_owned(), |p| coded("en_p", p));
                        let source = n["source"]["kind"].as_str().map_or_else(|| t("en_no_source").to_owned(), |k| coded("en_k", k));
                        let today = &n["today"];
                        let day = if today.is_null() { t("en_no_monitor").to_owned() } else {
                            format!("{} · {}", figure(today["measured_wh"].as_f64(), 2, "Wh"), figure(today["coverage"].as_f64().map(|c| c * 100.0), 0, "%"))
                        };
                        view! { <tr>
                            <td><a href=href>{name}</a>{n["simulated"].as_bool().unwrap_or(false).then(|| view! { " "<small class="badge">"SIM"</small> })}</td>
                            <td>{availability(n["availability"].as_str().unwrap_or("unknown"))}
                                {n["pending"].as_bool().unwrap_or(false).then(|| view! { " "<small class="muted">{t("en_pending")}</small> })}</td>
                            <td>{profile}</td>
                            <td>{source}</td>
                            <td>{stamp(ctx, n["last_seen"].as_str())}</td>
                            <td>{n["expected_wake_at"].as_str().map_or_else(|| "-".to_owned(), |w| stamp(ctx, Some(w)))}</td>
                            <td>{figure(n["power"]["power_w"].as_f64(), 3, "W")}</td>
                            <td>{day}</td>
                            <td>{hours_range(&n["estimate"]["runtime_hours"])}</td>
                            <td>{coded("en_es", n["energy_state"].as_str().unwrap_or("unknown"))}</td>
                        </tr> }
                    }).collect_view()}</tbody>
                </table>
            }.into_any())
        })
    };
    let problems = move || {
        live.data.with(|d| {
            let list = d.as_ref()?["problems"].as_array()?.clone();
            (!list.is_empty()).then(|| view! {
                <section class="panel block"><h3>{t("en_problems")}</h3><ul>{list.into_iter().map(|p| view! {
                    <li><b class=format!("badge {}", if p["severity"] == "critical" { "bad" } else { "late" })>{coded("notice", p["kind"].as_str().unwrap_or(""))}</b>
                        " "{text(&p["node_id"])}" · "{stamp(ctx, p["since"].as_str())}</li>
                }).collect_view()}</ul><p class="note">{t("en_absence_note")}</p></section>
            })
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Hub.href()>{t("h_devices")}</a>" / "</p>
        <h2 class="page-title">{t("en_title")}</h2>
        <p class="note">{t("en_intro")}</p>
        {live.notice()}
        <section class="panel block">{rows}</section>
        {problems}
        <Calculator ctx/>
        <Matrix ctx/>
        <crate::battery_view::Batteries ctx/>
    }
}

/// The board capability matrix.
#[component]
fn Matrix(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/energy/profiles".to_owned()));
    const COLS: [&str; 10] = [
        "wifi_power_save",
        "light_sleep",
        "deep_sleep",
        "timer_wake",
        "gpio_wake",
        "power_domains",
        "energy_monitoring",
        "remote_config",
        "maintenance",
        "ota",
    ];
    let body = move || {
        live.data.with(|d| {
            let boards = d.as_ref()?["boards"].as_array()?.clone();
            Some(view! {
                <table class="list">
                    <thead><tr><th>{t("en_board")}</th>{COLS.map(|c| view! { <th>{coded("en_cap", c)}</th> }).collect_view()}</tr></thead>
                    <tbody>{boards.into_iter().map(|b| view! { <tr>
                        <td>{text(&b["board"])}</td>
                        {COLS.map(|c| view! { <td>{coded("en_sup", b[c].as_str().unwrap_or(""))}</td> }).collect_view()}
                    </tr> }).collect_view()}</tbody>
                </table>
            })
        })
    };
    view! {
        <section class="panel block"><h3>{t("en_matrix")}</h3>{live.notice()}{body}<p class="note">{t("en_matrix_note")}</p></section>
    }
}

/// The autonomy calculator, on the Hub's model.
#[component]
fn Calculator(ctx: Ctx) -> impl IntoView {
    // The profiles the Hub supports, `custom` included, in its order (MOD-06).
    let profiles = Live::<Value>::new(ctx, Signal::derive(|| "/energy/profiles".to_owned()));
    let profile_ids = move || {
        profiles.data.with(|d| {
            d.as_ref()
                .and_then(|d| d["profiles"].as_array().cloned())
                .unwrap_or_default()
                .iter()
                .filter_map(|p| p["profile"].as_str().map(str::to_owned))
                .collect::<Vec<_>>()
        })
    };
    let board = RwSignal::new("devkitm1".to_owned());
    let profile = RwSignal::new("eco".to_owned());
    let interval = RwSignal::new("900".to_owned());
    let mah = RwSignal::new("10000".to_owned());
    let efficiency = RwSignal::new(String::new());
    let awake = RwSignal::new(String::new());
    let asleep = RwSignal::new(String::new());
    let peripheral = RwSignal::new(String::new());
    let result = RwSignal::new(None::<Value>);
    let problem = RwSignal::new(None::<String>);
    let run = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let parsed = (
            number(&mah.get_untracked()),
            number(&efficiency.get_untracked()),
            number(&awake.get_untracked()),
            number(&asleep.get_untracked()),
            number(&peripheral.get_untracked()),
            number(&interval.get_untracked()),
        );
        let (Ok(mah), Ok(eff), Ok(awake), Ok(asleep), Ok(per), Ok(every)) = parsed else {
            problem.set(Some(t("en_bad_number").into()));
            return;
        };
        let p = profile.get_untracked();
        let mut body = json!({
            "board": board.get_untracked(), "profile": p,
            "source": {"kind": "usb_power_bank", "capacity_mah": mah, "efficiency": eff.map(|e| e / 100.0)},
            "awake_ma": awake, "asleep_ma": asleep,
            "peripherals": per.map(|ma| vec![json!({"name": "peripherals", "ma": ma})]).unwrap_or_default(),
        });
        if p == "custom" {
            let i = every.unwrap_or(900.0) as u32;
            body["settings"] = json!({"measure_interval_seconds": i, "transmit_interval_seconds": i,
                "sleep": if i >= 30 { "deep" } else { "none" }, "awake_budget_seconds": 30, "sensor_warmup_ms": 2000,
                "actuators_allowed": false});
        }
        spawn_local(async move {
            match send_json(Method::POST, "/energy/estimate", Some(body)).await {
                Ok(v) => {
                    let _ = result.try_set(Some(v));
                    let _ = problem.try_set(None);
                }
                Err(m) => {
                    let _ = problem.try_set(Some(m));
                }
            }
        });
    };
    let output = move || {
        result.with(|r| {
            let r = r.as_ref()?;
            let comparison = r["comparison"].as_array().cloned().unwrap_or_default();
            Some(view! {
                {estimate_view(&r["result"]["estimate"])}
                <p class="muted">{t("en_contributions")}" "
                    {figure(r["result"]["contributions"]["awake_mah_per_day"].as_f64(), 0, "mAh")}" "{t("en_awake")}", "
                    {figure(r["result"]["contributions"]["asleep_mah_per_day"].as_f64(), 0, "mAh")}" "{t("en_asleep")}" "
                    {t("en_per_day_at")}" "{figure(r["result"]["contributions"]["supply_voltage"].as_f64(), 1, "V")}</p>
                <table class="list"><thead><tr><th>{t("en_profile")}</th><th>{t("en_interval")}</th><th>{t("en_daily")}</th><th>{t("en_runtime")}</th></tr></thead>
                <tbody>{comparison.into_iter().map(|c| view! { <tr>
                    <td>{coded("en_p", c["profile"].as_str().unwrap_or(""))}</td>
                    <td>{figure(c["settings"]["measure_interval_seconds"].as_f64(), 0, "s")}</td>
                    <td>{range(&c["estimate"]["daily_wh"], 2, "Wh")}</td>
                    <td>{hours_range(&c["estimate"]["runtime_hours"])}</td>
                </tr> }).collect_view()}</tbody></table>
            })
        })
    };
    let field = |key: &'static str, value: RwSignal<String>| {
        view! {
            <label>{t(key)}" "<input type="text" inputmode="decimal" size="7" prop:value=value on:input=move |e| value.set(event_target_value(&e))/></label>
        }
    };
    view! {
        <section class="panel block">
            <h3>{t("en_calculator")}</h3>
            <p class="note">{t("en_calculator_note")}</p>
            <form class="stack" on:submit=run>
                <p class="controls">
                    <label>{t("en_board")}" "<select on:change=move |e| board.set(event_target_value(&e))>
                        {["devkitm1", "pico2w", "esp32c6"].map(|b| view! { <option value=b selected=move || board.get() == b>{b}</option> }).collect_view()}
                    </select></label>
                    <label>{t("en_profile")}" "<select on:change=move |e| profile.set(event_target_value(&e))>
                        {move || profile_ids().into_iter().map(|p| { let label = coded("en_p", &p); let id = p.clone(); view! { <option value=p selected=move || profile.get() == id>{label}</option> } }).collect_view()}
                    </select></label>
                    <Show when=move || profile.get() == "custom">
                        <label>{t("en_interval")}" "<select on:change=move |e| interval.set(event_target_value(&e))>
                            {[30, 60, 300, 900, 1800, 3600].map(|i| view! { <option value=i.to_string() selected=move || interval.get() == i.to_string()>{coded("en_iv", &i.to_string())}</option> }).collect_view()}
                        </select></label>
                    </Show>
                </p>
                <p class="controls">
                    {field("en_capacity_mah", mah)}
                    {field("en_efficiency_pct", efficiency)}
                    {field("en_awake_ma", awake)}
                    {field("en_asleep_ma", asleep)}
                    {field("en_peripherals_ma", peripheral)}
                </p>
                <p class="controls"><button type="submit" class="primary">{t("en_calculate")}</button>
                    {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}</p>
            </form>
            {output}
        </section>
    }
}

/// One Node: availability, profile, source, maintenance, estimate, history.
#[component]
pub fn NodeEnergy(node: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/nodes/{}/energy", encode(&node));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let node = StoredValue::new(node);
    let problem = RwSignal::new(None::<String>);
    let done = RwSignal::new(None::<String>);
    let chosen = RwSignal::new(String::new());
    let custom_interval = RwSignal::new("900".to_owned());
    let accept = RwSignal::new(false);
    let minutes = RwSignal::new("30".to_owned());
    // Source form.
    let kind = RwSignal::new("usb_power_bank".to_owned());
    let low_load = RwSignal::new("unknown".to_owned());
    let verified = RwSignal::new(false);
    let basis = RwSignal::new("unknown".to_owned());
    let name = RwSignal::new(String::new());
    let monitor = RwSignal::new(String::new());
    // A battery profile of the catalog and the Node's fuel gauge (ADR-036).
    let battery = RwSignal::new(String::new());
    let gauge = RwSignal::new(String::new());
    let batteries = Live::<Value>::new(ctx, Signal::derive(|| "/energy/batteries".to_owned()));
    let numbers = RwSignal::new(<[String; 12]>::default());
    let full_at = RwSignal::new(None::<i64>);
    let loaded = RwSignal::new(false);
    Effect::new(move |_| {
        if !loaded.get_untracked()
            && let Some(v) = live.data.get()
        {
            let s = &v["source"];
            if s.is_object() {
                kind.set(s["kind"].as_str().unwrap_or("unknown").to_owned());
                low_load.set(s["low_load"].as_str().unwrap_or("unknown").to_owned());
                verified.set(s["low_load_verified"].as_bool().unwrap_or(false));
                basis.set(s["low_load_basis"].as_str().unwrap_or("unknown").to_owned());
                name.set(s["name"].as_str().unwrap_or("").to_owned());
                monitor.set(s["monitor"].as_str().unwrap_or("").to_owned());
                battery.set(s["battery"].as_str().unwrap_or("").to_owned());
                gauge.set(s["gauge"].as_str().unwrap_or("").to_owned());
                full_at.set(s["full_at_ms"].as_i64());
                numbers.set(NUMBERS.map(|(k, f)| {
                    s[k].as_f64()
                        .map(|n| format!("{}", (n / f * 1000.0).round() / 1000.0))
                        .unwrap_or_default()
                }));
            }
            chosen.set(v["profile"].as_str().unwrap_or("").to_owned());
            loaded.set(true);
        }
    });
    let send = move |method: Method, path: String, body: Option<Value>, ok: &'static str| {
        spawn_local(async move {
            match send_json(method, &path, body).await {
                Ok(v) => {
                    let applies = v["applies"].as_str().map(|a| coded("en_applies", a));
                    let _ = done.try_set(Some(
                        applies.map_or_else(|| t(ok).to_owned(), |a| format!("{} · {a}", t(ok))),
                    ));
                    let _ = problem.try_set(None);
                }
                Err(m) => {
                    let _ = problem.try_set(Some(m));
                    let _ = done.try_set(None);
                }
            }
            live.reload();
        });
    };
    let apply = move |_| {
        let p = chosen.get_untracked();
        if p.is_empty() {
            return;
        }
        let mut body = json!({"profile": p, "accept_warnings": accept.get_untracked()});
        if p == "custom" {
            let i: u32 = custom_interval.get_untracked().parse().unwrap_or(900);
            body["settings"] = json!({"measure_interval_seconds": i, "transmit_interval_seconds": i,
                "sleep": if i >= 300 { "deep" } else { "none" }, "awake_budget_seconds": 30, "sensor_warmup_ms": 2000,
                "actuators_allowed": i < 300});
        }
        send(
            Method::PUT,
            format!("/nodes/{}/energy/profile", encode(&node.get_value())),
            Some(body),
            "en_profile_sent",
        );
    };
    let save_source = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let mut body = json!({
            "kind": kind.get_untracked(), "low_load": low_load.get_untracked(),
            "low_load_verified": verified.get_untracked(),
            "low_load_basis": basis.get_untracked(),
            "name": Some(name.get_untracked()).filter(|s| !s.trim().is_empty()),
            "monitor": Some(monitor.get_untracked()).filter(|s| !s.trim().is_empty()),
            "battery": Some(battery.get_untracked()).filter(|s| !s.is_empty()),
            "gauge": Some(gauge.get_untracked()).filter(|s| !s.is_empty()),
            "full_at_ms": full_at.get_untracked(),
        });
        for ((key, factor), raw) in NUMBERS.iter().zip(numbers.get_untracked()) {
            match number(&raw) {
                Ok(v) => body[*key] = json!(v.map(|v| v * factor)),
                Err(()) => {
                    problem.set(Some(format!(
                        "{}: {}",
                        t("en_bad_number"),
                        coded("en_f", key)
                    )));
                    return;
                }
            }
        }
        send(
            Method::PUT,
            format!("/nodes/{}/energy/source", encode(&node.get_value())),
            Some(body),
            "en_saved",
        );
    };
    let header = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            let pending = v["pending"].as_bool().unwrap_or(false);
            let asleep = matches!(v["availability"].as_str(), Some("sleeping" | "wake_late"));
            Some(view! {
                <p>{availability(v["availability"].as_str().unwrap_or("unknown"))}" "
                    {t("en_last_seen")}" "{stamp(ctx, v["last_seen"].as_str())}
                    {v["expected_wake_at"].as_str().map(|w| format!(" · {} {}", t("en_next_wake"), stamp(ctx, Some(w))))}
                    {v["overdue_at"].as_str().map(|w| format!(" · {} {}", t("en_overdue_from"), stamp(ctx, Some(w))))}</p>
                <p>{t("en_profile")}" "<b>{v["profile"].as_str().map_or_else(|| t("en_no_profile").to_owned(), |p| coded("en_p", p))}</b>
                    " · "{t("en_interval")}" "{figure(v["settings"]["measure_interval_seconds"].as_f64(), 0, "s")}
                    " · "{coded("en_sleep", v["settings"]["sleep"].as_str().unwrap_or("none"))}
                    " · "{t("en_state")}" "{coded("en_es", v["energy_state"].as_str().unwrap_or("unknown"))}</p>
                {pending.then(|| view! { <p class="banner info" role="status">{if asleep { t("en_pending_wake") } else { t("en_pending") }}</p> })}
                {matches!(v["availability"].as_str(), Some("wake_overdue" | "offline")).then(|| view! { <p class="banner" role="status">{t("en_absence_note")}</p> })}
            })
        })
    };
    let profiles = move || {
        live.data.with(|v| {
            let list = v.as_ref()?["profiles"].as_array()?.clone();
            Some(list.into_iter().map(|p| {
                let id = p["profile"].as_str().unwrap_or("").to_owned();
                let (value, sel, chk) = (id.clone(), id.clone(), id.clone());
                let findings = p["findings"].as_array().cloned().unwrap_or_default();
                let refused = !p["allowed_with_warnings"].as_bool().unwrap_or(false);
                view! {
                    <li class=if refused { "refused" } else { "" }>
                        <label class="check"><input type="radio" name="profile" value=value prop:checked=move || chosen.get() == chk
                            on:change=move |_| chosen.set(sel.clone())/>
                            <b>{coded("en_p", &id)}</b>" · "{figure(p["settings"]["measure_interval_seconds"].as_f64(), 0, "s")}
                            " · "{range(&p["daily_wh"], 2, "Wh/d")}" · "{hours_range(&p["runtime_hours"])}</label>
                        <ul>{findings.into_iter().map(|f| {
                            let tone = if f["severity"] == "refuse" { "bad" } else { "late" };
                            view! { <li><b class=format!("badge {tone}")>{coded("en_sev", f["severity"].as_str().unwrap_or(""))}</b>" "
                                {coded("en_fd", f["code"].as_str().unwrap_or(""))}
                                {f["suggest"].as_str().map(|s| format!(" {} {}", t("en_suggest"), coded("en_p", s)))}</li> }
                        }).collect_view()}</ul>
                    </li>
                }
            }).collect_view())
        })
    };
    let estimate = move || {
        live.data
            .with(|v| v.as_ref().map(|v| estimate_view(&v["estimate"])))
    };
    let power = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            let p = &v["power"];
            let today = &v["today"];
            Some(if p.is_null() {
                view! { <p class="muted">{t("en_no_monitor")}</p> }.into_any()
            } else {
                view! {
                    <dl class="facts">
                        <dt>{t("en_voltage")}</dt><dd>{figure(p["voltage_v"].as_f64(), 3, "V")}</dd>
                        <dt>{t("en_current")}</dt><dd>{figure(p["current_a"].as_f64().map(|a| a * 1000.0), 1, "mA")}</dd>
                        <dt>{t("en_power_now")}</dt><dd>{figure(p["power_w"].as_f64(), 3, "W")}</dd>
                        <dt>{t("en_day_measured")}</dt><dd>{figure(today["measured_wh"].as_f64(), 3, "Wh")}" · "
                            {t("en_coverage")}" "{figure(today["coverage"].as_f64().map(|c| c * 100.0), 0, "%")}</dd>
                        <dt>{t("en_minmax")}</dt><dd>{figure(today["min_w"].as_f64(), 3, "W")}" / "{figure(today["max_w"].as_f64(), 3, "W")}</dd>
                    </dl>
                    <p class="note">{t("en_measure_point_note")}</p>
                }.into_any()
            })
        })
    };
    let wake = move || {
        live.data.with(|v| {
            let w = &v.as_ref()?["wake"];
            let c = &w["cycle"];
            Some(view! {
                <dl class="facts">
                    <dt>{t("en_wake_reason")}</dt><dd>{coded("en_wr", w["wake_reason"].as_str().unwrap_or("unknown"))}</dd>
                    <dt>{t("en_awake_ms")}</dt><dd>{figure(w["awake_ms"].as_f64().map(|m| m / 1000.0), 1, "s")}</dd>
                    <dt>{t("en_wakes")}</dt><dd>{figure(c["wake_count"].as_f64(), 0, "")}</dd>
                    <dt>{t("en_failed_wakes")}</dt><dd>{figure(c["failed_wakes"].as_f64(), 0, "")}" ("{t("en_in_a_row")}" "{figure(c["failed_streak"].as_f64(), 0, "")}")"</dd>
                    <dt>{t("en_slept")}</dt><dd>{figure(c["slept_ms"].as_f64().map(|m| m / 1000.0), 0, "s")}</dd>
                    <dt>{t("en_wifi_ms")}</dt><dd>{figure(c["wifi_ms"].as_f64().map(|m| m / 1000.0), 1, "s")}</dd>
                    <dt>{t("en_mqtt_ms")}</dt><dd>{figure(c["mqtt_ms"].as_f64().map(|m| m / 1000.0), 1, "s")}</dd>
                </dl>
            })
        })
    };
    let history = move || {
        live.data.with(|v| {
            let days = v.as_ref()?["history"]["days"].as_array()?.clone();
            if days.is_empty() {
                return Some(view! { <p class="muted">{t("en_no_monitor")}</p> }.into_any());
            }
            let peak = days.iter().filter_map(|d| d["measured_wh"].as_f64()).fold(0.0_f64, f64::max).max(1e-9);
            Some(view! {
                <div class="bars" role="img" aria-label=t("en_history")>
                    {days.iter().map(|d| {
                        let wh = d["measured_wh"].as_f64();
                        let h = wh.map_or(0.0, |w| w / peak * 100.0);
                        let title = format!("{} · {} · {} {}", text(&d["date"]), figure(wh, 2, "Wh"), t("en_coverage"), figure(d["coverage"].as_f64().map(|c| c * 100.0), 0, "%"));
                        view! { <i class=if wh.is_none() { "missing" } else { "" } style:height=format!("{h}%") title=title></i> }
                    }).collect_view()}
                </div>
                <p class="muted">{t("en_history_note")}</p>
            }.into_any())
        })
    };
    let events = move || {
        live.data.with(|v| {
            let list = v.as_ref()?["events"].as_array()?.clone();
            Some(view! { <ul>{list.into_iter().map(|e| view! {
                <li>{stamp(ctx, e["at"].as_str())}" · "{event_text(e["kind"].as_str().unwrap_or(""))}</li>
            }).collect_view()}</ul> })
        })
    };
    let maintenance = move || {
        live.data.with(|v| {
            let m = &v.as_ref()?["maintenance"];
            Some(if m.is_object() {
                let started = m["started_at"].as_str().map(str::to_owned);
                view! {
                    <p>{match started {
                        Some(s) => format!("{} {} · {} {}", t("en_maint_since"), stamp(ctx, Some(&s)), t("en_maint_until"), stamp(ctx, m["ends_at"].as_str())),
                        None => format!("{} · {} {}", t("en_maint_waiting"), t("en_maint_expires"), stamp(ctx, m["expires_at"].as_str())),
                    }}</p>
                    <button type="button" on:click=move |_| send(Method::DELETE, format!("/nodes/{}/maintenance", encode(&node.get_value())), None, "en_maint_ended")>{t("en_maint_end")}</button>
                }.into_any()
            } else {
                view! {
                    <p class="controls">
                        <label>{t("en_minutes")}" "<select on:change=move |e| minutes.set(event_target_value(&e))>
                            {[15, 30, 60, 120].map(|m| view! { <option value=m.to_string() selected=move || minutes.get() == m.to_string()>{m}</option> }).collect_view()}
                        </select></label>
                        <button type="button" on:click=move |_| {
                            let m: u32 = minutes.get_untracked().parse().unwrap_or(30);
                            send(Method::POST, format!("/nodes/{}/maintenance", encode(&node.get_value())), Some(json!({"minutes": m})), "en_maint_requested");
                        }>{t("en_maint_start")}</button>
                    </p>
                }.into_any()
            })
        })
    };
    let id = node.get_value();
    view! {
        <p class="crumbs"><a href=Route::Hub.href()>{t("h_devices")}</a>" / "<a href=Route::Energy.href()>{t("en_title")}</a>" / "
            <a href=Route::Node(id.clone()).href()>{id.clone()}</a></p>
        <h2 class="page-title">{t("en_node_title")}" "{id}</h2>
        {live.notice()}
        <section class="panel block">{header}
            {move || done.get().map(|m| view! { <p class="banner info" role="status">{m}</p> })}
            {move || problem.get().map(|m| view! { <p class="alert" role="alert">{m}</p> })}
        </section>
        <section class="panel block">
            <h3>{t("en_choose_profile")}</h3>
            <p class="note">{t("en_profile_note")}</p>
            <ul class="profiles">{profiles}
                <li><label class="check"><input type="radio" name="profile" value="custom" prop:checked=move || chosen.get() == "custom"
                    on:change=move |_| chosen.set("custom".into())/><b>{coded("en_p", "custom")}</b></label>" "
                    <select on:change=move |e| custom_interval.set(event_target_value(&e))>
                        {[10, 60, 300, 900, 1800, 3600].map(|i| view! { <option value=i.to_string() selected=move || custom_interval.get() == i.to_string()>{coded("en_iv", &i.to_string())}</option> }).collect_view()}
                    </select></li>
            </ul>
            <p class="controls">
                <label class="check"><input type="checkbox" prop:checked=accept on:change=move |e| accept.set(event_target_checked(&e))/>{t("en_accept_warnings")}</label>
                <button type="button" class="primary" on:click=apply>{t("en_apply")}</button>
            </p>
        </section>
        <section class="panel block">
            <h3>{t("en_maintenance")}</h3>
            <p class="note">{t("en_maint_note")}</p>
            {maintenance}
        </section>
        <section class="panel block">
            <h3>{t("en_source")}</h3>
            <p class="note">{t("en_source_note")}</p>
            <form class="stack" on:submit=save_source>
                <p class="controls">
                    <label>{t("en_kind")}" "<select on:change=move |e| kind.set(event_target_value(&e))>
                        {KINDS.map(|k| view! { <option value=k selected=move || kind.get() == k>{coded("en_k", k)}</option> }).collect_view()}
                    </select></label>
                    <label>{t("en_name")}" "<input type="text" size="18" maxlength="80" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                    <label>{t("en_monitor")}" "<input type="text" size="10" maxlength="80" placeholder="ina260-0" prop:value=monitor on:input=move |e| monitor.set(event_target_value(&e))/></label>
                </p>
                <p class="controls">
                    <label>{t("bt_battery")}" "<select on:change=move |e| {
                        let id = event_target_value(&e);
                        // The profile's figures fill what is still empty; the
                        // capacity stays editable below.
                        if let Some(p) = batteries.data.with_untracked(|v| v.as_ref().and_then(|v| v["batteries"].as_array().and_then(|l| l.iter().find(|b| b["id"] == id.as_str()).map(|b| b["profile"].clone())))) {
                            numbers.update(|f| {
                                for (i, key) in [(0, "capacity_mah"), (1, "nominal_v"), (2, "energy_wh")] {
                                    if f[i].trim().is_empty() && let Some(x) = p[key].as_f64() {
                                        f[i] = format!("{x}");
                                    }
                                }
                            });
                            if kind.get_untracked() == "usb_power_bank" || kind.get_untracked() == "unknown" {
                                kind.set("battery".into());
                            }
                        }
                        battery.set(id);
                    }>
                        <option value="" selected=move || battery.get().is_empty()>{t("bt_no_battery")}</option>
                        {move || batteries.data.with(|v| v.as_ref().and_then(|v| v["batteries"].as_array().cloned()).unwrap_or_default()).into_iter().map(|b| {
                            let id = b["id"].as_str().unwrap_or("").to_owned();
                            let chosen = id.clone();
                            view! { <option value=id selected=move || battery.get() == chosen>{bounded(b["name"].as_str().unwrap_or(""))}</option> }
                        }).collect_view()}
                    </select></label>
                    <label>{t("bt_gauge")}" "<select on:change=move |e| gauge.set(event_target_value(&e))>
                        <option value="" selected=move || gauge.get().is_empty()>{t("bt_no_gauge")}</option>
                        <option value="gauge-0" selected=move || gauge.get() == "gauge-0">{t("bt_gauge_component")}</option>
                    </select></label>
                </p>
                <p class="note">{t("bt_profile_filled")}</p>
                <p class="controls">
                    <label>{t("en_low_load")}" "<select on:change=move |e| low_load.set(event_target_value(&e))>
                        {LOW_LOAD.map(|k| view! { <option value=k selected=move || low_load.get() == k>{coded("en_ll", k)}</option> }).collect_view()}
                    </select></label>
                    <label class="check"><input type="checkbox" prop:checked=verified on:change=move |e| verified.set(event_target_checked(&e))/>{t("en_low_load_verified")}</label>
                    <label>{t("en_basis_src")}" "<select on:change=move |e| basis.set(event_target_value(&e))>
                        {BASIS.map(|k| view! { <option value=k selected=move || basis.get() == k>{coded("en_lb", k)}</option> }).collect_view()}
                    </select></label>
                </p>
                <p class="controls">{NUMBERS.iter().enumerate().map(|(i, (k, _))| view! {
                    <label>{coded("en_f", k)}" "<input type="text" inputmode="decimal" size="6"
                        prop:value=move || numbers.with(|f| f[i].clone())
                        on:input=move |e| numbers.update(|f| f[i] = event_target_value(&e))/></label>
                }).collect_view()}</p>
                <p class="controls">
                    <span>{t("en_full_at")}" "{move || full_at.get().map_or_else(|| "-".to_owned(), |ms| stamp(ctx, chrono::DateTime::from_timestamp_millis(ms).map(|d| d.to_rfc3339()).as_deref()))}</span>
                    <button type="button" on:click=move |_| full_at.set(Some(js_sys::Date::now() as i64))>{t("en_full_now")}</button>
                    <button type="submit" class="primary">{t("save")}</button>
                </p>
            </form>
        </section>
        <section class="panel block"><h3>{t("en_estimate")}</h3>{estimate}</section>
        <section class="panel block"><h3>{t("en_measured")}</h3>{power}</section>
        <section class="panel block"><h3>{t("bt_title")}</h3>{move || live.data.with(|v| v.as_ref().map(crate::battery_view::gauge_view))}</section>
        <section class="panel block"><h3>{t("en_wake_title")}</h3>{wake}</section>
        <section class="panel block"><h3>{t("en_history")}</h3>{history}</section>
        <section class="panel block"><h3>{t("en_events")}</h3>{events}</section>
    }
}
