//! Plants: readings, watering, the hardware each one uses, and its settings.
//!
//! What can be bound comes from what the Nodes declare, so a new kind of sensor
//! needs no change here.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::*;
use crate::i18n::{coded, t};
use crate::manage::{Live, Rename, Water, encode, facts, or_missing, stamp};
use crate::measurements::{bounded, number};
use crate::plant::*;
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};

/// Nodes with their Components, as many as the Hub gives in one answer.
const ALL_NODES: &str = "/hardware/nodes?limit=200";

/// Runs one change and shows what came of it.
#[derive(Clone, Copy)]
struct Act {
    busy: RwSignal<bool>,
    problem: RwSignal<Option<String>>,
    done: Callback<()>,
}
impl Act {
    fn new(done: impl Fn() + Send + Sync + 'static) -> Self {
        Self {
            busy: RwSignal::new(false),
            problem: RwSignal::new(None),
            done: Callback::new(move |()| done()),
        }
    }
    fn send(self, method: Method, path: String, body: Option<Value>) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        spawn_local(async move {
            let result = write_path(method, &path, body).await;
            let _ = self.busy.try_set(false);
            // Also after a failure: the outcome may be unknown.
            if self.problem.try_set(result.err()).is_none() {
                self.done.run(());
            }
        });
    }
    fn alert(self) -> impl IntoView {
        move || {
            self.problem
                .get()
                .map(|m| view! { <p class="alert" role="alert">{m}</p> })
        }
    }
}
fn sure(text: &str) -> bool {
    window().confirm_with_message(text).unwrap_or(false)
}

fn state_badge(p: &PlantInfo) -> impl IntoView + use<> {
    let tone = match p.state.as_deref() {
        Some("healthy" | "recovering") => "good",
        Some("drying" | "water_recommended") => "late",
        Some("sensor_fault" | "watering_locked") => "bad",
        _ => "unknown",
    };
    let text = p
        .state
        .as_deref()
        .map_or_else(|| t("unknown").into(), |s| coded("pl_state", s));
    view! { <b class=format!("badge state {tone}")>{text}</b> }
}

#[component]
pub fn Plants(ctx: Ctx) -> impl IntoView {
    let live = Live::<PlantPage>::new(ctx, Signal::derive(|| "/plants?limit=500".into()));
    let rows = move || {
        let page = live.data.get()?;
        if page.plants.is_empty() {
            return Some(view! { <p class="panel block muted">{t("pl_none")}</p> }.into_any());
        }
        let rows = page.plants.iter().map(|p| {
            let readings = p.readings().into_iter().map(|(name, r)| view! {
                <span class="reading">{name}": "<b>{reading(&r)}</b></span>
            }).collect_view();
            let locks: Vec<_> = p.lockouts.iter().map(|l| coded("h_why", &l.reason)).collect();
            view! {
                <tr>
                    <td data-label=t("h_name")><a href=Route::Plant(p.plant_id.clone()).href()>{p.title()}</a>
                        {p.species.as_deref().map(|s| view! { <small>{bounded(s)}</small> })}</td>
                    <td data-label=t("status")>{state_badge(p)}{(!locks.is_empty()).then(|| view! { <small>{locks.join(" ")}</small> })}</td>
                    <td data-label=t("latest")>{readings}</td>
                    <td data-label=t("pl_auto")>{if p.auto_watering_enabled { t("yes") } else { t("no") }}</td>
                    <td data-label=t("pl_last")>{stamp(ctx, p.last_watering.as_ref().and_then(|d| d.completed_at.as_deref()))}</td>
                </tr>
            }
        }).collect_view();
        Some(view! {
            <div class="panel block"><table class="list plants">
                <thead><tr><th>{t("h_name")}</th><th>{t("status")}</th><th>{t("latest")}</th><th>{t("pl_auto")}</th><th>{t("pl_last")}</th></tr></thead>
                <tbody>{rows}</tbody>
            </table></div>
        }.into_any())
    };
    view! {
        <h2 class="page-title">{t("h_plants")}</h2>
        {live.notice()}
        {rows}
        <NewPlant/>
    }
}

fn presets() -> RwSignal<Vec<Preset>> {
    let list = RwSignal::new(Vec::new());
    spawn_local(async move {
        if let Ok(p) = get_path::<Presets>("/presets", 8000).await {
            let _ = list.try_set(p.presets);
        }
    });
    list
}

#[component]
fn NewPlant() -> impl IntoView {
    let name = RwSignal::new(String::new());
    let preset = RwSignal::new(String::new());
    let list = presets();
    // One id for one form: pressing again after a lost answer adds no second plant.
    let id = random_id();
    let id = format!(
        "plant-{}",
        id.get(..8).map_or_else(|| now().to_string(), Into::into)
    );
    let act = Act::new({
        let id = id.clone();
        move || {
            let _ = window()
                .location()
                .set_hash(&Route::Plant(id.clone()).href());
        }
    });
    let problem = act.problem;
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (name, preset) = (name.get_untracked(), preset.get_untracked());
        if name.trim().is_empty() || act.busy.get_untracked() {
            return;
        }
        let mut body = json!({"plant_id": id, "name": name.trim()});
        if !preset.is_empty() {
            body["preset_id"] = json!(preset);
        }
        act.busy.set(true);
        spawn_local(async move {
            let result = write_path(Method::POST, "/plants", Some(body)).await;
            let _ = act.busy.try_set(false);
            if result.is_ok() {
                act.done.run(());
            }
            let _ = problem.try_set(result.err());
        });
    };
    view! {
        <section class="panel block">
            <h2>{t("pl_new")}</h2>
            <form class="controls new-plant" on:submit=save>
                <label>{t("h_name")}" "
                    <input type="text" maxlength="60" required prop:value=name on:input=move |e| name.set(event_target_value(&e))/>
                </label>
                <label>{t("pl_preset")}" "<PresetSelect list chosen=preset/></label>
                <button type="submit" disabled=act.busy>{t("pl_add")}</button>
            </form>
            {act.alert()}
        </section>
    }
}

#[component]
fn PresetSelect(list: RwSignal<Vec<Preset>>, chosen: RwSignal<String>) -> impl IntoView {
    view! {
        <select on:change=move |e| chosen.set(event_target_value(&e))>
            <option value="">{t("pl_no_preset")}</option>
            {move || list.get().into_iter().map(|p| view! {
                <option value=p.preset_id>{bounded(&p.display_name)}</option>
            }).collect_view()}
        </select>
    }
}

#[component]
pub fn PlantView(id: String, ctx: Ctx) -> impl IntoView {
    let base = format!("/plants/{}", encode(&id));
    let path = base.clone();
    let live = Live::<PlantInfo>::new(ctx, Signal::derive(move || path.clone()));
    let nodes = Live::<NodePage>::new(ctx, Signal::derive(|| ALL_NODES.into()));
    let known = Memo::new(move |_| live.data.with(Option::is_some));
    let saved = Signal::derive(move || live.data.with(|p| p.as_ref().map(|p| p.name.clone())));
    let base = StoredValue::new(base);
    let id = StoredValue::new(id);
    let act = Act::new(move || live.reload());
    let path = move |end: &str| format!("{}{end}", base.get_value());

    let overview = move || {
        let p = live.data.get()?;
        let ml = |v: f64| format!("{} mL", number(v));
        let mut rows = vec![("status", state_badge(&p).into_any())];
        if let Some(m) = p.moisture_index.as_ref().filter(|m| m.ready) {
            let value = m
                .index
                .map_or_else(|| "—".into(), |i| format!("{i:.0} / 100"));
            rows.push((
                "pl_index",
                view! { <b>{value}</b>" "<small>{msg!("pl_below", m.water_below)}</small> }
                    .into_any(),
            ));
        }
        rows.push((
            "pl_used",
            msg!(
                "h_disk_of",
                ml(p.water_budget.delivered_last_24h_ml),
                ml(p.water_budget.max_daily_ml)
            )
            .into_any(),
        ));
        let last = p.last_watering.as_ref();
        rows.push((
            "pl_last",
            last.map_or_else(
                || t("never").into(),
                |d| {
                    format!(
                        "{} · {}",
                        stamp(ctx, d.completed_at.as_deref()),
                        or_missing(d.delivered_ml.map(ml))
                    )
                },
            )
            .into_any(),
        ));
        let readings = p.readings().into_iter().map(|(name, r)| view! {
            <tr><td>{name}</td><td><b>{reading(&r)}</b></td><td>{coded("h_q", &r.quality)}</td><td>{stamp(ctx, r.received_at.as_deref())}</td></tr>
        }).collect_view();
        Some(view! {
            <section class="panel block"><h2>{t("h_overview")}</h2>{facts(rows)}
                {if p.latest.is_empty() {
                    view! { <p class="muted">{t("pl_no_readings")}</p> }.into_any()
                } else {
                    view! { <table class="plain"><tbody>{readings}</tbody></table> }.into_any()
                }}
            </section>
        })
    };

    let locks = Memo::new(move |_| {
        live.data
            .with(|p| p.as_ref().map(|p| p.lockouts.clone()))
            .unwrap_or_default()
    });
    let lockouts = move || {
        let rows: Vec<_> = locks.get().into_iter().map(|l| {
            let reason = l.reason.clone();
            // The only one that needs a look at the pot before anything else.
            let unknown_dose = l.reason == "unconfirmed_dose";
            let clear = move |_| {
                let question = if unknown_dose { t("pl_unknown_confirm") } else { t("pl_clear_confirm") };
                if sure(question) {
                    act.send(Method::POST, path("/lockout/clear"), Some(json!({"reason": reason})));
                }
            };
            view! {
                <li>{coded("h_why", &l.reason)}
                    {l.hold_until.as_deref().map(|at| format!(" {}", msg!("pl_until", stamp(ctx, Some(at)))))}
                    {l.operator_clearable.then(|| view! {
                        " "<button on:click=clear disabled=act.busy>{if unknown_dose { t("pl_checked") } else { t("pl_clear") }}</button>
                    })}
                </li>
            }
        }).collect();
        (!rows.is_empty())
            .then(|| view! { <h3>{t("h_blocked")}</h3><ul class="problems alert">{rows}</ul> })
    };

    // The pump of this plant, as its Node and the Hub describe it.
    let pump = Memo::new(move |_| {
        let bound = live.data.with(|p| p.as_ref()?.actuator.clone())?;
        let part = nodes.data.with(|page| {
            let node = page
                .as_ref()?
                .nodes
                .iter()
                .find(|n| n.node_id == bound.node_id)?;
            let part = node.part(&bound.actuator_id)?;
            let water = part.actions.iter().find(|a| a.action == "water")?;
            let most = node.limits.as_ref().map_or(80., |l| l.max_ml_per_run);
            Some((water.available, water.reason.clone(), most))
        });
        Some((bound, part))
    });
    let title = Memo::new(move |_| saved.get().unwrap_or_default());
    let most = Memo::new(move |_| {
        pump.with(|p| p.as_ref().and_then(|p| p.1.as_ref()).map_or(80., |p| p.2))
    });
    let stopped = RwSignal::new(false);
    let watering = move || {
        let Some((bound, part)) = pump.get() else {
            return view! { <p class="muted">{t("h_why_no_actuator")}</p> }.into_any();
        };
        let node = bound.node_id.clone();
        let stop = move |_| {
            let node = node.clone();
            stopped.set(false);
            spawn_local(async move {
                let result = write(Method::POST, &format!("/{node}/pump/stop"), None).await;
                let _ = stopped.try_set(result.is_ok());
                let _ = act.problem.try_set(result.err());
            });
        };
        let link = Route::Component(bound.node_id.clone(), bound.actuator_id.clone()).href();
        let blocked = part.as_ref().and_then(|p| p.1.clone());
        view! {
            <p class="controls">
                <button class="danger" on:click=stop>{t("h_a_stop")}</button>
                <a href=link>{t("pl_pump")}</a>
                <span role="status">{move || stopped.get().then(|| t("h_stop_sent"))}</span>
            </p>
            {match part {
                Some((true, ..)) if locks.with(Vec::is_empty) => view! { <Water id=id.get_value() name=title.get_untracked() most/> }.into_any(),
                Some((true, ..)) => ().into_any(),
                _ => view! { <p class="muted">{blocked.map_or_else(|| t("unknown").into(), |r| coded("h_why", &r))}</p> }.into_any(),
            }}
        }
        .into_any()
    };
    let auto = Memo::new(move |_| {
        live.data
            .with(|p| p.as_ref().is_some_and(|p| p.auto_watering_enabled))
    });
    let may_water = Memo::new(move |_| {
        pump.with(|p| p.as_ref().and_then(|p| p.1.as_ref()).is_some_and(|p| p.0))
    });
    let set_auto = move |_| {
        if auto.get_untracked() {
            act.send(Method::POST, path("/auto-watering/disable"), None);
        } else if sure(t("pl_auto_confirm")) {
            act.send(Method::POST, path("/auto-watering/enable"), None);
        }
    };

    let index = Memo::new(move |_| live.data.with(|p| p.as_ref()?.moisture_index.clone()));
    let has_soil = Memo::new(move |_| {
        live.data.with(|p| {
            p.as_ref().is_some_and(|p| {
                p.bindings
                    .iter()
                    .any(|b| b.role == "control" && b.kind == "soil_moisture")
            })
        })
    });
    let record = move |point: &'static str| {
        move |_| {
            if sure(t("pl_ref_confirm")) {
                act.send(
                    Method::POST,
                    path("/moisture-reference"),
                    Some(json!({"point": point})),
                );
            }
        }
    };
    let forget = move |_| {
        if sure(t("pl_ref_clear_confirm")) {
            act.send(Method::DELETE, path("/moisture-reference"), None);
        }
    };
    let reference = move || {
        let raw = |v: Option<f64>| v.map_or_else(|| t("pl_not_saved").into(), number);
        let m = index.get();
        facts(vec![
            (
                "pl_dry",
                raw(m.as_ref().and_then(|m| m.needs_water_raw)).into_any(),
            ),
            (
                "pl_wet",
                raw(m.as_ref().and_then(|m| m.watered_raw)).into_any(),
            ),
        ])
    };

    let list = presets();
    let preset = RwSignal::new(String::new());
    let applied = move || live.data.with(|p| p.as_ref()?.applied_preset_id.clone());
    let apply = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let chosen = preset.get_untracked();
        if !chosen.is_empty() && sure(t("pl_preset_confirm")) {
            act.send(
                Method::POST,
                path("/apply-preset"),
                Some(json!({"preset_id": chosen, "overwrite": true})),
            );
        }
    };
    let remove = move |_| {
        if !sure(&msg!("pl_remove_confirm", bounded(&title.get_untracked()))) {
            return;
        }
        spawn_local(async move {
            match write_path(Method::DELETE, &base.get_value(), None).await {
                Ok(()) => {
                    let _ = window().location().set_hash(&Route::Plants.href());
                }
                Err(m) => {
                    let _ = act.problem.try_set(Some(m));
                }
            }
        });
    };
    view! {
        <p class="crumbs"><a href=Route::Plants.href()>{t("h_plants")}</a>" / "</p>
        <h2 class="page-title">{move || bounded(&title.get())}</h2>
        {live.notice()}
        {act.alert()}
        {overview}
        <Show when=move || known.get()>
            <section class="panel block watering">
                <h2>{t("pl_watering")}</h2>
                {lockouts}
                {watering}
                <p class="controls">
                    <span>{t("pl_auto")}": "<b>{move || if auto.get() { t("yes") } else { t("no") }}</b></span>
                    <Show when=move || auto.get() || may_water.get()>
                        <button id="auto" on:click=set_auto disabled=act.busy>{move || if auto.get() { t("pl_auto_off") } else { t("pl_auto_on") }}</button>
                    </Show>
                </p>
            </section>
            <Bindings live nodes base=base.get_value()/>
            <section class="panel block reference">
                <h2>{t("pl_reference")}</h2>
                <p class="muted">{t("pl_reference_note")}</p>
                {reference}
                <Show when=move || has_soil.get() fallback=|| view! { <p class="muted">{t("pl_reference_needs")}</p> }>
                    <p class="controls">
                        <button on:click=record("needs_water") disabled=act.busy>{t("pl_record_dry")}</button>
                        <button on:click=record("watered") disabled=act.busy>{t("pl_record_wet")}</button>
                        <button on:click=forget disabled=move || act.busy.get() || index.with(Option::is_none)>{t("pl_ref_clear")}</button>
                    </p>
                </Show>
            </section>
            <section class="panel block settings">
                <h2>{t("h_settings")}</h2>
                <Rename path=base.get_value() id=id.get_value() saved done=move |()| live.reload()/>
                <form class="controls" on:submit=apply>
                    <label>{t("pl_preset")}" "<PresetSelect list chosen=preset/></label>
                    <button type="submit" disabled=move || act.busy.get() || preset.with(String::is_empty)>{t("pl_apply")}</button>
                    <small class="muted">{move || applied().map(|p| bounded(&p))}</small>
                </form>
                <p class="muted">{t("pl_preset_note")}</p>
                <p class="controls"><button class="danger" on:click=remove>{t("pl_remove")}</button></p>
            </section>
        </Show>
    }
}

/// Which Components serve this plant. One Node may serve several plants.
#[component]
fn Bindings(live: Live<PlantInfo>, nodes: Live<NodePage>, base: String) -> impl IntoView {
    let base = StoredValue::new(base);
    let act = Act::new(move || {
        live.reload();
        nodes.reload();
    });
    let bindings = Memo::new(move |_| {
        live.data
            .with(|p| p.as_ref().map(|p| p.bindings.clone()))
            .unwrap_or_default()
    });
    let actuator = Memo::new(move |_| live.data.with(|p| p.as_ref()?.actuator.clone()));
    let all = move |pumps| {
        Memo::new(move |_| {
            nodes
                .data
                .with(|n| n.as_ref().map_or(Vec::new(), |n| sources(&n.nodes, pumps)))
        })
    };
    let (sensors, pumps) = (all(false), all(true));
    let chosen = RwSignal::new(None::<Source>);
    let role = RwSignal::new(String::new());
    // The binding that the form replaces, when a sensor was changed for another.
    let replaces = RwSignal::new(None::<Binding>);
    let path = move |end: &str| format!("{}/bindings/{end}", base.get_value());
    let name = move |node: &str, part: &str| {
        nodes.data.with(|page| {
            let node = page
                .as_ref()
                .and_then(|p| p.nodes.iter().find(|n| n.node_id == node));
            let part_info = node.and_then(|n| n.part(part));
            (
                node.map_or_else(|| None, |n| Some(n.title())),
                part_info.map_or_else(|| bounded(part), Part::title),
                part_info.map(|p| (part_tone(&p.state), p.state.clone())),
            )
        })
    };
    let rows = move || {
        bindings.get().into_iter().map(|b| {
            let (node, part, state) = name(&b.node_id, &b.sensor_id);
            let href = Route::Component(b.node_id.clone(), b.sensor_id.clone()).href();
            let (id, again) = (b.binding_id.clone(), b.clone());
            let replace = move |_| {
                role.set(again.role.clone());
                replaces.set(Some(again.clone()));
            };
            let remove = move |_| {
                if sure(t("pl_unbind_confirm")) {
                    act.send(Method::DELETE, path(&format!("sensors/{}", encode(&id))), None);
                }
            };
            view! {
                <tr>
                    <td data-label=t("n_component")><a href=href>{part}</a><small>{node.unwrap_or_else(|| bounded(&b.node_id))}</small></td>
                    <td data-label=t("type")>{kind_name(&b.kind)}</td>
                    <td data-label=t("pl_role")>{coded("pl_role", &b.role)}</td>
                    <td data-label=t("status")>{match state {
                        Some((tone, state)) => view! { <b class=format!("badge state {tone}")>{coded("h_part", &state)}</b> }.into_any(),
                        None => view! { <b class="badge state bad">{t("pl_gone")}</b> }.into_any(),
                    }}</td>
                    <td><button on:click=replace disabled=act.busy>{t("pl_replace")}</button>" "<button on:click=remove disabled=act.busy>{t("pl_unbind")}</button></td>
                </tr>
            }
        }).collect_view()
    };
    // While replacing, only what measures the same is offered.
    let offered = Memo::new(move |_| {
        let kind = replaces.get().map(|b| b.kind);
        sensors.with(|all| {
            all.iter()
                .filter(|s| kind.as_ref().is_none_or(|k| *k == s.kind))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let pick = move |e: leptos::ev::Event| {
        let source = event_target_value(&e)
            .parse::<usize>()
            .ok()
            .and_then(|i| offered.with_untracked(|o| o.get(i).cloned()));
        if let Some(s) = source
            .as_ref()
            .filter(|_| replaces.with_untracked(Option::is_none))
        {
            role.set(usual_role(&s.kind).into());
        }
        chosen.set(source);
    };
    let close = move || {
        chosen.set(None);
        replaces.set(None);
    };
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let Some(s) = chosen.get_untracked() else {
            return;
        };
        let mut body = json!({"node_id": s.node, "sensor_id": s.part, "point": s.point,
            "kind": s.kind, "role": role.get_untracked()});
        if let Some(old) = replaces.get_untracked() {
            body["binding_id"] = json!(old.binding_id);
        }
        act.send(Method::PUT, path("sensors"), Some(body));
        close();
    };
    let pump = move |e: leptos::ev::Event| {
        let source = event_target_value(&e)
            .parse::<usize>()
            .ok()
            .and_then(|i| pumps.with_untracked(|p| p.get(i).cloned()));
        match source {
            Some(s) => act.send(
                Method::PUT,
                path("actuator"),
                Some(json!({"node_id": s.node, "actuator_id": s.part})),
            ),
            None => act.send(Method::DELETE, path("actuator"), None),
        }
    };
    view! {
        <section class="panel block bindings">
            <h2>{t("h_components")}</h2>
            <Show when=move || !bindings.with(Vec::is_empty) fallback=|| view! { <p class="muted">{t("pl_no_bindings")}</p> }>
                <table class="list">
                    <thead><tr><th>{t("n_component")}</th><th>{t("type")}</th><th>{t("pl_role")}</th><th>{t("status")}</th><th></th></tr></thead>
                    <tbody>{rows}</tbody>
                </table>
            </Show>
            <form class="controls bind" on:submit=save>
                <label>{move || replaces.get().map_or_else(
                        || t("pl_bind").to_owned(),
                        |b| msg!("pl_replace_with", name(&b.node_id, &b.sensor_id).1),
                    )}" "
                    <select on:change=pick>
                        // A new list after each change starts with nothing chosen.
                        {move || {
                            let current = chosen.get();
                            let options = offered.get().into_iter().enumerate().map(|(i, s)| view! {
                                <option value=i.to_string() selected={current.as_ref() == Some(&s)}>{s.text.clone()}</option>
                            }).collect_view();
                            view! { <option value="" selected=current.is_none()>{t("pl_choose")}</option>{options} }
                        }}
                    </select>
                </label>
                <label>{t("pl_role")}" "
                    <select on:change=move |e| role.set(event_target_value(&e)) prop:value=role>
                        {ROLES.map(|r| view! { <option value=r>{coded("pl_role", r)}</option> }).collect_view()}
                    </select>
                </label>
                <button type="submit" disabled=move || act.busy.get() || chosen.with(Option::is_none)>{t("save")}</button>
                <Show when=move || replaces.with(Option::is_some)>
                    <button type="button" on:click=move |_| close()>{t("cancel")}</button>
                </Show>
            </form>
            <p class="muted">{t("pl_role_note")}</p>
            <p class="controls"><label>{t("h_k_irrigation_pump")}" "
                <select id="plant-pump" on:change=pump disabled=act.busy>
                    {move || {
                        let bound = actuator.get();
                        let all = pumps.get();
                        let is = |s: &Source| bound.as_ref().is_some_and(|b| b.node_id == s.node && b.actuator_id == s.part);
                        // A pump that its Node no longer declares stays visible.
                        let lost = bound.as_ref().filter(|_| !all.iter().any(is)).map(|b| view! {
                            <option value="lost" disabled selected>{format!("{} · {}", bounded(&b.node_id), bounded(&b.actuator_id))}</option>
                        });
                        let options = all.iter().enumerate().map(|(i, s)| view! {
                            <option value=i.to_string() selected=is(s)>{s.text.clone()}</option>
                        }).collect_view();
                        view! { <option value="" selected=bound.is_none()>{t("pl_no_pump")}</option>{lost}{options} }
                    }}
                </select>
            </label></p>
            {act.alert()}
        </section>
    }
}
