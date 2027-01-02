//! One interactive chart. The cursor and the selection are shared by all charts.
use crate::dashboard::Ctx;
use crate::events::Markers;
use crate::i18n::{known, t as tr};
use crate::model::*;
use crate::plot::*;
use leptos::{ev, html, prelude::*};
use wasm_bindgen::JsCast;

/// A shorter drag is a click.
const MIN_DRAG_PX: f64 = 6.;

fn percent(t: i64, (start, end): (i64, i64)) -> f64 {
    100. * (t - start) as f64 / (end - start) as f64
}

#[component]
pub fn Chart(key: Key, ctx: Ctx) -> impl IntoView {
    let area = NodeRef::<html::Div>::new();
    let kind = StoredValue::new(key.kind.clone());
    let pressed = StoredValue::new(None::<(i64, f64)>);
    let key = StoredValue::new(key);

    let stream = Memo::new(move |_| {
        ctx.series.with(|s| {
            let s = s.as_ref()?;
            let found = s
                .streams
                .iter()
                .find(|s| key.with_value(|k| k.matches(&s.kind, &s.point, s.sensor_id.as_deref())));
            Some(found.cloned().unwrap_or_default())
        })
    });
    let plotted = Memo::new(move |_| {
        let range = ctx.range.get()?;
        let (as_of, join) = ctx.series.with(|s| {
            s.as_ref()
                .and_then(|s| Some((millis(&s.as_of)?, s.join_ms())))
        })?;
        let axis = key.with_value(Key::axis);
        // Marker visibility is a display preference. Always check all events.
        let ready = ctx.timeline_ready();
        stream.with(|s| {
            ctx.items.with(|items| {
                plot(
                    s.as_ref()?,
                    range,
                    as_of,
                    join,
                    axis,
                    ready.then_some(items.as_slice()),
                )
            })
        })
    });
    // Reduced points stand for a whole bucket, raw ones for one interval.
    let reach = Memo::new(move |_| {
        ctx.series.with(|s| {
            s.as_ref()
                .map_or(0, |s| s.join_ms().max(s.bucket_seconds * 1000))
        })
    });
    let hovered = Memo::new(move |_| {
        let t = ctx.cursor.get()?;
        let (start, end) = ctx.range.get()?;
        let radius = (2.5 * (end - start) as f64 / ctx.plot_width.get().max(100.)) as i64;
        stream.with(|s| {
            plotted.with(|p| {
                p.as_ref()?
                    .hover(&s.as_ref()?.points, t, reach.get(), radius)
            })
        })
    });
    let sample = move |i: usize| stream.with(|s| s.as_ref()?.points.get(i).cloned());
    let locate = move |x: f64| -> Option<(i64, f64)> {
        let (start, end) = ctx.range.get_untracked()?;
        let rect = area.get_untracked()?.get_bounding_client_rect();
        let share = ((x - rect.left()) / rect.width()).clamp(0., 1.);
        Some((start + (share * (end - start) as f64) as i64, rect.width()))
    };
    let down = move |e: ev::PointerEvent| {
        if e.button() != 0 {
            return;
        }
        let x = f64::from(e.client_x());
        if let Some((t, _)) = locate(x) {
            pressed.set_value(Some((t, x)));
            ctx.selection.set(None);
            ctx.cursor.set(Some(t));
            if let Some(node) = area.get_untracked() {
                let _ = node.set_pointer_capture(e.pointer_id());
            }
        }
    };
    let moved = move |e: ev::PointerEvent| {
        let x = f64::from(e.client_x());
        let Some((t, _)) = locate(x) else { return };
        ctx.cursor.set(Some(t));
        if let Some((from, at)) = pressed.get_value()
            && ((x - at).abs() >= MIN_DRAG_PX || ctx.selection.get_untracked().is_some())
        {
            ctx.selection.set(Some((from, t)));
        }
    };
    let up = move |e: ev::PointerEvent| {
        let Some((from, at)) = pressed.get_value() else {
            return;
        };
        pressed.set_value(None);
        ctx.selection.set(None);
        let x = f64::from(e.client_x());
        if (x - at).abs() >= MIN_DRAG_PX
            && let Some((to, _)) = locate(x)
        {
            ctx.zoom(from, to);
        } else {
            // A click offers to record an event at that time.
            ctx.pin.set(Some((kind.get_value(), from)));
        }
    };
    let cancel = move |_: ev::PointerEvent| {
        pressed.set_value(None);
        ctx.selection.set(None);
        ctx.cursor.set(None);
    };
    let leave = move |_: ev::PointerEvent| {
        if pressed.get_value().is_none() {
            ctx.cursor.set(None);
        }
    };

    let step = move |by: isize| {
        stream.with_untracked(|s| {
            let Some(points) = s.as_ref().map(|s| &s.points).filter(|p| !p.is_empty()) else {
                return;
            };
            let last = points.len() - 1;
            let next = match ctx.cursor.get_untracked() {
                None => last,
                Some(t) => {
                    // From inside a gap, step to the sample on that side.
                    let after = points.partition_point(|p| p.until() < t) as isize;
                    let target = match hovered.get_untracked() {
                        Some(Hover::Sample(i)) => i as isize + by,
                        _ if by > 0 => after + by - 1,
                        _ => after + by,
                    };
                    target.clamp(0, last as isize) as usize
                }
            };
            ctx.move_cursor(points[next].mid());
        });
    };
    let keydown = move |e: ev::KeyboardEvent| {
        if e.ctrl_key() || e.alt_key() || e.meta_key() {
            return;
        }
        let many = if e.shift_key() { 10 } else { 1 };
        match e.key().as_str() {
            "ArrowLeft" => step(-many),
            "ArrowRight" => step(many),
            "Home" => step(-100_000),
            "End" => step(100_000),
            "+" | "=" => ctx.scale(0.5),
            "-" | "_" => ctx.scale(2.),
            " " => {
                if let Some(t) = ctx.cursor.get_untracked() {
                    ctx.selection.set(Some((t, t)));
                }
            }
            "Enter" => {
                if let Some((a, b)) = ctx.selection.get_untracked() {
                    ctx.selection.set(None);
                    ctx.zoom(a, b);
                }
            }
            "Escape" => {
                if ctx.selection.get_untracked().is_some() {
                    ctx.selection.set(None);
                } else if ctx.pin.get_untracked().is_some() {
                    ctx.pin.set(None);
                } else {
                    ctx.reset_zoom();
                }
            }
            "a" | "A" => {
                e.prevent_default();
                return ctx.open_new(ctx.cursor.get_untracked());
            }
            _ => return,
        }
        e.prevent_default();
        // Read the new position aloud. Pointer movement stays silent.
        if let Some(t) = ctx.cursor.get_untracked() {
            let zone = ctx.zone.get_untracked();
            let name = key.with_value(|k| format!("{} {}", k.title(), k.unit()));
            let value = match hovered.get_untracked() {
                Some(Hover::Estimated(v)) => format!("{} {}", brief(v), tr("interpolated")),
                Some(Hover::Sample(i)) => untrack(|| sample(i))
                    .map(|p| exact(p.v))
                    .unwrap_or_default(),
                None => tr("empty_sample").into(),
            };
            ctx.announce
                .set(format!("{name} {value}, {}", zone.full(t)));
        }
    };
    let blur = move |e: ev::FocusEvent| {
        // Moving to another chart keeps the shared position.
        let next = e
            .related_target()
            .and_then(|t| t.dyn_into::<web_sys::Element>().ok());
        if !next.is_some_and(|n| n.class_list().contains("plot")) {
            ctx.cursor.set(None);
            ctx.selection.set(None);
        }
    };

    let tooltip = move || {
        let t = ctx.cursor.get()?;
        let range = ctx.range.get()?;
        plotted.with(Option::is_some).then_some(())?;
        let zone = ctx.zone.get();
        let left = percent(t, range);
        let (value, lines) = match hovered.get() {
            Some(Hover::Estimated(v)) => (
                key.with_value(|k| format!("{} {}", mean(k, v), k.unit())),
                vec![zone.full(t), tr("interpolated").to_owned()],
            ),
            None => (tr("empty_sample").to_owned(), vec![zone.full(t)]),
            Some(Hover::Sample(i)) => {
                let p = sample(i)?;
                let k = &key.get_value();
                let unit = k.unit();
                let quality = stream.with(|s| {
                    s.as_ref()
                        .and_then(|s| s.scales.get(p.s))
                        .map(|s| match &s.calibration_ref {
                            Some(reference) => format!("{} · {reference}", known(&s.quality)),
                            None => known(&s.quality).to_owned(),
                        })
                        .unwrap_or_default()
                });
                let mut lines = Vec::new();
                let value = if let Some(n) = p.n {
                    lines.push(msg!(
                        "range_join",
                        zone.format(p.t, "%b %-d, %H:%M:%S"),
                        zone.full(p.until())
                            .split_once(", ")
                            .map_or(String::new(), |v| v.1.into()),
                    ));
                    lines.push(msg!("avg_range", n, exact(p.low()), exact(p.high()), unit));
                    format!("{} {unit}", mean(k, p.v))
                } else {
                    lines.push(zone.full(p.t));
                    format!("{} {unit}", exact(p.v))
                };
                lines.push(quality);
                if let Some(breaks) = p.breaks {
                    lines.push(msg!("breaks", breaks));
                }
                (value, lines)
            }
        };
        Some(view! {
            <div class="tooltip" class:flip={left > 55.} style:left=format!("{left}%")>
                <strong>{value}</strong>
                {lines.into_iter().map(|l| view! { <span>{l}</span> }).collect_view()}
            </div>
        })
    };
    let dot = move || {
        let range = ctx.range.get()?;
        let (at, v, interpolated) = match hovered.get()? {
            Hover::Estimated(v) => (ctx.cursor.get()?, v, true),
            Hover::Sample(i) => {
                let p = sample(i)?;
                (p.mid(), p.v, false)
            }
        };
        let top = plotted.with(|plot| plot.as_ref().map(|plot| plot.y(v)))?;
        Some(view! {
            <i class="dot" class:interpolated=interpolated style:left=format!("{}%", percent(at, range)) style:top=format!("{top}%")></i>
        })
    };
    let selected = move || {
        let (range, (a, b)) = (ctx.range.get()?, ctx.selection.get()?);
        let (a, b) = (percent(a.min(b), range), percent(a.max(b), range));
        Some(
            view! { <i class="selection" style:left=format!("{a}%") style:width=format!("{}%", b - a)></i> },
        )
    };
    let pin =
        move || {
            let (_, t) = ctx
                .pin
                .get()
                .filter(|(k, _)| kind.with_value(|own| k == own))?;
            let range = ctx.range.get()?;
            (range.0..=range.1).contains(&t).then_some(())?;
            let left = percent(t, range);
            ctx.can_write().then(|| view! {
            <i class="pinned" style:left=format!("{left}%")></i>
            <button class="primary pin" class:flip={left > 55.} style:left=format!("{left}%")
                on:pointerdown=|e| e.stop_propagation() on:pointerup=|e| e.stop_propagation()
                on:dblclick=|e| e.stop_propagation()
                on:click=move |_| ctx.open_new(Some(t))>
                {msg!("add_at", ctx.zone.get().format(t, "%H:%M:%S"))}
            </button>
        })
        };
    let stats = move || {
        stream.with(|s| {
            let stats = s.as_ref()?.stats.as_ref()?;
            let k = key.get_value();
            Some(
                [
                    (tr("min"), brief(stats.min)),
                    (tr("avg"), mean(&k, stats.avg)),
                    (tr("max"), brief(stats.max)),
                ]
                .map(|(name, v)| {
                    view! { <div><dt>{name}</dt><dd>{v}" "<small>{k.unit()}</small></dd></div> }
                })
                .collect_view(),
            )
        })
    };
    let uncalibrated = move || {
        stream.with(|s| {
            s.as_ref()
                .is_some_and(|s| s.scales.iter().any(|s| s.quality == "uncalibrated"))
        })
    };
    let notes = move || {
        let mut notes = Vec::new();
        ctx.series.with(|s| {
            if let Some(s) = s
                && s.bucket_seconds > s.interval_seconds
            {
                notes.push(msg!("band", duration_label(s.bucket_seconds)));
            }
        });
        stream.with(|s| {
            let Some(s) = s else { return };
            let left_out: Vec<_> = [
                ("fault", tr("faults")),
                ("invalid", tr("invalid")),
                ("suspect", tr("suspect")),
                ("replay", tr("replayed")),
            ]
            .into_iter()
            .filter_map(|(id, label)| Some(format!("{} {label}", s.excluded.get(id)?)))
            .collect();
            if !left_out.is_empty() {
                notes.push(msg!("excluded", left_out.join(", ")));
            }
            if s.points.iter().any(Point::after_sleep) {
                notes.push(tr("slept_between").into());
            }
            if s.scales.len() > 1 {
                notes.push(tr("scale_change").into());
            }
        });
        notes.join(" ")
    };
    let spans = move |pick: fn(&Plot) -> &Vec<(f64, f64)>| {
        plotted.with(|p| p.as_ref().map(|p| pick(p).clone()).unwrap_or_default())
    };
    let path = move |pick: fn(&Plot) -> &String| {
        plotted.with(|p| p.as_ref().map(|p| pick(p).clone()).unwrap_or_default())
    };
    let label = move || key.with_value(|k| msg!("chart_help", k.title(), k.unit()));
    let (title, unit, css, stream_name) = key.with_value(|k| {
        (
            k.title(),
            k.unit(),
            k.css(),
            format!("{} / {}", k.sensor, k.point),
        )
    });

    view! {
        <article class=format!("panel chart {css}")>
            <header>
                <h2>{title}" "<small>{unit}</small></h2>
                <Show when=uncalibrated><b class="badge warn">{tr("uncal")}</b></Show>
                <span class="muted">{stream_name}</span>
                <dl>{stats}</dl>
            </header>
            <div class="frame">
                <div class="y-axis" aria-hidden="true">
                    {move || plotted.with(|p| p.as_ref().map(|p| p.ticks.iter().map(|(top, label)| view! {
                        <span style:top=format!("{top}%")>{label.clone()}</span>
                    }).collect_view()))}
                </div>
                <div class="plot" node_ref=area tabindex="0" role="application" aria-label=label
                    on:pointerdown=down on:pointermove=moved on:pointerup=up
                    on:pointercancel=cancel on:pointerleave=leave
                    on:dblclick=move |_| { ctx.pin.set(None); ctx.reset_zoom() } on:keydown=keydown on:blur=blur>
                    {move || plotted.with(|p| p.as_ref().map(|p| p.ticks.iter().map(|(top, _)| view! {
                        <i class="grid" style:top=format!("{top}%")></i>
                    }).collect_view()))}
                    {move || spans(|p| &p.gaps).into_iter().map(|(x, w)| view! {
                        <i class="gap" style:left=format!("{x}%") style:width=format!("{w}%")></i>
                    }).collect_view()}
                    {move || spans(|p| &p.suspects).into_iter().map(|(x, w)| view! {
                        <i class="suspect" style:left=format!("{x}%") style:width=format!("{w}%")></i>
                    }).collect_view()}
                    {move || spans(|p| &p.faults).into_iter().map(|(x, w)| view! {
                        <i class="fault" style:left=format!("{x}%") style:width=format!("{w}%")></i>
                    }).collect_view()}
                    <svg viewBox="0 0 1000 100" preserveAspectRatio="none" aria-hidden="true">
                        <path class="band" d=move || path(|p| &p.band)/>
                        <path class="interpolated" d=move || path(|p| &p.dashed)/>
                        <path class="line" d=move || path(|p| &p.line)/>
                        <path class="dots" d=move || path(|p| &p.dots)/>
                    </svg>
                    <Markers kind=kind.get_value() point=key.with_value(|k| k.point.clone()) ctx/>
                    {selected}
                    {move || Some(view! { <i class="crosshair" style:left=format!("{}%", percent(ctx.cursor.get()?, ctx.range.get()?))></i> })}
                    {dot}
                    {tooltip}
                    {pin}
                    {move || (ctx.series.with(Option::is_some) && plotted.with(Option::is_none)).then(|| view! {
                        <p class="empty">{tr("empty_range")}</p>
                    })}
                </div>
                <div class="x-axis" aria-hidden="true">
                    {move || ctx.ticks.get().into_iter().map(|(left, label)| view! {
                        <span style:left=format!("{left}%")>{label}</span>
                    }).collect_view()}
                </div>
            </div>
            <p class="notes">{notes}</p>
        </article>
    }
}
