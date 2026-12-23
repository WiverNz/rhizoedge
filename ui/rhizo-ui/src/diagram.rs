//! Connection diagrams: every Node of the Hub, one Node, and its wires.
//!
//! The boxes of the simple diagram are links in plain HTML with a fixed height,
//! so their lines can be drawn beside them without measuring anything. Pictures
//! of parts come from Bench Wiring by way of the Hub. Without one the text says
//! the same.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::*;
use crate::i18n::{coded, current, t};
use crate::manage::{Live, encode, stamp};
use crate::measurements::bounded;
use crate::topology::*;
use leptos::{prelude::*, task::spawn_local};

/// A small drawing shows this many Components.
const FEW: usize = 6;
/// Bench Wiring counts as gone after this time without a look at the drawing.
const QUIET_MS: i64 = 5 * 60_000;

/// Asks once per page. A Hub without pictures answers with none.
pub fn load_pictures(ctx: Ctx) {
    spawn_local(async move {
        if let Ok(all) = get_path::<Pictures>("/hardware/pictures", 8000).await {
            let _ = ctx.pictures.try_set(all);
        }
    });
}

pub fn address(kind: &str, picture: &Picture) -> String {
    format!(
        "{HUB}/api/v1/hardware/pictures/{}?v={}",
        encode(kind),
        encode(&picture.version)
    )
}

/// The picture of a part, for an eye that knows the part and not its name.
fn photo(pictures: &Pictures, kind: Option<&str>) -> Option<impl IntoView + use<>> {
    let kind = kind?;
    let picture = pictures.get(kind)?;
    let source = address(kind, picture);
    let [_, _, w, h] = picture.view_box;
    let class = if w > 2.5 * h { "photo wide" } else { "photo" };
    Some(view! { <img class=class src=source alt="" loading="lazy"/> })
}

pub fn badge(tone: &str, text: String) -> impl IntoView + use<> {
    view! { <b class=format!("badge state {tone}")>{text}</b> }
}

fn node_card(
    node: &Topology,
    target: Route,
    compact: bool,
    pictures: &Pictures,
) -> impl IntoView + use<> {
    view! {
        <a class=format!("spot node {}", node.tone) href=target.href() title=format!("{}\n{}\n{}", node.title, node.node_id, node.board)>
            {photo(pictures, node.bench_type.as_deref())}
            <div>
                <strong>{node.title.clone()}</strong>
                {(node.named && !compact).then(|| view! { <small>{node.node_id.clone()}</small> })}
                <small>{node.board.clone()}</small>
                <span>{badge(node.tone, node.state.clone())}{node.faulted.then(|| badge("bad", t("h_state_faulted").into()))}</span>
            </div>
        </a>
    }
}

fn part_card(node: &str, part: &Spot, compact: bool, pictures: &Pictures) -> impl IntoView + use<> {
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
            {photo(pictures, part.bench_type.as_deref())}
            <div>
                <strong>{part.title.clone()}</strong>
                {more}
                <span>{badge(part.tone, part.state.clone())}</span>
            </div>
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
pub fn picture(node: &Topology, compact: bool, pictures: &Pictures) -> AnyView {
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
            .map(|p| view! { <li>{part_card(&node.node_id, p, compact, pictures)}</li> })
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
            {node_card(node, target, compact, pictures)}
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

/// The contacts of every connection, for whoever holds the wire.
fn contacts(drawing: &Drawing) -> impl IntoView + use<> {
    let language = current();
    let pairs = drawing
        .pairs()
        .into_iter()
        .map(|(from, to, wires)| {
            let rows = wires
                .iter()
                .map(|w| {
                    let color = w.color.as_ref().map(|c| format!("--wire:{c}"));
                    view! {
                        <li class=link_tone(&w.kind) style=color><code>{bounded(&w.from.name)}</code><i></i><code>{bounded(&w.to.name)}</code></li>
                    }
                })
                .collect_view();
            let (from, to) = (drawing.name(from, language).0, drawing.name(to, language).0);
            view! { <div class="pair"><h3>{from}" - "{to}</h3><ul class="wires">{rows}</ul></div> }
        })
        .collect_view();
    view! { <details class="contacts" open><summary>{t("d_contacts")}</summary><div>{pairs}</div></details> }
}

/// A drawing together with what a Node says about it.
#[derive(Clone, PartialEq)]
pub struct Sheet {
    node: Topology,
    drawing: Drawing,
    differences: Vec<Difference>,
}
impl Sheet {
    /// A drawing of no Node in particular.
    pub fn example(drawing: &Drawing) -> Self {
        Self {
            node: Topology::of_drawing(drawing),
            drawing: drawing.clone(),
            differences: Vec::new(),
        }
    }
}

/// The parts of the drawing at their places.
fn scene(sheet: &Sheet, scene: &Scene, pictures: &Pictures) -> impl IntoView + use<> {
    let node = &sheet.node;
    // Drawn last, so that no wire hides a name.
    let mut captions = Vec::new();
    let parts = scene
        .parts
        .iter()
        .map(|p| {
            let ([x, y], [w, h]) = (p.at, p.size);
            let image = match pictures.get(&p.kind) {
                Some(found) => {
                    let turn = p
                        .turned
                        .then(|| format!("rotate(180 {} {})", x + w / 2., y + h / 2.));
                    view! { <image href=address(&p.kind, found) x=x y=y width=w height=h transform=turn/> }.into_any()
                }
                None => view! { <rect class="blank" x=x y=y width=w height=h rx="8"/> }.into_any(),
            };
            let hint = match &p.component {
                Some(c) => c.hint(),
                None => [p.name.as_str(), &p.label, &p.state].join("\n"),
            };
            let href = match &p.component {
                Some(c) => Some(Route::Component(node.node_id.clone(), c.id.clone()).href()),
                None => (p.board && !node.node_id.is_empty())
                    .then(|| Route::Node(node.node_id.clone()).href()),
            };
            let class = format!("placed {}{}", p.tone, if p.doubtful { " doubtful" } else { "" });
            let middle = x + w / 2.;
            captions.push(view! {
                <g class=format!("caption {}", p.tone)>
                    <text x=middle y=y - 52. class="name">{p.title.clone()}</text>
                    <text x=middle y=y - 22. class="state">{p.state.clone()}</text>
                </g>
            });
            let body = view! {
                <g class=class>
                    <title>{hint}</title>
                    <rect class="frame-line" x=x - 8. y=y - 8. width=w + 16. height=h + 16. rx="12"/>
                    {image}
                </g>
            };
            match href {
                // `view!` alone would make an HTML link, which draws nothing here.
                Some(href) => leptos::svg::a().attr("href", href).child(body).into_any(),
                None => body.into_any(),
            }
        })
        .collect_view();
    let lines = scene
        .lines
        .iter()
        .map(|l| {
            let color = l.color.as_ref().map(|c| format!("--wire:{c}"));
            view! {
                <g class=format!("wire {}", l.tone) style=color>
                    <title>{l.hint.clone()}</title>
                    <path class="edge" d=l.path.clone()/><path d=l.path.clone()/>
                </g>
            }
        })
        .collect_view();
    view! { {parts}{lines}{captions} }
}

/// One step of the buttons or of the wheel.
const STEP: f64 = 1.25;
/// The largest size, as a multiple of the width of the frame.
const LARGEST: f64 = 10.;
/// Below this width the names cannot be read.
const READABLE: f64 = 860.;
/// Movement before a press counts as dragging and no longer as a click.
const DRAG: i32 = 4;

/// How a drawing is looked at. Lives longer than the drawing, so a new state of
/// a Component neither moves it nor leaves the full screen.
#[derive(Clone, Copy)]
pub struct Look {
    frame: NodeRef<leptos::html::Div>,
    canvas: NodeRef<leptos::html::Div>,
    image: NodeRef<leptos::svg::Svg>,
    /// Width of the drawing in widths of the frame.
    zoom: RwSignal<f64>,
    full: RwSignal<bool>,
    /// Whether it still follows the size of the frame.
    follows: StoredValue<bool>,
    /// The pointer and the scroll position at a press, and whether it moved.
    held: StoredValue<Option<Held>>,
}
type Held = (i32, i32, i32, i32, bool);
impl Look {
    pub fn new() -> Self {
        Self {
            frame: NodeRef::new(),
            canvas: NodeRef::new(),
            image: NodeRef::new(),
            zoom: RwSignal::new(1.),
            full: RwSignal::new(false),
            follows: StoredValue::new(true),
            held: StoredValue::new(None),
        }
    }

    /// The size at which everything can be seen.
    fn whole(self) -> Option<f64> {
        let canvas = self.canvas.try_get_untracked()??;
        let image = self.image.try_get_untracked()??.get_bounding_client_rect();
        let (w, h) = (
            f64::from(canvas.client_width()),
            f64::from(canvas.client_height()),
        );
        let most = if self.full.get_untracked() {
            h
        } else {
            window().inner_height().ok()?.as_f64()? * 0.78
        };
        (w > 0. && image.width() > 0.).then(|| (most * image.width() / image.height() / w).min(1.))
    }

    /// Sets the size and keeps this point of the window over the same place.
    fn resize(self, zoom: f64, at: Option<(f64, f64)>) {
        let (Some(canvas), Some(image)) = (
            self.canvas.try_get_untracked().flatten(),
            self.image.try_get_untracked().flatten(),
        ) else {
            return;
        };
        let least = self.whole().unwrap_or(1.).min(0.5);
        let zoom = zoom.clamp(least, LARGEST);
        let frame = canvas.get_bounding_client_rect();
        let (x, y) = at.unwrap_or((
            frame.left() + frame.width() / 2.,
            frame.top() + frame.height() / 2.,
        ));
        let old = image.get_bounding_client_rect();
        let share = (
            (x - old.left()) / old.width(),
            (y - old.top()) / old.height(),
        );
        let _ = image.set_attribute("style", &format!("width:{:.2}%", zoom * 100.));
        self.zoom.set(zoom);
        let new = image.get_bounding_client_rect();
        let by =
            |now: f64, share: f64, size: f64, wanted: f64| (now + share * size - wanted) as i32;
        canvas.set_scroll_left(canvas.scroll_left() + by(new.left(), share.0, new.width(), x));
        canvas.set_scroll_top(canvas.scroll_top() + by(new.top(), share.1, new.height(), y));
    }

    fn fit(self) {
        if let Some(whole) = self.whole() {
            self.follows.set_value(true);
            self.resize(whole, None);
        }
    }

    /// As it opens: everything, unless the names would be too small to read.
    pub fn refit(self) {
        request_animation_frame(move || {
            let wide = self.canvas.try_get_untracked().flatten();
            let wide = wide.map_or(READABLE, |c| f64::from(c.client_width()).max(1.));
            if let Some(whole) = self.whole() {
                let _ = self.follows.try_set_value(true);
                self.resize(whole.max((READABLE / wide).min(2.5)), None);
            }
        });
    }

    fn step(self, factor: f64, at: Option<(f64, f64)>) {
        self.follows.set_value(false);
        self.resize(self.zoom.get_untracked() * factor, at);
    }

    fn set_full(self, on: bool) {
        if self.full.get_untracked() == on {
            return;
        }
        self.full.set(on);
        // The whole screen where the browser allows it, else the whole window.
        if on {
            if let Some(frame) = self.frame.get_untracked() {
                let _ = frame.request_fullscreen();
                let _ = frame.focus();
            }
        } else if document().fullscreen_element().is_some() {
            document().exit_fullscreen();
        }
        self.refit();
    }
}

/// A drawing that can be moved, made larger and shown on the whole screen.
#[component]
pub fn Viewer(sheet: Memo<Option<Sheet>>, look: Look, ctx: Ctx) -> impl IntoView {
    let placed = Memo::new(move |_| {
        let sheet = sheet.get()?;
        let scene = ctx.pictures.with(|pictures| {
            Scene::new(
                &sheet.drawing,
                &sheet.node,
                &sheet.differences,
                pictures,
                current(),
            )
        });
        Some((sheet, scene))
    });
    let size = Memo::new(move |_| placed.with(|p| p.as_ref().map_or([1., 1.], |p| p.1.size)));
    Effect::new(move |_| {
        // Another drawing, or pictures that just arrived, have another shape.
        size.track();
        if look.follows.get_value() {
            look.refit();
        }
    });
    let resized = window_event_listener(leptos::ev::resize, move |_| {
        if look.follows.try_get_value() == Some(true) {
            look.refit();
        }
    });
    // Leaving the full screen with the browser's own key ends it here too.
    let left = window_event_listener(
        leptos::ev::Custom::<leptos::ev::Event>::new("fullscreenchange"),
        move |_| {
            if document().fullscreen_element().is_none()
                && look.full.try_get_untracked() == Some(true)
            {
                look.set_full(false);
            }
        },
    );
    on_cleanup(move || {
        resized.remove();
        left.remove();
        if document().fullscreen_element().is_some() {
            document().exit_fullscreen();
        }
    });
    let wheel = move |e: leptos::ev::WheelEvent| {
        let factor = if e.delta_y() < 0. { STEP } else { 1. / STEP };
        let zoom = look.zoom.get_untracked();
        let least = look.whole().unwrap_or(1.);
        // At either end the page scrolls on, so nobody gets stuck here.
        if e.delta_y() == 0.
            || !look.full.get_untracked()
                && (factor < 1. && zoom <= least * 1.001 || factor > 1. && zoom >= LARGEST)
        {
            return;
        }
        e.prevent_default();
        let zoom = (zoom * factor).max(least);
        look.follows.set_value(false);
        look.resize(
            zoom,
            Some((f64::from(e.client_x()), f64::from(e.client_y()))),
        );
    };
    // A finger scrolls the frame by itself.
    let down = move |e: leptos::ev::PointerEvent| {
        if let Some(c) = look
            .canvas
            .get_untracked()
            .filter(|_| e.button() == 0 && e.pointer_type() == "mouse")
        {
            look.held.set_value(Some((
                e.client_x(),
                e.client_y(),
                c.scroll_left(),
                c.scroll_top(),
                false,
            )));
        }
    };
    let moved = move |e: leptos::ev::PointerEvent| {
        let Some((x, y, left, top, dragging)) = look.held.get_value() else {
            return;
        };
        if e.buttons() & 1 == 0 {
            return look.held.set_value(None);
        }
        let (dx, dy) = (e.client_x() - x, e.client_y() - y);
        if !dragging && dx.abs() < DRAG && dy.abs() < DRAG {
            return;
        }
        if let Some(c) = look.canvas.get_untracked() {
            if !dragging {
                let _ = c.set_pointer_capture(e.pointer_id());
                look.held.set_value(Some((x, y, left, top, true)));
            }
            c.set_scroll_left(left - dx);
            c.set_scroll_top(top - dy);
        }
    };
    // The end of a drag over a part must not open that part.
    let click = move |e: leptos::ev::MouseEvent| {
        if look.held.get_value().is_some_and(|h| h.4) {
            e.prevent_default();
            e.stop_propagation();
        }
        look.held.set_value(None);
    };
    let key = move |e: leptos::ev::KeyboardEvent| {
        if e.ctrl_key() || e.alt_key() || e.meta_key() {
            return;
        }
        match e.key().as_str() {
            "+" | "=" => look.step(STEP, None),
            "-" | "_" => look.step(1. / STEP, None),
            "0" => look.fit(),
            "f" | "F" => look.set_full(!look.full.get_untracked()),
            "Escape" if look.full.get_untracked() => look.set_full(false),
            _ => return,
        }
        e.prevent_default();
    };
    view! {
        <div class="viewer" class:full=look.full node_ref=look.frame tabindex="-1" on:keydown=key>
            <p class="zoom">
                <button aria-label=t("d_smaller") title=t("d_smaller") on:click=move |_| look.step(1. / STEP, None)>"−"</button>
                <output>{move || format!("{:.0}%", look.zoom.get() * 100.)}</output>
                <button aria-label=t("d_larger") title=t("d_larger") on:click=move |_| look.step(STEP, None)>"+"</button>
                <button class="fit" on:click=move |_| look.fit()>{t("d_fit")}</button>
                <button class="screen" aria-pressed=move || look.full.get().to_string() on:click=move |_| look.set_full(!look.full.get_untracked())>
                    {move || t(if look.full.get() { "d_leave_full" } else { "d_full" })}
                </button>
                <span class="muted">{t("d_zoom")}</span>
            </p>
            <div class="canvas" tabindex="0" role="group" aria-label=t("d_wires") node_ref=look.canvas
                on:wheel=wheel on:pointerdown=down on:pointermove=moved on:click:capture=click on:dragstart=|e| e.prevent_default()>
                <svg node_ref=look.image viewBox=move || size.with(|[w, h]| format!("0 0 {w:.0} {h:.0}"))>
                    {move || placed.with(|p| p.as_ref().map(|(sheet, s)| scene(sheet, s, &ctx.pictures.get())))}
                </svg>
            </div>
        </div>
    }
}

/// What is drawn, what the Node is set up for, and what it could check.
fn comparison(node: &Topology, wiring: Option<&Wiring>) -> impl IntoView + use<> {
    let has_drawing = wiring.is_some();
    let rows = compare(node, wiring, current())
        .into_iter()
        .map(|r| {
            let title = match r.component {
                Some(id) => {
                    let href = Route::Component(node.node_id.clone(), id).href();
                    view! { <a href=href>{r.title}</a> }.into_any()
                }
                None => r.title.into_any(),
            };
            let drawn = match r.drawn {
                Some(name) => name,
                None if has_drawing => t("d_not_in_drawing").into(),
                None => "-".into(),
            };
            let seen = r.seen.map_or_else(
                || view! { <span class="muted">{t("d_node_silent")}</span> }.into_any(),
                |(tone, state, how)| view! { {badge(tone, state)}" "<small>{how}</small> }.into_any(),
            );
            let note = r.difference.as_deref().map(|c| coded("d_diff", c));
            let class = if note.is_some() { "differs" } else { "" };
            view! {
                <tr class=class>
                    <td data-label=t("h_component")>{title}</td>
                    <td data-label=t("d_c_drawn")>{drawn}</td>
                    <td data-label=t("d_c_configured")>{t(if r.configured { "yes" } else { "no" })}</td>
                    <td data-label=t("d_c_seen")>{seen}</td>
                    <td data-label=t("d_c_difference")>{note.unwrap_or_else(|| "-".into())}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <table class="list compare">
            <thead><tr><th>{t("h_component")}</th><th>{t("d_c_drawn")}</th><th>{t("d_c_configured")}</th><th>{t("d_c_seen")}</th><th>{t("d_c_difference")}</th></tr></thead>
            <tbody>{rows}</tbody>
        </table>
    }
}

/// The full diagram of one Node.
#[component]
fn Full(id: String, ctx: Ctx) -> impl IntoView {
    load_pictures(ctx);
    let path = format!("/hardware/nodes/{id}");
    let live = Live::<NodeInfo>::new(ctx, Signal::derive(move || path.clone()));
    let node = Memo::new(move |_| live.data.with(|n| n.as_ref().map(Topology::new)));
    // Without the time of the last look, which would draw everything again.
    let wiring = Memo::new(move |_| {
        live.data.with(|n| {
            let mut wiring = n.as_ref()?.wiring.clone()?;
            wiring.checked_at = None;
            Some(wiring)
        })
    });
    let look = move || {
        live.data.with(|n| {
            let node = n.as_ref()?;
            let wiring = node.wiring.as_ref()?;
            let ms = |time: &Option<String>| time.as_deref().and_then(crate::model::millis);
            let quiet = ms(&node.as_of)? - ms(&wiring.checked_at)? > QUIET_MS;
            let checked = stamp(ctx, wiring.checked_at.as_deref());
            Some(view! {
                <p class="muted">{msg!("d_source", stamp(ctx, Some(&wiring.drawing.drawn_at)))}" "{msg!("d_synced", stamp(ctx, wiring.synced_at.as_deref()), checked.clone())}</p>
                {quiet.then(|| view! { <p class="note">{msg!("d_quiet", checked)}</p> })}
                {wiring.problem.as_deref().map(|p| view! { <p class="note">{coded("d_problem", p)}</p> })}
            })
        })
    };
    let look_at = Look::new();
    let sheet = Memo::new(move |_| {
        let (node, wiring) = (node.get()?, wiring.get()?);
        wiring.drawing.fits(&node).then_some(Sheet {
            node,
            drawing: wiring.drawing,
            differences: wiring.differences,
        })
    });
    let drawn = Memo::new(move |_| sheet.with(|s| s.as_ref().map(|s| s.drawing.clone())));
    let detail = move || {
        let node = node.get()?;
        let Some(wiring) = wiring.get() else {
            return Some(view! { <p class="note">{t("d_no_wiring")}</p> }.into_any());
        };
        (!wiring.drawing.fits(&node))
            .then(|| view! { <p class="note">{t("d_other_board")}</p> }.into_any())
    };
    let below = move || {
        drawn.with(|d| {
            let drawing = d.as_ref()?;
            let url = drawing.url();
            Some(view! {
                {contacts(drawing)}
                <p><a href=url.clone() target="_blank" rel="noopener noreferrer">{t("d_open_bench")}</a>" "<small class="muted">{url}</small></p>
            })
        })
    };
    let table = move || {
        let node = node.get()?;
        Some(wiring.with(|w| comparison(&node, w.as_ref())))
    };
    view! {
        {live.notice()}
        <Show when=move || node.with(Option::is_some)>
            <section class="panel block diagram">
                <h2>{t("d_simple")}</h2>
                {move || node.with(|n| n.as_ref().map(|n| picture(n, false, &ctx.pictures.get())))}
                {legend()}
            </section>
            <section class="panel block wiring"><h2>{t("d_wires")}</h2>{look}{detail}
                <Show when=move || drawn.with(Option::is_some)><Viewer sheet look=look_at ctx/></Show>
                {below}
            </section>
            <section class="panel block"><h2>{t("d_compare")}</h2><p class="muted">{t("d_compare_note")}</p>{table}</section>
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
                <label class="details">{t("node")}" "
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
        <Full id=id.clone() ctx/>
        <crate::owner::Surroundings id ctx/>
    }
}

/// The Hub, its Nodes and their Components. A single Node is also shown in full.
#[component]
pub fn Overview(ctx: Ctx) -> impl IntoView {
    load_pictures(ctx);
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
                .map_or_else(|| t("hub").into(), bounded)
        })
    };
    let tree = move || {
        let nodes = nodes.get()?;
        let pictures = ctx.pictures.get();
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
                        {node_card(n, Route::Diagram(n.node_id.clone()), true, &pictures)}
                        <ul class="leaves">{parts}</ul>
                    </li>
                }
            })
            .collect_view();
        Some(
            view! {
                <section class="panel block tree">
                    <p class="flow" aria-hidden="true"><b>{t("hub")}</b><i>"→"</i><b>{t("h_nodes")}</b><i>"→"</i><b>{t("h_components")}</b></p>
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
            Some(id) => view! { {tree}<Full id ctx/> }.into_any(),
            None => view! { {tree} {turn} }.into_any(),
        }}
    }
}
