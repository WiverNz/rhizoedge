//! Hardware setup through the Hub (M13-057): adding a Node, the guided setup,
//! the wiring guide of a plan, diagnostics and calibration of a Component.
//!
//! Every check, suggestion and number comes from the Hub. This page shows them
//! and sends what a person chose; it computes no coefficient and decides no
//! compatibility of its own.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::*;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::owner::{Busy, fetched, go, opt, sj, sure, text};
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};

fn num(v: &Value, digits: usize) -> String {
    v.as_f64().map_or_else(
        || "-".into(),
        |x| crate::i18n::decimal(format!("{x:.digits$}")),
    )
}

fn badge(tone: &str, label: String) -> impl IntoView + use<> {
    view! { <b class=format!("badge {tone}")>{label}</b> }
}

/// The tone and words of a catalog support status.
pub fn status_badge(status: &str) -> impl IntoView + use<> {
    let tone = match status {
        "hardware_verified" => "good",
        "simulator_tested" | "implemented" => "check",
        "planned" => "late",
        _ => "bad",
    };
    badge(tone, coded("c_sup", status))
}

fn pin_label(p: &Value) -> String {
    let mut out = msg!("w_board_pin", p["pin"].as_u64().unwrap_or(0));
    if let Some(role) = p["role"].as_str() {
        out.push_str(&format!(" {}", role.to_uppercase()));
    }
    let notes: Vec<String> = p["notes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|n| coded("o_note", n))
        .collect();
    if !notes.is_empty() {
        out.push_str(&format!(" ({})", notes.join(", ")));
    }
    out
}

/// The pins of a placement, in one line.
pub fn pins_line(placement: &Value) -> String {
    placement["pins"]
        .as_array()
        .into_iter()
        .flatten()
        .map(pin_label)
        .collect::<Vec<_>>()
        .join(", ")
}

// ------------------------------------------------------------- add a Node

/// `#/hardware/add`: new Nodes that connected, and Nodes registered by hand.
#[component]
pub fn AddNode(ctx: Ctx) -> impl IntoView {
    let nodes = Live::<Value>::new(ctx, Signal::derive(|| "/hardware/nodes".into()));
    let expected = Live::<Value>::new(ctx, Signal::derive(|| "/nodes/expected".into()));
    let boards = fetched("/hardware/boards");
    let busy = Busy::new();
    let (id, name, board, role, location) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new("devkitm1".to_owned()),
        RwSignal::new("monitoring".to_owned()),
        RwSignal::new(String::new()),
    );
    let register = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = json!({"node_id": id.get_untracked().trim(), "name": name.get_untracked(),
            "board": board.get_untracked(), "role": role.get_untracked(), "location": location.get_untracked()});
        let target = id.get_untracked().trim().to_owned();
        busy.run(
            sj(Method::POST, "/nodes/expected".into(), Some(body)),
            move |_| {
                expected.reload();
                go(&Route::NodeSetup(target));
            },
        );
    };
    let fresh = move || {
        let list = nodes.data.get()?;
        let rows: Vec<Value> = list["nodes"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|n| n["name"].is_null())
            .collect();
        Some(if rows.is_empty() {
            view! { <p class="muted">{t("n_none_new")}</p> }.into_any()
        } else {
            view! {
                <table class="list"><thead><tr><th>{t("n_node_id")}</th><th>{t("n_board")}</th><th>{t("status")}</th><th></th></tr></thead><tbody>
                {rows.into_iter().map(|n| {
                    let nid = text(&n["node_id"]);
                    view! { <tr>
                        <td>{nid.clone()}</td>
                        <td>{opt(&n["board"]["name"]).or_else(|| opt(&n["board"]["id"])).unwrap_or_else(|| t("h_not_reported").into())}</td>
                        <td>{coded("h_state", n["state"].as_str().unwrap_or("unknown"))}</td>
                        <td><a class="button" href=Route::NodeSetup(nid).href()>{t("n_setup")}</a></td>
                    </tr> }
                }).collect_view()}
                </tbody></table>
            }.into_any()
        })
    };
    let waiting = move || {
        let list = expected.data.get()?;
        let rows = list["nodes"].as_array().cloned().unwrap_or_default();
        (!rows.is_empty()).then(|| view! {
            <section class="panel block"><h2>{t("n_expected")}</h2>
                <table class="list"><thead><tr><th>{t("n_node_id")}</th><th>{t("h_name")}</th><th>{t("n_board")}</th><th>{t("status")}</th><th></th></tr></thead><tbody>
                {rows.into_iter().map(|n| {
                    let nid = text(&n["node_id"]);
                    let gone = nid.clone();
                    let connected = n["connected"] == true;
                    view! { <tr>
                        <td>{nid.clone()}</td><td>{text(&n["name"])}</td><td>{text(&n["board"])}</td>
                        <td>{if connected { badge("good", t("n_connected").into()).into_any() } else { badge("late", t("n_waiting").into()).into_any() }}</td>
                        <td><a class="button" href=Route::NodeSetup(nid).href()>{t("n_setup")}</a>" "
                            <button type="button" on:click=move |_| {
                                let path = format!("/nodes/expected/{}", encode(&gone));
                                busy.run(sj(Method::DELETE, path, None), move |_| expected.reload());
                            }>{t("n_remove")}</button></td>
                    </tr> }
                }).collect_view()}
                </tbody></table>
            </section>
        })
    };
    let board_options = move || {
        boards.with(|b| {
            b.as_ref()
                .and_then(|b| b["boards"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .map(|b| {
                    let bid = text(&b["id"]);
                    let label = format!(
                        "{} · {}",
                        opt(&b["name"]).unwrap_or_else(|| bid.clone()),
                        coded("c_sup", b["status"].as_str().unwrap_or(""))
                    );
                    let chosen = bid == board.get_untracked();
                    view! { <option value=bid selected=chosen>{label}</option> }
                })
                .collect_view()
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "</p>
        <h2 class="page-title">{t("n_add_title")}</h2>
        <p class="note">{t("n_add_note")}</p>
        <section class="panel block"><h2>{t("n_bootstrap")}</h2>
            <ol class="steps">
                <li>{t("n_boot_1")}</li><li>{t("n_boot_2")}</li><li>{t("n_boot_3")}</li>
            </ol>
            <p class="muted">{t("n_boot_note")}</p>
        </section>
        <section class="panel block"><h2>{t("n_new_nodes")}</h2>{nodes.notice()}{fresh}</section>
        {waiting}
        <section class="panel block"><h2>{t("n_register")}</h2>
            <p class="note">{t("n_register_note")}</p>
            <form class="controls wizard-form" on:submit=register>
                <label>{t("n_node_id")}" "<input type="text" required maxlength="64" pattern="[a-z0-9][a-z0-9-]*" placeholder="node-shelf" prop:value=id on:input=move |e| id.set(event_target_value(&e))/></label>
                <label>{t("h_name")}" "<input type="text" maxlength="60" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                <label>{t("n_board")}" "<select on:change=move |e| board.set(event_target_value(&e))>{board_options}</select></label>
                <label>{t("n_role")}" "<select on:change=move |e| role.set(event_target_value(&e))>
                    {["monitoring", "watering", "lighting", "camera", "mixed"].map(|r| view! { <option value=r selected=r == "monitoring">{coded("n_role", r)}</option> })}
                </select></label>
                <label>{t("n_location")}" "<input type="text" maxlength="80" prop:value=location on:input=move |e| location.set(event_target_value(&e))/></label>
                <button type="submit" class="primary" disabled=busy.busy>{t("n_register_button")}</button>
            </form>
            {busy.alert()}
        </section>
    }
}

// --------------------------------------------------------- guided setup

const STEPS: [&str; 6] = [
    "s_step_identity",
    "s_step_place",
    "s_step_hardware",
    "s_step_wiring",
    "s_step_apply",
    "s_step_plants",
];

/// `#/hardware/nodes/{id}/setup`: the guided setup of one Node.
#[component]
pub fn NodeSetup(id: String, ctx: Ctx) -> impl IntoView {
    let id = StoredValue::new(id);
    let path = move || format!("/nodes/{}/setup", encode(&id.get_value()));
    let live = Live::<Value>::new(ctx, Signal::derive(path));
    let step = RwSignal::new(0usize);
    let busy = Busy::new();
    let location = RwSignal::new(None::<String>);
    let role = RwSignal::new(None::<String>);
    let notes = RwSignal::new(None::<String>);
    let field = move |sig: RwSignal<Option<String>>, key: &'static str| {
        move || {
            sig.get()
                .or_else(|| {
                    live.data
                        .with(|d| d.as_ref().and_then(|d| d[key].as_str().map(str::to_owned)))
                })
                .unwrap_or_default()
        }
    };
    let save_place = move |done: Option<bool>| {
        let body = json!({"location": field(location, "location")(), "role": Some(field(role, "role")()).filter(|r| !r.is_empty()),
            "notes": field(notes, "notes")(), "setup_done": done});
        busy.run(sj(Method::PUT, path(), Some(body)), move |v| {
            live.data.set(Some(v))
        });
    };
    let identity = move || {
        let d = live.data.get()?;
        let features: Vec<String> = d["commands"]
            .as_array()
            .into_iter()
            .flatten()
            .map(text)
            .collect();
        Some(view! {
            <p class="note">{t("s_identity_note")}</p>
            {(d["simulated"] == true).then(|| view! { <p class="banner info" role="status">{t("s_simulated")}</p> })}
            {(d["expected"] == true).then(|| view! { <p class="banner info" role="status">{t("o_expected")}</p> })}
            <dl class="facts">
                <dt>{t("n_node_id")}</dt><dd>{id.get_value()}</dd>
                <dt>{t("n_board")}</dt><dd>{opt(&d["board"]["name"]).or_else(|| opt(&d["board"]["id"])).unwrap_or_else(|| t("h_not_reported").into())}</dd>
                <dt>{t("s_chip")}</dt><dd>{opt(&d["board"]["chip"]).unwrap_or_else(|| "-".into())}</dd>
                <dt>{t("s_firmware")}</dt><dd>{opt(&d["firmware"]["version"]).unwrap_or_else(|| "-".into())}</dd>
                <dt>{t("s_features")}</dt><dd>{if features.is_empty() { "-".to_owned() } else { features.join(", ") }}</dd>
                <dt>{t("status")}</dt><dd>{coded("h_state", d["state"].as_str().unwrap_or("unknown"))}</dd>
            </dl>
        })
    };
    let place = move || {
        let d = live.data.get()?;
        let current = d["role"].as_str().unwrap_or("").to_owned();
        Some(view! {
            {(d["expected"] != true).then(|| view! {
                <crate::manage::Rename path=format!("/nodes/{}", id.get_value()) id=id.get_value()
                    saved=Signal::derive(move || live.data.with(|d| d.as_ref().and_then(|d| d["name"].as_str().map(str::to_owned))))
                    done=move |()| live.reload()/>
            })}
            <form class="controls wizard-form" on:submit=move |e| { e.prevent_default(); save_place(None); }>
                <label>{t("n_location")}" "<input type="text" maxlength="80" prop:value=field(location, "location") on:input=move |e| location.set(Some(event_target_value(&e)))/></label>
                <label>{t("n_role")}" "<select on:change=move |e| role.set(Some(event_target_value(&e)))>
                    <option value="" selected=current.is_empty()>{t("o_choose")}</option>
                    {["monitoring", "watering", "lighting", "camera", "mixed"].map(|r| view! { <option value=r selected=r == current>{coded("n_role", r)}</option> })}
                </select></label>
                <label>{t("s_notes")}" "<input type="text" maxlength="500" prop:value=field(notes, "notes") on:input=move |e| notes.set(Some(event_target_value(&e)))/></label>
                <button type="submit" disabled=busy.busy>{t("save")}</button>
            </form>
            {busy.alert()}
        })
    };
    let body = move || {
        match step.get() {
        0 => identity.into_any(),
        1 => place.into_any(),
        2 => view! { <p class="note">{t("s_hardware_note")}</p><crate::owner::NodeConfigPage id=id.get_value() ctx embedded=true/> }.into_any(),
        3 => view! { <WiringGuide id=id.get_value() ctx/> }.into_any(),
        4 => view! { <p class="note">{t("s_apply_note")}</p><PlanState id=id.get_value() ctx/><Diagnostics id=id.get_value() ctx embedded=true/> }.into_any(),
        _ => view! {
            <p class="note">{t("s_plants_note")}</p>
            <p class="controls"><a class="button" href=Route::Plants.href()>{t("s_open_plants")}</a>" "
                <button type="button" class="primary" on:click=move |_| save_place(Some(true)) disabled=busy.busy>{t("s_finish")}</button></p>
            {move || live.data.with(|d| d.as_ref().and_then(|d| d["setup_done_at"].as_str().map(|_| view! { <p role="status" class="banner info">{t("s_done")}</p> })))}
            {busy.alert()}
        }.into_any(),
    }
    };
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=move || Route::Node(id.get_value()).href()>{move || id.get_value()}</a>" / "</p>
        <h2 class="page-title">{move || msg!("s_title", id.get_value())}</h2>
        {live.notice()}
        <ol class="stepper" role="tablist">
            {STEPS.iter().enumerate().map(|(i, key)| view! {
                <li class:current=move || step.get() == i class:done=move || { step.get() > i }>
                    <button type="button" role="tab" aria-selected=move || (step.get() == i).to_string() on:click=move |_| step.set(i)>{format!("{}. {}", i + 1, t(key))}</button>
                </li>
            }).collect_view()}
        </ol>
        <section class="panel block wizard">{body}</section>
        <p class="controls">
            <button type="button" on:click=move |_| step.update(|s| *s = s.saturating_sub(1)) disabled=move || step.get() == 0>{t("s_back")}</button>
            <button type="button" class="primary" on:click=move |_| step.update(|s| *s = (*s + 1).min(STEPS.len() - 1)) disabled=move || step.get() + 1 == STEPS.len()>{t("s_next")}</button>
        </p>
    }
}

/// Where the setup of a Node stands, with the Node's reason for a refusal.
#[component]
pub fn PlanState(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/nodes/{}/components/plan", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    move || {
        let p = live.data.get()?;
        let status = p["status"].as_str().unwrap_or("applied").to_owned();
        Some(
            view! { <p>{plan_badge(&status)}" "{p["rejection"]["reason"].as_str().map(|r| coded("o_reject", r))}</p> },
        )
    }
}

/// The badge of a setup state.
pub fn plan_badge(status: &str) -> impl IntoView + use<> {
    let tone = match status {
        "applied" => "good",
        "pending" | "applying" => "late",
        _ => "bad",
    };
    badge(tone, coded("o_status", status))
}

// -------------------------------------------------------------- wiring

/// The wiring guide of the wanted setup, generated by the Hub.
#[component]
pub fn WiringGuide(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/nodes/{}/components/plan/wiring", encode(&id));
    let download = format!("{HUB}/api/v1{path}?download=1");
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let body = move || {
        let g = live.data.get()?;
        let base = g["walkthrough_base"]
            .as_str()
            .unwrap_or("http://localhost:8765/documents/")
            .to_owned();
        let steps = g["steps"].as_array().cloned().unwrap_or_default();
        let extra = g["extra_parts"].as_array().cloned().unwrap_or_default();
        let warnings = g["warnings"].as_array().cloned().unwrap_or_default();
        Some(view! {
            <p class="banner info" role="note">{t("w_generated")}</p>
            {(g["board_resources"] == false).then(|| view! { <p class="alert">{t("w_no_table")}</p> })}
            {(g["pins_verified"] == false).then(|| view! { <p class="alert">{t("w_unverified_pins")}</p> })}
            <p class="note">{t("w_power_last")}</p>
            {(!extra.is_empty()).then(|| view! {
                <h3>{t("w_extra")}</h3>
                <ul>{extra.iter().map(|e| view! { <li>{opt(&e["name"]).unwrap_or_else(|| coded("xp", e["part"].as_str().unwrap_or("")))}</li> }).collect_view()}</ul>
            })}
            {(!warnings.is_empty()).then(|| view! {
                <h3>{t("w_warnings")}</h3>
                <ul class="issues">{warnings.iter().map(|w| view! { <li><b class="badge late">{text(&w["component_id"])}</b>" "{coded("w_warn", w["code"].as_str().unwrap_or(""))}</li> }).collect_view()}</ul>
            })}
            {steps.into_iter().map(|s| {
                let connections = s["connections"].as_array().cloned().unwrap_or_default();
                let walk = s["walkthrough"].as_str().map(|w| format!("{base}{w}"));
                let lines = s["provision"].as_array().map(|l| l.iter().map(text).collect::<Vec<_>>().join("\n")).unwrap_or_default();
                view! {
                    <article class="wiring-step">
                        <h3>{opt(&s["name"]).unwrap_or_else(|| text(&s["model"]))}" "<small>{text(&s["component_id"])}</small>" "{status_badge(s["status"].as_str().unwrap_or(""))}</h3>
                        {s["supply"]["text"].as_str().map(|sup| view! { <p><b>{t("w_supply_text")}": "</b>{crate::measurements::bounded(sup)}" "<small class="muted">{coded("w_fact", s["supply"]["status"].as_str().unwrap_or(""))}</small></p> })}
                        {(!connections.is_empty()).then(|| view! {
                            <table class="list wiring"><thead><tr><th>{t("w_contact")}</th><th>{t("w_to")}</th></tr></thead><tbody>
                            {connections.into_iter().map(|c| {
                                let to = &c["to"];
                                let target = match to["kind"].as_str() {
                                    Some("board_pin") if to["pin"].is_number() => pin_label(to),
                                    Some("board_pin") => msg!("w_role_only", text(&to["role"]).to_uppercase()),
                                    Some("board_rail") => coded("w_rail", to["rail"].as_str().unwrap_or("")),
                                    Some("supply") => coded("w_supply", to["rail"].as_str().unwrap_or("")),
                                    Some("via") => msg!("w_via", text(&to["pin"])),
                                    _ => "-".into(),
                                };
                                view! { <tr><td>{text(&c["part_pin"])}{(c["part_pin_known"] == false).then(|| view! { <small class="muted">" "{t("w_unknown_contact")}</small> })}</td><td>{target}</td></tr> }
                            }).collect_view()}
                            </tbody></table>
                        })}
                        <p class="muted">{coded("o_how", s["how"].as_str().unwrap_or("usb"))}</p>
                        {s["pinout"]["status"].as_str().map(|st| view! { <p class="muted">{t("c_pinout")}": "{coded("pin", st)}</p> })}
                        {s["conflicts"].as_array().filter(|c| !c.is_empty()).map(|list| view! {
                            <ul class="issues">{list.iter().map(|c| view! { <li><b class="badge bad">{t("c_conflicts")}</b>" "{coded("conf", c["code"].as_str().unwrap_or(""))}</li> }).collect_view()}</ul>
                        })}
                        {s["checks"].as_array().filter(|c| !c.is_empty()).map(|list| view! {
                            <p class="muted">{t("c_checks")}": "{list.iter().filter_map(Value::as_str).map(|c| coded("chk", c)).collect::<Vec<_>>().join(", ")}</p>
                        })}
                        {(!lines.is_empty()).then(|| view! { <pre class="provision">{lines}</pre> })}
                        {walk.map(|w| view! { <p><a href=w target="_blank" rel="noopener">{t("w_walkthrough")}</a></p> })}
                    </article>
                }
            }).collect_view()}
            {g["drawing"]["revision"].as_str().map(|r| view! { <p class="muted">{msg!("w_drawing", crate::measurements::bounded(r))}</p> })}
            {g["drawing"].is_null().then(|| view! { <p class="muted">{t("w_no_drawing")}</p> })}
        })
    };
    view! {
        <h2>{t("w_title")}" "<a class="details" href=download.clone() download="">{t("w_download")}</a></h2>
        {live.notice()}
        {body}
    }
}

/// `#/hardware/nodes/{id}/wiring`.
#[component]
pub fn WiringPage(id: String, ctx: Ctx) -> impl IntoView {
    let node = id.clone();
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=Route::Node(node.clone()).href()>{node.clone()}</a>" / "</p>
        <section class="panel block"><WiringGuide id ctx/></section>
    }
}

// -------------------------------------------------------------- diagnostics

/// What the Hub knows of a Node and each of its Components.
#[component]
pub fn Diagnostics(id: String, ctx: Ctx, #[prop(optional)] embedded: bool) -> impl IntoView {
    let path = format!("/nodes/{}/components/diagnostics", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let node = StoredValue::new(id);
    let ask = Busy::new();
    let body = move || {
        let d = live.data.get()?;
        let parts = d["components"].as_array().cloned().unwrap_or_default();
        let events = d["events"].as_array().cloned().unwrap_or_default();
        let blocks: Vec<String> = d["pump_blocks"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|b| coded("h_why", b.as_str().unwrap_or("")))
            .collect();
        Some(view! {
            {(d["simulated"] == true).then(|| view! { <p class="banner info" role="status">{t("s_simulated")}</p> })}
            <section class="panel block"><h2>{t("dg_node")}</h2>
                <dl class="facts">
                    <dt>{t("status")}</dt><dd>{coded("h_state", d["state"].as_str().unwrap_or("unknown"))}</dd>
                    <dt>{t("dg_last_seen")}</dt><dd>{stamp(ctx, d["last_seen_at"].as_str())}</dd>
                    <dt>{t("dg_rssi")}</dt><dd>{d["rssi_dbm"].as_i64().map_or_else(|| "-".into(), |r| format!("{r} dBm"))}</dd>
                    <dt>{t("dg_uptime")}</dt><dd>{d["uptime_ms"].as_i64().map_or_else(|| "-".into(), |ms| crate::plot::duration_label(ms / 1000))}</dd>
                    <dt>{t("dg_heap")}</dt><dd>{d["free_heap_bytes"].as_f64().map_or_else(|| "-".into(), |b| format!("{:.0} KiB", b / 1024.))}</dd>
                    <dt>{t("dg_wake")}</dt><dd>{opt(&d["wake_reason"]).map_or_else(|| "-".into(), |w| coded("wake", &w))}</dd>
                    <dt>{t("dg_firmware")}</dt><dd>{opt(&d["firmware"]["version"]).unwrap_or_else(|| "-".into())}</dd>
                    <dt>{t("dg_config")}</dt><dd>{msg!("dg_config_val", d["config"]["applied_version"].as_i64().map_or_else(|| "-".into(), |v| v.to_string()), d["config"]["desired_version"].as_i64().unwrap_or(0))}</dd>
                    <dt>{t("dg_pump_blocks")}</dt><dd>{if d["pump_blocks"].is_null() { "-".to_owned() } else if blocks.is_empty() { t("dg_no_blocks").to_owned() } else { blocks.join(", ") }}</dd>
                </dl>
                {d["config"]["rejected"]["reason"].as_str().map(|r| view! { <p class="alert">{t("o_problem_rejected")}" "{coded("o_reject", r)}</p> })}
            </section>
            <section class="panel block"><h2>{t("dg_components")}</h2>
                <div class="cards diag">
                {parts.into_iter().map(|c| {
                    let cid = text(&c["component_id"]);
                    let readings = c["readings"].as_object().cloned().unwrap_or_default();
                    let offered: Vec<String> = c["diagnostics"].as_array().into_iter().flatten().map(|o| coded("dg_offer", o.as_str().unwrap_or(""))).collect();
                    let calibrate = c["calibration"].as_str().is_some_and(|k| k == "pump_rate" || k == "soil_reference");
                    let state = c["state"].as_str().unwrap_or("unknown").to_owned();
                    let tone = match state.as_str() { "working" => "good", "fault" | "not_responding" => "bad", _ => "check" };
                    view! {
                        <article class="card">
                            <h3>{opt(&c["name"]).unwrap_or_else(|| cid.clone())}" "<small>{cid.clone()}</small></h3>
                            <p>{badge(tone, coded("h_part", &state))}" "{opt(&c["product"]).or_else(|| opt(&c["model"])).unwrap_or_default()}</p>
                            <p class="muted">{coded("dg_know", c["knowledge"].as_str().unwrap_or("reported"))}</p>
                            {(c["verifiable"] == false && c["class"] != "actuator").then(|| view! { <p class="muted">{t("dg_not_verifiable")}</p> })}
                            {c["bus"].is_object().then(|| { let b = &c["bus"]; view! { <p class="muted">{msg!("dg_bus", b["ok"].as_u64().unwrap_or(0), b["no_answer"].as_u64().unwrap_or(0), b["crc"].as_u64().unwrap_or(0), b["frame"].as_u64().unwrap_or(0))}</p> } })}
                            {c["last_state"]["at"].as_str().map(|at| view! { <p class="muted">{t("dg_last_state")}": "{stamp(ctx, Some(at))}</p> })}
                            {opt(&c["supply_switch"]).map(|sw| view! { <p class="muted">{t("dg_supply_switch")}": "{sw}</p> })}
                            <p class="muted">{t("dg_errors")}": "{c["errors"].as_u64().unwrap_or(0)}</p>
                            {readings.into_iter().map(|(kind, r)| {
                                let latest = &r["latest"];
                                view! { <p><b>{crate::i18n::word(&kind)}": "</b>{num(&latest["value"], 2)}" "
                                    <small class="muted">{coded("qa", latest["quality"].as_str().unwrap_or(""))}" · "{stamp(ctx, latest["at"].as_str())}
                                    {r["stability"]["stdev"].as_f64().map(|s| format!(" · {}", msg!("dg_spread", crate::i18n::decimal(format!("{s:.2}")))))}</small></p> }
                            }).collect_view()}
                            {(!offered.is_empty()).then(|| view! { <p class="muted">{t("dg_offered")}": "{offered.join(", ")}</p> })}
                            {calibrate.then(|| view! { <p><a class="button" href=Route::Calibration(node.get_value(), cid.clone()).href()>{t("dg_calibrate")}</a></p> })}
                        </article>
                    }
                }).collect_view()}
                </div>
                <p class="muted">{t("dg_not_available")}</p>
                <h3>{t("dg_i2c")}</h3>
                {match d["i2c_found"].as_array() {
                    Some(list) if !list.is_empty() => view! { <p>{list.iter().filter_map(Value::as_u64).map(|a| format!("0x{a:02x}")).collect::<Vec<_>>().join(", ")}</p><p class="muted">{t("dg_i2c_note")}</p> }.into_any(),
                    Some(_) => view! { <p class="muted">{t("dg_i2c_none")}</p> }.into_any(),
                    None => view! { <p class="muted">{t("dg_i2c_unknown")}</p> }.into_any(),
                }}
                {d["report"]["received_at"].as_str().map(|at| view! { <p class="muted">{t("dg_report")}": "{stamp(ctx, Some(at))}</p> })}
                <p class="controls"><button type="button" on:click=move |_| ask.run(sj(Method::POST, format!("/nodes/{}/diagnostics", encode(&node.get_value())), Some(json!({}))), move |_| live.reload()) disabled=ask.busy>{t("dg_ask")}</button></p>
                {ask.alert()}
            </section>
            <section class="panel block"><h2>{t("dg_events")}</h2>
                {if events.is_empty() { view! { <p class="muted">{t("dg_no_events")}</p> }.into_any() } else { view! {
                    <ul>{events.into_iter().map(|e| view! { <li>{stamp(ctx, e["at"].as_str())}" · "{crate::i18n::word(e["kind"].as_str().unwrap_or(""))}" "<small class="muted">{text(&e["severity"])}</small></li> }).collect_view()}</ul>
                }.into_any() }}
            </section>
        })
    };
    view! {
        {(!embedded).then(|| view! {
            <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=move || Route::Node(node.get_value()).href()>{move || node.get_value()}</a>" / "</p>
            <h2 class="page-title">{t("dg_title")}</h2>
        })}
        {live.notice()}
        {body}
    }
}

// -------------------------------------------------------------- calibration

/// `#/hardware/nodes/{node}/components/{id}/calibration`.
#[component]
pub fn Calibration(node: String, id: String, ctx: Ctx) -> impl IntoView {
    let base = format!(
        "/nodes/{}/components/{}/calibration",
        encode(&node),
        encode(&id)
    );
    let live = Live::<Value>::new(
        ctx,
        Signal::derive({
            let b = base.clone();
            move || b.clone()
        }),
    );
    let info = Live::<NodeInfo>::new(
        ctx,
        Signal::derive({
            let n = node.clone();
            move || format!("/hardware/nodes/{}", encode(&n))
        }),
    );
    let base = StoredValue::new(base);
    let node = StoredValue::new(node);
    let part = StoredValue::new(id);
    let busy = Busy::new();
    let seconds = RwSignal::new("5".to_owned());
    let measured = RwSignal::new(String::new());
    let command = RwSignal::new(None::<String>);
    let command_state = RwSignal::new(None::<String>);
    let after = move |v: Value| live.data.set(Some(v));
    let start = move |_| {
        let Ok(s) = seconds
            .get_untracked()
            .trim()
            .replace(',', ".")
            .parse::<f64>()
        else {
            return;
        };
        if !sure(t("cal_start_sure")) {
            return;
        }
        let path = format!("/nodes/{}/commands/calibrate", encode(&node.get_value()));
        busy.run(
            sj(Method::POST, path, Some(json!({"run_seconds": s}))),
            move |v| {
                let cid = text(&v["command_id"]);
                command.set(Some(cid.clone()));
                command_state.set(Some("issued".into()));
                // Asks for the outcome until the Node reports it.
                spawn_local(async move {
                    for _ in 0..60 {
                        gloo_timers::future::TimeoutFuture::new(1500).await;
                        if let Ok(c) =
                            get_path::<Value>(&format!("/commands/{}", encode(&cid)), 4000).await
                        {
                            let st = text(&c["status"]);
                            let finished = matches!(
                                st.as_str(),
                                "completed" | "rejected" | "expired" | "failed" | "interrupted"
                            );
                            if command_state.try_set(Some(st)).is_some() || finished {
                                break;
                            }
                        }
                    }
                });
            },
        );
    };
    let add = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (Some(cid), Ok(ml)) = (
            command.get_untracked(),
            measured
                .get_untracked()
                .trim()
                .replace(',', ".")
                .parse::<f64>(),
        ) else {
            return;
        };
        busy.run(
            sj(
                Method::POST,
                format!("{}/runs", base.get_value()),
                Some(json!({"command_id": cid, "measured_ml": ml})),
            ),
            move |v| {
                command.set(None);
                command_state.set(None);
                measured.set(String::new());
                after(v);
            },
        );
    };
    let accept = move |_| {
        busy.run(
            sj(
                Method::POST,
                format!("{}/accept", base.get_value()),
                Some(json!({})),
            ),
            after,
        )
    };
    let discard = move |_| {
        busy.run(
            sj(Method::DELETE, format!("{}/runs", base.get_value()), None),
            after,
        )
    };
    let replaced = move |_| {
        if sure(t("cal_replace_sure")) {
            let path = format!(
                "/nodes/{}/components/{}/replaced",
                encode(&node.get_value()),
                encode(&part.get_value())
            );
            busy.run(sj(Method::POST, path, Some(json!({}))), after);
        }
    };
    let pump = move |c: &Value| {
        let p = &c["pump"];
        let est = &p["draft_estimate"];
        let samples = c["draft"]["samples"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let range = p["rate_range_ml_per_min"]
            .as_array()
            .map(|r| msg!("cal_range", num(&r[0], 0), num(&r[1], 0)));
        let rate = c["current"]["result"]["estimate"]["ml_per_second"].as_f64();
        view! {
            <p class="note">{t("cal_pump_note")}</p>
            {range.map(|r| view! { <p class="muted">{r}</p> })}
            <div class="controls">
                <label>{t("cal_run_seconds")}" "<input type="number" min="1" max="20" step="0.5" prop:value=seconds on:input=move |e| seconds.set(event_target_value(&e))/></label>
                <button type="button" class="primary" on:click=start disabled=move || busy.busy.get() || command.with(Option::is_some)>{t("cal_start")}</button>
            </div>
            {move || command_state.get().map(|st| view! { <p role="status" class="banner">{if st == "completed" { t("cal_ran").to_owned() } else { format!("{} ({})", t("cal_running"), coded("cmd", &st)) }}</p> })}
            {p["scales"].as_array().filter(|l| !l.is_empty()).map(|list| { let list = list.clone(); view! {
                <p class="controls">{t("cal_weigh_note")}" "
                {list.into_iter().map(|sc| { let sid = text(&sc["component_id"]); let label = format!("{} ({})", sid, coded("sc_role", sc["role"].as_str().unwrap_or(""))); view! {
                    <button type="button" disabled=move || busy.busy.get() || command_state.get().as_deref() != Some("completed") on:click=move |_| {
                        let Some(cid) = command.get_untracked() else { return };
                        busy.run(sj(Method::POST, format!("{}/runs", base.get_value()), Some(json!({"command_id": cid, "scale": sid.clone()}))), move |v| { command.set(None); command_state.set(None); after(v); });
                    }>{msg!("cal_weigh", label)}</button>
                } }).collect_view()}</p>
            } })}
            <form class="controls" on:submit=add>
                <label>{t("cal_measured")}" "<input type="number" min="0.1" step="0.1" required prop:value=measured on:input=move |e| measured.set(event_target_value(&e))/></label>
                <button type="submit" disabled=move || busy.busy.get() || command_state.get().as_deref() != Some("completed")>{t("cal_add")}</button>
            </form>
            <h3>{t("cal_series")}</h3>
            {if samples.is_empty() { view! { <p class="muted">{t("cal_no_runs")}</p> }.into_any() } else { view! {
                <table class="list"><thead><tr><th>"#"</th><th>{t("cal_measured")}</th><th>{t("cal_run_ms")}</th><th>{t("cal_rate")}</th></tr></thead><tbody>
                {samples.iter().enumerate().map(|(i, s)| {
                    let ml = s["measured_ml"].as_f64().unwrap_or(0.);
                    let ms = s["run_ms"].as_f64().unwrap_or(0.);
                    view! { <tr><td>{i + 1}</td><td>{num(&s["measured_ml"], 1)}" ml"</td><td>{crate::i18n::decimal(format!("{:.1}", ms / 1000.))}" s"</td>
                        <td>{if ms > 0. { crate::i18n::decimal(format!("{:.3}", ml / (ms / 1000.))) } else { "-".into() }}" ml/s"</td></tr> }
                }).collect_view()}
                </tbody></table>
            }.into_any() }}
            {est["estimate"]["ml_per_second"].as_f64().map(|_| view! {
                <p>{msg!("cal_estimate", num(&est["estimate"]["ml_per_second"], 3), num(&est["estimate"]["ml_per_minute"], 1), est["estimate"]["runs"].as_u64().unwrap_or(0), est["estimate"]["relative_spread"].as_f64().map_or_else(|| "-".into(), |r| format!("{:.1} %", r * 100.)))}</p>
            })}
            {est["problem"].as_str().map(|pr| view! { <p class="alert">{coded("cal_problem", pr)}</p> })}
            <p class="controls">
                <button type="button" class="primary" on:click=accept disabled=move || busy.busy.get()>{t("cal_accept")}</button>
                <button type="button" on:click=discard disabled=busy.busy>{t("cal_discard")}</button>
            </p>
            {rate.map(|r| view! {
                <p class="banner info" role="status">{msg!("cal_accepted", crate::i18n::decimal(format!("{r:.3}")))}</p>
                <crate::manage::PumpSettings node=node.get_value() live=info rate=r/>
            })}
        }
    };
    let soil = move |c: &Value| {
        let refs = c["references"].as_array().cloned().unwrap_or_default();
        view! {
            <p class="note">{t("cal_soil_note")}</p>
            {if refs.is_empty() { view! { <p class="muted">{t("cal_no_reference")}</p> }.into_any() } else { view! {
                <table class="list"><thead><tr><th>{t("cal_plant")}</th><th>{t("cal_dry")}</th><th>{t("cal_wet")}</th><th></th></tr></thead><tbody>
                {refs.into_iter().map(|r| view! { <tr>
                    <td><a href=Route::Plant(text(&r["plant_id"])).href()>{text(&r["plant_id"])}</a></td>
                    <td>{num(&r["dry_raw"], 1)}</td><td>{num(&r["wet_raw"], 1)}</td>
                    <td>{(r["stale"] == true).then(|| badge("bad", t("cal_stale").into()))}</td>
                </tr> }).collect_view()}
                </tbody></table>
            }.into_any() }}
        }
    };
    let body = move || {
        let c = live.data.get()?;
        let readings = c["readings"].as_object().cloned().unwrap_or_default();
        let history = c["history"].as_array().cloned().unwrap_or_default();
        Some(view! {
            <h2 class="page-title">{msg!("cal_title", text(&c["component_id"]))}" "<small>{text(&c["model"])}</small></h2>
            {(c["source"] == "simulated").then(|| view! { <p class="banner info" role="status">{t("cal_simulated")}</p> })}
            <p class="muted">{msg!("cal_unit", c["unit"].as_i64().unwrap_or(1))}{c["replaced_at"].as_str().map(|at| format!(" · {}", msg!("cal_replaced", stamp(ctx, Some(at)))))}</p>
            <section class="panel block">
                {match c["kind"].as_str() {
                    Some("pump_rate") => pump(&c).into_any(),
                    Some("soil_reference") => soil(&c).into_any(),
                    Some("scale_factor") => view! { <Scale node=node.get_value() id=part.get_value() ctx/> }.into_any(),
                    _ => view! { <p class="muted">{t("cal_none")}</p> }.into_any(),
                }}
                {busy.alert()}
            </section>
            {(!readings.is_empty()).then(|| view! {
                <section class="panel block"><h2>{t("cal_raw")}</h2>
                    <table class="list"><thead><tr><th>{t("cal_kind")}</th><th>{t("dg_readings")}</th><th>{t("cal_steady")}</th></tr></thead><tbody>
                    {readings.into_iter().map(|(k, r)| {
                        let s = &r["stability"];
                        let recent: Vec<String> = r["recent"].as_array().into_iter().flatten().take(6).map(|x| num(&x["value"], 2)).collect();
                        view! { <tr><td>{crate::i18n::word(&k)}</td><td>{recent.join(" · ")}</td>
                            <td>{s["n"].as_u64().map(|n| format!("{} ± {} (n={n})", num(&s["mean"], 2), num(&s["stdev"], 2)))}</td></tr> }
                    }).collect_view()}
                    </tbody></table>
                </section>
            })}
            <section class="panel block"><h2>{t("cal_history")}</h2>
                {if history.is_empty() { view! { <p class="muted">{t("o_no_history")}</p> }.into_any() } else { view! {
                    <ul>{history.into_iter().map(|h| view! { <li>{stamp(ctx, h["updated_at"].as_str())}" · "{coded("cal_state", h["state"].as_str().unwrap_or(""))}
                        {h["result"]["estimate"]["ml_per_second"].as_f64().map(|r| format!(" · {} ml/s", crate::i18n::decimal(format!("{r:.3}"))))}
                        {(h["applies"] == false).then(|| view! { " "<b class="badge check">{t("cal_other_unit")}</b> })}
                        {(h["source"] == "simulated").then(|| view! { " "<b class="badge check">{t("cal_sim_badge")}</b> })}</li> }).collect_view()}</ul>
                }.into_any() }}
                <p class="controls"><button type="button" class="danger" on:click=replaced disabled=busy.busy>{t("cal_replace")}</button></p>
            </section>
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=move || Route::Node(node.get_value()).href()>{move || node.get_value()}</a>" / "
            <a href=move || Route::NodeDiagnostics(node.get_value()).href()>{t("dg_title")}</a>" / "</p>
        {live.notice()}
        {body}
    }
}

// -------------------------------------------------------------- scales

fn grams(v: &Value) -> String {
    v.as_f64().map_or_else(
        || "-".into(),
        |g| format!("{} g", crate::i18n::decimal(format!("{g:.1}"))),
    )
}

/// A load-cell scale (M16): mass, the calibration wizard, tare, role
/// settings and the measured reservoir or plant view.
#[component]
fn Scale(node: String, id: String, ctx: Ctx) -> impl IntoView {
    let base = format!("/nodes/{}/scales/{}", encode(&node), encode(&id));
    let live = Live::<Value>::new(
        ctx,
        Signal::derive({
            let b = base.clone();
            move || b.clone()
        }),
    );
    let base = StoredValue::new(base);
    let busy = Busy::new();
    let reference = RwSignal::new("1000".to_owned());
    let check = RwSignal::new("1000".to_owned());
    let form = RwSignal::new(Value::Null);
    Effect::new(move |_| {
        if let Some(v) = live.data.get()
            && form.get_untracked().is_null()
        {
            form.set(v["settings"].clone());
        }
    });
    let after = move |v: Value| live.data.set(Some(v));
    let call = move |method: Method, tail: &'static str, body: Option<Value>| {
        busy.run(
            sj(method, format!("{}{tail}", base.get_value()), body),
            after,
        );
    };
    let parse = |s: RwSignal<String>| {
        s.get_untracked()
            .trim()
            .replace(',', ".")
            .parse::<f64>()
            .ok()
    };
    let view_role = Live::<Value>::new(
        ctx,
        Signal::derive(move || {
            let role = live
                .data
                .get()
                .map(|v| text(&v["settings"]["role"]))
                .unwrap_or_default();
            let which = if role == "plant" {
                "plant?hours=72"
            } else {
                "reservoir?hours=24"
            };
            format!("{}/{which}", base.get_value())
        }),
    );
    let body = move || {
        let v = live.data.get()?;
        let quality = text(&v["quality"]);
        let tone = match quality.as_str() {
            "ok" => "good",
            "unstable" | "uncalibrated" => "check",
            _ => "bad",
        };
        let preview = v["preview"].clone();
        // The draft and series this preview shows: accepting names them, so a
        // series changed meanwhile is refused instead of accepted unseen.
        let accept_body = json!({"calibration_id": v["draft_id"], "revision": v["draft_revision"]});
        let has_zero = v["draft"]["zero"].is_object();
        let verifications = v["verifications"].as_array().cloned().unwrap_or_default();
        let checks = v["dose_checks"].as_array().cloned().unwrap_or_default();
        let calibrated = v["calibrated"] == true;
        let series: Vec<String> = v["series"]
            .as_array()
            .into_iter()
            .flatten()
            .rev()
            .take(8)
            .map(|p| grams(&p[1]))
            .collect();
        Some(view! {
            <p class="note">{t("sc_note")}</p>
            {(v["source"] == "simulated").then(|| view! { <p class="banner info" role="status">{t("cal_simulated")}</p> })}
            <p>{badge(tone, coded("sc_q", &quality))}" "{t("sc_support")}</p>
            {(v["above_rated"] == true).then(|| view! { <p class="banner warn" role="alert">{t("sc_above_rated")}</p> })}
            <p class="muted">{crate::measurements::bounded(&text(&v["model"]))}" · "{if v["module"]["low_power"] == true { t("sc_module_low_power") } else { t("sc_module_always_on") }}
                {(v["module"]["buttons"] == true).then(|| view! { " · "{t("sc_module_buttons")} })}
                " · "{t("sc_rated")}": "{grams(&v["rated_g"])}</p>
            <table class="list"><tbody>
                <tr><th>{t("sc_net")}</th><td>{grams(&v["mass"]["net_g"])}</td></tr>
                <tr><th>{t("sc_gross")}</th><td>{grams(&v["mass"]["gross_g"])}</td></tr>
                <tr><th>{t("sc_tare")}</th><td>{grams(&v["tare_g"])}</td></tr>
                <tr><th>{t("sc_raw")}</th><td>{num(&v["latest"]["raw"], 0)}" ± "{num(&v["latest"]["spread"], 0)}</td></tr>
                <tr><th>{t("sc_history")}</th><td>{series.join(" · ")}</td></tr>
            </tbody></table>
            <h3>{t("sc_calibrate")}</h3>
            <ol class="steps">
                <li>{t("sc_step_raw")}</li>
                <li>{t("sc_step_zero")}" "<button type="button" on:click=move |_| call(Method::POST, "/zero", Some(json!({}))) disabled=busy.busy>{t("sc_zero")}</button>
                    {has_zero.then(|| view! { " "<b class="badge good">{t("sc_done")}</b> })}</li>
                <li>{t("sc_step_reference")}" "<input type="number" min="1" step="1" prop:value=reference on:input=move |e| reference.set(event_target_value(&e))/>" g "
                    <button type="button" on:click=move |_| if let Some(g) = parse(reference) { call(Method::POST, "/reference", Some(json!({"grams": g}))) } disabled=move || busy.busy.get() || !has_zero>{t("sc_capture")}</button></li>
                <li>{t("sc_step_series")}</li>
                <li>{t("sc_step_compute")}</li>
                <li>{t("sc_step_preview")}" "{match preview["ok"].as_bool() {
                    Some(true) => view! { <span>{msg!("sc_preview", num(&preview["calibration"]["counts_per_gram"], 2), num(&preview["resolution_g"], 3), num(&preview["min_detectable_g"], 2))}" · "{grams(&preview["current_g"])}</span> }.into_any(),
                    Some(false) => view! { <span class="alert">{coded("sc_problem", preview["problem"].as_str().unwrap_or(""))}</span> }.into_any(),
                    None => view! { <span class="muted">"-"</span> }.into_any(),
                }}</li>
                <li>{t("sc_step_accept")}" "<button type="button" class="primary" on:click=move |_| call(Method::POST, "/accept", Some(accept_body.clone())) disabled=move || busy.busy.get() || preview["ok"] != true>{t("cal_accept")}</button>
                    " "<button type="button" on:click=move |_| call(Method::DELETE, "/calibration", None) disabled=busy.busy>{t("cal_discard")}</button></li>
                <li>{t("sc_step_verify")}" "<input type="number" min="1" step="1" prop:value=check on:input=move |e| check.set(event_target_value(&e))/>" g "
                    <button type="button" on:click=move |_| if let Some(g) = parse(check) { busy.run(sj(Method::POST, format!("{}/verify", base.get_value()), Some(json!({"grams": g}))), move |_| live.reload()) } disabled=move || busy.busy.get() || !calibrated>{t("sc_verify")}</button></li>
            </ol>
            {(!verifications.is_empty()).then(|| view! { <ul>{verifications.into_iter().map(|c| view! { <li>{if c["passed"] == true { t("sc_verify_pass") } else { t("sc_verify_fail") }}": "{grams(&c["measured_g"])}" / "{grams(&c["expected_g"])}" ± "{grams(&c["tolerance_g"])}</li> }).collect_view()}</ul> })}
            <h3>{t("sc_tare_title")}</h3>
            <p class="muted">{t("sc_tare_note")}</p>
            <p class="controls">
                <button type="button" on:click=move |_| call(Method::POST, "/tare", Some(json!({}))) disabled=move || busy.busy.get() || !calibrated>{t("sc_tare_now")}</button>
                <button type="button" on:click=move |_| call(Method::DELETE, "/tare", None) disabled=busy.busy>{t("sc_tare_clear")}</button>
            </p>
            {(!checks.is_empty()).then(|| view! {
                <h3>{t("sc_doses")}</h3>
                <ul>{checks.into_iter().map(|c| view! { <li>{stamp(ctx, c["at"].as_str())}" · "{coded("sc_dose", c["outcome"].as_str().unwrap_or(""))}" · "{grams(&c["measured_g"])}{(c["mismatch"] == true).then(|| view! { " "<b class="badge check">{t("sc_mismatch")}</b> })}</li> }).collect_view()}</ul>
            })}
        })
    };
    let settings = move || {
        form.get().is_null().then_some(())?;
        None::<()>
    };
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        call(Method::PUT, "", Some(form.get_untracked()));
    };
    let field = move |key: &'static str| {
        view! {
            <label>{coded("sc_set", key)}" "<input type="number" step="any" prop:value=move || form.with(|f| f[key].as_f64().map(|n| n.to_string()).unwrap_or_default())
                on:input=move |e| { let x = event_target_value(&e); form.update(|f| f[key] = x.trim().replace(',', ".").parse::<f64>().map_or(Value::Null, |n| json!(n))); }/></label>
        }
    };
    let role_view = move || {
        // Only a reservoir or a plant scale has these views.
        let role = live.data.with(|v| {
            v.as_ref()
                .map(|v| text(&v["settings"]["role"]))
                .unwrap_or_default()
        });
        if role != "reservoir" && role != "plant" {
            return None;
        }
        let v = view_role.data.get()?;
        if let Some(r) = v.get("reservoir").filter(|r| r["available"] == true) {
            return Some(view! { <table class="list"><tbody>
                <tr><th>{t("sc_water")}</th><td>{grams(&r["water_g"])}" · "{num(&r["volume_ml"], 0)}" ml"</td></tr>
                <tr><th>{t("sc_used")}</th><td>{grams(&r["used_g"])}" · "{r["use_g_per_hour"].as_f64().map(|x| format!("{} g/h", crate::i18n::decimal(format!("{x:.1}")))).unwrap_or_default()}</td></tr>
                <tr><th>{t("sc_empty_in")}</th><td>{r["hours_to_empty_estimate"].as_f64().map(|h| msg!("sc_hours_estimate", crate::i18n::decimal(format!("{h:.0}")))).unwrap_or_else(|| "-".into())}</td></tr>
                <tr><th>{t("sc_refills")}</th><td>{r["refills"].as_array().map_or(0, Vec::len)}</td></tr>
                <tr><th>{t("sc_unexplained")}</th><td>{grams(&r["unexplained_loss_g"])}{(r["unusual_loss"] == true).then(|| view! { " "<b class="badge bad">{t("sc_unusual")}</b> })}</td></tr>
            </tbody></table><p class="muted">{t("sc_estimate_note")}</p> }.into_any());
        }
        let p = v.get("plant").filter(|p| p["available"] == true)?;
        Some(view! { <table class="list"><tbody>
            <tr><th>{t("sc_pot")}</th><td>{grams(&p["mass_g"])}</td></tr>
            <tr><th>{t("sc_loss")}</th><td>{p["loss_g_per_hour_median"].as_f64().map(|x| format!("{} g/h", crate::i18n::decimal(format!("{x:.1}")))).unwrap_or_else(|| "-".into())}</td></tr>
            <tr><th>{t("sc_after_doses")}</th><td>{p["after_doses"].as_array().into_iter().flatten().rev().take(5).map(|d| grams(&d["change_g"])).collect::<Vec<_>>().join(" · ")}</td></tr>
            <tr><th>{t("sc_changes")}</th><td>{p["unexplained_changes"].as_array().map_or(0, Vec::len)}</td></tr>
        </tbody></table><p class="muted">{t("sc_plant_note")}</p> }.into_any())
    };
    view! {
        {live.notice()}
        {body}
        {settings}
        <h3>{t("sc_settings")}</h3>
        <form class="controls" on:submit=save>
            <label>{t("sc_role")}" "<select on:change=move |e| { let x = event_target_value(&e); form.update(|f| f["role"] = json!(x)); }>
                {["reservoir", "plant", "calibration", "dose", "generic"].into_iter().map(|r| view! { <option value=r selected=move || form.with(|f| f["role"] == r)>{coded("sc_role", r)}</option> }).collect_view()}
            </select></label>
            <label>{t("sc_plant")}" "<input prop:value=move || form.with(|f| text(&f["plant_id"])) on:input=move |e| { let x = event_target_value(&e); form.update(|f| f["plant_id"] = if x.trim().is_empty() { Value::Null } else { json!(x.trim()) }); }/></label>
            <label>{t("sc_load_cell")}" "<select on:change=move |e| { let x = event_target_value(&e); form.update(|f| f["load_cell"] = if x.is_empty() { Value::Null } else { json!(x) }); }>
                <option value="" selected=move || form.with(|f| f["load_cell"].is_null())>{t("o_choose")}</option>
                {move || live.data.with(|v| v.as_ref().and_then(|v| v["load_cells"].as_array().cloned()).unwrap_or_default()).into_iter().map(|c| {
                    let key = text(&c["key"]);
                    let label = coded("sc_cell", &key.replace('-', "_"));
                    let k = key.clone();
                    view! { <option value=key selected=move || form.with(|f| f["load_cell"] == k.as_str())>{label}</option> }
                }).collect_view()}
                <option value="other" selected=move || form.with(|f| f["load_cell"] == "other")>{t("sc_cell_other")}</option>
            </select></label>
            {field("rated_g")}{field("platform_g")}
            {field("container_g")}{field("capacity_g")}{field("density")}{field("low_water_g")}{field("stability_g")}
            <button type="submit" disabled=busy.busy>{t("save")}</button>
            <p class="muted">{t("sc_cell_change_note")}</p>
        </form>
        {role_view}
        {busy.alert()}
    }
}

/// The scales that carry a plant, on the plant's page. Nothing when none.
#[component]
pub fn PlantScales(plant: String, ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(
        ctx,
        Signal::derive(move || format!("/scales?plant_id={}", encode(&plant))),
    );
    move || {
        let list = live
            .data
            .get()?
            .as_array()
            .cloned()
            .filter(|l| !l.is_empty())?;
        Some(
            view! { <section class="panel block"><h2>{t("sc_plant_scales")}</h2><ul>
                {list.into_iter().map(|s| {
                    let (node, id) = (text(&s["node_id"]), text(&s["component_id"]));
                    let href = format!("#/hardware/nodes/{}/components/{}/calibration", encode(&node), encode(&id));
                    view! { <li><a href=href>{format!("{node} / {id}")}</a>" · "{grams(&s["mass"]["net_g"])}" · "{coded("sc_q", s["quality"].as_str().unwrap_or(""))}</li> }
                }).collect_view()}
            </ul><p class="muted">{t("sc_plant_note")}</p></section> },
        )
    }
}
