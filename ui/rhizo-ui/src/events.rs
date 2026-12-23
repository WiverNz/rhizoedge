//! Event filters, the event list, and the form that records an event.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::i18n::{decimal, detail, known, t as tr};
use crate::plot::*;
use crate::timeline::*;
use leptos::{html, prelude::*, task::spawn_local};
use serde_json::{Value, json};
use std::collections::BTreeMap;

/// How far off a remembered time may be, in seconds.
const PRECISION: [(i64, &str); 5] = [
    (0, "exact"),
    (300, "within_5"),
    (1800, "within_30"),
    (7200, "within_2"),
    (43_200, "within_12"),
];

/// A shape per category or type, so that color is never the only difference. A
/// name this version does not know gets the plain marker.
pub fn icon(name: &str) -> AnyView {
    let body = match name {
        "automatic_watering" => {
            view! { <path d="M8 1C8 1 3 7 3 10.2a5 5 0 0 0 10 0C13 7 8 1 8 1Z"/> }.into_any()
        }
        "manual_watering" => view! {
            <circle cx="8" cy="8" r="7" class="hollow"/>
            <path d="M8 3.6S5.2 7 5.2 9.1a2.8 2.8 0 0 0 5.6 0C10.8 7 8 3.6 8 3.6Z"/>
        }
        .into_any(),
        "external_watering" | "watering_can" => view! {
            <path d="M2.5 6.5h7v7h-7z"/>
            <path d="M9.5 11 14 5.5M12.5 4.2l3 2.6M3.5 6.5a2.6 2.6 0 0 1 5 0" class="hollow"/>
        }
        .into_any(),
        "storm" => view! {
            <path d="M4.2 8.5a2.9 2.9 0 0 1 .2-5.8 3.8 3.8 0 0 1 7.2.8 2.6 2.6 0 0 1 .2 5H4.2Z"/>
            <path d="M9 9.5 6.8 12.2h2.6L7.4 15.2" class="hollow"/>
        }.into_any(),
        "snow" => view! {
            <path d="M8 1.5v13M2.4 4.8l11.2 6.4M13.6 4.8 2.4 11.2M6.4 2.6 8 4l1.6-1.4M6.4 13.4 8 12l1.6 1.4" class="hollow"/>
        }.into_any(),
        "weather" => view! {
            <circle cx="8" cy="8" r="3.2"/>
            <path d="M8 1.2v1.8M8 13v1.8M1.2 8H3M13 8h1.8M3.2 3.2l1.3 1.3M11.5 11.5l1.3 1.3M12.8 3.2l-1.3 1.3M4.5 11.5l-1.3 1.3" class="hollow"/>
        }.into_any(),
        "plant_moved" => view! {
            <path d="M2 9h6.5l-1 5h-4.500z"/>
            <path d="M5.2 9V5.500M5.2 6.500C3 6.500 2.500 4.800 2.500 3.500c2 0 2.700 1.300 2.700 3ZM9.500 4.500h5M12.300 2.200l2.300 2.300-2.300 2.300" class="hollow"/>
        }.into_any(),
        "suspected_watering" | "suspected" => view! {
            <path d="M8 1C8 1 3 7 3 10.2a5 5 0 0 0 10 0C13 7 8 1 8 1Z" class="hollow dashed"/>
            <path d="M6.6 8.4a1.5 1.5 0 1 1 2.1 1.3c-.5.2-.7.5-.7 1M8 12.4v.2" class="hollow"/>
        }
        .into_any(),
        "node_lifecycle" | "power" => view! {
            <path d="M5 3.8a5.2 5.2 0 1 0 6 0M8 1.6v6" class="hollow"/>
        }.into_any(),
        "restart" => view! {
            <path d="M13 8a5 5 0 1 1-1.5-3.6" class="hollow"/>
            <path d="M13.3 1.5v4.2H9.1z"/>
        }.into_any(),
        "shutdown" => view! {
            <rect x="2" y="2" width="12" height="12" rx="2" class="hollow"/>
            <path d="M8 4.4v4M5.7 6.3a3.1 3.1 0 1 0 4.6 0" class="hollow"/>
        }.into_any(),
        "sleep" => view! { <path d="M10.4 1.8a6.2 6.2 0 1 0 3.8 9.8 5.2 5.2 0 0 1-3.8-9.8Z"/> }.into_any(),
        "wake" => view! {
            <path d="M3.6 12.6a4.4 4.4 0 0 1 8.8 0Z"/>
            <path d="M1.5 12.6h13M8 2v3.2M4.4 4.8l1.2 1.2M11.6 4.8l-1.2 1.2" class="hollow"/>
        }.into_any(),
        "missed" => view! {
            <path d="M10.4 1.8a6.2 6.2 0 1 0 3.8 9.8 5.2 5.2 0 0 1-3.8-9.8Z" class="hollow dashed"/>
            <path d="M7.4 5v3.6M7.4 10.6v.2" class="hollow"/>
        }.into_any(),
        "connectivity" | "connected" => view! {
            <path d="M6.6 9.4 9.4 6.6M7.2 4.6 8.6 3.2a2.6 2.6 0 0 1 3.7 3.7L10.9 8.3M8.8 11.4l-1.4 1.4a2.6 2.6 0 0 1-3.7-3.7l1.4-1.4" class="hollow"/>
        }.into_any(),
        "disconnected" => view! {
            <path d="M7.2 4.6 8.6 3.2a2.6 2.6 0 0 1 3.7 3.7L10.9 8.3M8.8 11.4l-1.4 1.4a2.6 2.6 0 0 1-3.7-3.7l1.4-1.4M1.8 1.8l2.4 2.4M11.8 11.8l2.4 2.4" class="hollow"/>
        }.into_any(),
        "stale" => view! {
            <path d="M4 1.8h8M4 14.2h8M5 1.8c0 4.4 6 3.8 6 12.4M11 1.8c0 4.4-6 3.8-6 12.4" class="hollow"/>
        }.into_any(),
        "isolated" => view! {
            <path d="M2.6 10.6a7.6 7.6 0 0 1 10.8 0M5.3 13.2a3.8 3.8 0 0 1 5.4 0M2.2 2.2l11.6 11.6" class="hollow"/>
        }.into_any(),
        "recovery" | "reconciled" => view! {
            <path d="M3 7.2a5 5 0 0 1 8.7-2.6M13 8.8a5 5 0 0 1-8.7 2.6" class="hollow"/>
            <path d="M13.2 1.6v4h-4zM2.8 14.4v-4h4z"/>
        }.into_any(),
        "history_gap" => view! {
            <path d="M3 7.2a5 5 0 0 1 8.7-2.6M13 8.8a5 5 0 0 1-8.7 2.6" class="hollow dashed"/>
            <path d="M8 5.2v3.2M8 10.6v.2" class="hollow"/>
        }.into_any(),
        "lighting" | "light" => view! {
            <path d="M8 1.6a4.4 4.4 0 0 0-2.6 8c.5.4.8 1 .8 1.6h3.6c0-.6.3-1.2.8-1.6a4.4 4.4 0 0 0-2.6-8Z"/>
            <path d="M6.2 13h3.6M6.8 14.6h2.4" class="hollow"/>
        }.into_any(),
        "rain" => view! {
            <path d="M4.2 8.6a3 3 0 0 1 .5-5.9 4 4 0 0 1 7.5 1.1 2.4 2.4 0 0 1-.4 4.8Z"/>
            <path d="M5 11l-.8 2.6M8 11l-.8 2.6M11 11l-.8 2.6" class="hollow"/>
        }.into_any(),
        "rain_warning" => view! {
            <path d="M4.2 8.6a3 3 0 0 1 .5-5.9 4 4 0 0 1 7.5 1.1 2.4 2.4 0 0 1-.4 4.8Z" class="hollow"/>
            <path d="M8 4v2.4M8 7.6v.2M5 11l-.8 2.6M11 11l-.8 2.6" class="hollow"/>
        }.into_any(),
        "light_warning" => view! {
            <path d="M8 1.6a4.4 4.4 0 0 0-2.6 8c.5.4.8 1 .8 1.6h3.6c0-.6.3-1.2.8-1.6a4.4 4.4 0 0 0-2.6-8Z" class="hollow"/>
            <path d="M8 4.2v3.4M8 9.2v.2M6.2 13h3.6" class="hollow"/>
        }.into_any(),
        _ => view! { <path d="M8 2.5 13.5 8 8 13.5 2.5 8Z"/> }.into_any(),
    };
    view! { <svg class="icon" viewBox="0 0 16 16" aria-hidden="true">{body}</svg> }.into_any()
}

/// The facts of one event, for tooltips and the list.
pub fn facts(item: &Item, zone: Zone) -> Vec<String> {
    let mut out = vec![match item.uncertainty_ms.filter(|ms| *ms >= 5000) {
        Some(ms) => format!("{} (± {})", zone.full(item.t), span_label(ms)),
        None => zone.full(item.t),
    }];
    let size: Vec<_> = item
        .duration_ms
        .map(|ms| msg!("long", span_label(ms)))
        .into_iter()
        .chain(item.amount())
        .collect();
    if !size.is_empty() {
        out.push(size.join(" · "));
    }
    out.extend(item.away_ms.map(|ms| {
        let key = if item.kind == "node_slept" {
            "asleep_for"
        } else {
            "offline_for"
        };
        crate::i18n::message(key, &[&span_label(ms)])
    }));
    out.push(format!(
        "{} · {}",
        item.origin_text(),
        item.verification_text()
    ));
    out.extend(item.detail.as_deref().map(|x| known(x).to_owned()));
    out.extend(
        item.details_text
            .as_ref()
            .filter(|d| !d.is_empty())
            .map(|d| d.iter().map(|s| detail(s)).collect::<Vec<_>>().join(", ")),
    );
    out.extend(item.note.clone());
    out
}

#[component]
pub fn EventBar(ctx: Ctx) -> impl IntoView {
    let count = move |id: &'static str| {
        ctx.items.with(|all| {
            all.iter()
                .filter(|i| i.category == id && !i.dismissed())
                .count()
        })
    };
    let dismissed = move || {
        ctx.items
            .with(|all| all.iter().filter(|i| i.dismissed()).count())
    };
    view! {
        <div class="event-bar" role="group" aria-label=tr("filters")>
            {GROUPS.map(|(group, name, mark, members)| {
                // true, false, or mixed when only some of its categories show.
                let state = move || {
                    let off = ctx.hidden.with(|h| members.iter().filter(|m| h.contains(**m)).count());
                    match off { 0 => "true", n if n == members.len() => "false", _ => "mixed" }
                };
                let total = move || members.iter().map(|m| count(m)).sum::<usize>();
                // A group of one is its category's chip. A larger one is the
                // heading of its frame, with a tick box for all, some or none.
                let class = if members.len() == 1 { format!("chip {}", members[0]) } else { format!("chip group {group}") };
                let parts = (members.len() > 1).then(|| members.iter().map(|&id| {
                    let name = CATEGORIES.iter().find(|(c, _)| *c == id).map_or(id, |(_, n)| n);
                    view! {
                        <button class=format!("chip sub {id}") title=msg!("toggle",tr(name))
                            aria-pressed=move || (!ctx.hidden.with(|h| h.contains(id))).to_string()
                            on:click=move |_| ctx.toggle(id)>
                            {icon(id)}{tr(name)}" "<small>{move || count(id)}</small>
                        </button>
                    }
                }).collect_view());
                view! {
                    <span class=format!("chip-group {group}") role="group" aria-label=tr(name)>
                        <button class=class title=msg!("toggle",tr(name)) aria-pressed=state
                            on:click=move |_| ctx.toggle_all(members)>
                            {if members.len() == 1 { icon(mark).into_any() } else { view! { <i class="tick" aria-hidden="true"></i> }.into_any() }}
                            {tr(name)}" "<small>{total}</small>
                        </button>
                        {parts}
                    </span>
                }
            }).collect_view()}
            <Show when=move || { dismissed() > 0 }>
                <button class="chip" aria-pressed=move || (!ctx.hidden.with(|h| h.contains("dismissed"))).to_string()
                    on:click=move |_| ctx.toggle("dismissed")>{tr("dismissed")}" "<small>{dismissed}</small></button>
            </Show>
            <button class="primary add" disabled=move || !ctx.can_write()
                title=move || if ctx.can_write() { tr("record_tip") } else { tr("update") }
                on:click=move |_| ctx.open_new(None)>{tr("add")}</button>
        </div>
    }
}

/// What the form is about: a new event at a time, or an existing one.
#[derive(Clone, PartialEq)]
pub struct Form {
    pub item: Option<Item>,
    pub t: i64,
    /// Kept for retries, so one entry never becomes two events.
    pub id: String,
}

#[component]
pub fn EventForm(form: Form, ctx: Ctx) -> impl IntoView {
    let dialog = NodeRef::<html::Dialog>::new();
    Effect::new(move |_| {
        if let Some(node) = dialog.get() {
            let _ = node.show_modal();
        }
    });
    let zone = ctx.zone.get_untracked();
    let item = form.item.clone();
    let suspected = item
        .as_ref()
        .is_some_and(|i| i.kind == "suspected_watering");
    let heading = match &item {
        None => tr("add"),
        Some(_) if suspected => tr("classify_title"),
        Some(_) => tr("edit_event"),
    };
    let shown = zone.format(form.t, "%Y-%m-%dT%H:%M:%S");
    let kind = RwSignal::new(
        item.as_ref()
            .filter(|_| !suspected)
            .map_or("external_watering".to_owned(), |i| i.kind.clone()),
    );
    let start = RwSignal::new(shown.clone());
    let precision = RwSignal::new(
        item.as_ref()
            .and_then(|i| i.uncertainty_ms)
            .map_or(0, |ms| ms / 1000),
    );
    let was_precise = precision.get_untracked();
    let duration = RwSignal::new(
        item.as_ref()
            .and_then(|i| i.duration_ms)
            .map_or(String::new(), |ms| {
                decimal((ms as f64 / 60_000.).to_string())
            }),
    );
    let volume = RwSignal::new(
        item.as_ref()
            .and_then(|i| i.volume_ml)
            .map_or(String::new(), |v| decimal(v.to_string())),
    );
    let note = RwSignal::new(
        item.as_ref()
            .and_then(|i| i.note.clone())
            .unwrap_or_default(),
    );
    let sensor = RwSignal::new(
        item.as_ref()
            .and_then(|i| Some((i.sensor_id.clone()?, i.point.clone()?))),
    );
    let types: Vec<EventType> = ctx.types.get_untracked();
    let types = StoredValue::new(types);
    let chosen = Memo::new(move |_| {
        let id = kind.get();
        types.with_value(|all| all.iter().find(|t| t.id == id).cloned())
    });
    // Entered details by field, kept while switching between types.
    let details = RwSignal::new(
        item.as_ref()
            .and_then(|i| i.details.as_ref()?.as_object())
            .into_iter()
            .flatten()
            .map(|(k, v)| {
                (
                    k.clone(),
                    v.as_str()
                        .map_or_else(|| decimal(v.to_string()), Into::into),
                )
            })
            .collect::<BTreeMap<String, String>>(),
    );
    let sensors = ctx.sensors();
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let sure = RwSignal::new(false);
    let editable = item.as_ref().is_some_and(|i| i.editable);

    let body = {
        let form = form.clone();
        move || -> Result<Value, String> {
            // An untouched time keeps its milliseconds, and its side of a
            // daylight saving change.
            let at = if start.get_untracked() == shown {
                form.t
            } else {
                let wall = parse_wall(&start.get_untracked()).ok_or(tr("enter_time"))?;
                wall_to_utc(wall, |t| zone.offset(t))
            };
            if at > now() + 60_000 {
                return Err(tr("future").into());
            }
            let number = |text: String, name: &str| match text.trim().replace(',', ".") {
                t if t.is_empty() => Ok(None),
                t => match t.parse::<f64>() {
                    Ok(v) if v.is_finite() && v > 0. => Ok(Some(v)),
                    _ => Err(tr(if name == "amount" {
                        "amount_error"
                    } else {
                        "duration_error"
                    })
                    .to_owned()),
                },
            };
            let minutes = number(duration.get_untracked(), "duration")?;
            let end = minutes.map(|m| at + (m * 60_000.).round().max(1.) as i64);
            if end.is_some_and(|end| end > now() + 60_000) {
                return Err(tr("future_end").into());
            }
            let kind = kind.get_untracked();
            let Some(chosen) = chosen.get_untracked() else {
                return Err(tr("choose_type").into());
            };
            let ml = if chosen.volume {
                number(volume.get_untracked(), "amount")?
            } else {
                None
            };
            let text = note.get_untracked().trim().to_owned();
            if chosen.needs_note && text.is_empty() {
                return Err(tr("write_note").into());
            }
            let mut given = serde_json::Map::new();
            details.with_untracked(|all| {
                for field in &chosen.fields {
                    let text = all.get(&field.id).map_or("", String::as_str);
                    if let Some(value) = field.value(text)? {
                        given.insert(field.id.clone(), value);
                    }
                }
                Ok::<_, String>(())
            })?;
            let (sensor, point) = sensor.get_untracked().unzip();
            let mut body = json!({
                "type":kind, "start":crate::model::rfc3339(at), "end":end.map(crate::model::rfc3339),
                "uncertainty_seconds":precision.get_untracked(), "volume_ml":ml,
                "note":(!text.is_empty()).then_some(text), "sensor_id":sensor, "point":point,
                "details":(!given.is_empty()).then_some(given),
            });
            match &form.item {
                None if !form.id.is_empty() => body["id"] = form.id.clone().into(),
                None => {}
                Some(i) => {
                    body["revision"] = i.revision.into();
                    body["plant_id"] = i.plant_id.clone().into();
                }
            }
            Ok(body)
        }
    };
    let id = item.as_ref().map(|i| i.id.clone());
    let finish = move |result: Result<(), String>| {
        busy.set(false);
        match result {
            Ok(()) => ctx.form.set(None),
            Err(message) => problem.set(Some(message)),
        }
    };
    let save = {
        let id = id.clone();
        move |e: leptos::ev::SubmitEvent| {
            e.prevent_default();
            if busy.get_untracked() {
                return;
            }
            let body = match body() {
                Ok(body) => body,
                Err(message) => return problem.set(Some(message)),
            };
            busy.set(true);
            problem.set(None);
            let id = id.clone();
            spawn_local(async move { finish(ctx.write(id, Some(body)).await) });
        }
    };
    let remove = move |_| {
        if !sure.get_untracked() {
            return sure.set(true);
        }
        let (Some(id), Some(revision)) = (id.clone(), item.as_ref().and_then(|i| i.revision))
        else {
            return;
        };
        busy.set(true);
        let path = format!("{id}?revision={revision}");
        spawn_local(async move { finish(ctx.write(Some(path), None).await) });
    };
    let unlisted = (!PRECISION.iter().any(|(s, _)| *s == was_precise)).then(|| {
        let name = msg!("within", span_label(was_precise * 1000));
        (was_precise, name)
    });
    let precisions: Vec<(i64, String)> = PRECISION
        .iter()
        .map(|(s, name)| (*s, tr(name).to_owned()))
        .chain(unlisted)
        .collect();
    view! {
        <dialog class="panel event-form" node_ref=dialog aria-label=heading on:close=move |_| ctx.form.set(None)>
            <form on:submit=save>
                <h2>{heading}</h2>
                {suspected.then(|| view! { <p class="muted">{tr("classify_info")}</p> })}
                <label>{tr("type")}
                    <select name="type" on:change=move |e| kind.set(event_target_value(&e))>
                        {types.get_value().into_iter().filter(|t| t.recordable).map(|t| {
                            let selected = kind.with_untracked(|k| *k == t.id);
                            view! { <option value=t.id selected=selected>{known(&t.label).to_owned()}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <label>{msg!("time", zone_label(zone.offset(form.t)))}
                    <input name="start" type="datetime-local" step="1" required prop:value=start on:input=move |e| start.set(event_target_value(&e))/>
                </label>
                <label>{tr("accuracy")}
                    <select name="precision" on:change=move |e| precision.set(event_target_value(&e).parse().unwrap_or(0))>
                        {precisions.into_iter().map(|(s, name)| view! { <option value=s.to_string() selected=s == was_precise>{name}</option> }).collect_view()}
                    </select>
                </label>
                <label>{tr("duration")}
                    <input name="duration" inputmode="decimal" prop:value=duration on:input=move |e| duration.set(event_target_value(&e))/>
                </label>
                <Show when=move || chosen.with(|t| t.as_ref().is_some_and(|t| t.volume))>
                    <label>{tr("water")}
                        <input name="volume" inputmode="decimal" prop:value=volume on:input=move |e| volume.set(event_target_value(&e))/>
                    </label>
                </Show>
                <label>{tr("concerns")}
                    <select name="sensor" on:change={
                        let sensors = sensors.clone();
                        move |e| sensor.set(event_target_value(&e).parse::<usize>().ok().and_then(|i| sensors.get(i).cloned()))
                    }>
                        <option value="" selected=sensor.get_untracked().is_none()>{tr("whole")}</option>
                        {sensors.iter().enumerate().map(|(i, s)| view! {
                            <option value=i.to_string() selected=sensor.get_untracked().as_ref() == Some(s)>{format!("{} / {}", s.0, s.1)}</option>
                        }).collect_view()}
                    </select>
                </label>
                {move || chosen.get().into_iter().flat_map(|t| t.fields).map(|field| {
                    let id = field.id.clone();
                    let now = details.with_untracked(|d| d.get(&id).cloned()).unwrap_or_default();
                    let set = move |text: String| details.update(|d| { d.insert(id.clone(), text); });
                    let name = format!("details.{}", field.id);
                    let unit = if field.unit.is_empty() { String::new() } else { msg!("in_unit", field.unit) };
                    let input = if field.kind == "choice" {
                        view! {
                            <select name=name on:change=move |e| set(event_target_value(&e))>
                                <option value="">{tr("not_given")}</option>
                                {field.options.into_iter().map(|o| {
                                    let selected = o.id == now;
                                    view! { <option value=o.id selected=selected>{known(&o.label).to_owned()}</option> }
                                }).collect_view()}
                            </select>
                        }.into_any()
                    } else {
                        let mode = if field.kind == "number" { "decimal" } else { "text" };
                        view! { <input name=name inputmode=mode maxlength="200" value=now on:input=move |e| set(event_target_value(&e))/> }.into_any()
                    };
                    view! { <label>{msg!("optional",format!("{}{unit}",known(&field.label)))}{input}</label> }
                }).collect_view()}
                <label class="wide">{move || if chosen.with(|t| t.as_ref().is_some_and(|t| t.needs_note)) { tr("note") } else { tr("optional_note") }}
                    <textarea name="note" rows="3" maxlength="1000" prop:value=note on:input=move |e| note.set(event_target_value(&e))></textarea>
                </label>
                {move || problem.get().map(|text| view! { <p class="alert wide" role="alert">{text}</p> })}
                <div class="wide actions">
                    {editable.then(|| view! {
                        <button type="button" class="danger" disabled=busy on:click=remove>
                            {move || if sure.get() { tr("confirm") } else { tr("delete") }}
                        </button>
                    })}
                    <button type="button" on:click=move |_| ctx.form.set(None)>{tr("cancel")}</button>
                    <button type="submit" class="primary" disabled=busy>{move || if busy.get() { tr("saving") } else { tr("save") }}</button>
                </div>
            </form>
        </dialog>
    }
}

#[component]
pub fn EventList(ctx: Ctx) -> impl IntoView {
    let problem = RwSignal::new(None::<String>);
    let judge = move |item: Item, dismissed: bool| {
        problem.set(None);
        spawn_local(async move {
            let body = json!({"type":"suspected_watering", "start":item.start, "revision":item.revision, "dismissed":dismissed});
            if let Err(message) = ctx.write(Some(item.id), Some(body)).await {
                problem.set(Some(message));
            }
        });
    };
    let hidden = move || ctx.items.with(Vec::len) - ctx.shown.with(Vec::len);
    let notes = move || {
        let mut out = Vec::new();
        let zone = ctx.zone.get();
        ctx.series.with(|s| {
            let Some(s) = s else { return };
            if s.legacy {
                out.push(tr("no_events_api").to_owned());
            } else if let Some(t) = s.events.complete_from {
                out.push(msg!("events_since", zone.full(t)));
            }
        });
        ctx.timeline.with(|t| {
            let Some(t) = t else { return };
            if t.truncated {
                out.push(tr("truncated").into());
            }
            if t.watering_detector != "on" {
                out.push(tr("detector_off").into());
            }
        });
        out.join(" ")
    };
    view! {
        <section class="panel events" id="events" aria-label=tr("events")>
            <h2>{tr("events_range")}" "<small>{move || ctx.shown.with(Vec::len)}{move || (hidden() > 0).then(|| msg!("hidden", hidden()))}</small></h2>
            <p class="muted">{notes}</p>
            {move || ctx.timeline_error.get().map(|text| view! { <p class="alert" role="status">{tr("events_error")}" · "{text}</p> })}
            {move || problem.get().map(|text| view! { <p class="alert" role="alert">{text}</p> })}
            <ul>
                <For each=move || { let mut all = ctx.shown.get(); all.reverse(); all }
                    key=|i| (i.id.clone(), i.revision, i.t)
                    children=move |item| {
                        let id = StoredValue::new(item.id.clone());
                        let row = NodeRef::<html::Li>::new();
                        let picked = move || ctx.picked.with(|p| p.as_deref() == Some(&*id.get_value()));
                        Effect::new(move |_| {
                            if picked() && let Some(node) = row.get() {
                                let options = web_sys::ScrollIntoViewOptions::new();
                                options.set_block(web_sys::ScrollLogicalPosition::Nearest);
                                node.scroll_into_view_with_scroll_into_view_options(&options);
                            }
                        });
                        let simulated = item.source == "pump_ledger";
                        let detail = {
                            let item = item.clone();
                            move || {
                                let zone = ctx.zone.get();
                                let mut lines = facts(&item, zone).into_iter();
                                let time = lines.next();
                                view! {
                                    <span class="when">{time}</span>
                                    <span class="what">{lines.collect::<Vec<_>>().join(" · ")}</span>
                                }
                            }
                        };
                        let extra = item.evidence.as_ref().and_then(|e| {
                            let number = |k: &str| e[k].as_f64();
                            let mut text = msg!("rise",decimal(format!("{:.1}",number("moisture_before")?)),decimal(format!("{:.1}",number("moisture_after")?)),decimal(format!("{:.1}",number("threshold")?)));
                            if let Some(t) = number("temperature_change") {
                                text.push_str(&msg!("temp_change",decimal(format!("{t:+.1}"))));
                            }
                            if e["scale"].as_str().is_some_and(|s| s.starts_with("uncalibrated")) {
                                text.push_str(tr("uncal_note"));
                            }
                            Some(text)
                        }).or(item.time_note().map(Into::into));
                        let place = [item.sensor_id.clone(), item.plant_id.as_ref().map(|p| msg!("plant",p))]
                            .into_iter().flatten().collect::<Vec<_>>().join(" · ");
                        let (edit, yes, no, again) = (item.clone(), item.clone(), item.clone(), item.clone());
                        let open = item.reviewable && item.verification == "suspected";
                        let confirmed = item.reviewable && item.verification == "user_confirmed";
                        view! {
                            <li node_ref=row class=item.category.clone() class:dismissed=item.dismissed() class:picked=picked>
                                <button class="find" title=tr("locate") on:click=move |_| ctx.point_at(item.t, id.get_value())>{icon(item.icon())}</button>
                                <div>
                                    <b>{item.title()}</b>
                                    {move || (simulated && ctx.source().is_some_and(|s| s.0 == "simulator")).then(|| view! { " "<b class="badge simulator">{tr("simulated")}</b> })}
                                    {detail}
                                    {(!place.is_empty()).then(|| view! { <span class="muted">{place}</span> })}
                                    {extra.map(|text| view! { <span class="muted">{text}</span> })}
                                </div>
                                <div class="actions">
                                    {open.then(|| view! {
                                        <button class="primary" on:click=move |_| ctx.open_edit(yes.clone())>{tr("classify")}</button>
                                        <button on:click=move |_| judge(no.clone(), true)>{tr("dismiss")}</button>
                                    })}
                                    {(again.dismissed() || confirmed).then(|| view! {
                                        <button on:click=move |_| judge(again.clone(), false)>{tr("undo")}</button>
                                    })}
                                    {(edit.editable || confirmed).then(|| view! {
                                        <button on:click=move |_| ctx.open_edit(edit.clone())>{tr("edit")}</button>
                                    })}
                                </div>
                            </li>
                        }
                    }/>
            </ul>
            <Show when=move || ctx.shown.with(Vec::is_empty)><p class="muted">{tr("no_events")}</p></Show>
        </section>
    }
}

/// The episode a marker stands for: every event in it belongs to the same
/// restart, reconnection or sleep, and there is more than one.
fn episode_of(c: &Cluster) -> Option<i64> {
    let first = c.items.first()?.episode?;
    (c.items.len() > 1 && c.items.iter().all(|i| i.episode == Some(first))).then_some(first)
}

/// Markers, runtime bands and their tooltip, for one chart.
#[component]
pub fn Markers(kind: String, #[prop(optional)] point: Option<String>, ctx: Ctx) -> impl IntoView {
    let hint = RwSignal::new(None::<Cluster>);
    // The episode whose every event is listed, pinned by a click.
    let pinned = RwSignal::new(None::<i64>);
    let own = Memo::new(move |_| {
        ctx.shown.with(|all| {
            all.iter()
                .filter(|i| i.concerns_at(&kind, point.as_deref()))
                .cloned()
                .collect::<Vec<_>>()
        })
    });
    let clusters = Memo::new(move |_| {
        let Some(range) = ctx.range.get() else {
            return Vec::new();
        };
        // Markers are 18 px wide. Keep them from touching.
        let apart = 100. * 20. / ctx.plot_width.get().max(100.);
        own.with(|all| cluster(all, range, apart))
    });
    let bands = move || {
        let range = ctx.range.get()?;
        Some(own.with(|all| {
            all.iter()
                .flat_map(|i| {
                    let end = i.until.unwrap_or(i.t);
                    let vague = i
                        .uncertainty_ms
                        .filter(|ms| *ms >= 5000)
                        .and_then(|ms| band((i.t - ms, end + ms), range));
                    let run = i.until.and_then(|end| band((i.t, end), range));
                    [(run, "span"), (vague, "span vague")].map(|(b, class)| {
                        b.map(|(x, w)| view! {
                            <i class=format!("{class} {}", i.category) style:left=format!("{x}%") style:width=format!("{w}%")></i>
                        })
                    })
                })
                .collect_view()
        }))
    };
    view! {
        {bands}
        {move || clusters.get().into_iter().map(|c| {
            let first = c.items[0].clone();
            let count = c.items.len();
            let left = format!("{}%", c.left);
            let dismissed = c.items.iter().all(Item::dismissed);
            let episode = episode_of(&c);
            let label = match episode {
                Some(_) => format!("{}{}", summary(&c.items).0, msg!("more", count - 1)),
                None => format!("{}{}", first.title(), if count > 1 { msg!("more", count - 1) } else { String::new() }),
            };
            let cluster = c.clone();
            view! {
                <i class=format!("rule {}{}", c.category, if dismissed { " dismissed" } else { "" }) style:left=left.clone()></i>
                // The event list is the keyboard path to the same events.
                // One class string: an element updated in place loses `class:` switches
                // whose value did not change when the string is rewritten.
                <button class=format!("marker {}{}{}", c.category, if dismissed { " dismissed" } else { "" }, if episode.is_some() { " episode" } else { "" })
                    tabindex="-1" aria-label=label style:left=left
                    on:pointerdown=|e| e.stop_propagation() on:pointerup=|e| e.stop_propagation()
                    on:dblclick=|e| e.stop_propagation() on:pointermove=|e| e.stop_propagation()
                    on:pointerenter=move |_| { ctx.cursor.set(None); hint.set(Some(cluster.clone())) }
                    on:pointerleave=move |_| hint.set(None)
                    aria-expanded=move || episode.map(|e| (pinned.get() == Some(e)).to_string())
                    on:click=move |_| {
                        ctx.picked.set(Some(first.id.clone()));
                        if episode.is_some() {
                            pinned.update(|p| *p = if *p == episode { None } else { episode });
                        }
                    }>
                    {icon(if count == 1 { c.items[0].icon() } else { c.category })}
                    {(count > 1).then(|| view! { <small>{count}</small> })}
                </button>
            }
        }).collect_view()}
        {move || {
            // A pinned episode stays open; otherwise the one under the pointer.
            let open = pinned.get().and_then(|e| {
                clusters.with(|all| all.iter().find(|c| episode_of(c) == Some(e)).cloned())
            });
            let full = open.is_some();
            open.or_else(|| hint.get()).map(|c| {
                let zone = ctx.zone.get();
                if episode_of(&c).is_some() {
                    let (title, lines) = summary(&c.items);
                    return view! {
                        <div class="tooltip event-tip" class:flip={c.left > 55.} class:pinned=full style:left=format!("{}%", c.left)>
                            <strong>{title}</strong>
                            <span>{zone.full(c.items[0].t)}</span>
                            {lines.into_iter().map(|l| view! { <span>{l}</span> }).collect_view()}
                            {if full {
                                c.items.iter().map(|i| view! {
                                    <span class="member">{zone.full(i.t)}" · "{i.title()}{i.detail.as_deref().map(|d| format!(" · {}", known(d)))}</span>
                                }).collect_view().into_any()
                            } else {
                                view! { <span class="event">{tr("episode_open")}</span> }.into_any()
                            }}
                        </div>
                    }.into_any();
                }
                let more = c.items.len().saturating_sub(4);
                view! {
                    <div class="tooltip event-tip" class:flip={c.left > 55.} style:left=format!("{}%", c.left)>
                        {c.items.iter().take(4).map(|i| view! {
                            <strong>{i.title()}</strong>
                            {facts(i, zone).into_iter().map(|l| view! { <span>{l}</span> }).collect_view()}
                        }).collect_view()}
                        {(more > 0).then(|| view! { <span class="event">{msg!("more_list",more)}</span> })}
                    </div>
                }.into_any()
            })
        }}
    }
}
