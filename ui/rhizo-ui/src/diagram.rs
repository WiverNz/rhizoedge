//! Connection diagrams: every Node of the Hub, one Node, and its wires.
//!
//! The boxes are links in plain HTML with a fixed height, so their lines can be
//! drawn beside them without measuring anything.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::*;
use crate::i18n::{current, t};
use crate::manage::{Live, encode, stamp};
use crate::topology::*;
use leptos::{prelude::*, task::spawn_local};

/// A small drawing shows this many Components.
const FEW: usize = 6;

fn badge(tone: &str, text: String) -> impl IntoView + use<> {
    view! { <b class=format!("badge state {tone}")>{text}</b> }
}

fn node_card(node: &Topology, target: Route, compact: bool) -> impl IntoView + use<> {
    view! {
        <a class=format!("spot node {}", node.tone) href=target.href() title=format!("{}\n{}\n{}", node.title, node.node_id, node.board)>
            <strong>{node.title.clone()}</strong>
            {(node.named && !compact).then(|| view! { <small>{node.node_id.clone()}</small> })}
            <small>{node.board.clone()}</small>
            <span>{badge(node.tone, node.state.clone())}{node.faulted.then(|| badge("bad", t("h_state_faulted").into()))}</span>
        </a>
    }
}

fn part_card(node: &str, part: &Spot, compact: bool) -> impl IntoView + use<> {
    let id = if part.named {
        format!("{} · ", part.id)
    } else {
        String::new()
    };
    let href = Route::Component(node.into(), part.id.clone()).href();
    let more = (!compact).then(|| {
        view! {
            <small>{part.kinds.clone()}</small>
            <small>{id}{part.model.clone()}</small>
            <small>{part.bus.clone()}</small>
        }
    });
    view! {
        <a class=format!("spot {}", part.tone) href=href title=part.hint()>
            <strong>{part.title.clone()}</strong>
            {more}
            <span>{badge(part.tone, part.state.clone())}</span>
        </a>
    }
}

/// Curves from the middle of the Node to each box. The boxes are equally high,
/// so the middle of box `i` of `n` is a plain fraction.
fn lines(parts: &[Spot], rows: usize, left: bool) -> impl IntoView + use<> {
    let (near, far) = if left { (100, 0) } else { (0, 100) };
    let shift = (rows - parts.len()) as f64 / 2.;
    let paths = parts
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let y = (shift + i as f64 + 0.5) / rows as f64 * 100.;
            let d = format!("M{near},50 C50,50 50,{y:.2} {far},{y:.2}");
            view! { <path class=p.tone d=d vector-effect="non-scaling-stroke"/> }
        })
        .collect_view();
    view! { <svg class="lines" viewBox="0 0 100 100" preserveAspectRatio="none" aria-hidden="true">{paths}</svg> }
}

/// The Node in the middle and its Components around it, from what the Hub says.
pub fn picture(node: &Topology, compact: bool) -> AnyView {
    let target = if compact {
        Route::Diagram(node.node_id.clone())
    } else {
        Route::Node(node.node_id.clone())
    };
    let mut shown = node.clone();
    if compact {
        shown.parts.truncate(FEW);
    }
    let hidden = node.parts.len() - shown.parts.len();
    let (left, right) = shown.sides();
    let rows = left.len().max(right.len()).max(1);
    let side = |parts: &[Spot], name: &'static str| {
        let cards = parts
            .iter()
            .map(|p| view! { <li>{part_card(&node.node_id, p, compact)}</li> })
            .collect_view();
        view! { <ul class=name>{cards}</ul> }
    };
    let class = match (compact, left.is_empty()) {
        (true, true) => "topology compact one",
        (true, false) => "topology compact",
        (false, true) => "topology one",
        (false, false) => "topology",
    };
    view! {
        <div class=class style=format!("--rows:{rows}")>
            {node_card(node, target, compact)}
            {(!left.is_empty()).then(|| view! { {side(&left, "left")} <div class="join left">{lines(&left, rows, true)}</div> })}
            {(!right.is_empty()).then(|| view! { <div class="join right">{lines(&right, rows, false)}</div> {side(&right, "right")} })}
        </div>
        {node.parts.is_empty().then(|| view! { <p class="muted">{t("h_no_components")}</p> })}
        {(hidden > 0).then(|| view! { <p class="muted">{msg!("more", hidden)}</p> })}
    }
    .into_any()
}

fn legend() -> impl IntoView {
    let rows = [
        ("good", "h_part_working"),
        ("bad", "d_bad"),
        ("check", "h_part_not_verifiable"),
        ("late", "h_part_waiting"),
        ("sleeping", "h_state_sleeping"),
        ("unknown", "unknown"),
    ];
    let rows = rows
        .map(|(tone, text)| badge(tone, t(text).into()))
        .collect_view();
    view! { <p class="legend-states" aria-label=t("d_legend")>{rows}</p> }
}

/// The wires of each Component, part by part.
fn wires(node: &Topology, wiring: &Wiring) -> impl IntoView + use<> {
    let language = current();
    let part_box = |part: &str| {
        let (name, label) = wiring.name(part, language);
        view! { <div class="spot part"><strong>{name}</strong><small>{label}</small></div> }
    };
    let rows = |links: &[Link]| {
        links
            .iter()
            .map(|l| {
                view! {
                    <li class=link_tone(&l.kind)><code>{crate::measurements::bounded(&l.from)}</code><i></i><code>{crate::measurements::bounded(&l.to)}</code></li>
                }
            })
            .collect_view()
    };
    let drawn = node
        .parts
        .iter()
        .filter_map(|p| {
            let wired = wiring.of(p)?;
            let steps = wired
                .steps
                .iter()
                .map(|s| view! { <ul class="wires">{rows(&s.links)}</ul> {part_box(&s.part)} })
                .collect_view();
            let aside = (!wired.aside.is_empty()).then(|| {
                view! { <p class="muted">{t("d_aside")}</p><ul class="wires aside">{rows(&wired.aside)}</ul> }
            });
            let href = Route::Component(node.node_id.clone(), p.id.clone()).href();
            Some(view! {
                <details class="wired" open>
                    <summary><a href=href>{p.title.clone()}</a>" "{badge(p.tone, p.state.clone())}</summary>
                    <div class="chain">{part_box(&wiring.node)}{steps}</div>
                    {aside}
                </details>
            })
        })
        .collect_view();
    let missing: Vec<_> = node
        .parts
        .iter()
        .filter(|p| wiring.of(p).is_none())
        .map(|p| p.title.clone())
        .collect();
    view! {
        {drawn}
        {(!missing.is_empty()).then(|| view! { <p class="note">{msg!("d_not_drawn", missing.join(", "))}</p> })}
    }
}

/// The full diagram of one Node.
#[component]
fn Full(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/hardware/nodes/{id}");
    let live = Live::<NodeInfo>::new(ctx, Signal::derive(move || path.clone()));
    let node = Memo::new(move |_| live.data.with(|n| n.as_ref().map(Topology::new)));
    // `None` until it is known whether there is a drawing.
    let wiring = RwSignal::new(None::<Option<Wiring>>);
    let saved = RwSignal::new(None::<String>);
    spawn_local(async move {
        let found = local::<Wiring>(&format!("/wiring/nodes/{id}.json")).await;
        let found = found.and_then(|w| w.accept(&id));
        if let Some(w) = &found {
            let source = local::<Saved>(&format!("/wiring/{}.json", w.diagram)).await;
            let _ = saved.try_set(source.map(|s| s.updated_at));
        }
        let _ = wiring.try_set(Some(found));
    });
    let detail = move || {
        let node = node.get()?;
        let wiring = wiring.get()?;
        let Some(wiring) = wiring else {
            return Some(view! { <p class="note">{t("d_no_wiring")}</p> }.into_any());
        };
        if !wiring.fits(&node) {
            return Some(view! { <p class="note">{t("d_other_board")}</p> }.into_any());
        }
        let old = saved
            .get()
            .is_some_and(|at| at != wiring.diagram_updated_at);
        Some(view! {
            <p class="muted">{msg!("d_source", stamp(ctx, Some(&wiring.diagram_updated_at)))}</p>
            {old.then(|| view! { <p class="note">{t("d_old")}</p> })}
            {wires(&node, &wiring)}
            <p><a href=wiring.url() target="_blank" rel="noopener noreferrer">{t("d_open_bench")}</a>" "<small class="muted">{wiring.url()}</small></p>
        }.into_any())
    };
    view! {
        {live.notice()}
        <Show when=move || node.with(Option::is_some)>
            <section class="panel block diagram">
                <h2>{t("d_simple")}</h2>
                {move || node.with(|n| n.as_ref().map(|n| picture(n, false)))}
                {legend()}
            </section>
            <section class="panel block wiring"><h2>{t("d_wires")}</h2>{detail}</section>
        </Show>
    }
}

/// The page of one Node, with a way to the others.
#[component]
pub fn NodeDiagram(id: String, ctx: Ctx) -> impl IntoView {
    let nodes = RwSignal::new(Vec::<(String, String)>::new());
    spawn_local(async move {
        let page = get_path::<NodePage>("/hardware/nodes?sort=name&limit=200", 8000).await;
        if let Ok(page) = page {
            let all = page.nodes.iter().map(|n| (n.node_id.clone(), n.title()));
            let _ = nodes.try_set(all.collect());
        }
    });
    let here = StoredValue::new(id.clone());
    let title = move || {
        nodes.with(|all| {
            all.iter()
                .find(|(id, _)| *id == here.get_value())
                .map_or_else(|| here.get_value(), |(_, name)| name.clone())
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Diagrams.href()>{t("d_diagram")}</a>" / "</p>
        <h2 class="page-title">
            <a href=Route::Node(id.clone()).href()>{title}</a>
            <Show when=move || nodes.with(|n| n.len() > 1)>
                <label class="details">"Node "
                    <select id="diagram-node" on:change=move |e| {
                        let target = Route::Diagram(event_target_value(&e)).href();
                        let _ = window().location().set_hash(&target);
                    }>
                        {move || nodes.get().into_iter().map(|(id, name)| {
                            let chosen = id == here.get_value();
                            view! { <option value=id selected=chosen>{name}</option> }
                        }).collect_view()}
                    </select>
                </label>
            </Show>
        </h2>
        <Full id ctx/>
    }
}

/// The Hub, its Nodes and their Components. A single Node is shown in full.
#[component]
pub fn Overview(ctx: Ctx) -> impl IntoView {
    let filter = RwSignal::new(Filter::default());
    let path = Signal::derive(move || filter.with(|f| f.query(encode)));
    let live = Live::<NodePage>::new(ctx, path);
    let nodes = Memo::new(move |_| {
        live.data.with(|p| {
            p.as_ref()
                .map(|p| p.nodes.iter().map(Topology::new).collect::<Vec<_>>())
        })
    });
    let total = Memo::new(move |_| live.data.with(|p| p.as_ref().map_or(0, |p| p.total)));
    let single = Memo::new(move |_| {
        nodes.with(|n| match n.as_deref() {
            Some([one]) if total.get() == 1 => Some(one.node_id.clone()),
            _ => None,
        })
    });
    let hub = move || {
        ctx.hub.with(|h| {
            h.as_ref()
                .and_then(|h| h.name.as_deref())
                .map_or_else(|| "Hub".into(), crate::measurements::bounded)
        })
    };
    let tree = move || {
        let nodes = nodes.get()?;
        if nodes.is_empty() {
            return Some(view! { <p class="panel block muted">{t("h_no_nodes")}</p> }.into_any());
        }
        let rows = nodes
            .iter()
            .map(|n| {
                let parts = n
                    .parts
                    .iter()
                    .map(|p| {
                        let href = Route::Component(n.node_id.clone(), p.id.clone()).href();
                        view! {
                            <li><a class=format!("badge state {}", p.tone) href=href title=p.hint()>
                                {p.title.clone()}<span class="sr-only">" · "{p.state.clone()}</span>
                            </a></li>
                        }
                    })
                    .collect_view();
                view! {
                    <li>
                        {node_card(n, Route::Diagram(n.node_id.clone()), true)}
                        <ul class="leaves">{parts}</ul>
                    </li>
                }
            })
            .collect_view();
        Some(
            view! {
                <section class="panel block tree">
                    <a class="spot hub" href=Route::Hub.href()><strong>{hub}</strong><small>{t("h_hub")}</small></a>
                    <ul class="branches">{rows}</ul>
                    {legend()}
                </section>
            }
            .into_any(),
        )
    };
    let turn = move || {
        let n = total.get();
        (n > PAGE).then(|| {
            let offset = filter.with(|f| f.offset);
            view! {
                <p class="pager">
                    <button disabled={offset == 0} on:click=move |_| filter.update(|f| f.offset = f.offset.saturating_sub(PAGE))>{t("h_previous")}</button>
                    <span class="muted">{msg!("h_page", offset + 1, (offset + PAGE).min(n), n)}</span>
                    <button disabled={offset + PAGE >= n} on:click=move |_| filter.update(|f| f.offset += PAGE)>{t("h_next")}</button>
                </p>
            }
        })
    };
    view! {
        <h2 class="page-title">{t("d_diagram")}</h2>
        {live.notice()}
        {move || match single.get() {
            Some(id) => view! { <Full id ctx/> }.into_any(),
            None => view! { {tree} {turn} }.into_any(),
        }}
    }
}
