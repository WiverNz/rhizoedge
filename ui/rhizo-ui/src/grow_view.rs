//! Grow lights, plant light targets, the plant diary and cameras (PRD 170,
//! 180). Desired, reported and observed state and the verification are shown
//! apart, and a warning names the causes the Hub left open, never one alone.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::grow::*;
use crate::hardware::Route;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::measurements::bounded;
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};

fn text(v: &Value) -> String {
    v.as_str().map(bounded).unwrap_or_default()
}

fn badge(tone: &str, text: String) -> impl IntoView + use<> {
    view! { <b class=format!("badge state {tone}")>{text}</b> }
}

fn offset() -> i16 {
    -(js_sys::Date::new_0().get_timezone_offset() as i16)
}

fn unit(kind: &str) -> &'static str {
    match kind {
        "ppfd" => "µmol/m²/s",
        "illuminance" => "lx",
        "load_power" => "W",
        _ => "",
    }
}

/// One lamp: what it is, the four states, today and Adaptive Eco.
fn card(l: &Value, ctx: Ctx, full: bool) -> impl IntoView + use<> {
    let id = text(&l["equipment_id"]);
    let status = l["verification"]["status"]
        .as_str()
        .unwrap_or("not_checked")
        .to_owned();
    let detail = &l["verification"]["detail"];
    let causes: Vec<_> = detail["causes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|c| view! { <li>{coded("g_cause", c)}</li> })
        .collect();
    let ambiguous = detail["ambiguous"] == true;
    let observed = l["sensors"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| s["kind"] != "load_power")
        .map(|s| {
            figure(
                s["latest"].as_f64(),
                0,
                unit(s["kind"].as_str().unwrap_or_default()),
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    let power = l["sensors"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|s| s["kind"] == "load_power")
        .map(|s| figure(s["latest"].as_f64(), 1, "W"));
    let percent = |v: &Value| {
        v.as_f64()
            .map_or_else(|| "-".into(), |v| format!("{v:.0} %"))
    };
    let spec = |k: &str, d: usize, u: &str| figure(l["specs"][k].as_f64(), d, u);
    let plants: Vec<_> = l["plant_ids"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(|p| view! { <a href=Route::Plant(p.into()).href()>{bounded(p)}</a>" " })
        .collect();
    let channel = l["node_id"].as_str().map(|n| {
        let a = text(&l["actuator_id"]);
        view! { <a href=Route::Component(n.into(), a.clone()).href()>{format!("{} · {a}", bounded(n))}</a> }
    });
    let eco = l["eco"].is_object().then(|| {
        let e = &l["eco"];
        let dli = format!(
            "{} / {}",
            figure(e["dli_so_far"].as_f64(), 1, ""),
            figure(e["target_dli"].as_f64(), 1, "mol/m²")
        );
        view! {
            <p><b>{t("g_eco")}</b>": "{coded("g_eco", e["decision"]["reason"].as_str().unwrap_or("none"))}
                " · DLI "{dli}{(e["dli_is_estimate"] == true).then(|| view! { " "<small class="badge">{t("g_estimate")}</small> })}
                " · "{t("g_natural")}" "{figure(e["natural_ppfd"].as_f64(), 0, "µmol/m²/s")}
            </p>
            {e["warning"].as_str().map(|w| view! { <p class="note">{coded("g_warn", w)}</p> })}
            {(e["decision"]["fallback"] == true).then(|| view! { <p class="note bad">{t("g_fallback_note")}</p> })}
        }
    });
    let today = &l["today"];
    view! {
        <article class="lamp">
            <h3>
                <a href=Route::GrowLight(id.clone()).href()>{text(&l["name"])}</a>
                {badge("", coded("g_int", l["integration"].as_str().unwrap_or("manual")))}
                {badge("", coded("g_strat", l["strategy"].as_str().unwrap_or("manual")))}
            </h3>
            <p class="muted">{spec("power_w", 1, "W")}" · "{text(&l["specs"]["spectrum"])}" · "{t("g_distance")}" "{spec("distance_cm", 0, "cm")}
                {(l["dimmable"] == true).then(|| view! { " · "{t("g_dimmable")} })}</p>
            <dl class="states">
                <div><dt>{t("g_desired")}</dt><dd>{percent(&l["desired_output_percent"])}</dd></div>
                <div><dt>{t("g_reported")}</dt><dd>{percent(&l["reported_output_percent"])}</dd></div>
                <div><dt>{t("g_observed")}</dt><dd>{if observed.is_empty() { "-".into() } else { observed }}</dd></div>
                <div><dt>{t("g_verification")}</dt><dd>{badge(tone(&status), coded("g_ver", &status))}</dd></div>
            </dl>
            {(!causes.is_empty()).then(|| view! { <p class="note">{t("g_causes")}</p><ul class="causes">{causes}</ul> })}
            {ambiguous.then(|| view! { <p class="note">{t("g_ambiguous")}</p> })}
            {(l["node_sleeps"] == true).then(|| view! { <p class="note bad">{t("g_node_sleeps")}</p> })}
            <p>{t("g_today")}": "{hours(today["on_hours"].as_f64())}" · "{energy(today["estimated_wh"].as_f64())}" "<small>{t("g_estimated")}</small>
                {power.map(|p| view! { " · "{t("g_power_now")}" "{p} })}</p>
            {eco}
            {full.then(|| view! {
                <p>{t("h_plants")}": "{plants}" · "{t("g_channel")}": "{channel.map_or_else(|| t("g_no_channel").into_any(), IntoAny::into_any)}</p>
                <p class="muted">{t("g_checked")}" "{stamp(ctx, l["verification"]["checked_at"].as_str())}</p>
            })}
        </article>
    }
}

/// The lamps of a plant, of a Node, or all of them.
#[component]
pub fn LampCards(
    #[prop(optional, into)] plant: Option<String>,
    #[prop(optional, into)] node: Option<String>,
    ctx: Ctx,
) -> impl IntoView {
    let query = match (&plant, &node) {
        (Some(p), _) => format!("/grow-lights?plant_id={}", encode(p)),
        (_, Some(n)) => format!("/grow-lights?node_id={}", encode(n)),
        _ => "/grow-lights".into(),
    };
    let live = Live::<Value>::new(ctx, Signal::derive(move || query.clone()));
    let prefill = json!({"category": "grow_light", "plant_ids": plant.iter().collect::<Vec<_>>(), "node_id": node});
    let cards = move || {
        live.data.with(|d| {
            let lamps = d.as_ref()?["grow_lights"].as_array()?.clone();
            Some(if lamps.is_empty() {
                view! { <p class="muted">{t("g_none")}</p> }.into_any()
            } else {
                view! { <div class="lamps">{lamps.iter().map(|l| card(l, ctx, true)).collect_view()}</div> }.into_any()
            })
        })
    };
    view! {
        <section class="panel block grow-lights">
            <h2>{t("g_lamps")}
                <a class="button details" href=Route::EquipmentItem("new".into()).href()
                    on:click=move |_| crate::owner::prefill(prefill.clone())>{t("g_add")}</a>
                <a class="details" href=Route::GrowLights.href()>{t("g_all")}</a>
            </h2>
            {live.notice()}
            {cards}
        </section>
    }
}

/// Every lamp, the tariff and the cameras.
#[component]
pub fn GrowLights(ctx: Ctx) -> impl IntoView {
    view! {
        <h2 class="page-title">{t("g_lighting")}</h2>
        <p class="note">{t("g_page_note")}</p>
        <LampCards ctx/>
        <Tariff/>
        <p><a class="button" href=Route::Cameras.href()>{t("cam_title")}</a></p>
    }
}

#[component]
fn Tariff() -> impl IntoView {
    let price = RwSignal::new(String::new());
    let currency = RwSignal::new("EUR".to_owned());
    let problem = RwSignal::new(None::<String>);
    let saved = RwSignal::new(false);
    spawn_local(async move {
        if let Ok(v) = get_path::<Value>("/energy/tariff", 8000).await
            && let Some(p) = v["tariff"]["price_per_kwh"].as_f64()
        {
            let _ = price.try_set(p.to_string());
            let _ = currency.try_set(text(&v["tariff"]["currency"]));
        }
    });
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let Ok(Some(p)) = number(&price.get_untracked()) else {
            problem.set(Some(t("g_bad_number").into()));
            return;
        };
        let body = json!({"price_per_kwh": p, "currency": currency.get_untracked()});
        spawn_local(async move {
            let r = send_json(Method::PUT, "/energy/tariff", Some(body)).await;
            let _ = saved.try_set(r.is_ok());
            let _ = problem.try_set(r.err());
        });
    };
    view! {
        <section class="panel block">
            <h2>{t("g_tariff")}</h2>
            <form class="controls" on:submit=save>
                <label>{t("g_price")}" "<input type="text" inputmode="decimal" size="6" prop:value=price on:input=move |e| price.set(event_target_value(&e))/></label>
                <label>{t("g_currency")}" "<input type="text" size="4" maxlength="8" prop:value=currency on:input=move |e| currency.set(event_target_value(&e))/></label>
                <button type="submit">{t("save")}</button>
                {move || saved.get().then(|| view! { <span class="muted">{t("g_saved")}</span> })}
                {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}
            </form>
        </section>
    }
}

fn input(
    label: &'static str,
    form: RwSignal<Setup>,
    get: fn(&Setup) -> String,
    set: fn(&mut Setup, String),
    kind: &'static str,
) -> impl IntoView {
    view! {
        <label>{t(label)}" "
            <input type=kind size="8" prop:value=move || form.with(get)
                on:input=move |e| form.update(|s| set(s, event_target_value(&e)))/>
        </label>
    }
}

fn choice(
    label: &'static str,
    prefix: &'static str,
    options: &'static [&'static str],
    form: RwSignal<Setup>,
    get: fn(&Setup) -> String,
    set: fn(&mut Setup, String),
) -> impl IntoView {
    view! {
        <label>{t(label)}" "
            <select on:change=move |e| form.update(|s| set(s, event_target_value(&e)))>
                {options.iter().map(|o| view! {
                    <option value=*o selected=move || form.with(get) == *o>{coded(prefix, o)}</option>
                }).collect_view()}
            </select>
        </label>
    }
}

const INTEGRATIONS: [&str; 3] = ["manual", "monitored", "controlled"];
const STRATEGIES: [&str; 4] = ["manual", "scheduled", "adaptive_eco", "monitoring_only"];
const LAMP_TYPES: [&str; 7] = [
    "",
    "led_bar",
    "led_panel",
    "led_bulb",
    "fluorescent",
    "hid",
    "other",
];
const METHODS: [&str; 6] = [
    "on_off",
    "pwm_dimming",
    "analog_dimming",
    "mains_timer",
    "smart_plug",
    "none",
];
const KINDS: [&str; 3] = ["ppfd", "illuminance", "load_power"];

/// One lamp: its card, setup, calibration and statistics.
#[component]
pub fn GrowLightPage(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/grow-lights/{}", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let form = RwSignal::new(Setup::default());
    let loaded = RwSignal::new(false);
    Effect::new(move |_| {
        if !loaded.get_untracked()
            && let Some(l) = live.data.get()
        {
            form.set(Setup::from_lamp(&l));
            loaded.set(true);
        }
    });
    let id = StoredValue::new(id);
    let problem = RwSignal::new(None::<String>);
    let busy = RwSignal::new(false);
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = match form.get_untracked().body(offset()) {
            Ok(b) => b,
            Err(field) => {
                problem.set(Some(format!("{}: {field}", t("g_bad_field"))));
                return;
            }
        };
        busy.set(true);
        spawn_local(async move {
            let r = send_json(
                Method::PUT,
                &format!("/grow-lights/{}", encode(&id.get_value())),
                Some(body),
            )
            .await;
            let _ = busy.try_set(false);
            match r {
                Ok(_) => {
                    let _ = problem.try_set(None);
                    live.reload();
                    let _ = form.try_update(|f| f.confirm = false);
                }
                Err(m) => {
                    let _ = problem.try_set(Some(m));
                }
            }
        });
    };
    let methods = move || {
        METHODS.iter().map(|m| {
            let m = *m;
            view! {
                <label class="check chip"><input type="checkbox" prop:checked=move || form.with(|f| f.methods.iter().any(|x| x == m))
                    on:change=move |e| { let on = event_target_checked(&e); form.update(|f| { f.methods.retain(|x| x != m); if on { f.methods.push(m.into()); } }); }/>
                    {coded("g_method", m)}</label>
            }
        }).collect_view()
    };
    let sensors = move || {
        let rows = form.with(|f| f.sensors.len());
        (0..rows).map(|i| {
            let cell = move |get: fn(&SensorRow) -> String, set: fn(&mut SensorRow, String), size: &'static str| view! {
                <input type="text" size=size prop:value=move || form.with(|f| f.sensors.get(i).map(get).unwrap_or_default())
                    on:input=move |e| form.update(|f| if let Some(r) = f.sensors.get_mut(i) { set(r, event_target_value(&e)) })/>
            };
            view! {
                <tr>
                    <td>{cell(|r| r.node_id.clone(), |r, v| r.node_id = v, "10")}</td>
                    <td>{cell(|r| r.sensor_id.clone(), |r, v| r.sensor_id = v, "10")}</td>
                    <td>{cell(|r| r.point.clone(), |r, v| r.point = v, "8")}</td>
                    <td><select on:change=move |e| form.update(|f| if let Some(r) = f.sensors.get_mut(i) { r.kind = event_target_value(&e) })>
                        {KINDS.iter().map(|k| view! { <option value=*k selected=move || form.with(|f| f.sensors.get(i).is_some_and(|r| r.kind == *k))>{coded("g_kind", k)}</option> }).collect_view()}
                    </select></td>
                    <td>{cell(|r| r.factor.clone(), |r, v| r.factor = v, "5")}</td>
                    <td><button type="button" on:click=move |_| form.update(|f| { if i < f.sensors.len() { f.sensors.remove(i); } })>{t("g_remove")}</button></td>
                </tr>
            }
        }).collect_view()
    };
    let adaptive = Memo::new(move |_| form.with(|f| f.strategy == "adaptive_eco"));
    let card_view = move || live.data.with(|l| l.as_ref().map(|l| card(l, ctx, true)));
    let calibration = move || {
        live.data.with(|l| {
            let rows = l.as_ref()?["sensors"].as_array()?.iter().filter(|s| s["kind"] != "load_power").map(|s| {
                let u = unit(s["kind"].as_str().unwrap_or_default());
                view! { <tr><td>{text(&s["sensor_id"])}" / "{text(&s["point"])}</td>
                    <td>{figure(s["off_reading"].as_f64(), 0, u)}</td><td>{figure(s["on_reading"].as_f64(), 0, u)}</td>
                    <td><b>{figure(s["on_delta"].as_f64(), 0, u)}</b></td><td>{stamp(ctx, s["calibrated_at"].as_str())}</td></tr> }
            }).collect_view();
            Some(view! { <table class="plain"><thead><tr><th>{t("g_sensor")}</th><th>{t("g_off")}</th><th>{t("g_on")}</th><th>{t("g_delta")}</th><th>{t("g_when")}</th></tr></thead><tbody>{rows}</tbody></table> })
        })
    };
    let calibrate = move |step: &'static str| {
        move |_| {
            spawn_local(async move {
                let r = send_json(
                    Method::POST,
                    &format!("/grow-lights/{}/calibration", encode(&id.get_value())),
                    Some(json!({"step": step})),
                )
                .await;
                let _ = problem.try_set(r.err());
                live.reload();
            });
        }
    };
    view! {
        <p class="crumbs"><a href=Route::GrowLights.href()>{t("g_lighting")}</a>" / "</p>
        <h2 class="page-title">{move || live.data.with(|l| l.as_ref().map(|l| text(&l["name"])))}
            <a class="details" href=Route::EquipmentItem(id.get_value()).href()>{t("g_hardware_entry")}</a></h2>
        {live.notice()}
        {card_view}
        <section class="panel block">
            <h2>{t("g_setup")}</h2>
            <p class="note">{t("g_setup_note")}</p>
            <form class="stack" on:submit=save>
                <p class="controls">
                    {choice("g_integration", "g_int", &INTEGRATIONS, form, |f| f.integration.clone(), |f, v| f.integration = v)}
                    {choice("g_lamp_type", "g_type", &LAMP_TYPES, form, |f| f.lamp_type.clone(), |f, v| f.lamp_type = v)}
                    {choice("g_strategy", "g_strat", &STRATEGIES, form, |f| f.strategy.clone(), |f, v| f.strategy = v)}
                </p>
                <p class="controls"><span>{t("g_methods")}</span>{methods}</p>
                <p class="controls">
                    {input("node", form, |f| f.node_id.clone(), |f, v| f.node_id = v, "text")}
                    {input("g_channel", form, |f| f.actuator_id.clone(), |f, v| f.actuator_id = v, "text")}
                    {input("g_supply", form, |f| f.supply.clone(), |f, v| f.supply = v, "text")}
                    {input("g_controller", form, |f| f.controller.clone(), |f, v| f.controller = v, "text")}
                </p>
                <p class="controls">
                    {input("g_on_at", form, |f| f.on.clone(), |f, v| f.on = v, "time")}
                    {input("g_off_at", form, |f| f.off.clone(), |f, v| f.off = v, "time")}
                    {input("g_level", form, |f| f.level.clone(), |f, v| f.level = v, "number")}
                    {input("g_day_start", form, |f| f.day_start.clone(), |f, v| f.day_start = v, "time")}
                </p>
                <h3>{t("g_limits")}</h3>
                <p class="note">{t("g_limits_note")}</p>
                <p class="controls">
                    {input("g_max_on", form, |f| f.max_on.clone(), |f, v| f.max_on = v, "number")}
                    {input("g_max_day", form, |f| f.max_day.clone(), |f, v| f.max_day = v, "number")}
                    {input("g_min_dark", form, |f| f.min_dark.clone(), |f, v| f.min_dark = v, "number")}
                    {input("g_min_switch", form, |f| f.min_switch.clone(), |f, v| f.min_switch = v, "number")}
                    {input("g_hysteresis", form, |f| f.hysteresis.clone(), |f, v| f.hysteresis = v, "number")}
                </p>
                <h3>{t("g_sensors")}</h3>
                <p class="note">{t("g_sensors_note")}</p>
                <table class="plain"><thead><tr><th>{t("node")}</th><th>{t("g_sensor")}</th><th>{t("m_point")}</th><th>{t("type")}</th><th>{t("g_factor")}</th><th></th></tr></thead>
                    <tbody>{sensors}</tbody></table>
                <p><button type="button" on:click=move |_| form.update(|f| f.sensors.push(SensorRow { kind: "ppfd".into(), node_id: f.node_id.clone(), point: "canopy".into(), ..SensorRow::default() }))>{t("g_add_sensor")}</button></p>
                <Show when=move || adaptive.get()>
                    <p class="note">{t("g_adaptive_note")}</p>
                    <label class="check"><input type="checkbox" prop:checked=move || form.with(|f| f.confirm) on:change=move |e| form.update(|f| f.confirm = event_target_checked(&e))/>
                        {t("g_confirm_adaptive")}</label>
                </Show>
                <p class="controls"><button type="submit" class="primary" disabled=busy>{t("save")}</button>
                    {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}</p>
            </form>
        </section>
        <section class="panel block">
            <h2>{t("g_calibration")}</h2>
            <p class="note">{t("g_calibration_note")}</p>
            <p class="controls">
                <button type="button" on:click=calibrate("off")>{t("g_record_off")}</button>
                <button type="button" on:click=calibrate("on")>{t("g_record_on")}</button>
            </p>
            {calibration}
        </section>
        <Stats id=id.get_value() ctx/>
    }
}

const PERIODS: [&str; 4] = ["day", "week", "month", "year"];

#[component]
fn Stats(id: String, ctx: Ctx) -> impl IntoView {
    let period = RwSignal::new("week");
    let id = StoredValue::new(id);
    let live = Live::<Value>::new(
        ctx,
        Signal::derive(move || {
            format!(
                "/grow-lights/{}/stats?period={}",
                encode(&id.get_value()),
                period.get()
            )
        }),
    );
    let body = move || {
        live.data.with(|s| {
            let s = s.as_ref()?;
            let days = s["days"].as_array()?.clone();
            let totals = &s["totals"];
            let currency = text(&totals["currency"]);
            let money = |v: &Value| v.as_f64().map(|c| format!("{c:.2} {currency}"));
            let on: Vec<_> = days.iter().map(|d| d["on_hours"].as_f64()).collect();
            let shown_rows = days.iter().rev().take(31).map(|d| view! {
                <tr><td>{stamp(ctx, d["date"].as_str()).split(' ').next().unwrap_or_default().to_owned()}</td>
                    <td>{hours(d["on_hours"].as_f64())}</td><td>{hours(d["dark_hours"].as_f64())}</td>
                    <td>{d["switches_on"].as_u64().unwrap_or(0)}</td>
                    <td>{energy(d["estimated_wh"].as_f64())}</td><td>{energy(d["measured_wh"].as_f64())}</td>
                    <td>{money(&d["cost"]).unwrap_or_else(|| "-".into())}</td>
                    <td>{figure(d["dli_measured"].as_f64(), 2, "")}</td>
                    <td>{figure(d["dli_natural"].as_f64(), 2, "")}" / "{figure(d["dli_artificial"].as_f64(), 2, "")}</td></tr>
            }).collect_view();
            let events = s["events"].as_array().cloned().unwrap_or_default().into_iter().take(20).map(|e| view! {
                <li>{stamp(ctx, e["at"].as_str())}" · "{coded("g_event", e["kind"].as_str().unwrap_or_default())}
                    {e["detail"]["limit"].as_str().map(|l| format!(" · {}", coded("g_limit", l)))}</li>
            }).collect_view();
            Some(view! {
                <div class="bars" role="img" aria-label=t("g_on_hours")>{bars(&on).into_iter().map(|h| view! { <i style:height=format!("{h}%")></i> }).collect_view()}</div>
                <p>{t("g_total_on")}" "<b>{hours(totals["on_hours"].as_f64())}</b>" · "
                    {t("g_estimated")}" "<b>{energy(totals["estimated_wh"].as_f64())}</b>" · "
                    {t("g_measured")}" "<b>{energy(totals["measured_wh"].as_f64())}</b>" · "
                    {t("g_cost")}" "<b>{money(&totals["cost"]).unwrap_or_else(|| t("g_no_tariff").into())}</b></p>
                <p>{t("g_saved_vs_fixed")}" "<b>{energy(totals["saved_wh"].as_f64())}</b>" "<small class="muted">{t("g_saved_note")}</small>
                    " · "{t("g_dli_mean")}" "<b>{figure(totals["dli_measured_mean"].as_f64(), 2, "mol/m²")}</b></p>
                <table class="plain"><thead><tr><th>{t("g_date")}</th><th>{t("g_on_hours")}</th><th>{t("g_dark_hours")}</th><th>{t("g_switches")}</th>
                    <th>{t("g_estimated")}</th><th>{t("g_measured")}</th><th>{t("g_cost")}</th><th>"DLI"</th><th>{t("g_natural_artificial")}</th></tr></thead>
                    <tbody>{shown_rows}</tbody></table>
                <p class="muted">{t("g_stats_note")}</p>
                <h3>{t("g_events")}</h3><ul>{events}</ul>
            })
        })
    };
    view! {
        <section class="panel block">
            <h2>{t("g_stats")}</h2>
            <p class="controls" role="group">{PERIODS.iter().map(|p| view! {
                <button type="button" aria-pressed=move || (period.get() == *p).to_string() on:click=move |_| period.set(p)>{coded("g_period", p)}</button>
            }).collect_view()}</p>
            {live.notice()}
            {body}
        </section>
    }
}

/// The light targets of a plant, suggested from the catalog with sources.
#[component]
pub fn PlantLighting(plant: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/plants/{}/lighting", encode(&plant));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let fields = RwSignal::new(<[String; 7]>::default());
    let from_catalog = RwSignal::new(false);
    let confirm = RwSignal::new(false);
    let loaded = RwSignal::new(false);
    Effect::new(move |_| {
        if !loaded.get_untracked()
            && let Some(v) = live.data.get()
        {
            let stored = &v["stored"]["targets"];
            if stored.is_object() {
                fields.set(target_texts(stored));
                confirm.set(v["stored"]["confirmed_at"].is_string());
            }
            loaded.set(true);
        }
    });
    let plant = StoredValue::new(plant);
    let problem = RwSignal::new(None::<String>);
    let use_catalog = move |_| {
        if let Some(v) = live.data.get_untracked() {
            fields.set(target_texts(&v["suggested"]["targets"]));
            from_catalog.set(true);
        }
    };
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = match targets_body(
            &fields.get_untracked(),
            from_catalog.get_untracked(),
            confirm.get_untracked(),
        ) {
            Ok(b) => b,
            Err(k) => {
                problem.set(Some(format!(
                    "{}: {}",
                    t("g_bad_field"),
                    coded("g_target", k)
                )));
                return;
            }
        };
        spawn_local(async move {
            let r = send_json(
                Method::PUT,
                &format!("/plants/{}/lighting", encode(&plant.get_value())),
                Some(body),
            )
            .await;
            let _ = problem.try_set(r.err());
            live.reload();
        });
    };
    let sources = move || {
        live.data.with(|v| {
            let s = v.as_ref()?;
            let list = s["suggested"]["sources"].as_array()?.clone();
            let conf = s["suggested"]["confidence"].as_str().unwrap_or("source");
            let rows = list.iter().map(|x| view! {
                <li><a href=x["url"].as_str().unwrap_or("#").to_owned() target="_blank" rel="noopener">{text(&x["name"])}</a>
                    " · "{coded("g_setting", x["setting"].as_str().unwrap_or_default())}" · "
                    {x["used_for"].as_array().into_iter().flatten().filter_map(Value::as_str).map(|u| coded("g_used", u)).collect::<Vec<_>>().join(", ")}</li>
            }).collect_view();
            Some(view! {
                <p>{t("g_suggested")}" "{badge("", coded("g_conf", conf))}" "
                    {TARGETS.iter().filter_map(|k| s["suggested"]["targets"][*k].as_f64().map(|v| format!("{} {v}", coded("g_target", k)))).collect::<Vec<_>>().join(" · ")}</p>
                <ul>{rows}</ul>
                <button type="button" on:click=use_catalog>{t("g_use_catalog")}</button>
            })
        })
    };
    let state = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            Some(if v["stored"]["confirmed_at"].is_string() {
                badge("good", t("g_targets_confirmed").into()).into_any()
            } else if v["stored"].is_object() {
                badge("late", t("g_targets_unconfirmed").into()).into_any()
            } else {
                badge("", t("g_targets_none").into()).into_any()
            })
        })
    };
    view! {
        <section class="panel block plant-light">
            <h2>{t("g_targets")}" "{state}</h2>
            <p class="note">{t("g_targets_note")}</p>
            {live.notice()}
            {sources}
            <form class="stack" on:submit=save>
                <p class="controls">{TARGETS.iter().enumerate().map(|(i, k)| view! {
                    <label>{coded("g_target", k)}" "<input type="text" inputmode="decimal" size="5"
                        prop:value=move || fields.with(|f| f[i].clone())
                        on:input=move |e| { fields.update(|f| f[i] = event_target_value(&e)); from_catalog.set(false); }/></label>
                }).collect_view()}</p>
                <label class="check"><input type="checkbox" prop:checked=confirm on:change=move |e| confirm.set(event_target_checked(&e))/>{t("g_confirm_targets")}</label>
                <p class="controls"><button type="submit" class="primary">{t("save")}</button>
                    {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}</p>
            </form>
        </section>
    }
}

const SPANS: [(i64, &str); 3] = [(7, "g_week"), (30, "g_month"), (365, "g_year")];

/// A plant's photos with what happened around them: compare two, play them.
#[component]
pub fn PlantDiary(plant: String, ctx: Ctx) -> impl IntoView {
    let days = RwSignal::new(30_i64);
    let plant = StoredValue::new(plant);
    let live = Live::<Value>::new(
        ctx,
        Signal::derive(move || {
            format!(
                "/plants/{}/diary?days={}",
                encode(&plant.get_value()),
                days.get()
            )
        }),
    );
    let picked = RwSignal::new(Vec::<String>::new());
    let playing = RwSignal::new(false);
    let frame = RwSignal::new(0_usize);
    let photos = Memo::new(move |_| {
        live.data.with(|d| {
            d.as_ref()
                .and_then(|d| d["photos"].as_array().cloned())
                .unwrap_or_default()
        })
    });
    let play = move |_| {
        if playing.get_untracked() {
            playing.set(false);
            return;
        }
        playing.set(true);
        frame.set(0);
        spawn_local(async move {
            loop {
                gloo_timers::future::TimeoutFuture::new(600).await;
                if !playing.try_get_untracked().unwrap_or(false) {
                    break;
                }
                let n = photos.try_with_untracked(Vec::len).unwrap_or(0);
                let _ = frame.try_update(|f| *f = if n == 0 { 0 } else { (*f + 1) % n });
            }
        });
    };
    let entries = move || {
        live.data.with(|d| {
            let d = d.as_ref()?;
            let all = diary(d["photos"].as_array()?, d["events"].as_array()?);
            if all.is_empty() {
                return Some(view! { <p class="muted">{t("g_diary_empty")}</p> }.into_any());
            }
            Some(view! { <div class="diary">{all.into_iter().take(240).map(|e| match e {
                Entry::Photo(p) => {
                    let pid = text(&p["photo_id"]);
                    let (a, b) = (pid.clone(), pid.clone());
                    let camera = p["source"] == "camera";
                    view! {
                        <figure class:picked=move || picked.with(|x| x.contains(&a))
                            on:click=move |_| picked.update(|x| { if let Some(i) = x.iter().position(|y| *y == b) { x.remove(i); } else { x.push(b.clone()); if x.len() > 2 { x.remove(0); } } })>
                            <img src=crate::owner::photo_src(&pid, "thumb") alt="" loading="lazy"/>
                            <figcaption>{stamp(ctx, p["taken_at"].as_str())}" "{badge("", if camera { t("g_camera_photo") } else { t("g_manual_photo") }.into())}
                                {p["quality"]["flags"].as_array().cloned().unwrap_or_default().into_iter().map(|f| badge("warn", coded("cam_flag", f.as_str().unwrap_or_default()))).collect_view()}
                                {p["quality"]["lights_on"].as_array().filter(|l| !l.is_empty()).map(|_| badge("", t("cam_lamp_on").into()))}</figcaption>
                        </figure>
                    }.into_any()
                }
                Entry::Event(e) => {
                    let kind = e["kind"].as_str().unwrap_or_default().to_owned();
                    let what = match kind.as_str() {
                        "watering" => format!("{} {}", coded("g_diary", &kind), figure(e["volume_ml"].as_f64(), 0, "mL")),
                        "light_on" | "light_off" => format!("{} · {}", coded("g_diary", &kind), text(&e["lamp"])),
                        "setting_changed" => format!("{} · {}", coded("g_diary", &kind), text(&e["setting"])),
                        _ => format!("{} {}", coded("g_diary", &kind), text(&e["note"])),
                    };
                    view! { <div class=format!("event {kind}")>{stamp(ctx, e["at"].as_str())}<br/>{what}</div> }.into_any()
                }
            }).collect_view()}</div> }.into_any())
        })
    };
    let confirm = RwSignal::new(false);
    let compare = move || {
        let p = picked.get();
        (p.len() == 2).then(|| view! {
            <h3>{t("g_compare")}</h3>
            <div class="compare">{p.into_iter().map(|id| view! { <img src=crate::owner::photo_src(&id, "full") alt=""/> }).collect_view()}</div>
        })
    };
    let remove = move |_| {
        if !confirm.get_untracked() {
            confirm.set(true);
            return;
        }
        confirm.set(false);
        let ids = picked.get_untracked();
        picked.set(Vec::new());
        spawn_local(async move {
            for id in ids {
                let _ = send_json(Method::DELETE, &format!("/photos/{}", encode(&id)), None).await;
            }
            live.reload();
        });
    };
    let calendar = move || {
        photos.with(|all| {
            let days = crate::grow::picture_days(all);
            (!days.is_empty()).then(|| view! {
                <p class="calendar" aria-label=t("cam_calendar")>
                    {days.into_iter().map(|(d, n)| view! { <span class="day" title=format!("{d}: {n}")>{d[5..].to_owned()}<sup>{n}</sup></span> }).collect_view()}
                </p>
            })
        })
    };
    let lapse = move || {
        playing.get().then(|| {
            photos.with(|all| {
                let ordered: Vec<_> = all.iter().rev().collect();
                ordered.get(frame.get()).map(|p| view! {
                    <figure class="timelapse"><img src=crate::owner::photo_src(&text(&p["photo_id"]), "full") alt=""/>
                        <figcaption>{stamp(ctx, p["taken_at"].as_str())}</figcaption></figure>
                })
            })
        })
    };
    view! {
        <section class="panel block plant-diary">
            <h2>{t("g_diary")}</h2>
            <p class="note">{t("g_diary_note")}</p>
            <p class="controls" role="group">
                {SPANS.iter().map(|(n, key)| view! {
                    <button type="button" aria-pressed=move || (days.get() == *n).to_string() on:click=move |_| days.set(*n)>{t(key)}</button>
                }).collect_view()}
                <button type="button" on:click=play disabled=move || photos.with(|p| p.len() < 2)>{move || if playing.get() { t("g_stop") } else { t("g_timelapse") }}</button>
                <button type="button" class:danger=move || confirm.get() on:click=remove disabled=move || picked.with(Vec::is_empty)>
                    {move || if confirm.get() { t("cam_delete_confirm") } else { t("cam_delete") }}</button>
                <a class="details" href=Route::Cameras.href()>{t("cam_title")}</a>
            </p>
            {live.notice()}
            {calendar}
            {lapse}
            {compare}
            {entries}
            <PlantAdvice plant=plant.get_value()/>
        </section>
    }
}

/// Cameras, their plants and regions, and the photo settings.
#[component]
pub fn Cameras(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/cameras".to_owned()));
    let problem = RwSignal::new(None::<String>);
    let name = RwSignal::new(String::new());
    let provider = RwSignal::new("simulated".to_owned());
    let endpoint = RwSignal::new(String::new());
    let time = RwSignal::new("10:00".to_owned());
    let plants = RwSignal::new(String::new());
    let act = move |path: String| {
        spawn_local(async move {
            let r = send_json(Method::POST, &path, Some(json!({}))).await;
            let _ = problem.try_set(r.err());
            live.reload();
        });
    };
    let add = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let regions: Vec<_> = plants
            .get_untracked()
            .split(',')
            .map(str::trim)
            .filter(|p| !p.is_empty())
            .map(|p| json!({"plant_id": p}))
            .collect();
        let body = json!({
            "name": name.get_untracked(), "provider": provider.get_untracked(),
            "endpoint": Some(endpoint.get_untracked()).filter(|e| !e.is_empty()),
            "capture_time": time.get_untracked(), "utc_offset_minutes": offset(), "plants": regions,
        });
        spawn_local(async move {
            let r = send_json(Method::POST, "/cameras", Some(body)).await;
            let _ = problem.try_set(r.err());
            live.reload();
        });
    };
    let list = move || {
        live.data.with(|d| {
            let cams = d.as_ref()?["cameras"].as_array()?.clone();
            if cams.is_empty() {
                return Some(view! { <p class="muted">{t("cam_none")}</p> }.into_any());
            }
            Some(cams.into_iter().map(|c| {
                let id = text(&c["camera_id"]);
                let (a, b) = (id.clone(), id.clone());
                let shots = c["plants"].as_array().cloned().unwrap_or_default().into_iter().map(|p| {
                    let r = &p["region"];
                    view! {
                        <figure><figcaption><a href=Route::Plant(text(&p["plant_id"])).href()>{text(&p["plant_id"])}</a>
                            " "<small class="muted">{format!("x {:.2} y {:.2} w {:.2} h {:.2}", r["x"].as_f64().unwrap_or(0.0), r["y"].as_f64().unwrap_or(0.0), r["w"].as_f64().unwrap_or(1.0), r["h"].as_f64().unwrap_or(1.0))}</small></figcaption>
                            {p["latest_thumb"].as_str().map(|src| view! { <img src=format!("{HUB}/api/v1{}", src.trim_start_matches("/api/v1")) alt=""/> })}
                        </figure>
                    }
                }).collect_view();
                let ok = c["last_check_ok"].as_bool();
                view! {
                    <article class="lamp">
                        <h3>{text(&c["name"])}{badge("", coded("cam_provider", c["provider"].as_str().unwrap_or_default()))}
                            {match ok { Some(true) => badge("good", t("cam_ok").into()).into_any(), Some(false) => badge("bad", t("cam_failed").into()).into_any(), None => ().into_any() }}</h3>
                        <p class="muted">{t("cam_daily")}" "{c["capture_times"].as_array().filter(|a| !a.is_empty()).map(|a| a.iter().map(text).collect::<Vec<_>>().join(", ")).or_else(|| c["capture_time"].as_str().map(bounded)).unwrap_or_else(|| t("cam_no_daily").into())}
                            " · "{t("cam_last")}" "{stamp(ctx, c["last_capture_at"].as_str())}</p>
                        {c["last_error"].as_str().map(|e| view! { <p class="note bad">{bounded(e)}</p> })}
                        {(c["supported"] == false).then(|| view! { <p class="note">{t("cam_unsupported")}</p> })}
                        {(c["provider"] == "camera_node").then(|| view! { <NodeCamera camera=c.clone() reload=live/> })}
                        <p class="controls">
                            <button type="button" on:click=move |_| act(format!("/cameras/{}/capture", encode(&a)))>{t("cam_capture")}</button>
                            <button type="button" on:click=move |_| act(format!("/cameras/{}/check", encode(&b)))>{t("cam_check")}</button>
                        </p>
                        <div class="diary">{shots}</div>
                    </article>
                }
            }).collect_view().into_any())
        })
    };
    view! {
        <p class="crumbs"><a href=Route::GrowLights.href()>{t("g_lighting")}</a>" / "</p>
        <h2 class="page-title">{t("cam_title")}</h2>
        <p class="note">{t("cam_privacy")}</p>
        {live.notice()}
        {move || problem.get().map(|m| view! { <p class="alert" role="alert">{m}</p> })}
        <section class="panel block"><div class="lamps">{list}</div></section>
        <section class="panel block">
            <h2>{t("cam_add")}</h2>
            <form class="controls" on:submit=add>
                <label>{t("n_name")}" "<input type="text" maxlength="80" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                <label>{t("cam_provider")}" "<select on:change=move |e| provider.set(event_target_value(&e))>
                    {["simulated", "http_snapshot", "esp32_s3", "usb", "camera_node"].map(|p| view! { <option value=p selected=move || provider.get() == p>{coded("cam_provider", p)}</option> }).collect_view()}
                </select></label>
                <label>{t("cam_endpoint")}" "<input type="url" placeholder="http://192.168.1.40/capture" prop:value=endpoint on:input=move |e| endpoint.set(event_target_value(&e))/></label>
                <label>{t("cam_daily")}" "<input type="time" prop:value=time on:input=move |e| time.set(event_target_value(&e))/></label>
                <label>{t("cam_plants")}" "<input type="text" placeholder="plant-1, plant-2" prop:value=plants on:input=move |e| plants.set(event_target_value(&e))/></label>
                <button type="submit" class="primary">{t("cam_add")}</button>
            </form>
            <p class="muted">{t("cam_add_note")}</p>
        </section>
        <PhotoSettings ctx/>
    }
}

/// A camera on a Node: picture times, time zone, size, plant regions, and
/// whether the Node applied the settings (PRD 200).
#[component]
fn NodeCamera(camera: Value, reload: Live<Value>) -> impl IntoView {
    let id = text(&camera["camera_id"]);
    let times = RwSignal::new(
        camera["capture_times"]
            .as_array()
            .map(|a| a.iter().map(text).collect::<Vec<_>>().join(", "))
            .unwrap_or_default(),
    );
    let browser_zone =
        js_sys::Intl::DateTimeFormat::new(&js_sys::Array::new(), &js_sys::Object::new())
            .resolved_options();
    let zone = js_sys::Reflect::get(&browser_zone, &"timeZone".into())
        .ok()
        .and_then(|v| v.as_string())
        .unwrap_or_default();
    let tz = RwSignal::new(camera["timezone"].as_str().map_or(zone, str::to_owned));
    let size = RwSignal::new(camera["frame_size"].as_str().unwrap_or("").to_owned());
    let regions = RwSignal::new(crate::grow::regions_text(
        camera["plants"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    ));
    let problem = RwSignal::new(None::<String>);
    let base = StoredValue::new(camera.clone());
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let plants = match crate::grow::parse_regions(&regions.get_untracked()) {
            Ok(p) => p,
            Err(_) => {
                problem.set(Some(t("cam_regions_bad").into()));
                return;
            }
        };
        let list: Vec<String> = times
            .get_untracked()
            .split(',')
            .map(|s| s.trim().to_owned())
            .filter(|s| !s.is_empty())
            .collect();
        let c = base.get_value();
        let body = json!({
            "name": c["name"], "provider": "camera_node", "node_id": c["node_id"],
            "component_id": c["component_id"], "enabled": c["enabled"],
            "capture_times": list, "timezone": Some(tz.get_untracked()).filter(|z| !z.is_empty()),
            "utc_offset_minutes": offset(),
            "frame_size": Some(size.get_untracked()).filter(|s| !s.is_empty()),
            "plants": plants,
        });
        let path = format!("/cameras/{}", encode(&text(&c["camera_id"])));
        spawn_local(async move {
            let r = send_json(Method::PUT, &path, Some(body)).await;
            let _ = problem.try_set(r.err());
            reload.reload();
        });
    };
    let state = if camera["settings_refused"].is_string() {
        badge(
            "bad",
            format!(
                "{} {}",
                t("cam_settings_refused"),
                bounded(&text(&camera["settings_refused"]))
            ),
        )
    } else if camera["settings_applied"] == true {
        badge("good", t("cam_settings_applied").into())
    } else if camera["config_version"].as_i64().unwrap_or(0) > 0 {
        badge("warn", t("cam_settings_pending").into())
    } else {
        badge("", t("cam_no_times").into())
    };
    view! {
        <p class="muted">{t("cam_on_node")}" "
            <a href=Route::Node(text(&camera["node_id"])).href()>{text(&camera["node_id"])}</a>
            " · "{text(&camera["component_id"])}" "{state}</p>
        <form class="controls" on:submit=save data-camera=id>
            <label>{t("cam_times")}" "<input type="text" placeholder="08:00, 18:00" prop:value=times on:input=move |e| times.set(event_target_value(&e))/></label>
            <label>{t("cam_timezone")}" "<input type="text" placeholder="Europe/Berlin" prop:value=tz on:input=move |e| tz.set(event_target_value(&e))/></label>
            <label>{t("cam_size")}" "<select on:change=move |e| size.set(event_target_value(&e))>
                {["", "vga", "svga", "hd", "uxga", "qxga", "qsxga"].map(|f| view! { <option value=f selected=move || size.get() == f>{if f.is_empty() { t("cam_size_default").to_owned() } else { f.to_uppercase() }}</option> }).collect_view()}
            </select></label>
            <label class="wide">{t("cam_regions")}" "<input type="text" placeholder="fern: 0, 0, 0.5, 1; basil: 0.5, 0, 0.5, 1" prop:value=regions on:input=move |e| regions.set(event_target_value(&e))/></label>
            <button type="submit">{t("save")}</button>
            {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}
        </form>
        <p class="note">{t("cam_node_note")}</p>
    }
}

#[component]
fn PhotoSettings(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/photo-settings".to_owned()));
    let days = RwSignal::new(String::new());
    let limit = RwSignal::new(String::new());
    let keep = RwSignal::new(true);
    let backup = RwSignal::new(true);
    let cameras_on = RwSignal::new(true);
    let loaded = RwSignal::new(false);
    let problem = RwSignal::new(None::<String>);
    Effect::new(move |_| {
        if !loaded.get_untracked()
            && let Some(v) = live.data.get()
        {
            days.set(v["camera_retention_days"].to_string());
            limit.set(v["max_storage_mb"].to_string());
            keep.set(v["retain_manual"] == true);
            backup.set(v["in_backup"] == true);
            cameras_on.set(v["cameras_enabled"] != false);
            loaded.set(true);
        }
    });
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (Ok(d), Ok(l)) = (
            days.get_untracked().trim().parse::<i64>(),
            limit.get_untracked().trim().parse::<i64>(),
        ) else {
            problem.set(Some(t("g_bad_number").into()));
            return;
        };
        let body = json!({"camera_retention_days": d, "max_storage_mb": l, "retain_manual": keep.get_untracked(), "in_backup": backup.get_untracked(), "external_ai_allowed": false, "cameras_enabled": cameras_on.get_untracked()});
        spawn_local(async move {
            let r = send_json(Method::PUT, "/photo-settings", Some(body)).await;
            let _ = problem.try_set(r.err());
            live.reload();
        });
    };
    let usage = move || {
        live.data.with(|v| {
            let v = v.as_ref()?;
            let mb = v["usage"]["bytes"].as_f64().unwrap_or(0.0) / 1_048_576.0;
            Some(format!(
                "{} MB · {:.1} %",
                crate::i18n::decimal(format!("{mb:.1}")),
                v["usage"]["percent_of_limit"].as_f64().unwrap_or(0.0)
            ))
        })
    };
    view! {
        <section class="panel block">
            <h2>{t("cam_settings")}</h2>
            <p>{t("cam_usage")}" "<b>{usage}</b></p>
            <form class="controls" on:submit=save>
                <label>{t("cam_retention")}" "<input type="number" min="1" max="3650" prop:value=days on:input=move |e| days.set(event_target_value(&e))/></label>
                <label>{t("cam_limit")}" "<input type="number" min="16" prop:value=limit on:input=move |e| limit.set(event_target_value(&e))/></label>
                <label class="check"><input type="checkbox" prop:checked=keep on:change=move |e| keep.set(event_target_checked(&e))/>{t("cam_keep_manual")}</label>
                <label class="check"><input type="checkbox" prop:checked=backup on:change=move |e| backup.set(event_target_checked(&e))/>{t("cam_in_backup")}</label>
                <label class="check"><input type="checkbox" prop:checked=cameras_on on:change=move |e| cameras_on.set(event_target_checked(&e))/>{t("cam_master")}</label>
                <button type="submit">{t("save")}</button>
                {move || problem.get().map(|m| view! { <span class="alert" role="alert">{m}</span> })}
            </form>
            <p class="note">{t("cam_ai_note")}</p>
        </section>
    }
}

/// Advice from the plant's recent pictures (PRD 200 F-200-19): on request,
/// shown as advice and never acted on.
#[component]
fn PlantAdvice(plant: String) -> impl IntoView {
    let report = RwSignal::new(None::<Value>);
    let problem = RwSignal::new(None::<String>);
    let plant = StoredValue::new(plant);
    let ask = move |_| {
        let path = format!("/plants/{}/vision-report", encode(&plant.get_value()));
        spawn_local(async move {
            match send_json(Method::POST, &path, Some(json!({}))).await {
                Ok(v) => {
                    let _ = report.try_set(Some(v));
                    let _ = problem.try_set(None);
                }
                Err(e) => {
                    let _ = problem.try_set(Some(e));
                }
            }
        });
    };
    view! {
        <div class="advice">
            <h3>{t("cam_advice")}</h3>
            <p class="note">{t("cam_advice_note")}</p>
            <button type="button" on:click=ask>{t("cam_advice_ask")}</button>
            {move || problem.get().map(|m| view! { <p class="muted">{m}</p> })}
            {move || report.get().map(|v| {
                let r = &v["report"];
                view! {
                    <ul>{r["observations"].as_array().cloned().unwrap_or_default().into_iter().map(|o| view! {
                        <li>{text(&o["text"])}" "<small class="muted">{format!("{} {:.0} %", t("cam_confidence"), o["confidence"].as_f64().unwrap_or(0.0) * 100.0)}</small></li>
                    }).collect_view()}</ul>
                    {r["warnings"].as_array().cloned().unwrap_or_default().into_iter().map(|w| view! { <p class="note">{text(&w)}</p> }).collect_view()}
                    <p class="muted">{format!("{}: {} · {} {}", t("cam_provider"), text(&r["provider"]), r["pictures"], t("cam_pictures"))}</p>
                }
            })}
        </div>
    }
}
