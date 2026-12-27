//! Firmware of Nodes: the registry of signed releases, the update of one Node,
//! rollback, history and remote diagnostics (M13-025, M13-027). Everything goes
//! through the Hub; the Hub and every Node check the signatures themselves.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::bytes;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, facts, or_missing, stamp};
use crate::measurements::bounded;
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use serde_json::json;
use wasm_bindgen::JsCast;

#[derive(Clone, PartialEq, Deserialize)]
pub struct Release {
    pub release_id: String,
    pub board: String,
    pub version: String,
    pub release: i64,
    pub size: f64,
    pub sha256: String,
    #[serde(default)]
    pub experimental: bool,
    pub git_commit: Option<String>,
    pub built_at: Option<String>,
    pub notes: Option<String>,
    pub imported_at: Option<String>,
    #[serde(default)]
    pub running_on: Vec<String>,
    #[serde(default)]
    pub why_not: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Key {
    pub alg: String,
    pub key_id: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Trust {
    pub keys: Vec<Key>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Registry {
    pub releases: Vec<Release>,
    pub trust: Trust,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Update {
    pub command_id: String,
    pub action: String,
    pub target_version: Option<String>,
    pub target_release: Option<i64>,
    pub from_version: Option<String>,
    pub state: String,
    pub bytes_done: Option<f64>,
    pub bytes_total: Option<f64>,
    pub reason: Option<String>,
    pub requested_at: Option<String>,
    pub finished_at: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct NodeFirmware {
    pub online: bool,
    pub experimental: bool,
    pub board: Option<String>,
    pub version: Option<String>,
    pub release: Option<i64>,
    pub git_commit: Option<String>,
    pub built_at: Option<String>,
    pub active_slot: Option<String>,
    pub update_client: Option<String>,
    /// `two_slot`, `none` or another layout; absent before the first report.
    #[serde(default)]
    pub slot_layout: Option<String>,
    pub pending_verify: bool,
    pub rollback_possible: bool,
    pub releases: Vec<Release>,
    pub current: Option<Update>,
    pub history: Vec<Update>,
    pub download_available: bool,
}

/// What an update went from and to. Development builds share one version
/// string, so the release number tells them apart.
fn history_version(u: &Update) -> String {
    let to = u.target_version.as_deref().map(bounded).unwrap_or_default();
    let to = match u.target_release {
        Some(r) => format!("{to} r{r}").trim().to_owned(),
        None => to,
    };
    match u.from_version.as_deref() {
        Some(from) if to.is_empty() => bounded(from),
        Some(from) if Some(from) != u.target_version.as_deref() => {
            format!("{} → {to}", bounded(from))
        }
        _ => to,
    }
}

fn tone(state: &str) -> &'static str {
    match state {
        "confirmed" | "completed" => "good",
        "rolled_back" | "cancelled" | "expired" => "warn",
        "refused" | "failed" | "unknown" | "publish_failed" => "bad",
        _ => "unknown",
    }
}

fn picked(e: &leptos::ev::Event) -> Option<web_sys::File> {
    let input: web_sys::HtmlInputElement = e.target()?.dyn_into().ok()?;
    let file = input.files()?.get(0);
    input.set_value("");
    file
}

fn short(sha: &str) -> String {
    sha.chars().take(12).collect()
}

/// The releases the Hub keeps, an import from a file, and the keys it checks.
#[component]
pub fn Registry(ctx: Ctx) -> impl IntoView {
    let live = Live::<Registry>::new(ctx, Signal::derive(|| "/firmware".to_owned()));
    let message = RwSignal::new(None::<(bool, String)>);
    let busy = RwSignal::new(false);
    let add = move |e: leptos::ev::Event| {
        let Some(file) = picked(&e) else { return };
        busy.set(true);
        message.set(None);
        spawn_local(async move {
            let answer = upload(Method::POST, "/firmware", file).await;
            let text = match &answer {
                Ok(v) => (
                    true,
                    msg!(
                        "fw_imported",
                        v["version"].as_str().unwrap_or("?"),
                        v["release"]
                    ),
                ),
                Err(e) => (false, e.clone()),
            };
            let _ = message.try_set(Some(text));
            let _ = busy.try_set(false);
            live.reload();
        });
    };
    let remove = move |id: String| {
        if !window()
            .confirm_with_message(t("fw_delete_confirm"))
            .unwrap_or(false)
        {
            return;
        }
        spawn_local(async move {
            let path = format!("/firmware/{}", encode(&id));
            let result = send_json(Method::DELETE, &path, None).await;
            let _ = message.try_set(result.err().map(|e| (false, e)));
            live.reload();
        });
    };
    let rows = move || {
        live.data.get().map(|r| {
            let keys = r
                .trust
                .keys
                .iter()
                .map(|k| format!("{} {}", k.alg, k.key_id))
                .collect::<Vec<_>>()
                .join(", ");
            if r.releases.is_empty() {
                return view! {
                    <p class="muted">{t("fw_none")}</p>
                    <p class="muted"><small>{t("fw_keys")}": "{keys}</small></p>
                }
                .into_any();
            }
            let list = r.releases.into_iter().map(|x| {
                let id = x.release_id.clone();
                let used = !x.running_on.is_empty();
                view! {
                    <tr>
                        <td data-label=t("fw_version")><code>{bounded(&x.version)}</code>
                            {x.experimental.then(|| view! { " "<b class="badge state warn">{t("fw_experimental")}</b> })}</td>
                        <td data-label=t("fw_release")>{x.release}</td>
                        <td data-label=t("h_board")>{bounded(&x.board)}</td>
                        <td data-label=t("fw_size")>{bytes(x.size)}</td>
                        <td data-label=t("fw_built")>{stamp(ctx, x.built_at.as_deref())}<small>" "{x.git_commit.as_deref().map(bounded)}</small></td>
                        <td data-label=t("fw_sha")><code>{short(&x.sha256)}</code></td>
                        <td data-label=t("fw_notes")>{x.notes.as_deref().map(bounded)}</td>
                        <td data-label=t("fw_running_on")>{x.running_on.join(", ")}</td>
                        <td>{(!used).then(|| view! { <button on:click=move |_| remove(id.clone())>{t("fw_delete")}</button> })}</td>
                    </tr>
                }
            }).collect_view();
            view! {
                <table class="list registry">
                    <thead><tr><th>{t("fw_version")}</th><th>{t("fw_release")}</th><th>{t("h_board")}</th><th>{t("fw_size")}</th><th>{t("fw_built")}</th><th>{t("fw_sha")}</th><th>{t("fw_notes")}</th><th>{t("fw_running_on")}</th><th></th></tr></thead>
                    <tbody>{list}</tbody>
                </table>
                <p class="muted"><small>{t("fw_keys")}": "{keys}</small></p>
            }
            .into_any()
        })
    };
    view! {
        <section class="panel block firmware-registry">
            <h2>{t("fw_registry")}" "
                <label class="button">{t("fw_import")}
                    <input type="file" class="sr-only" accept=".rhzfw" on:change=add disabled=busy/>
                </label>
            </h2>
            <p class="note">{t("fw_registry_note")}</p>
            {move || message.get().map(|(ok, text)| view! { <p role="alert" class=if ok { "note" } else { "note bad" }>{text}</p> })}
            {live.notice()}
            {rows}
        </section>
    }
}

/// One Node: what runs, an update to a chosen release, its progress, rollback
/// and the history.
#[component]
pub fn NodeUpdate(id: String, ctx: Ctx) -> impl IntoView {
    let node = StoredValue::new(id.clone());
    let live = Live::<NodeFirmware>::new(
        ctx,
        Signal::derive(move || format!("/nodes/{}/firmware", encode(&id))),
    );
    let chosen = RwSignal::new(String::new());
    let message = RwSignal::new(None::<(bool, String)>);
    let act = move |path: &'static str,
                    body: Option<serde_json::Value>,
                    confirm: Option<&'static str>| {
        if let Some(question) = confirm
            && !window().confirm_with_message(t(question)).unwrap_or(false)
        {
            return;
        }
        message.set(None);
        spawn_local(async move {
            let path = format!("/nodes/{}/{path}", encode(&node.get_value()));
            let answer = send_json(Method::POST, &path, body).await;
            let _ = message.try_set(Some(match answer {
                Ok(_) => (true, t("fw_sent").to_owned()),
                Err(e) => (false, e),
            }));
            live.reload();
        });
    };
    let mark = move |on: bool| {
        spawn_local(async move {
            let path = format!("/nodes/{}/experimental", encode(&node.get_value()));
            let answer = send_json(Method::PUT, &path, Some(json!({"experimental": on}))).await;
            let _ = message.try_set(answer.err().map(|e| (false, e)));
            live.reload();
        });
    };
    let body = move || {
        live.data.get().map(|n| {
            let support = match (n.update_client.as_deref(), n.slot_layout.as_deref()) {
                (Some("signed_v1"), _) => ("good", "fw_client_ready"),
                (Some("no_trust_store"), _) => ("bad", "fw_client_no_keys"),
                (_, Some("none")) => ("bad", "h_ota_one_slot"),
                _ if n.version.is_none() => ("unknown", "h_ota_unknown"),
                _ => ("bad", "fw_client_missing"),
            };
            let progress = n.current.clone().map(|u| {
                let percent = match (u.bytes_done, u.bytes_total) {
                    (Some(d), Some(t)) if t > 0.0 => (d * 100.0 / t).round().min(100.0),
                    _ => 0.0,
                };
                let running = matches!(u.state.as_str(), "published" | "accepted" | "downloading");
                view! {
                    <div class="update-progress" role="status">
                        <p><b class=format!("badge state {}", tone(&u.state))>{coded("fw_state", &u.state)}</b>" "
                            {u.target_version.as_deref().map(bounded)}" "
                            {u.reason.as_deref().map(|r| view! { <small>{coded("fw_why", r)}</small> })}</p>
                        <progress max="100" value=percent.to_string()></progress>" "{format!("{percent:.0} %")}
                        {running.then(|| view! {
                            <p class="controls"><button on:click=move |_| act("firmware/cancel", None, None)>{t("fw_cancel")}</button></p>
                        })}
                    </div>
                }
            });
            let options = n.releases.iter().map(|r| {
                let label = format!(
                    "{} (r{}){}{}",
                    r.version,
                    r.release,
                    if r.experimental { " ⚗" } else { "" },
                    r.why_not.as_deref().map(|w| format!(" - {}", coded("fw_why", w))).unwrap_or_default()
                );
                view! { <option value=r.release_id.clone() disabled=r.why_not.is_some()>{label}</option> }
            }).collect_view();
            let any_compatible = n.releases.iter().any(|r| r.why_not.is_none());
            let can_start = n.online && n.download_available && n.current.is_none() && any_compatible;
            let history = n.history.iter().map(|u| view! {
                <tr>
                    <td data-label=t("h_time")>{stamp(ctx, u.requested_at.as_deref())}</td>
                    <td data-label=t("h_command")>{coded("fw_action", &u.action)}</td>
                    <td data-label=t("fw_version")>{history_version(u)}</td>
                    <td data-label=t("status")><b class=format!("badge state {}", tone(&u.state))>{coded("fw_state", &u.state)}</b></td>
                    <td data-label=t("h_reason")>{u.reason.as_deref().map(|r| coded("fw_why", r))}</td>
                    <td data-label=t("fw_finished")>{stamp(ctx, u.finished_at.as_deref())}</td>
                </tr>
            }).collect_view();
            let experimental = n.experimental;
            view! {
                <p>
                    {if experimental {
                        view! { <b class="badge state warn">{t("fw_experimental_node")}</b> }.into_any()
                    } else {
                        view! { <b class="badge">{t("fw_operational_node")}</b> }.into_any()
                    }}" "
                    <button on:click=move |_| mark(!experimental)>{if experimental { t("fw_mark_operational") } else { t("fw_mark_experimental") }}</button>
                </p>
                {facts(vec![
                    ("fw_version", or_missing(n.version.as_deref().map(bounded)).into_any()),
                    ("fw_release", or_missing(n.release.map(|r| r.to_string())).into_any()),
                    ("fw_built", view! { {stamp(ctx, n.built_at.as_deref())}" "<small>{n.git_commit.as_deref().map(bounded)}</small> }.into_any()),
                    ("h_active_slot", or_missing(n.active_slot.as_deref().map(bounded)).into_any()),
                    ("h_ota_support", view! { <b class=format!("badge state {}", support.0)>{t(support.1)}</b> }.into_any()),
                    ("fw_pending", (if n.pending_verify { t("fw_pending_yes") } else { t("fw_pending_no") }).into_any()),
                ])}
                {progress}
                {(!n.download_available).then(|| view! { <p class="note bad">{t("fw_no_download")}</p> })}
                {(!n.online).then(|| view! { <p class="note">{t("fw_offline")}</p> })}
                <p class="controls">
                    <select aria-label=t("fw_choose") on:change=move |e| chosen.set(event_target_value(&e))>
                        <option value="">{t("fw_choose")}</option>
                        {options}
                    </select>
                    <button disabled=move || !can_start || chosen.get().is_empty()
                        on:click=move |_| act("firmware/update", Some(json!({"release_id": chosen.get_untracked()})), Some("fw_update_confirm"))>
                        {t("fw_start")}</button>
                    <button disabled=!(n.online && n.rollback_possible && n.current.is_none())
                        on:click=move |_| act("firmware/rollback", None, Some("fw_rollback_confirm"))>{t("fw_rollback")}</button>
                    <button disabled=!(n.online && n.current.is_none())
                        on:click=move |_| act("restart", None, Some("fw_restart_confirm"))>{t("fw_restart")}</button>
                    <button disabled=!n.online
                        on:click=move |_| act("identify", None, None)>{t("fw_identify")}</button>
                </p>
                <p class="muted"><small>{t("fw_safety_note")}</small></p>
                {led_legend()}
                {(!n.history.is_empty()).then(|| view! {
                    <details><summary>{t("fw_history")}</summary>
                        <table class="list">
                            <thead><tr><th>{t("h_time")}</th><th>{t("h_command")}</th><th>{t("fw_version")}</th><th>{t("status")}</th><th>{t("h_reason")}</th><th>{t("fw_finished")}</th></tr></thead>
                            <tbody>{history}</tbody>
                        </table>
                    </details>
                })}
            }
        })
    };
    view! {
        <div class="node-update">
            {move || message.get().map(|(ok, text)| view! { <p role="alert" class=if ok { "note" } else { "note bad" }>{text}</p> })}
            {live.notice()}
            {body}
        </div>
    }
}

use crate::led_table::{LED_ROWS, LedKind, period};

/// One flash: a dot when short, a bar when long; the gap after it grows with
/// the dark time, so fast and slow sequences look different too.
fn led_flash(on_ms: u16, off_ms: u16, color: &str) -> impl IntoView {
    let width = if on_ms >= 1000 {
        26
    } else if on_ms >= 400 {
        15
    } else {
        9
    };
    let gap = if off_ms <= 100 {
        2
    } else if off_ms <= 300 {
        5
    } else {
        9
    };
    // A lit LED glows; white needs a grey edge to show on a white page.
    let style = format!(
        "display:inline-block;width:{width}px;height:9px;border-radius:5px;background:{color};\
         box-shadow:0 0 0 1px rgba(0,0,0,.45),0 0 4px rgba(0,0,0,.25);margin-right:{gap}px;\
         vertical-align:middle"
    );
    view! { <span style=style></span> }
}

/// The period of a repeating sequence, as the table prints it.
fn led_period(steps: &[u16]) -> String {
    crate::i18n::message("led_every", &[&period(steps)])
}

/// The picture of one row, in `color` (`currentColor` for a one-colour LED).
fn led_picture(kind: LedKind, color: &str) -> impl IntoView {
    let glow = format!(
        "display:inline-block;width:44px;height:9px;border-radius:5px;background:{color};\
         box-shadow:0 0 0 1px rgba(0,0,0,.35),0 0 6px {color};vertical-align:middle"
    );
    // Dark is no light at all: a dash, not a circle like a white flash.
    let hollow = "display:inline-block;width:14px;height:0;border-top:2px dashed currentColor;\
                  opacity:.45;vertical-align:middle";
    let (flashes, note) = match kind {
        LedKind::Flashes { steps, repeat } => {
            // A one-flash sequence that repeats within a second reads as
            // continuous: three of it.
            let pairs: Vec<(u16, u16)> = steps.chunks(2).map(|p| (p[0], p[1])).collect();
            let times = if repeat && pairs.len() == 1 && pairs[0].0 + pairs[0].1 <= 1000 {
                3
            } else {
                1
            };
            let shown = (0..times)
                .flat_map(|_| pairs.iter().copied())
                .map(|(on, off)| led_flash(on, off, color))
                .collect_view();
            let note = if repeat {
                format!("\u{21bb} {}", led_period(steps))
            } else {
                t("led_once").to_owned()
            };
            (shown.into_any(), note)
        }
        LedKind::Steady => (view! { <span style=glow></span> }.into_any(), String::new()),
        LedKind::Dark => (
            view! { <span style=hollow></span> }.into_any(),
            String::new(),
        ),
    };
    view! {
        <span class="led-seq" aria-hidden="true" style="white-space:nowrap">
            {flashes}" "<small class="muted">{note}</small>
        </span>
    }
}

/// What the board's status LED shows (firmware/node-app/src/indicator.rs),
/// in its priority order.
fn led_legend() -> impl IntoView {
    let rows = LED_ROWS
        .iter()
        .map(|r| {
            view! {
                <tr>
                    <td data-label=t("led_esp32")>{led_picture(r.kind, r.color)}</td>
                    <td data-label=t("led_pico")>{led_picture(r.kind, "currentColor")}</td>
                    <td data-label=t("led_pattern")>{t(r.pattern)}</td>
                    <td data-label=t("led_meaning")>{t(r.meaning)}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <details class="led-legend"><summary>{t("led_title")}</summary>
            <p class="muted"><small>{t("led_intro")}</small></p>
            <table class="list">
                <thead><tr><th>{t("led_esp32")}</th><th>{t("led_pico")}</th><th>{t("led_pattern")}</th><th>{t("led_meaning")}</th></tr></thead>
                <tbody>{rows}</tbody>
            </table>
        </details>
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Line {
    pub uptime_ms: f64,
    pub level: String,
    pub text: String,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Component {
    pub id: String,
    pub healthy: bool,
    pub errors: f64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Diag {
    pub firmware_version: String,
    pub release: i64,
    pub git_commit: Option<String>,
    pub active_slot: Option<String>,
    pub uptime_ms: f64,
    pub reset_reason: Option<String>,
    #[serde(default)]
    pub last_panic: Option<String>,
    #[serde(default)]
    pub boot_generation: Option<i64>,
    pub free_heap_bytes: Option<f64>,
    pub min_free_heap_bytes: Option<f64>,
    pub rssi_dbm: Option<i64>,
    pub mqtt_connects: Option<i64>,
    #[serde(default)]
    pub ip_address: Option<String>,
    pub clock_synced: bool,
    pub log_level: String,
    #[serde(default)]
    pub components: Vec<Component>,
    pub update: Option<serde_json::Value>,
    #[serde(default)]
    pub logs: Vec<Line>,
    #[serde(default)]
    pub logs_dropped: f64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct DiagAnswer {
    pub received_at: Option<String>,
    pub diagnostics: Diag,
}

/// Remote diagnostics: asked for once, answered by the Node, the newest kept.
#[component]
pub fn Diagnostics(id: String, ctx: Ctx) -> impl IntoView {
    let node = StoredValue::new(id.clone());
    let live = Live::<DiagAnswer>::new(
        ctx,
        Signal::derive(move || format!("/nodes/{}/diagnostics", encode(&id))),
    );
    let message = RwSignal::new(None::<(bool, String)>);
    let level = RwSignal::new("debug".to_owned());
    let minutes = RwSignal::new("15".to_owned());
    let post = move |path: &'static str, body: Option<serde_json::Value>| {
        message.set(None);
        spawn_local(async move {
            let before = live
                .data
                .with_untracked(|a| a.as_ref().and_then(|a| a.received_at.clone()));
            let path = format!("/nodes/{}/{path}", encode(&node.get_value()));
            let answer = send_json(Method::POST, &path, body).await;
            let sent = answer.is_ok();
            let _ = message.try_set(Some(match answer {
                Ok(_) => (true, t("diag_sent").to_owned()),
                Err(e) => (false, e),
            }));
            live.reload();
            // The Node answers over MQTT a few seconds later: look again until
            // the answer is new, for at most 16 s.
            for _ in 0..8 {
                if !sent {
                    break;
                }
                gloo_timers::future::TimeoutFuture::new(2000).await;
                live.reload();
                let now = live
                    .data
                    .with_untracked(|a| a.as_ref().and_then(|a| a.received_at.clone()));
                if now.is_some() && now != before {
                    break;
                }
            }
        });
    };
    let shown = move || {
        live.data.get().map(|a| {
            let d = a.diagnostics;
            let uptime = crate::plot::duration_label((d.uptime_ms / 1000.0) as i64);
            let logs = d.logs.iter().map(|l| format!("{:>9.1} {:<5} {}", l.uptime_ms / 1000.0, l.level, l.text)).collect::<Vec<_>>().join("\n");
            let components = d.components.iter().map(|c| format!("{}: {} ({} errors)", c.id, if c.healthy { "ok" } else { "no answer" }, c.errors)).collect::<Vec<_>>().join(", ");
            view! {
                <p class="muted">{t("diag_received")}" "{stamp(ctx, a.received_at.as_deref())}</p>
                {facts(vec![
                    ("fw_version", view! { <code>{bounded(&d.firmware_version)}</code>" r"{d.release}" "<small>{d.git_commit.as_deref().map(bounded)}</small> }.into_any()),
                    ("h_active_slot", or_missing(d.active_slot.as_deref().map(bounded)).into_any()),
                    ("diag_uptime", uptime.into_any()),
                    ("diag_reset", or_missing(d.reset_reason.as_deref().map(|r| coded("diag_reset", r))).into_any()),
                    ("diag_panic", d.last_panic.as_deref().map_or_else(|| t("diag_no_panic").to_owned(), bounded).into_any()),
                    ("diag_boots", or_missing(d.boot_generation.map(|n| n.to_string())).into_any()),
                    ("diag_heap", format!("{} / {}", d.free_heap_bytes.map(bytes).unwrap_or_default(), d.min_free_heap_bytes.map(bytes).unwrap_or_default()).into_any()),
                    ("diag_rssi", or_missing(d.rssi_dbm.map(|r| format!("{r} dBm"))).into_any()),
                    ("diag_mqtt", or_missing(d.mqtt_connects.map(|n| n.to_string())).into_any()),
                    ("diag_ip", or_missing(d.ip_address.as_deref().map(bounded)).into_any()),
                    ("diag_clock", (if d.clock_synced { t("fw_pending_yes") } else { t("fw_pending_no") }).into_any()),
                    ("diag_level", d.log_level.clone().into_any()),
                    ("diag_components", (if components.is_empty() { t("diag_components_ok").to_owned() } else { components }).into_any()),
                    ("diag_update", or_missing(d.update.map(|u| {
                        let state = coded("fw_state", u["state"].as_str().unwrap_or("unknown"));
                        match u["reason"].as_str() {
                            Some(reason) => format!("{state} · {}", coded("fw_why", reason)),
                            None => state,
                        }
                    })).into_any()),
                ])}
                <details open><summary>{t("diag_logs")}" ("{d.logs.len()}{(d.logs_dropped > 0.0).then(|| format!(", {} {}", d.logs_dropped, t("diag_dropped")))}")"</summary>
                    <pre class="logs">{logs}</pre>
                </details>
            }
        })
    };
    view! {
        <section class="panel block diagnostics">
            <h2>{t("diag_title")}" "<button on:click=move |_| post("diagnostics", None)>{t("diag_request")}</button></h2>
            <p class="note">{t("diag_note")}</p>
            <p class="controls">
                <select aria-label=t("diag_level") on:change=move |e| level.set(event_target_value(&e))>
                    {["error", "warn", "info", "debug", "trace"].map(|l| view! { <option value=l selected=l == "debug">{l}</option> })}
                </select>
                <input type="number" min="1" max="120" aria-label=t("diag_minutes") prop:value=minutes on:input=move |e| minutes.set(event_target_value(&e))/>
                <button on:click=move |_| post("log-level", Some(json!({"level": level.get_untracked(), "minutes": minutes.get_untracked().parse::<u16>().unwrap_or(15)})))>{t("diag_set_level")}</button>
            </p>
            {move || message.get().map(|(ok, text)| view! { <p role="alert" class=if ok { "note" } else { "note bad" }>{text}</p> })}
            {live.notice()}
            {shown}
        </section>
    }
}
