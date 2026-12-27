//! Hardware pages: the Hub, its Nodes, one Node, one Component, firmware.
//!
//! What a person typed lives in signals of its own form. A refresh replaces
//! only what is shown beside it.
use crate::activity::Sieve;
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::Action;
use crate::hardware::*;
use crate::i18n::{coded, t};
use crate::lighting::{Light, Lights, manual_body, measured, schedule_body};
use crate::measurements::bounded;
use crate::model::millis;
use crate::plot::{age_label, duration_label};
use leptos::{prelude::*, task::spawn_local};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};

/// An answer of the Hub that is asked for again while its page is open.
pub struct Live<T: Send + Sync + 'static> {
    pub data: RwSignal<Option<T>>,
    error: RwSignal<Option<String>>,
    /// Browser time of the answer. Ages count on from here.
    at: RwSignal<i64>,
    kick: RwSignal<u32>,
}
impl<T: Send + Sync + 'static> Clone for Live<T> {
    fn clone(&self) -> Self {
        *self
    }
}
impl<T: Send + Sync + 'static> Copy for Live<T> {}

impl<T: DeserializeOwned + Clone + PartialEq + Send + Sync + 'static> Live<T> {
    pub fn new(ctx: Ctx, path: Signal<String>) -> Self {
        let live = Self {
            data: RwSignal::new(None),
            error: RwSignal::new(None),
            at: RwSignal::new(now()),
            kick: RwSignal::new(0),
        };
        let generation = StoredValue::new(0u64);
        let busy = StoredValue::new(false);
        // The request that was sent last: its path, kick and time.
        let last = StoredValue::new((String::new(), 0u32, 0i64));
        Effect::new(move |_| {
            let (path, kick, time) = (path.get(), live.kick.get(), ctx.now.get());
            let (before, kicked, asked) = last.get_value();
            let same = path == before && kick == kicked;
            // Let a slow request finish instead of replacing it.
            if same && (busy.get_value() || time - asked < ctx.refresh.get() * 1000) {
                return;
            }
            last.set_value((path.clone(), kick, time));
            busy.set_value(true);
            generation.update_value(|n| *n += 1);
            let mine = generation.get_value();
            spawn_local(async move {
                let result = get_path::<T>(&path, 8000).await;
                // The page may be gone, or ask for something else by now.
                if generation.try_get_value() != Some(mine) {
                    return;
                }
                busy.set_value(false);
                match result {
                    Ok(data) => {
                        live.at.set(now());
                        live.error.set(None);
                        // An unchanged answer leaves the page as it is: no redraw, no flicker.
                        if live.data.with_untracked(|d| d.as_ref() != Some(&data)) {
                            live.data.set(Some(data));
                        }
                    }
                    Err(e) => live.error.set(Some(e.text())),
                }
            });
        });
        live
    }

    pub fn reload(self) {
        self.kick.update(|n| *n += 1);
    }

    /// The last error over whatever is still shown, or a loading note.
    pub fn notice(self) -> impl IntoView {
        move || {
            match (self.error.get(), self.data.with(Option::is_some)) {
            (Some(text), shown) => view! {
                <p class="banner" role="status">{text}" · "{t("retry")}" "{if shown { t("last_data") } else { "" }}</p>
            }
            .into_any(),
            (None, false) => view! { <p class="muted" role="status">{t("h_loading")}</p> }.into_any(),
            _ => ().into_any(),
        }
        }
    }
}

/// How long ago something was, by the clock of the Hub.
fn ago(ctx: Ctx, at: i64, as_of: &str, time: Option<&str>) -> String {
    let (Some(time), Some(as_of)) = (time.and_then(millis), millis(as_of)) else {
        return t("never").into();
    };
    age_label(((as_of - time + (ctx.now.get() - at).max(0)).max(0)) as f64 / 1000.)
}

pub fn stamp(ctx: Ctx, time: Option<&str>) -> String {
    time.and_then(millis)
        .map_or_else(|| "-".into(), |ms| ctx.zone.get().full(ms))
}

pub fn or_missing(value: Option<String>) -> String {
    value.unwrap_or_else(|| t("h_not_reported").into())
}

pub fn encode(text: &str) -> String {
    js_sys::encode_uri_component(text).into()
}

fn node_badge(node: &NodeInfo) -> impl IntoView + use<> {
    view! {
        <b class=format!("badge state {}", node_tone(&node.state))>{coded("h_state", &node.state)}</b>
        {node.faulted.then(|| view! { <b class="badge state bad">{t("h_state_faulted")}</b> })}
        {node.experimental.then(|| view! { <b class="badge state warn">{t("fw_experimental_node")}</b> })}
    }
}

fn part_badge(part: &Part) -> impl IntoView + use<> {
    view! { <b class=format!("badge state {}", part_tone(&part.state))>{coded("h_part", &part.state)}</b> }
}

pub fn facts(rows: Vec<(&'static str, AnyView)>) -> impl IntoView {
    let rows = rows
        .into_iter()
        .map(|(name, value)| view! { <div><dt>{t(name)}</dt><dd>{value}</dd></div> })
        .collect_view();
    view! { <dl class="facts">{rows}</dl> }
}

fn problem_list(problems: &[Problem], node: Option<&NodeInfo>) -> AnyView {
    if problems.is_empty() {
        return view! { <p class="muted">{t("h_no_problems")}</p> }.into_any();
    }
    let rows = problems
        .iter()
        .map(|p| {
            let id = p.node_id.clone().or(node.map(|n| n.node_id.clone()));
            let part = p.component_id.as_ref().map(|part| {
                let name = p.component_name.clone();
                let name = name.or_else(|| node?.part(part)?.name.clone());
                (part.clone(), label(name.as_deref(), part))
            });
            let link = match (&id, part) {
                (Some(id), Some((part, name))) => {
                    Some((Route::Component(id.clone(), part).href(), name))
                }
                _ => None,
            };
            let owner = p.node_id.as_ref().map(|id| {
                let name = label(p.node_name.as_deref(), id);
                view! { <a href=Route::Node(id.clone()).href()>{name}</a>" · " }
            });
            view! {
                <li>
                    <b class=if p.error() { "badge state bad" } else { "badge state late" }>
                        {if p.error() { t("h_error") } else { t("h_warning") }}
                    </b>" "
                    {owner}
                    {link.map(|(href, name)| view! { <a href=href>{name}</a>" · " })}
                    {coded("h_p", &p.code)}
                </li>
            }
        })
        .collect_view();
    view! { <ul class="problems">{rows}</ul> }.into_any()
}

/// Why something cannot be done here. No button, so nothing pretends to work.
fn unavailable(actions: &[Action]) -> impl IntoView + use<> {
    let rows: Vec<_> = actions
        .iter()
        .filter(|a| !a.available)
        .map(|a| {
            let why = a.reason.as_deref().map(|r| coded("h_why", r));
            view! { <li><b>{coded("h_a", &a.action)}</b>": "{why}</li> }
        })
        .collect();
    (!rows.is_empty()).then(|| {
        view! {
            <section class="panel block unavailable">
                <h2>{t("h_unavailable")}</h2>
                <ul class="problems">{rows}</ul>
            </section>
        }
    })
}

/// A name, stored on the Hub and never sent to a Node.
#[component]
pub fn Rename(
    #[prop(into)] path: String,
    #[prop(into)] id: String,
    saved: Signal<Option<String>>,
    #[prop(into)] done: Callback<()>,
) -> impl IntoView {
    // `None` until someone types, so a name changed elsewhere shows up.
    let draft = RwSignal::new(None::<String>);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let shown = move || draft.get().or_else(|| saved.get()).unwrap_or_default();
    let same = move || shown().trim() == saved.get().unwrap_or_default();
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let path = path.clone();
        let body = json!({"name": shown()});
        busy.set(true);
        spawn_local(async move {
            let result = write_path(Method::PATCH, &path, Some(body)).await;
            let _ = busy.try_set(false);
            if result.is_ok() {
                done.run(());
            }
            let _ = problem.try_set(result.err());
        });
    };
    // What was typed is saved now.
    Effect::new(move |_| {
        let stored = saved.get().unwrap_or_default();
        if draft.with_untracked(|d| d.as_ref().is_some_and(|d| d.trim() == stored)) {
            draft.set(None);
        }
    });
    view! {
        <form class="controls rename" on:submit=save>
            <label>{t("n_name")}" "
                <input type="text" maxlength="60" placeholder=id prop:value=shown
                    on:input=move |e| draft.set(Some(event_target_value(&e)))/>
            </label>
            <button type="submit" disabled=move || busy.get() || same()>{t("save")}</button>
            {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}
        </form>
    }
}

pub fn page(route: Route, filter: RwSignal<Filter>, ctx: Ctx) -> AnyView {
    match route {
        Route::Nodes => view! { <Nodes filter ctx/> }.into_any(),
        Route::Firmware => view! { <FirmwareList ctx/> }.into_any(),
        Route::Node(id) => view! { <NodeView id ctx/> }.into_any(),
        Route::Component(node, id) => view! { <PartView node id ctx/> }.into_any(),
        Route::Plants => view! { <crate::plants::Plants ctx/> }.into_any(),
        Route::Plant(id) => view! { <crate::plants::PlantView id ctx/> }.into_any(),
        Route::NewPlant => view! { <crate::plants::NewPlant ctx/> }.into_any(),
        Route::Catalog => view! { <crate::catalog_view::Hardware ctx/> }.into_any(),
        Route::Hardware(id) => view! { <crate::catalog_view::HardwarePage id ctx/> }.into_any(),
        Route::Notifications => view! {<crate::notices::Center ctx/>}.into_any(),
        Route::Activity => view! { <crate::activity_view::ActivityLog ctx/> }.into_any(),
        Route::Settings => view! { <crate::dashboard::Settings ctx/> }.into_any(),
        Route::Diagrams => view! { <crate::diagram::Overview ctx/> }.into_any(),
        Route::Diagram(id) => view! { <crate::diagram::NodeDiagram id ctx/> }.into_any(),
        Route::Equipment => view! { <crate::owner::EquipmentList ctx/> }.into_any(),
        Route::EquipmentItem(id) => view! { <crate::owner::EquipmentEdit id ctx/> }.into_any(),
        Route::Model(id) => view! { <crate::owner::ModelEdit id ctx/> }.into_any(),
        Route::Species(id) => view! { <crate::owner::SpeciesPage id ctx/> }.into_any(),
        Route::NodeConfig(id) => view! { <crate::owner::NodeConfigPage id ctx/> }.into_any(),
        Route::GrowLights => view! { <crate::grow_view::GrowLights ctx/> }.into_any(),
        Route::GrowLight(id) => view! { <crate::grow_view::GrowLightPage id ctx/> }.into_any(),
        Route::Cameras => view! { <crate::grow_view::Cameras ctx/> }.into_any(),
        Route::Rain => view! { <crate::rain_view::RainGauges ctx/> }.into_any(),
        Route::Energy => view! { <crate::energy_view::Energy ctx/> }.into_any(),
        Route::NodeEnergy(node) => view! { <crate::energy_view::NodeEnergy node ctx/> }.into_any(),
        Route::AddNode => view! { <crate::setup_view::AddNode ctx/> }.into_any(),
        Route::NodeSetup(id) => view! { <crate::setup_view::NodeSetup id ctx/> }.into_any(),
        Route::Wiring(id) => view! { <crate::setup_view::WiringPage id ctx/> }.into_any(),
        Route::NodeDiagnostics(id) => view! { <crate::setup_view::Diagnostics id ctx/> }.into_any(),
        Route::Calibration(node, id) => {
            view! { <crate::setup_view::Calibration node id ctx/> }.into_any()
        }
        Route::Hub | Route::Telemetry => view! { <HubView filter ctx/> }.into_any(),
    }
}

#[component]
fn HubView(filter: RwSignal<Filter>, ctx: Ctx) -> impl IntoView {
    let live = Live::<HubStatus>::new(ctx, Signal::derive(|| "/hub/status".into()));
    let saved = Signal::derive(move || live.data.with(|h| h.as_ref()?.hub.name.clone()));
    let known = Memo::new(move |_| live.data.with(|h| h.as_ref().map(|h| h.hub.hub_id.clone())));
    let renamed = move |()| {
        live.reload();
        // The header shows the name too.
        spawn_local(async move {
            if let Ok(hub) = get_path::<crate::model::Hub>("/hub", 4000).await {
                ctx.hub.set(Some(hub));
            }
        });
    };
    let show = move |state: &'static str| {
        move |_| {
            filter.set(Filter {
                state: state.into(),
                ..Filter::default()
            })
        }
    };
    let body = move || {
        let h = live.data.get()?;
        let up = move || {
            duration_label(h.uptime_seconds + (ctx.now.get() - live.at.get()).max(0) / 1000)
        };
        let yes = |ok: bool, good: &'static str, bad: &'static str| {
            let (tone, text) = if ok { ("good", good) } else { ("bad", bad) };
            view! { <b class=format!("badge state {tone}")>{t(text)}</b> }.into_any()
        };
        let n = h.nodes;
        let tile = |state: &'static str, name: &'static str, count: u64| {
            view! {
                <a class="panel tile" href=Route::Nodes.href() on:click=show(state)>
                    <b>{count}</b><span>{t(name)}</span>
                </a>
            }
        };
        let disk = match (h.disk.free_bytes, h.disk.total_bytes) {
            (Some(free), Some(total)) => msg!("h_disk_of", bytes(free), bytes(total)),
            _ => t("unknown").into(),
        };
        Some(view! {
            <section class="tiles" aria-label=t("h_nodes")>
                {tile("", "h_total", n.total)}
                {tile("online", "h_state_online", n.online)}
                {tile("offline", "h_state_offline", n.offline)}
                {tile("sleeping", "h_state_sleeping", n.sleeping)}
                {tile("faulted", "h_state_faulted", n.faulted)}
            </section>
            <section class="panel block">
                {facts(vec![
                    ("status", yes(h.state == "ok", "h_ok", "h_degraded")),
                    ("h_version", ctx.hub_version.get().unwrap_or(t("unknown").into()).into_any()),
                    ("h_uptime", view! { {up} }.into_any()),
                    ("h_broker", yes(h.mqtt.connected, "h_connected", "h_disconnected")),
                    ("db", bytes(h.database.used_bytes).into_any()),
                    ("h_disk", view! { {disk}" "{(!h.disk.ok).then(|| yes(false, "", "h_disk_low"))} }.into_any()),
                    ("h_sensors", n.sensors.into_any()),
                    ("h_actuators", n.actuators.into_any()),
                    ("h_updates", h.firmware_updates.map_or_else(|| t("h_not_reported").into(), |n| n.to_string()).into_any()),
                ])}
            </section>
            <section class="panel block">
                <h2>{t("h_problems")}" "{(h.problem_count > 0).then_some(h.problem_count)}</h2>
                {problem_list(&h.problems, None)}
            </section>
        })
    };
    view! {
        <h2 class="page-title">
            {move || live.data.with(|h| h.as_ref().map(|h| label(h.hub.name.as_deref(), &h.hub.hub_id)))}
            " "<small>{move || known.get()}</small>
        </h2>
        {live.notice()}
        {body}
        <crate::owner::CloudStatus ctx/>
        {move || known.get().map(|id| view! {
            <section class="panel block"><h2>{t("h_settings")}</h2><Rename path="/hub" id saved done=renamed/></section>
        })}
        <crate::activity_view::Recent sieve=Sieve::default() ctx/>
    }
}

/// Every registered Node. One that went silent stays in the list.
#[component]
fn Nodes(filter: RwSignal<Filter>, ctx: Ctx) -> impl IntoView {
    let path = Signal::derive(move || filter.with(|f| f.query(encode)));
    let live = Live::<NodePage>::new(ctx, path);
    let ids = Memo::new(move |_| {
        live.data.with(|p| {
            p.as_ref().map_or(Vec::new(), |p| {
                p.nodes.iter().map(|n| n.node_id.clone()).collect()
            })
        })
    });
    let total = Memo::new(move |_| {
        live.data
            .with(|p| p.as_ref().map(|p| (p.total, p.counts.total)))
    });
    let boards = Memo::new(move |_| {
        live.data.with(|p| {
            p.as_ref().map_or(Vec::new(), |p| {
                p.boards
                    .iter()
                    .map(|b| (b.id.clone(), label(b.name.as_deref(), &b.id)))
                    .collect()
            })
        })
    });
    let change = move |edit: fn(&mut Filter, String)| {
        move |e: leptos::ev::Event| {
            filter.update(|f| {
                edit(f, event_target_value(&e));
                f.offset = 0;
            })
        }
    };
    let states = [
        ("", "h_all"),
        ("online", "h_state_online"),
        ("offline", "h_state_offline"),
        ("sleeping", "h_state_sleeping"),
        ("faulted", "h_state_faulted"),
    ];
    let sorts = [
        ("name", "h_sort_name"),
        ("state", "h_sort_state"),
        ("last_seen", "h_sort_seen"),
        ("signal", "h_sort_signal"),
    ];
    let row = move |id: String| {
        let href = Route::Node(id.clone()).href();
        let node = {
            let id = id.clone();
            Memo::new(move |_| {
                live.data
                    .with(|p| p.as_ref()?.nodes.iter().find(|n| n.node_id == id).cloned())
            })
        };
        let cell = move |read: fn(&NodeInfo) -> String| move || node.with(|n| n.as_ref().map(read));
        let seen = move || {
            let n = node.get()?;
            let as_of = live.data.with(|p| Some(p.as_ref()?.as_of.clone()))?;
            let wake = n
                .expected_wake_at
                .as_deref()
                .filter(|_| n.state == "sleeping");
            Some(view! {
                {ago(ctx, live.at.get(), &as_of, n.last_seen_at.as_deref())}
                {wake.map(|w| view! { <small>{msg!("next_wake", stamp(ctx, Some(w)))}</small> })}
            })
        };
        let problems = move || {
            let n = node.get()?;
            let first = n.problems.first()?;
            let more = n.problems.len() - 1;
            let part = first
                .component_id
                .as_deref()
                .map(|id| n.part(id).map_or_else(|| bounded(id), Part::title) + " ");
            Some(view! {
                <span class:alert=first.error()>{part}{coded("h_p", &first.code)}</span>
                {(more > 0).then(|| view! { <small>{msg!("more", more)}</small> })}
            })
        };
        view! {
            <tr>
                <td data-label=t("h_name")><a href=href>{cell(NodeInfo::title)}</a><small>{cell(|n| if n.name.is_some() { n.node_id.clone() } else { String::new() })}</small></td>
                <td data-label=t("status")>{move || node.with(|n| n.as_ref().map(node_badge))}</td>
                <td data-label=t("h_board")>{cell(NodeInfo::board_label)}
                    <small>{t("firmware")}" "{cell(|n| n.firmware.version.as_deref().map_or("-".into(), bounded))}</small></td>
                <td data-label=t("h_seen")>{seen}</td>
                <td data-label=t("h_signal")>{cell(|n| n.rssi_dbm.map_or("-".into(), |s| format!("{s} dBm")))}</td>
                <td data-label=t("h_uptime")>{cell(|n| n.uptime_ms.map_or("-".into(), |ms| duration_label(ms / 1000)))}</td>
                <td data-label=t("power_mode")>{cell(power_label)}
                    <small>{cell(|n| n.battery_mv.map_or(String::new(), battery))}</small></td>
                <td data-label=t("h_components")>{cell(|n| n.components.len().to_string())}</td>
                <td data-label=t("h_problems")>{problems}</td>
            </tr>
        }
    };
    view! {
        <h2 class="page-title">{t("h_nodes")}" "<a class="button details" href=Route::AddNode.href()>{t("n_add")}</a></h2>
        <form class="filters" role="search" on:submit=|e| e.prevent_default()>
            <input type="search" aria-label=t("h_search") placeholder=t("h_search")
                prop:value=move || filter.with(|f| f.text.clone()) on:input=change(|f, v| f.text = v)/>
            <label>{t("status")}" "
                <select prop:value=move || filter.with(|f| f.state.clone()) on:change=change(|f, v| f.state = v)>
                    {states.map(|(id, name)| view! { <option value=id selected=filter.with_untracked(|f| f.state == id)>{t(name)}</option> }).collect_view()}
                </select>
            </label>
            <label>{t("h_board")}" "
                <select on:change=change(|f, v| f.board = v)>
                    <option value="">{t("h_all")}</option>
                    {move || boards.get().into_iter().map(|(id, name)| {
                        let chosen = filter.with_untracked(|f| f.board == id);
                        view! { <option value=id selected=chosen>{name}</option> }
                    }).collect_view()}
                </select>
            </label>
            <label>{t("h_sort")}" "
                <select on:change=change(|f, v| f.sort = v)>
                    {sorts.map(|(id, name)| view! { <option value=id selected=filter.with_untracked(|f| f.sort == id)>{t(name)}</option> }).collect_view()}
                </select>
            </label>
        </form>
        {live.notice()}
        {move || match total.get() {
            Some((_, 0)) => Some(view! { <p class="panel block muted">{t("h_no_nodes")}</p> }),
            Some((0, _)) => Some(view! { <p class="panel block muted">{t("h_no_match")}</p> }),
            _ => None,
        }}
        <div class="panel block" hidden=move || ids.with(Vec::is_empty)>
            <table class="list">
                <thead><tr>
                    <th>{t("h_name")}</th><th>{t("status")}</th><th>{t("h_board")}</th><th>{t("h_seen")}</th>
                    <th>{t("h_signal")}</th><th>{t("h_uptime")}</th><th>{t("power_mode")}</th>
                    <th>{t("h_components")}</th><th>{t("h_problems")}</th>
                </tr></thead>
                <tbody><For each=move || ids.get() key=Clone::clone children=row/></tbody>
            </table>
        </div>
        {move || total.get().filter(|(n, _)| *n > PAGE).map(|(n, _)| {
            let offset = filter.with(|f| f.offset);
            view! {
                <p class="pager">
                    <button disabled={offset == 0} on:click=move |_| filter.update(|f| f.offset = f.offset.saturating_sub(PAGE))>{t("h_previous")}</button>
                    <span class="muted">{msg!("h_page", offset + 1, (offset + PAGE).min(n), n)}</span>
                    <button disabled={offset + PAGE >= n} on:click=move |_| filter.update(|f| f.offset += PAGE)>{t("h_next")}</button>
                </p>
            }
        })}
    }
}

fn power_label(n: &NodeInfo) -> String {
    match n.sleep_seconds() {
        0 => t("power_on").into(),
        s => msg!("power_sleep", duration_label(i64::from(s))),
    }
}

fn battery(mv: f64) -> String {
    format!("{} V", crate::i18n::decimal(format!("{:.2}", mv / 1000.)))
}

fn slots(n: &NodeInfo) -> String {
    n.firmware
        .slots
        .as_deref()
        .map_or_else(|| t("h_not_reported").into(), |s| coded("h_slots", s))
}

/// What each slot holds. Which image a slot has is only known for the active one.
fn slot_table(n: &NodeInfo) -> AnyView {
    let Some(slots) = n.firmware.slot_list.as_ref().filter(|s| !s.is_empty()) else {
        return view! { <p class="muted">{t("h_slots_unreported")}</p> }.into_any();
    };
    let rows = slots
        .iter()
        .map(|s| {
            let active = n.firmware.active_slot.as_deref() == Some(s.slot.as_str());
            let (tone, state) = match (active, s.has_image) {
                (true, _) => ("good", "h_slot_active"),
                (_, true) => ("unknown", "h_slot_used"),
                _ => ("unknown", "h_slot_empty"),
            };
            view! {
                <tr>
                    <td data-label=t("h_slot")><code>{bounded(&s.slot)}</code></td>
                    <td data-label=t("status")><b class=format!("badge state {tone}")>{t(state)}</b></td>
                    <td data-label=t("h_slot_size")>{bytes(s.size_bytes)}</td>
                    <td data-label=t("h_slot_free")>{if s.has_image { t("h_not_reported").to_owned() } else { bytes(s.size_bytes) }}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <table class="list slots">
            <thead><tr><th>{t("h_slot")}</th><th>{t("status")}</th><th>{t("h_slot_size")}</th><th>{t("h_slot_free")}</th></tr></thead>
            <tbody>{rows}</tbody>
        </table>
    }
    .into_any()
}

/// Firmware management: the registry and, per Node, what runs and its update.
#[component]
fn FirmwareList(ctx: Ctx) -> impl IntoView {
    let offset = RwSignal::new(0usize);
    let live = Live::<NodePage>::new(
        ctx,
        Signal::derive(move || {
            Filter {
                offset: offset.get(),
                ..Filter::default()
            }
            .query(encode)
        }),
    );
    let nodes = Memo::new(move |_| {
        // Only what this page shows, so that telemetry does not redraw it.
        live.data.with(|p| {
            p.as_ref().map(|p| {
                let mut nodes = p.nodes.clone();
                for n in &mut nodes {
                    n.components.clear();
                    n.problems.clear();
                    (n.uptime_ms, n.free_heap_bytes, n.rssi_dbm) = (None, None, None);
                    (n.last_seen_at, n.reported_at, n.battery_mv) = (None, None, None);
                }
                (p.total, nodes)
            })
        })
    });
    let rows = move || {
        nodes.get().map(|(total, nodes)| {
            if nodes.is_empty() {
                return view! { <p class="panel block muted">{t("h_no_nodes")}</p> }.into_any();
            }
            let cards = nodes.iter().map(|n| {
                let flash = n.board.as_ref().and_then(|b| b.flash_bytes).map(bytes);
                view! {
                    <section class="panel block firmware">
                        <h2><a href=Route::Node(n.node_id.clone()).href()>{n.title()}</a>" "
                            {n.name.is_some().then(|| view! { <small class="muted">{n.node_id.clone()}</small> })}" "{node_badge(n)}</h2>
                        {facts(vec![
                            // Version, release, slot and update support: in the update card.
                            ("h_board", n.board_label().into_any()),
                            ("h_slots", slots(n).into_any()),
                            ("h_flash", or_missing(flash).into_any()),
                        ])}
                        {slot_table(n)}
                        <crate::firmware_view::NodeUpdate id=n.node_id.clone() ctx/>
                    </section>
                }
            }).collect_view();
            view! {
                {cards}
                {(total > PAGE).then(|| view! {
                    <p class="pager">
                        <button disabled=move || { offset.get() == 0 } on:click=move |_| offset.update(|o| *o = o.saturating_sub(PAGE))>{t("h_previous")}</button>
                        <button disabled=move || { offset.get() + PAGE >= total } on:click=move |_| offset.update(|o| *o += PAGE)>{t("h_next")}</button>
                    </p>
                })}
            }.into_any()
        })
    };
    view! {
        <h2 class="page-title">{t("firmware")}</h2>
        <p class="note">{t("h_ota_note")}</p>
        <crate::firmware_view::Registry ctx/>
        {live.notice()}
        {rows}
    }
}

#[component]
fn NodeView(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/hardware/nodes/{id}");
    let live = Live::<NodeInfo>::new(ctx, Signal::derive(move || path.clone()));
    let known = Memo::new(move |_| live.data.with(Option::is_some));
    let saved = Signal::derive(move || live.data.with(|n| n.as_ref()?.name.clone()));
    let id = StoredValue::new(id);
    let overview = move || {
        let n = live.data.get()?;
        let as_of = n.as_of.clone().unwrap_or_default();
        let seen = n.last_seen_at.clone();
        let reported = n.reported_at.clone();
        let time = move |at: Option<String>| {
            let as_of = as_of.clone();
            let exact = stamp(ctx, at.as_deref());
            view! { {move || ago(ctx, live.at.get(), &as_of, at.as_deref())}" · "{exact} }
        };
        let board = n.board.as_ref();
        let revision =
            |r: Option<&String>| r.map_or(String::new(), |r| format!(" · rev {}", bounded(r)));
        let mut rows = vec![
            ("status", node_badge(&n).into_any()),
            ("last_contact", time.clone()(seen).into_any()),
            (
                "h_board",
                format!(
                    "{}{}",
                    n.board_label(),
                    revision(board.and_then(|b| b.revision.as_ref()))
                )
                .into_any(),
            ),
            (
                "h_chip",
                or_missing(board.map(|b| {
                    format!("{}{}", bounded(&b.chip), revision(b.chip_revision.as_ref()))
                }))
                .into_any(),
            ),
            (
                "h_signal",
                or_missing(n.rssi_dbm.map(|s| format!("{s} dBm"))).into_any(),
            ),
            (
                "h_uptime",
                or_missing(n.uptime_ms.map(|ms| duration_label(ms / 1000))).into_any(),
            ),
            (
                "h_heap",
                or_missing(n.free_heap_bytes.map(|free| {
                    let least = n.memory.as_ref().and_then(|m| m.min_free_heap_bytes);
                    let total = board.and_then(|b| b.heap_bytes);
                    let mut text = total.map_or_else(
                        || bytes(free),
                        |total| msg!("h_disk_of", bytes(free), bytes(total)),
                    );
                    if let Some(least) = least {
                        text.push_str(&format!(" · {}", msg!("h_least", bytes(least))));
                    }
                    text
                }))
                .into_any(),
            ),
            (
                "h_stack",
                or_missing(
                    n.memory
                        .as_ref()
                        .and_then(|m| m.min_free_stack_bytes)
                        .map(bytes),
                )
                .into_any(),
            ),
            (
                "h_flash",
                or_missing(board.and_then(|b| b.flash_bytes).map(bytes)).into_any(),
            ),
            ("power_mode", power_label(&n).into_any()),
            (
                "q_battery_voltage",
                or_missing(n.battery_mv.map(battery)).into_any(),
            ),
            (
                "h_boots",
                or_missing(n.boot_generation.map(|b| b.to_string())).into_any(),
            ),
            (
                "h_config",
                format!(
                    "{} / {}",
                    n.config
                        .applied_version
                        .map_or("-".into(), |v| v.to_string()),
                    n.config.desired_version
                )
                .into_any(),
            ),
            ("h_reported", time(reported).into_any()),
        ];
        if let Some(wake) = &n.expected_wake_at {
            rows.insert(2, ("h_wake", stamp(ctx, Some(wake)).into_any()));
        }
        if let Some(reason) = &n.wake_reason {
            rows.push(("h_last_start", coded("wake", reason).into_any()));
        }
        Some(view! {
            {(!n.manifest).then(|| view! { <p class="note">{t("h_no_manifest")}</p> })}
            <section class="panel block"><h2>{t("h_overview")}</h2>{facts(rows)}</section>
            <section class="panel block"><h2>{t("h_problems")}</h2>{problem_list(&n.problems, Some(&n))}</section>
        })
    };
    let parts = Memo::new(move |_| {
        live.data.with(|n| {
            n.as_ref()
                .map(|n| (n.node_id.clone(), n.components.clone()))
        })
    });
    crate::diagram::load_pictures(ctx);
    let drawn = Memo::new(move |_| {
        live.data
            .with(|n| n.as_ref().map(crate::topology::Topology::new))
    });
    let components = move || {
        let (node, parts) = parts.get()?;
        if parts.is_empty() {
            return Some(view! { <p class="muted">{t("h_no_components")}</p> }.into_any());
        }
        let rows = parts
            .iter()
            .map(|p| {
                let now = p.latest.iter().map(|r| view! {
                    <span class="reading">{kind_name(&r.kind)}": "<b>{reading(r)}</b></span>
                }).collect_view();
                let time = p.latest.iter().filter_map(|r| r.received_at.as_deref()).max();
                view! {
                    <tr>
                        <td data-label=t("h_name")>
                            <a href=Route::Component(node.clone(), p.id.clone()).href()>{p.title()}</a>
                            {p.name.is_some().then(|| view! { <small>{bounded(&p.id)}</small> })}</td>
                        <td data-label=t("type")>{coded("h_class", &p.class)}<small>{p.kind_names()}</small></td>
                        <td data-label=t("h_model")>{p.hardware()}</td>
                        <td data-label=t("status")>{part_badge(p)}<small>{coded("h_ev", &p.evidence)}</small>
                            {(!p.in_service).then(|| view! { <b class="badge late">{t("o_out_of_service")}</b> })}</td>
                        <td data-label=t("latest")>{now}{(!p.latest.is_empty()).then(|| view! { <small>{stamp(ctx, time)}</small> })}</td>
                    </tr>
                }
            })
            .collect_view();
        Some(view! {
            <table class="list">
                <thead><tr><th>{t("h_name")}</th><th>{t("type")}</th><th>{t("h_model")}</th><th>{t("status")}</th><th>{t("latest")}</th></tr></thead>
                <tbody>{rows}</tbody>
            </table>
        }.into_any())
    };
    let firmware = move || {
        let n = live.data.get()?;
        // Version, release, slot and the update state: in the update card below.
        let rows = facts(vec![
            (
                "h_protocol",
                or_missing(n.firmware.protocol_version.map(|v| v.to_string())).into_any(),
            ),
            ("h_slots", slots(&n).into_any()),
        ]);
        Some(view! { {rows}{slot_table(&n)} })
    };
    let actions = Memo::new(move |_| live.data.with(|n| n.as_ref().map(|n| n.actions.clone())));
    let command = Memo::new(move |_| {
        live.data
            .with(|n| n.as_ref().is_some_and(NodeInfo::has_pump))
    });
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "</p>
        <h2 class="page-title">
            {move || live.data.with(|n| n.as_ref().map(NodeInfo::title))}" "<small>{move || saved.get().map(|_| id.get_value())}</small>
            <a class="details" href=Route::Telemetry.href() on:click=move |_| ctx.select(id.get_value())>{t("h_charts")}</a>
        </h2>
        {live.notice()}
        <Show when=move || known.get()>
            <section class="panel block diagram">
                <h2>{t("d_connection")}" "<a class="details" href=Route::Diagram(id.get_value()).href()>{t("d_open")}</a></h2>
                {move || drawn.with(|n| n.as_ref().map(|n| crate::diagram::picture(n, true, &ctx.pictures.get())))}
            </section>
        </Show>
        {overview}
        <Show when=move || known.get()>
            <section class="panel block components"><h2>{t("h_components")}
                <a class="button details" href=move || Route::NodeConfig(id.get_value()).href()>{t("o_change_config")}</a>
                <a class="button details" href=move || Route::NodeSetup(id.get_value()).href()>{t("s_open")}</a>
                <a class="button details" href=move || Route::NodeDiagnostics(id.get_value()).href()>{t("dg_open")}</a>
                <a class="button details" href=move || Route::NodeEnergy(id.get_value()).href()>{t("en_title")}</a>
                <a class="button details" href=Route::EquipmentItem("new".into()).href()
                    on:click=move |_| crate::owner::prefill(json!({"node_id": id.get_value()}))>{t("o_add_equipment")}</a>
            </h2>{components}</section>
            <crate::grow_view::LampCards node=id.get_value() ctx/>
            <section class="panel block settings">
                <h2>{t("h_settings")}</h2>
                <Rename path=format!("/nodes/{}", id.get_value()) id=id.get_value() saved done=move |()| live.reload()/>
                <NodeSettings id=id.get_value() live/>
            </section>
            <section class="panel block"><h2>{t("firmware")}" "<a class="details" href=Route::Firmware.href()>{t("h_all_firmware")}</a></h2>{firmware}
                <crate::firmware_view::NodeUpdate id=id.get_value() ctx/>
            </section>
            <crate::firmware_view::Diagnostics id=id.get_value() ctx/>
            {move || actions.get().map(|a| unavailable(&a))}
            <Show when=move || command.get()><History node=id.get_value() ctx/></Show>
            <crate::activity_view::Recent sieve=Sieve { node: id.get_value(), ..Sieve::default() } ctx/>
        </Show>
    }
}

/// Offered sleep times in seconds. 0 is always on.
const SLEEPS: [u32; 6] = [0, 30, 120, 600, 1800, 3600];

/// Reporting interval and power mode. Both go to the Node as one configuration,
/// which the Hub always sends with the pump off.
#[component]
fn NodeSettings(id: String, live: Live<NodeInfo>) -> impl IntoView {
    let read = move |f: fn(&NodeInfo) -> Option<i64>| {
        Memo::new(move |_| live.data.with(|n| n.as_ref().and_then(f)))
    };
    let seconds = read(|n| Some(n.telemetry_interval_seconds));
    let sleep = read(|n| Some(i64::from(n.sleep_seconds())));
    let waiting = Memo::new(move |_| {
        live.data.with(|n| {
            n.as_ref()
                .filter(|n| {
                    // 0 means that nothing was ever sent.
                    n.config.desired_version > 0
                        && n.config.applied_version != Some(n.config.desired_version)
                })
                .map(|n| n.state == "sleeping")
        })
    });
    let pump = Memo::new(move |_| {
        live.data
            .with(|n| n.as_ref().is_some_and(NodeInfo::has_pump))
    });
    let sleeps = Memo::new(move |_| {
        live.data
            .with(|n| n.as_ref().is_some_and(|n| can(&n.actions, "battery_mode")))
    });
    let draft = RwSignal::new(None::<String>);
    let wanted = RwSignal::new(None::<u32>);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let typed = move || {
        draft
            .get()
            .unwrap_or_else(|| seconds.get().map_or(String::new(), |s| s.to_string()))
    };
    Effect::new(move |_| {
        let now = sleep.get();
        if wanted.get_untracked().map(i64::from) == now {
            wanted.set(None);
        }
    });
    let sure = move || {
        !pump.get_untracked()
            || window()
                .confirm_with_message(t("power_pump"))
                .unwrap_or(false)
    };
    let id = StoredValue::new(id);
    let send = move |route: &'static str, body: Value| {
        busy.set(true);
        problem.set(None);
        spawn_local(async move {
            let path = format!("/{}/{route}", id.get_value());
            let result = write(Method::PUT, &path, Some(body)).await;
            let _ = busy.try_set(false);
            if result.is_err() {
                let _ = wanted.try_set(None);
            } else if route == "telemetry-interval" {
                let _ = draft.try_set(None);
            }
            if problem.try_set(result.err()).is_none() {
                live.reload();
            }
        });
    };
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        match interval(&typed()) {
            Some(seconds) if sure() => send("telemetry-interval", json!({"seconds": seconds})),
            Some(_) => {}
            None => problem.set(Some(t("h_interval_bad").into())),
        }
    };
    let redraw = RwSignal::new(0u32);
    let choose = move |e: leptos::ev::Event| {
        let Ok(seconds) = event_target_value(&e).parse::<u32>() else {
            return;
        };
        if !sure() {
            return redraw.update(|n| *n += 1);
        }
        wanted.set(Some(seconds));
        send("power", power_body(seconds));
    };
    view! {
        <form class="controls" on:submit=save>
            <label>{t("h_interval")}" "
                <input id="interval" type="number" min="10" max="3600" prop:value=typed
                    on:input=move |e| draft.set(Some(event_target_value(&e)))/>
            </label>
            <button type="submit" disabled=move || busy.get() || seconds.get().map(|s| s.to_string()) == Some(typed())>{t("save")}</button>
        </form>
        <p class="controls">
            <label>{t("power_mode")}" "
                {move || {
                    redraw.track();
                    let now = u32::try_from(sleep.get().unwrap_or(0)).unwrap_or(0);
                    let shown = wanted.get().unwrap_or(now);
                    let mut choices = if sleeps.get() { SLEEPS.to_vec() } else { vec![0] };
                    choices.extend([now, shown]);
                    choices.sort_unstable();
                    choices.dedup();
                    view! {
                        <select id="power" on:change=choose prop:value=shown.to_string() disabled=move || busy.get()>
                            {choices.into_iter().map(|s| view! {
                                <option value=s.to_string() selected={s == shown}>{match s {
                                    0 => t("power_on").to_owned(),
                                    s => msg!("power_sleep", duration_label(i64::from(s))),
                                }}</option>
                            }).collect_view()}
                        </select>
                    }
                }}
            </label>
        </p>
        {move || waiting.get().map(|asleep| view! {
            <p class="wake" role="status">{if asleep { t("power_at_wake") } else { t("power_sent") }}</p>
        })}
        {move || problem.get().map(|m| view! { <p class="alert" role="alert">{m}</p> })}
        {move || live.data.with(|n| n.as_ref().map(|n| match &n.sleep_limits {
            Some(l) if can(&n.actions, "battery_mode") => view! {
                <p class="muted"><b class="badge state late">{t("h_experimental")}</b>" "
                    {msg!("h_sleep_note", duration_label(l.max_sleep_seconds), duration_label(l.min_awake_seconds_per_day))}</p>
            }.into_any(),
            _ => ().into_any(),
        }))}
        <Show when=move || pump.get()><p class="muted">{t("h_pump_off_note")}</p></Show>
    }
}

#[component]
fn PartView(node: String, id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/hardware/nodes/{node}");
    let live = Live::<NodeInfo>::new(ctx, Signal::derive(move || path.clone()));
    let wanted = id.clone();
    let part = Memo::new(move |_| live.data.with(|n| n.as_ref()?.part(&wanted).cloned()));
    let loaded = Memo::new(move |_| live.data.with(Option::is_some));
    let known = Memo::new(move |_| part.with(Option::is_some));
    let saved = Signal::derive(move || part.with(|p| p.as_ref()?.name.clone()));
    let class = Memo::new(move |_| {
        part.with(|p| {
            p.as_ref()
                .map(|p| (p.pump(), p.can("light"), p.can("tare")))
        })
    });
    let home = Route::Node(node.clone()).href();
    let (node, id) = (StoredValue::new(node), StoredValue::new(id));
    let owner = move || live.data.with(|n| n.as_ref().map(NodeInfo::title));
    let detail = move || {
        let p = part.get()?;
        let calibration = match p.calibrated {
            Some(true) => t("h_calibrated"),
            Some(false) => t("uncal"),
            None => t("h_not_reported"),
        };
        let mut rows = vec![
            (
                "status",
                view! { {part_badge(&p)}" "<small>{coded("h_ev", &p.evidence)}</small> }.into_any(),
            ),
            (
                "type",
                format!("{} · {}", coded("h_class", &p.class), p.kind_names()).into_any(),
            ),
            ("h_model", p.hardware().into_any()),
            (
                "h_bus",
                or_missing(p.bus.as_deref().map(|b| coded("h_bus", b))).into_any(),
            ),
        ];
        if p.state == "unknown" {
            rows.insert(
                1,
                ("h_last_state", coded("h_part", &p.last_state).into_any()),
            );
        }
        if let Some(point) = &p.point {
            rows.push(("m_point", bounded(point).into_any()));
        }
        if let Some(supply) = p.supply() {
            rows.push(("h_supply", supply.into_any()));
        }
        if p.class == "sensor" {
            rows.push(("calibration", calibration.into_any()));
            rows.push(("h_errors", p.errors.into_any()));
        }
        if !p.plants.is_empty() {
            let names = p
                .plants
                .iter()
                .map(|p| {
                    view! {
                        <a href=Route::Plant(p.plant_id.clone()).href()>{bounded(&p.name)}</a>" "
                    }
                })
                .collect_view();
            rows.push(("h_plants", names.into_any()));
        }
        let readings = p
            .latest
            .iter()
            .map(|r| {
                view! {
                    <tr>
                        <td>{kind_name(&r.kind)}</td>
                        <td><b>{reading(r)}</b></td>
                        <td>{coded("h_q", &r.quality)}</td>
                        <td>{stamp(ctx, r.received_at.as_deref())}</td>
                    </tr>
                }
            })
            .collect_view();
        Some(view! {
            <section class="panel block"><h2>{t("h_overview")}</h2>{facts(rows)}</section>
            {(p.class == "sensor").then(|| view! {
                <section class="panel block"><h2>{t("latest")}</h2>
                    {if p.latest.is_empty() {
                        view! { <p class="muted">{t("no_reading")}</p> }.into_any()
                    } else {
                        view! { <table class="plain"><tbody>{readings}</tbody></table> }.into_any()
                    }}
                    <p><a href=Route::Telemetry.href() on:click=move |_| ctx.select(node.get_value())>{t("h_charts")}</a></p>
                </section>
            })}
        })
    };
    let actions = Memo::new(move |_| part.with(|p| p.as_ref().map(|p| p.actions.clone())));
    view! {
        <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=home>{owner}</a>" / "</p>
        <h2 class="page-title">
            {move || part.with(|p| p.as_ref().map(Part::title))}" "<small>{move || saved.get().map(|_| bounded(&id.get_value()))}</small>
        </h2>
        {live.notice()}
        <Show when=move || loaded.get() && !known.get()><p class="note">{t("n_no_component")}</p></Show>
        {detail}
        <Show when=move || known.get()>
            {move || class.get().map(|(pump, light, tare)| view! {
                {pump.then(|| view! { <PumpControl node=node.get_value() part live ctx/> })}
                {light.then(|| view! { <LightControl node=node.get_value() id=id.get_value()/> })}
                {tare.then(|| view! { <Tare node=node.get_value() id=id.get_value()/> })}
            })}
            <section class="panel block"><h2>{t("h_settings")}</h2>
                <Rename path=format!("/nodes/{}/components/{}", node.get_value(), encode(&id.get_value())) id=id.get_value() saved done=move |()| live.reload()/>
            </section>
            {move || actions.get().map(|a| unavailable(&a))}
            <Show when=move || class.get().is_some_and(|c| c.0)><History node=node.get_value() ctx/></Show>
        </Show>
    }
}

/// Stops the pump of every Node, on every page. No question first: a stop must
/// be quick, and nothing starts again by itself. The Hub's own page does the
/// same without this interface.
#[component]
pub fn StopPumps() -> impl IntoView {
    #[derive(serde::Deserialize)]
    struct Id {
        node_id: String,
    }
    #[derive(serde::Deserialize)]
    struct Ids {
        nodes: Vec<Id>,
    }
    let busy = RwSignal::new(false);
    // Whether it worked, and the text.
    let result = RwSignal::new(None::<(bool, String)>);
    let stop = move |_| {
        busy.set(true);
        result.set(None);
        spawn_local(async move {
            let done = match get_path::<Ids>("/nodes", 8000).await {
                Ok(all) => {
                    let each = all.nodes.into_iter().map(|n| async move {
                        let path = format!("/{}/pump/stop", encode(&n.node_id));
                        let failed = write(Method::POST, &path, None).await.is_err();
                        failed.then_some(n.node_id)
                    });
                    let failed: Vec<_> = futures::future::join_all(each)
                        .await
                        .into_iter()
                        .flatten()
                        .collect();
                    if failed.is_empty() {
                        (true, t("stop_all_sent").to_owned())
                    } else {
                        (false, msg!("stop_all_failed", failed.join(", ")))
                    }
                }
                Err(e) => (false, msg!("stop_all_failed", e.text())),
            };
            let _ = result.try_set(Some(done));
            let _ = busy.try_set(false);
        });
    };
    view! {
        <button id="stop-all" class="danger" disabled=busy title=t("stop_all_hint") on:click=stop>{t("stop_all")}</button>
        <div class="stop-result">
            {move || result.get().map(|(ok, text)| view! { <p role="alert" class=if ok { "note" } else { "note bad" }>{text}</p> })}
        </div>
    }
}

/// The pump: what limits it, what stops it, and one bounded dose for a plant.
#[component]
fn PumpControl(
    node: String,
    part: Memo<Option<Part>>,
    live: Live<NodeInfo>,
    ctx: Ctx,
) -> impl IntoView {
    let owner = node.clone();
    let problem = RwSignal::new(None::<String>);
    let done = RwSignal::new(None::<&'static str>);
    let stop = move |_| {
        let path = format!("/{node}/pump/stop");
        done.set(None);
        spawn_local(async move {
            let result = write(Method::POST, &path, None).await;
            let _ = done.try_set(result.is_ok().then(|| t("h_stop_sent")));
            let _ = problem.try_set(result.err());
        });
    };
    let state = move || {
        let n = live.data.get()?;
        let p = part.get()?;
        let run = p.run.as_ref();
        let active = match run.and_then(|r| r.active) {
            Some(true) => t("h_running"),
            Some(false) => t("h_idle"),
            None => t("h_not_reported"),
        };
        let ml = |v: f64| format!("{} mL", crate::measurements::number(v));
        let limits = n.limits.as_ref().map(|l| {
            msg!(
                "h_limits",
                ml(l.max_ml_per_run),
                l.max_run_seconds,
                ml(l.max_daily_ml)
            )
        });
        let usage = n.water_usage.as_ref();
        let rate = usage.map(|u| match u.pump_rate_ml_per_min {
            Some([low, high]) => format!("{low} - {high} mL/min"),
            None => t("h_not_set").into(),
        });
        let blocked: Vec<_> = p.blocked.iter().map(|b| {
            let plant = b.plant_id.as_ref().and_then(|id| p.plants.iter().find(|p| p.plant_id == *id));
            view! { <li>{plant.map(|p| format!("{}: ", bounded(&p.name)))}{coded("h_why", &b.code)}</li> }
        }).collect();
        Some(view! {
            {facts(vec![
                ("h_run", active.into_any()),
                ("h_last_run", or_missing(run.and_then(|r| r.last_run_ms).map(|ms| duration_label(ms / 1000))).into_any()),
                ("h_node_limits", or_missing(limits).into_any()),
                ("h_remaining", or_missing(usage.map(|u| ml(u.remaining_ml))).into_any()),
                ("h_used", or_missing(usage.map(|u| u.delivered_24h_ml).or(run.and_then(|r| r.delivered_today_ml)).map(ml)).into_any()),
                ("h_rate", or_missing(rate).into_any()),
                ("h_enabled", t("h_enabled_unknown").into_any()),
            ])}
            {if blocked.is_empty() {
                view! { <p class="muted">{t("h_no_blocks")}</p> }.into_any()
            } else {
                view! { <h3>{t("h_blocked")}</h3><ul class="problems alert">{blocked}</ul> }.into_any()
            }}
        })
    };
    // Forms are rebuilt only when the plants change, so typing survives.
    let plants = Memo::new(move |_| {
        part.with(|p| {
            p.as_ref()
                .filter(|p| p.can("water"))
                .map_or(Vec::new(), |p| {
                    p.plants
                        .iter()
                        .map(|p| (p.plant_id.clone(), p.name.clone()))
                        .collect()
                })
        })
    });
    let most = Memo::new(move |_| {
        live.data
            .with(|n| {
                n.as_ref()
                    .and_then(|n| Some(n.limits.as_ref()?.max_ml_per_run))
            })
            .unwrap_or(80.)
    });
    let _ = ctx;
    let enable =
        Memo::new(move |_| part.with(|p| p.as_ref().is_some_and(|p| p.can("enable_pump"))));
    let owner = StoredValue::new(owner);
    view! {
        <section class="panel block pump">
            <h2>{t("h_control")}</h2>
            <p class="note">{t("h_pump_note")}</p>
            {state}
            <p class="controls"><button class="danger" on:click=stop>{t("h_a_stop")}</button>
                <span role="status">{done}</span></p>
            {move || problem.get().map(|m| view! { <p class="alert" role="alert">{m}</p> })}
            <For each=move || plants.get() key=Clone::clone children=move |(id, name)| view! { <Water id name most/> }/>
            <Show when=move || enable.get()><PumpSettings node=owner.get_value() live/></Show>
        </section>
    }
}

/// Rate and limits of the pump. Sending them is what enables it, and the Hub
/// refuses that for a Node whose pump is not released (M11-001).
#[component]
pub fn PumpSettings(
    node: String,
    live: Live<NodeInfo>,
    /// A rate to start from, such as an accepted calibration.
    #[prop(optional)]
    rate: Option<f64>,
) -> impl IntoView {
    let fields = [
        (
            "h_ml_s",
            "0.05",
            "1.5",
            "0.01",
            RwSignal::new(rate.map_or_else(|| "1".to_owned(), |r| format!("{r:.2}"))),
        ),
        ("h_run_limit", "1", "20", "1", RwSignal::new("5".to_owned())),
        ("h_pause", "0", "86400", "1", RwSignal::new("60".to_owned())),
    ];
    let values = fields.map(|f| f.4);
    let answer = RwSignal::new(None::<Result<(), String>>);
    let busy = RwSignal::new(false);
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let read = |i: usize| values[i].get_untracked().trim().parse::<f64>().ok();
        let (Some(rate), Some(run), Some(pause)) = (read(0), read(1), read(2)) else {
            return;
        };
        let Some(n) = live.data.get_untracked() else {
            return;
        };
        if busy.get_untracked()
            || !window()
                .confirm_with_message(t("h_enable_confirm"))
                .unwrap_or(false)
        {
            return;
        }
        // The whole configuration goes out at once, so what is set stays.
        let body = json!({
            "telemetry_interval_seconds": n.telemetry_interval_seconds,
            "pump": {"ml_per_second": rate, "enabled": true,
                "run_limit_seconds": run as u32, "cooldown_seconds": pause as u32},
            "tank": {"min_percent": 15},
            "power": power_body(n.sleep_seconds()),
        });
        let path = format!("/{node}/config");
        busy.set(true);
        spawn_local(async move {
            let result = write(Method::PUT, &path, Some(body)).await;
            let _ = busy.try_set(false);
            if answer.try_set(Some(result)).is_none() {
                live.reload();
            }
        });
    };
    view! {
        <h3>{t("h_pump_settings")}</h3>
        <form class="controls pump-settings" on:submit=save>
            {fields.map(|(name, min, max, step, value)| view! {
                <label>{t(name)}" "
                    <input type="number" min=min max=max step=step required prop:value=value on:input=move |e| value.set(event_target_value(&e))/>
                </label>
            }).collect_view()}
            <button type="submit" disabled=busy>{t("h_a_enable_pump")}</button>
        </form>
        <p class="muted">{t("h_pump_settings_note")}</p>
        {move || answer.get().map(|a| match a {
            Ok(()) => view! { <p role="status">{t("power_sent")}</p> }.into_any(),
            Err(m) => view! { <p class="alert" role="alert">{m}</p> }.into_any(),
        })}
    }
}

/// One dose for one plant. The Hub and then the Node decide.
#[component]
pub fn Water(id: String, name: String, most: Memo<f64>) -> impl IntoView {
    let text = RwSignal::new(String::new());
    let answer = RwSignal::new(None::<Result<(), String>>);
    let busy = RwSignal::new(false);
    // Kept while the outcome of a request is unknown: sending the same dose
    // again then finds the first one instead of adding a second.
    let key = StoredValue::new(None::<(String, String)>);
    let shown = bounded(&name);
    let title = msg!("h_water_for", shown);
    let send = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let Some(ml) = dose(&text.get_untracked(), most.get_untracked()) else {
            answer.set(Some(Err(msg!("h_dose_bad", most.get_untracked()))));
            return;
        };
        let sure = window().confirm_with_message(&msg!("h_water_confirm", ml, shown));
        if busy.get_untracked() || !sure.unwrap_or(false) {
            return;
        }
        let path = format!("/plants/{}/water", encode(&id));
        let body = json!({"ml": ml});
        let this = body.to_string();
        let once = key
            .get_value()
            .filter(|(sent, _)| *sent == this)
            .map_or_else(random_id, |(_, key)| key);
        key.set_value(Some((this, once.clone())));
        busy.set(true);
        answer.set(None);
        spawn_local(async move {
            let result = write_once(Method::POST, &path, Some(body), Some(&once)).await;
            let known = result.as_ref().err().is_none_or(|e| e.1);
            if known {
                let _ = key.try_set_value(None);
            }
            let _ = busy.try_set(false);
            let _ = answer.try_set(Some(result.map_err(|e| e.0)));
        });
    };
    view! {
        <form class="controls water" on:submit=send>
            <label>{title}" "
                <input type="text" inputmode="decimal" size="6" prop:value=text on:input=move |e| text.set(event_target_value(&e))/>" mL"
            </label>
            <button type="submit" disabled=busy>{t("h_a_water")}</button>
            {move || answer.get().map(|a| match a {
                Ok(()) => view! { <span role="status">{t("h_water_sent")}</span> }.into_any(),
                Err(m) => view! { <span class="alert" role="alert">{m}</span> }.into_any(),
            })}
        </form>
    }
}

#[component]
fn Tare(node: String, id: String) -> impl IntoView {
    let answer = RwSignal::new(None::<Result<(), String>>);
    let send = move |_| {
        if !window()
            .confirm_with_message(t("h_tare_confirm"))
            .unwrap_or(false)
        {
            return;
        }
        let (path, body) = (
            format!("/nodes/{node}/commands/tare"),
            json!({"sensor_id": id}),
        );
        spawn_local(async move {
            let key = random_id();
            let result = write_once(Method::POST, &path, Some(body), Some(&key)).await;
            let _ = answer.try_set(Some(result.map_err(|e| e.0)));
        });
    };
    view! {
        <section class="panel block"><h2>{t("h_control")}</h2>
            <p class="controls"><button on:click=send>{t("h_a_tare")}</button>
            {move || answer.get().map(|a| match a {
                Ok(()) => view! { <span role="status">{t("h_sent")}</span> }.into_any(),
                Err(m) => view! { <span class="alert" role="alert">{m}</span> }.into_any(),
            })}</p>
        </section>
    }
}

/// A grow light: off, a level, or a daily schedule. The Hub renews a short lease
/// while it should be on, so it turns off by itself if the Hub goes away.
#[component]
fn LightControl(node: String, id: String) -> impl IntoView {
    let data = RwSignal::new(None::<Result<Option<Light>, String>>);
    let message = RwSignal::new(None::<String>);
    let (node, id) = (StoredValue::new(node), StoredValue::new(id));
    let load = move || async move {
        let result = get::<Lights>(&format!("/{}/lights", node.get_value()), 4000).await;
        let _ = data.try_set(Some(
            result
                .map(|l| {
                    l.lights
                        .into_iter()
                        .find(|l| Some(&l.actuator_id) == id.try_get_value().as_ref())
                })
                .map_err(Failure::text),
        ));
    };
    spawn_local(load());
    let send = move |body: Option<Value>| {
        let Some(body) = body else {
            message.set(Some(t("l_invalid").into()));
            return;
        };
        spawn_local(async move {
            let path = format!("/{}/lights/{}", node.get_value(), id.get_value());
            let result = write(Method::PUT, &path, Some(body)).await;
            if message.try_set(result.err()).is_none() {
                load().await;
            }
        });
    };
    // Schedules are stored with this browser's current offset from UTC.
    let offset = || -(js_sys::Date::new_0().get_timezone_offset() as i16);
    let form = move |light: Light| {
        let level = RwSignal::new(light.manual_output_percent.max(1).to_string());
        let (on, off, scheduled) = light
            .schedule
            .as_ref()
            .map_or(("06:00".to_owned(), "22:00".to_owned(), 100), |s| {
                (s.on.clone(), s.off.clone(), s.output_percent)
            });
        let (on, off, scheduled) = (
            RwSignal::new(on),
            RwSignal::new(off),
            RwSignal::new(scheduled.to_string()),
        );
        let mode = match light.mode.as_str() {
            "manual" => t("l_mode_manual"),
            "schedule" => t("l_mode_schedule"),
            _ => t("l_mode_off"),
        };
        view! {
            <p><b class="badge">{mode}</b>" "{msg!("l_levels", light.desired_output_percent, measured(&light))}</p>
            <p class="controls">
                <button on:click=move |_| send(manual_body(0))>{t("l_off")}</button>
                <button on:click=move |_| send(manual_body(100))>{t("l_on")}</button>
                <input type="number" min="0" max="100" aria-label=t("l_level")
                    prop:value=level on:input=move |e| level.set(event_target_value(&e))/>
                <button on:click=move |_| send(level.get_untracked().parse::<u8>().ok().and_then(manual_body))>{t("l_set")}</button>
            </p>
            <p class="controls">
                <label>{t("l_on_time")}" "<input type="time" prop:value=on on:input=move |e| on.set(event_target_value(&e))/></label>
                <label>{t("l_off_time")}" "<input type="time" prop:value=off on:input=move |e| off.set(event_target_value(&e))/></label>
                <input type="number" min="1" max="100" aria-label=t("l_level")
                    prop:value=scheduled on:input=move |e| scheduled.set(event_target_value(&e))/>
                <button on:click=move |_| {
                    let level = scheduled.get_untracked().parse::<u8>().unwrap_or(0);
                    send(schedule_body(&on.get_untracked(), &off.get_untracked(), level, offset()));
                }>{t("l_use_schedule")}</button>
            </p>
        }
    };
    view! {
        <section class="panel block light-control">
            <h2>{t("h_control")}</h2>
            <p class="muted">{t("l_note")}</p>
            {move || message.get().map(|m| view! { <p class="alert" role="alert">{m}</p> })}
            {move || data.get().map(|result| match result {
                Err(text) => view! { <p class="alert">{text}</p> }.into_any(),
                Ok(None) => view! { <p class="muted">{t("l_none")}</p> }.into_any(),
                Ok(Some(light)) => form(light).into_any(),
            })}
        </section>
    }
}

/// What was asked of a Node, and what became of it.
#[component]
fn History(node: String, ctx: Ctx) -> impl IntoView {
    let more = RwSignal::new(20usize);
    let live = Live::<Commands>::new(
        ctx,
        Signal::derive(move || format!("/nodes/{node}/commands?limit={}", more.get())),
    );
    let rows = move || {
        let list = live.data.get()?.commands;
        if list.is_empty() {
            return Some(view! { <p class="muted">{t("h_no_commands")}</p> }.into_any());
        }
        let full = list.len() >= more.get_untracked() && list.len() < 200;
        let rows = list.into_iter().map(|c| {
            let ml = |v: Option<f64>| v.map_or("-".into(), |v| format!("{} mL", crate::measurements::number(v)));
            let result = c.reason.as_deref().map(|r| coded("h_why", r));
            view! {
                <tr>
                    <td data-label=t("h_time")>{stamp(ctx, c.issued_at.as_deref())}</td>
                    <td data-label=t("h_command")>{coded("h_a", &c.kind)}<small>{coded("h_mode", &c.mode)}</small></td>
                    <td data-label=t("status")><b class=format!("badge state {}", command_tone(&c.state))>{coded("h_cmd", &c.state)}</b>
                        {open(&c.state).then(|| view! { <small>{t("h_no_result")}</small> })}</td>
                    <td data-label=t("h_asked")>{ml(c.requested_ml)}</td>
                    <td data-label=t("h_delivered")>{ml(c.delivered_ml)}</td>
                    <td data-label=t("h_reason")>{result}</td>
                </tr>
            }
        }).collect_view();
        Some(view! {
            <table class="list">
                <thead><tr><th>{t("h_time")}</th><th>{t("h_command")}</th><th>{t("status")}</th><th>{t("h_asked")}</th><th>{t("h_delivered")}</th><th>{t("h_reason")}</th></tr></thead>
                <tbody>{rows}</tbody>
            </table>
            {full.then(|| view! { <button on:click=move |_| more.update(|n| *n = (*n * 3).min(200))>{t("h_older")}</button> })}
        }.into_any())
    };
    view! {
        <section class="panel block history">
            <h2>{t("h_commands")}</h2>
            {live.notice()}
            {rows}
        </section>
    }
}
