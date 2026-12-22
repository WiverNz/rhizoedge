//! The activity log, in full and as the last few entries on other pages.
use crate::activity::*;
use crate::dashboard::Ctx;
use crate::hardware::{NodePage, Route, label};
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::plant::PlantPage;
use crate::plot::{parse_wall, wall_to_utc};
use leptos::prelude::*;

/// One table for the whole log and for the last few entries.
fn table(ctx: Ctx, entries: Vec<Entry>) -> impl IntoView {
    let rows = entries
        .into_iter()
        .map(|e| {
            let mut about = Vec::new();
            if let Some((id, name)) = e.plant() {
                about.push(view! { <a href=Route::Plant(id).href()>{name}</a> }.into_any());
            }
            if let Some((node, name)) = e.node() {
                about.push(view! { <a href=Route::Node(node.clone()).href()>{name}</a> }.into_any());
                if let Some((part, name)) = e.component() {
                    about.push(view! { <a href=Route::Component(node, part).href()>{name}</a> }.into_any());
                }
            }
            let result = e.result.as_deref().map(|r| {
                view! { <b class=format!("badge state {}", result_tone(r))>{coded("a_result", r)}</b> }
            });
            let source = e.source.as_deref().map(|s| view! { <small>{coded("h_src", s)}</small> });
            view! {
                <tr>
                    <td data-label=t("h_time")>{stamp(ctx, e.at.as_deref())}</td>
                    <td data-label=t("a_kind")><b class=format!("badge who {}", e.kind)>{coded("a_kind", &e.kind)}</b>{source}</td>
                    <td data-label=t("a_what")><span class="did">{e.what()}</span>
                        <details><summary>{t("a_technical")}</summary><pre>{e.technical()}</pre></details></td>
                    <td data-label=t("a_about")><span class="about-list">{about}</span></td>
                    <td data-label=t("h_result")>{result}{e.why().map(|w| view! { <small>{w}</small> })}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <table class="list log">
            <thead><tr><th>{t("h_time")}</th><th>{t("a_kind")}</th><th>{t("a_what")}</th><th>{t("a_about")}</th><th>{t("h_result")}</th></tr></thead>
            <tbody>{rows}</tbody>
        </table>
    }
}

/// The last entries about something, with a way to all of them.
#[component]
pub fn Recent(sieve: Sieve, ctx: Ctx) -> impl IntoView {
    let path = sieve.query(8, None, encode);
    let live = Live::<Log>::new(ctx, Signal::derive(move || path.clone()));
    let sieve = StoredValue::new(sieve);
    // Drawn again only for a new entry, so an opened one stays open.
    let entries = Memo::new(move |_| live.data.with(|l| l.as_ref().map(|l| l.entries.clone())));
    let rows = move || {
        let entries = entries.get()?;
        Some(if entries.is_empty() {
            view! { <p class="muted">{t("a_none")}</p> }.into_any()
        } else {
            table(ctx, entries).into_any()
        })
    };
    view! {
        <section class="panel block changes">
            <h2>{t("a_title")}" "<a class="details" href=Route::Activity.href() on:click=move |_| ctx.sieve.set(sieve.get_value())>{t("a_all")}</a></h2>
            {live.notice()}
            {rows}
        </section>
    }
}

const DAY: i64 = 86_400_000;

#[component]
pub fn ActivityLog(ctx: Ctx) -> impl IntoView {
    let sieve = ctx.sieve;
    // Where each opened page starts, so there is a way back.
    let pages = RwSignal::new(Vec::<String>::new());
    let path = Signal::derive(move || {
        pages.with(|p| sieve.with(|s| s.query(PAGE, p.last().map(String::as_str), encode)))
    });
    let live = Live::<Log>::new(ctx, path);
    let nodes = Live::<NodePage>::new(
        ctx,
        Signal::derive(|| "/hardware/nodes?sort=name&limit=200".into()),
    );
    let plants = Live::<PlantPage>::new(ctx, Signal::derive(|| "/plants?limit=500".into()));
    let edit = move |change: &dyn Fn(&mut Sieve)| {
        sieve.update(|s| change(s));
        pages.set(Vec::new());
    };
    let choose = move |set: fn(&mut Sieve, String)| {
        move |e: leptos::ev::Event| {
            let value = event_target_value(&e);
            edit(&|s| set(s, value.clone()));
        }
    };
    let option = |id: String, name: String, chosen: &str| {
        let on = id == chosen;
        view! { <option value=id selected=on>{name}</option> }
    };
    let words = move |all: &'static [&'static str], prefix: &'static str, chosen: String| {
        let rows = all
            .iter()
            .map(|c| option((*c).into(), coded(prefix, c), &chosen));
        view! { <option value="">{t("h_all")}</option>{rows.collect_view()} }
    };
    // Lists of names change only when a name does.
    let node_names = Memo::new(move |_| {
        nodes.data.with(|p| {
            p.as_ref().map_or(Vec::new(), |p| {
                p.nodes
                    .iter()
                    .map(|n| (n.node_id.clone(), n.title()))
                    .collect::<Vec<_>>()
            })
        })
    });
    let part_names = Memo::new(move |_| {
        let node = sieve.with(|s| s.node.clone());
        nodes.data.with(|p| {
            let node = p
                .as_ref()
                .and_then(|p| p.nodes.iter().find(|n| n.node_id == node));
            node.map_or(Vec::new(), |n| {
                n.components
                    .iter()
                    .map(|c| (c.id.clone(), c.title()))
                    .collect::<Vec<_>>()
            })
        })
    });
    let plant_names = Memo::new(move |_| {
        plants.data.with(|p| {
            p.as_ref().map_or(Vec::new(), |p| {
                p.plants
                    .iter()
                    .map(|p| (p.plant_id.clone(), p.title()))
                    .collect::<Vec<_>>()
            })
        })
    });
    let names = move |all: Vec<(String, String)>, chosen: String| {
        // One that is chosen but gone stays visible.
        let lost = (!chosen.is_empty() && !all.iter().any(|(id, _)| *id == chosen))
            .then(|| option(chosen.clone(), label(None, &chosen), &chosen));
        let rows = all
            .into_iter()
            .map(|(id, name)| option(id, name, &chosen))
            .collect_view();
        view! { <option value="">{t("h_all")}</option>{lost}{rows} }
    };
    let period = move |e: leptos::ev::Event| {
        let value = event_target_value(&e);
        let from = value
            .parse::<i64>()
            .ok()
            .map(|days| crate::browser::now() - days * DAY);
        edit(&|s| (s.period, s.from, s.to) = (value.clone(), from, None));
    };
    let wall = move |set: fn(&mut Sieve, Option<i64>)| {
        move |e: leptos::ev::Event| {
            let zone = ctx.zone.get_untracked();
            let at =
                parse_wall(&event_target_value(&e)).map(|w| wall_to_utc(w, |t| zone.offset(t)));
            edit(&|s| set(s, at));
        }
    };
    let local = move |at: Option<i64>| {
        at.map(|at| ctx.zone.get().format(at, "%Y-%m-%dT%H:%M"))
            .unwrap_or_default()
    };
    let entries = Memo::new(move |_| {
        live.data
            .with(|l| l.as_ref().map(|l| (l.entries.clone(), l.next.clone())))
    });
    let rows = move || {
        let (entries, next) = entries.get()?;
        let first = pages.with(Vec::is_empty);
        if entries.is_empty() && first {
            return Some(view! { <p class="panel block muted">{t("a_nothing")}</p> }.into_any());
        }
        let last = next.is_none();
        let older = move |_| {
            if let Some(next) = next.clone() {
                pages.update(|p| p.push(next));
                window().scroll_to_with_x_and_y(0., 0.);
            }
        };
        Some(view! {
            <div class="panel block">{table(ctx, entries)}</div>
            <p class="pager">
                <button disabled=first on:click=move |_| pages.update(|p| { p.pop(); })>{t("a_newer")}</button>
                <span class="muted">{move || msg!("a_page", pages.with(Vec::len) + 1)}</span>
                <button disabled=last on:click=older>{t("a_older")}</button>
            </p>
        }.into_any())
    };
    view! {
        <h2 class="page-title">{t("a_title")}</h2>
        <form class="filters" role="search" on:submit=|e| e.prevent_default()>
            <input type="search" aria-label=t("a_search") placeholder=t("a_search")
                prop:value=move || sieve.with(|s| s.text.clone()) on:input=choose(|s, v| s.text = v)/>
            <label>{t("a_kind")}" "<select id="log-kind" on:change=choose(|s, v| s.kind = v)>{move || words(&KINDS, "a_kind", sieve.with(|s| s.kind.clone()))}</select></label>
            <label>{t("a_operation")}" "<select id="log-operation" on:change=choose(|s, v| s.operation = v)>{move || words(&GROUPS, "a_group", sieve.with(|s| s.operation.clone()))}</select></label>
            <label>{t("h_result")}" "<select id="log-result" on:change=choose(|s, v| s.result = v)>{move || words(&RESULTS, "a_result", sieve.with(|s| s.result.clone()))}</select></label>
            <label>{t("node")}" "<select id="log-node" on:change=choose(|s, v| { s.node = v; s.component.clear(); })>
                {move || names(node_names.get(), sieve.with(|s| s.node.clone()))}</select></label>
            <Show when=move || sieve.with(|s| !s.node.is_empty())>
                <label>{t("h_component")}" "<select id="log-component" on:change=choose(|s, v| s.component = v)>
                    {move || names(part_names.get(), sieve.with(|s| s.component.clone()))}</select></label>
            </Show>
            <Show when=move || !plant_names.with(Vec::is_empty) || sieve.with(|s| !s.plant.is_empty())>
                <label>{t("a_plant")}" "<select id="log-plant" on:change=choose(|s, v| s.plant = v)>
                    {move || names(plant_names.get(), sieve.with(|s| s.plant.clone()))}</select></label>
            </Show>
            <label>{t("a_period")}" "<select id="log-period" on:change=period>
                {move || {
                    let chosen = sieve.with(|s| s.period.clone());
                    [("", "a_ever"), ("1", "range_24h"), ("7", "range_7d"), ("30", "range_30d"), ("custom", "custom")]
                        .map(|(id, name)| option(id.into(), t(name).into(), &chosen)).collect_view()
                }}
            </select></label>
            <Show when=move || sieve.with(|s| s.period == "custom")>
                <label>{t("from")}" "<input type="datetime-local" prop:value=move || local(sieve.with(|s| s.from)) on:change=wall(|s, at| s.from = at)/></label>
                <label>{t("to")}" "<input type="datetime-local" prop:value=move || local(sieve.with(|s| s.to)) on:change=wall(|s, at| s.to = at)/></label>
            </Show>
            <Show when=move || sieve.with(|s| *s != Sieve::default())>
                <button type="button" on:click=move |_| edit(&|s| *s = Sieve::default())>{t("a_reset")}</button>
            </Show>
        </form>
        {live.notice()}
        {rows}
    }
}
