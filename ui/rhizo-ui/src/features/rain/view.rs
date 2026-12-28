//! Rain gauges and where a plant stands (PRD 190). The gauge counts bucket
//! tips: the page says so, and it never shows a forecast as a measurement.
use super::model::{LOCATIONS, rain_body, rain_by_default};
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::grow::{bars, figure};
use crate::hardware::Route;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::measurements::bounded;
use leptos::{prelude::*, task::spawn_local};
use serde_json::Value;

fn text(v: &Value) -> String {
    v.as_str().map(bounded).unwrap_or_default()
}

fn state_badge(state: &str) -> impl IntoView + use<> {
    let tone = match state {
        "raining" => "info",
        "recently_ended" => "late",
        "sensor_fault" | "unknown" => "bad",
        _ => "good",
    };
    view! { <b class=format!("badge state {tone}")>{coded("rain_state", state)}</b> }
}

fn status_line(ctx: Ctx, s: &Value) -> impl IntoView + use<> {
    let state = s["state"].as_str().unwrap_or("unknown").to_owned();
    view! {
        <p>{state_badge(&state)}" "
            {t("rain_hour")}" "<b>{figure(s["mm_last_hour"].as_f64(), 1, "mm")}</b>" · "
            {t("rain_day")}" "<b>{figure(s["mm_last_24h"].as_f64(), 1, "mm")}</b>" · "
            {t("rain_intensity")}" "<b>{figure(s["intensity_mm_h"].as_f64(), 1, "mm/h")}</b>" · "
            {t("rain_last_tip")}" "{stamp(ctx, s["last_tip"].as_str())}</p>
    }
}

/// One gauge's chart: rainfall per hour, rain periods and intensity.
#[component]
fn GaugeChart(node: String, sensor: String, ctx: Ctx) -> impl IntoView {
    let hours = RwSignal::new(48_i64);
    let path = StoredValue::new(format!(
        "/rain/gauges/{}/{}",
        encode(&node),
        encode(&sensor)
    ));
    let live = Live::<Value>::new(
        ctx,
        Signal::derive(move || {
            format!(
                "{}?hours={}&bucket_minutes=60",
                path.get_value(),
                hours.get()
            )
        }),
    );
    let body = move || {
        live.data.with(|d| {
            let d = d.as_ref()?;
            let buckets = d["buckets"].as_array()?.clone();
            let mm: Vec<Option<f64>> = buckets.iter().map(|b| b["mm"].as_f64()).collect();
            let peak = mm.iter().flatten().fold(0.0_f64, |a, b| a.max(*b));
            let periods = d["periods"].as_array().cloned().unwrap_or_default().into_iter().rev().take(10).map(|p| view! {
                <li>{stamp(ctx, p["start"].as_str())}" → "{stamp(ctx, p["end"].as_str())}" · "{figure(p["mm"].as_f64(), 1, "mm")}</li>
            }).collect_view();
            Some(view! {
                {status_line(ctx, &d["status"])}
                <div class="bars rain-bars" role="img" aria-label=t("rain_chart")>
                    {bars(&mm).into_iter().zip(buckets.clone()).map(|(h, b)| view! {
                        <i style:height=format!("{h}%") title=format!("{} · {:.1} mm/h", stamp(ctx, b["start"].as_str()), b["intensity_mm_h"].as_f64().unwrap_or(0.0))></i>
                    }).collect_view()}
                </div>
                <p class="muted">{t("rain_chart")}" · "{t("rain_peak")}" "{figure(Some(peak), 1, "mm/h")}</p>
                <h3>{t("rain_periods")}</h3>
                <ul>{periods}</ul>
                <p class="note">{t("rain_tip_note")}</p>
            })
        })
    };
    view! {
        <p class="controls" role="group">{[24_i64, 48, 24 * 7, 24 * 30].map(|h| view! {
            <button type="button" aria-pressed=move || (hours.get() == h).to_string() on:click=move |_| hours.set(h)>{coded("rain_span", &h.to_string())}</button>
        }).collect_view()}</p>
        {live.notice()}
        {body}
    }
}

/// Every rain gauge, its state, its plants and its chart.
#[component]
pub fn RainGauges(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/rain/gauges".to_owned()));
    let list = move || {
        live.data.with(|d| {
            let gauges = d.as_ref()?["gauges"].as_array()?.clone();
            if gauges.is_empty() {
                return Some(view! { <p class="muted">{t("rain_none")}</p> }.into_any());
            }
            Some(gauges.into_iter().map(|g| {
                let node = text(&g["node_id"]);
                let sensor = text(&g["sensor_id"]);
                let plants = g["plants"].as_array().cloned().unwrap_or_default().into_iter().map(|p| {
                    let id = text(&p["plant_id"]);
                    let href = Route::Plant(id.clone()).href();
                    view! { <a href=href>{p["name"].as_str().map_or(id, bounded)}</a>" " }
                }).collect_view();
                view! {
                    <article class="lamp rain-gauge">
                        <h3>"SEN0575 · "<a href=Route::Node(node.clone()).href()>{node.clone()}</a>" / "{sensor.clone()}</h3>
                        <p class="muted">{t("rain_serves")}" "{plants}</p>
                        <GaugeChart node sensor ctx/>
                    </article>
                }
            }).collect_view().into_any())
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Hub.href()>{t("h_devices")}</a>" / "</p>
        <h2 class="page-title">{t("rain_title")}</h2>
        <p class="note">{t("rain_intro")}</p>
        {live.notice()}
        <section class="panel block"><div class="lamps">{list}</div></section>
    }
}

const NUMBERS: [&str; 6] = [
    "rain_gap_minutes",
    "pause_after_minutes",
    "max_defer_minutes",
    "min_tips",
    "stale_minutes",
    "max_rate_mm_h",
];

/// Where a plant stands, whether rain reaches it and what that does to watering.
#[component]
pub fn PlantRain(plant: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/plants/{}/rain", encode(&plant));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let gauges = Live::<Value>::new(ctx, Signal::derive(|| "/rain/gauges".to_owned()));
    let location = RwSignal::new("indoor".to_owned());
    let receives = RwSignal::new(false);
    let gauge = RwSignal::new(String::new());
    let numbers = RwSignal::new(<[String; 6]>::default());
    let loaded = RwSignal::new(false);
    Effect::new(move |_| {
        if !loaded.get_untracked()
            && let Some(v) = live.data.get()
        {
            let s = &v["settings"];
            location.set(s["location"].as_str().unwrap_or("indoor").to_owned());
            receives.set(s["receives_rain"].as_bool().unwrap_or(false));
            gauge.set(
                match (
                    s["gauge"]["node_id"].as_str(),
                    s["gauge"]["sensor_id"].as_str(),
                ) {
                    (Some(n), Some(g)) => format!("{n}/{g}"),
                    _ => String::new(),
                },
            );
            numbers.set(NUMBERS.map(|k| s[k].as_i64().map(|n| n.to_string()).unwrap_or_default()));
            loaded.set(true);
        }
    });
    let plant = StoredValue::new(plant);
    let problem = RwSignal::new(None::<String>);
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let n = numbers.get_untracked();
        let pairs: Vec<(&'static str, String)> = NUMBERS.iter().copied().zip(n).collect();
        let body = match rain_body(
            &location.get_untracked(),
            receives.get_untracked(),
            &gauge.get_untracked(),
            &pairs,
        ) {
            Ok(b) => b,
            Err(k) => {
                problem.set(Some(format!(
                    "{}: {}",
                    t("g_bad_field"),
                    coded("rain_f", k)
                )));
                return;
            }
        };
        spawn_local(async move {
            let r = send_json(
                Method::PUT,
                &format!("/plants/{}/rain", encode(&plant.get_value())),
                Some(body),
            )
            .await;
            let _ = problem.try_set(r.err());
            live.reload();
        });
    };
    let options = move || {
        gauges.data.with(|d| {
            d.as_ref()?["gauges"].as_array().map(|list| {
                list.iter().map(|g| {
                    let key = format!("{}/{}", text(&g["node_id"]), text(&g["sensor_id"]));
                    let (k, value) = (key.clone(), key.clone());
                    view! { <option value=value selected=move || gauge.get() == k>{key}</option> }
                }).collect_view()
            })
        })
    };
    let status = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            let reason = v["deferral"]["reason"].as_str().unwrap_or("none").to_owned();
            let tone = match reason.as_str() {
                "raining" | "after_rain" => "info",
                "gauge_unavailable" => "bad",
                _ => "",
            };
            Some(view! {
                {v["status"].is_object().then(|| status_line(ctx, &v["status"]))}
                <p><b class=format!("badge state {tone}")>{coded("rain_defer", &reason)}</b>
                    {v["deferred_until"].as_str().map(|u| format!(" {} {}", t("rain_until"), stamp(ctx, Some(u))))}</p>
            })
        })
    };
    view! {
        <section class="panel block plant-rain">
            <h2>{t("rain_plant")}</h2>
            <p class="note">{t("rain_plant_note")}" "{t("rain_single_tip_note")}</p>
            {live.notice()}
            {status}
            <form class="stack" on:submit=save>
                <p class="controls">
                    <label>{t("rain_location")}" "
                        <select on:change=move |e| {
                            let l = event_target_value(&e);
                            receives.set(rain_by_default(&l));
                            location.set(l);
                        }>
                            {LOCATIONS.iter().map(|l| view! { <option value=*l selected=move || location.get() == *l>{coded("rain_loc", l)}</option> }).collect_view()}
                        </select>
                    </label>
                    <label class="check"><input type="checkbox" prop:checked=receives on:change=move |e| receives.set(event_target_checked(&e))/>{t("rain_receives")}</label>
                    <label>{t("rain_gauge")}" "
                        <select on:change=move |e| gauge.set(event_target_value(&e))>
                            <option value="" selected=move || gauge.get().is_empty()>{t("rain_no_gauge")}</option>
                            {options}
                        </select>
                    </label>
                </p>
                <p class="controls">{NUMBERS.iter().enumerate().map(|(i, k)| view! {
                    <label>{coded("rain_f", k)}" "<input type="text" inputmode="numeric" size="5"
                        prop:value=move || numbers.with(|f| f[i].clone())
                        on:input=move |e| numbers.update(|f| f[i] = event_target_value(&e))/></label>
                }).collect_view()}</p>
                <p class="controls"><button type="submit" class="primary">{t("save")}</button>
                    {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}</p>
            </form>
        </section>
    }
}
