//! Plants: readings, watering, the hardware each one uses, and its settings.
//!
//! What can be bound comes from what the Nodes declare, so a new kind of sensor
//! needs no change here.
use crate::activity::Sieve;
use crate::activity_view::Recent;
use crate::browser::*;
use crate::dashboard::{Ctx, NodeHistory};
use crate::hardware::*;
use crate::i18n::{coded, current, t};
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
    let list = presets();
    let rows = move || {
        let page = live.data.get()?;
        let list = list.get();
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
                    <td data-label=t("h_name")><span class="who-plant">
                        {match p.cover_photo_id.as_deref() {
                            Some(photo) => view! { <img class="thumb" src=crate::owner::photo_src(photo, "thumb") alt="" loading="lazy"/> }.into_any(),
                            None => portrait(preset_of(&list, p.species.as_deref()).as_deref(), "thumb"),
                        }}
                        <span><a href=Route::Plant(p.plant_id.clone()).href()>{p.title()}</a>
                        {p.species.as_deref().map(|s| {
                            let (name, botanical) = species_name(&list, s);
                            view! { <small>{name.map(|n| format!("{n}, "))}<i>{botanical}</i></small> }
                        })}</span></span></td>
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
        <h2 class="page-title">{t("h_plants")}<a class="button primary add-plant" href=Route::NewPlant.href()>{t("pl_add_plant")}</a></h2>
        {live.notice()}
        {rows}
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

/// The picture of a species. A plant of the owner's own has none yet: a place
/// for pictures of people is kept for later (M12-017).
fn portrait(preset: Option<&str>, class: &'static str) -> AnyView {
    match preset.filter(|id| crate::assets::photo(id).is_some()) {
        Some(id) => view! { <img class=class src=format!("plants/{id}.jpg") alt="" loading="lazy"/> }.into_any(),
        None => view! {
            <span class=format!("{class} none") aria-hidden="true">
                <svg viewBox="0 0 24 24"><path d="M12 21v-9M12 14C12 9 8 7 3.5 7 3.5 11.500 7 14 12 14zM12 11c0-4.500 3.500-7 8.500-7 0 4.500-3.500 7-8.500 7z"/></svg>
            </span>
        }.into_any(),
    }
}

/// The large picture with its credit.
fn figure(preset: Option<&str>) -> impl IntoView + use<> {
    let credit = preset.and_then(crate::assets_view::photo_credit);
    view! { <figure>{portrait(preset, "large")}{credit}</figure> }
}

fn preset_of(list: &[Preset], species: Option<&str>) -> Option<String> {
    let species = species?;
    list.iter()
        .find(|p| p.is(species))
        .map(|p| p.preset_id.clone())
}

/// Its name in this language, and the botanical one.
fn species_name(list: &[Preset], species: &str) -> (Option<String>, String) {
    match list.iter().find(|p| p.is(species)) {
        Some(p) => (Some(bounded(p.name(current()))), p.scientific_name.clone()),
        None => (None, bounded(species)),
    }
}

/// A short mark on a card, only where the sources agree it is non-toxic.
fn safe_badge(pets: &Pets) -> Option<impl IntoView + use<>> {
    let key = match (pets.non_toxic_to_cats(), pets.non_toxic_to_dogs()) {
        (true, true) => "pl_safe_both",
        (true, false) => "pl_safe_cats_only",
        (false, true) => "pl_safe_dogs_only",
        (false, false) => return None,
    };
    Some(view! { <small class="badge good pets">{t(key)}</small> })
}

/// A compact numbered link to one source of the entry.
fn cite(sources: &[Reference], id: &str, detail: Option<String>) -> Option<impl IntoView + use<>> {
    let (n, s) = sources.iter().enumerate().find(|(_, s)| s.id == id)?;
    let title = detail.map_or_else(|| s.name.clone(), |d| format!("{}: {d}", s.name));
    Some(view! {
        <sup class="cite"><a href=s.url.clone() target="_blank" rel="noopener noreferrer" title=bounded(&title)>{format!("[{}]", n + 1)}</a></sup>
    })
}

/// The id of the first source used for something.
fn source_for(sources: &[Reference], what: &str) -> String {
    sources
        .iter()
        .find(|s| s.used_for.iter().any(|u| u == what))
        .map(|s| s.id.clone())
        .unwrap_or_default()
}

/// Everything the catalog knows of a species: conditions, care, pets, sources.
/// `titled`: the care list gets its own heading; off where the section has it.
fn care_view(s: &Species, titled: bool) -> impl IntoView + use<> {
    let sources = s.sources.clone();
    let temperature = source_for(&sources, "temperature");
    let climate = s.climate().into_iter().map(|(kind, band, range, detail)| view! {
        <li>{kind}", "{t(band)}": "<b>{range}</b>{cite(&sources, &temperature, Some(detail))}</li>
    }).collect::<Vec<_>>();
    let care = s.advice().into_iter().map(|(what, lines)| {
        let many = lines.len() > 1;
        let lines = lines.into_iter().map(|(text, source, setting)| {
            let place = (setting != "indoor").then(|| view! { <small class="badge">{coded("pl_setting", &setting)}</small>" " });
            view! { <span class="advice">{place}{text}{cite(&sources, &source, None)}</span> }
        }).collect::<Vec<_>>();
        view! { <li class:several=many>{t(what)}": "{lines}</li> }
    }).collect::<Vec<_>>();
    let list = sources.iter().enumerate().map(|(n, src)| {
        let what = src.used_for.iter().map(|u| coded("pl_used", u)).collect::<Vec<_>>().join(", ");
        view! { <li>{format!("[{}] ", n + 1)}<a href=src.url.clone() target="_blank" rel="noopener noreferrer" lang="en">{bounded(&src.name)}</a>" "<small class="muted">{what}", "{src.checked_at.clone()}</small></li> }
    }).collect::<Vec<_>>();
    view! {
        {(!climate.is_empty()).then(|| view! { <h3>{t("pl_climate")}</h3><ul>{climate}</ul> })}
        {(!care.is_empty()).then(|| view! { {titled.then(|| view! { <h3>{t("pl_care")}</h3> })}<ul class="care">{care}</ul> })}
        {pets_view(&s.pets)}
        {(!list.is_empty()).then(|| view! { <h3>{t("pl_sources")}</h3><ol class="sources">{list}</ol> })}
    }
}

/// The recommendations for the species of a plant, where it is in the catalog.
#[component]
fn CareRecommendations(preset: Memo<Option<String>>) -> impl IntoView {
    let about = RwSignal::new(None::<Species>);
    Effect::new(move |_| {
        let Some(id) = preset.get() else {
            about.set(None);
            return;
        };
        spawn_local(async move {
            let found = get_path::<Species>(&format!("/presets/{}", encode(&id)), 8000).await;
            let _ = about.try_set(found.ok());
        });
    });
    move || {
        about.get().map(|s| {
            view! {
                <section class="panel block care-advice">
                    <h2>{t("pl_care")}</h2>
                    {care_view(&s, false)}
                    <p class="note">{t("pl_care_note")}</p>
                    <p class="note">{t("pl_signs_note")}</p>
                </section>
            }
        })
    }
}

/// Cats and dogs: the verdict, what it does, which parts, and each source.
fn pets_view(pets: &Pets) -> impl IntoView + use<> {
    let list = |codes: &[String], prefix: &str| {
        codes
            .iter()
            .map(|c| coded(prefix, c))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let effects = (!pets.effects.is_empty()).then(|| list(&pets.effects, "pl_effect"));
    let parts = (!pets.parts.is_empty()).then(|| list(&pets.parts, "pl_part"));
    let principle = pets.principle.clone();
    let sources = pets.sources.iter().map(|s| view! {
        <li><a href=s.url.clone() target="_blank" rel="noopener noreferrer" lang="en" title=bounded(&s.entry)>{bounded(&s.name)}</a>": "
            {t("pl_cats")}" "{coded("pl_tox", &s.cats)}", "{t("pl_dogs")}" "{coded("pl_tox", &s.dogs)}</li>
    }).collect::<Vec<_>>();
    view! {
        <h3>{t("pl_pets")}</h3>
        <ul>
            <li>{t("pl_cats")}": "<b>{coded("pl_tox", &pets.cats)}</b></li>
            <li>{t("pl_dogs")}": "<b>{coded("pl_tox", &pets.dogs)}</b></li>
            {effects.map(|e| view! { <li>{t("pl_effects")}": "{e}</li> })}
            {parts.map(|p| view! { <li>{t("pl_parts")}": "{p}</li> })}
            {principle.map(|p| view! { <li>{t("pl_principle")}": "<span lang="en">{bounded(&p)}</span></li> })}
        </ul>
        {(!sources.is_empty()).then(|| view! { <details><summary>{t("pl_pet_sources")}</summary><ul>{sources}</ul></details> })}
    }
}

/// The plant catalog. Choosing an entry shows it first. Adding a plant only
/// writes down its name and species: no limit is set and nothing is watered.
#[component]
pub fn NewPlant(ctx: Ctx) -> impl IntoView {
    let _ = ctx;
    let list = presets();
    let search = RwSignal::new(String::new());
    // Only entries a source lists as non-toxic; unknown is left out.
    let for_cats = RwSignal::new(false);
    let for_dogs = RwSignal::new(false);
    // `None`: nothing yet. An empty id: a plant that is not in the catalog.
    let chosen = RwSignal::new(None::<Option<Preset>>);
    let about = RwSignal::new(None::<Species>);
    let name = RwSignal::new(String::new());
    let species = RwSignal::new(String::new());
    let description = RwSignal::new(String::new());
    // The owner's own species, when one of those was chosen.
    let own = RwSignal::new(None::<String>);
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
    let choose = move |preset: Option<Preset>| {
        about.set(None);
        own.set(None);
        let title = preset.as_ref().map(|p| p.name(current()).to_owned());
        name.set(title.unwrap_or_default());
        species.set(
            preset
                .as_ref()
                .map(|p| p.scientific_name.clone())
                .unwrap_or_default(),
        );
        if let Some(id) = preset.as_ref().map(|p| p.preset_id.clone()) {
            spawn_local(async move {
                let found = get_path::<Species>(&format!("/presets/{}", encode(&id)), 8000).await;
                // Another entry may be open by now.
                let same = chosen.try_with_untracked(|c| {
                    c.as_ref()
                        .and_then(Option::as_ref)
                        .is_some_and(|p| p.preset_id == id)
                });
                if same == Some(true) {
                    about.set(found.ok());
                }
            });
        }
        chosen.set(Some(preset));
        window().scroll_to_with_x_and_y(0., 0.);
    };
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let (name, species) = (name.get_untracked(), species.get_untracked());
        if name.trim().is_empty() || act.busy.get_untracked() {
            return;
        }
        let mut body = json!({"plant_id": id, "name": name.trim()});
        if !species.trim().is_empty() {
            body["species"] = json!(species.trim());
        }
        let mut details = json!({});
        let text = description.get_untracked();
        if !text.trim().is_empty() {
            details["description"] = json!(text.trim());
        }
        if let Some(own) = own.get_untracked() {
            details["user_species_id"] = json!(own);
        }
        let details_path = format!("/plants/{}/details", encode(&id));
        act.busy.set(true);
        spawn_local(async move {
            let mut result = write_path(Method::POST, "/plants", Some(body)).await;
            if result.is_ok() && details.as_object().is_some_and(|d| !d.is_empty()) {
                result = write_path(Method::PATCH, &details_path, Some(details)).await;
            }
            let _ = act.busy.try_set(false);
            if result.is_ok() {
                act.done.run(());
            }
            let _ = act.problem.try_set(result.err());
        });
    };
    let save = StoredValue::new(save);
    let info = move || {
        chosen.with(|c| {
            let preset = c.as_ref()?.as_ref()?;
            let other: Vec<_> = preset.synonyms.iter().map(|s| bounded(s)).collect();
            Some(view! {
                {figure(Some(&preset.preset_id))}
                <div>
                    <p><b>{bounded(preset.name(current()))}</b>" "<i>{bounded(&preset.scientific_name)}</i></p>
                    {(!other.is_empty()).then(|| view! { <p class="muted">{t("pl_other_names")}": "<span lang="en">{other.join(", ")}</span></p> })}
                    {move || about.get().map(|s| care_view(&s, true))}
                    <p class="note">{t("pl_no_advice")}</p>
                </div>
            })
        })
    };
    let form = move || {
        view! {
            <section class="panel block new-plant-form">
                <h2>{t("pl_new")}</h2>
                <div class="about">{info}</div>
                <form class="controls new-plant" on:submit=move |e| save.with_value(|s| s.clone()(e))>
                    <label>{t("h_name")}" "
                        <input type="text" maxlength="60" required prop:value=name on:input=move |e| name.set(event_target_value(&e))/>
                    </label>
                    <label>{t("pl_species")}" "
                        <input type="text" maxlength="120" prop:value=species on:input=move |e| species.set(event_target_value(&e))/>
                    </label>
                    <label>{t("o_description")}" "
                        <textarea rows="2" maxlength="4000" prop:value=description on:input=move |e| description.set(event_target_value(&e))></textarea>
                    </label>
                    <button type="submit" class="primary" disabled=act.busy>{t("pl_add")}</button>
                    <button type="button" on:click=move |_| chosen.set(None)>{t("cancel")}</button>
                </form>
                {act.alert()}
            </section>
        }
    };
    let cards = move || {
        let (cats, dogs) = (for_cats.get(), for_dogs.get());
        let found: Vec<_> = list.with(|all| {
            search.with(|text| {
                all.iter()
                    .filter(|p| p.matches(text))
                    .filter(|p| !cats || p.pets.non_toxic_to_cats())
                    .filter(|p| !dogs || p.pets.non_toxic_to_dogs())
                    .cloned()
                    .collect()
            })
        });
        let none = found.is_empty() && !list.with(Vec::is_empty);
        view! {
            {none.then(|| view! { <p class="muted">{t("pl_not_found")}</p> })}
            <div class="items">
                {found.into_iter().map(|p| {
                    let title = bounded(p.name(current()));
                    view! {
                        <button type="button" class="panel item species" on:click={let p = p.clone(); move |_| choose(Some(p.clone()))}>
                            {portrait(Some(&p.preset_id), "shot")}
                            <strong>{title}</strong>
                            <small><i>{bounded(&p.scientific_name)}</i></small>
                            {safe_badge(&p.pets)}
                        </button>
                    }
                }).collect_view()}
                <button type="button" class="panel item species own" on:click=move |_| choose(None)>
                    {portrait(None, "shot")}
                    <strong>{t("pl_own")}</strong>
                    <small>{t("pl_own_note")}</small>
                </button>
            </div>
        }
    };
    view! {
        <p class="crumbs"><a href=Route::Plants.href()>{t("h_plants")}</a>" / "</p>
        <h2 class="page-title">{t("pl_catalog")}</h2>
        <Show when=move || chosen.with(Option::is_some)>{form}</Show>
        <p class="controls"><button type="button" class="primary" on:click=move |_| choose(None)>{t("o_add_own_plant")}</button></p>
        <crate::owner::OwnSpecies choose=Callback::new(move |sp: serde_json::Value| {
            choose(None);
            name.set(sp["name"].as_str().unwrap_or_default().to_owned());
            species.set(sp["scientific_name"].as_str().or(sp["name"].as_str()).unwrap_or_default().to_owned());
            own.set(sp["species_id"].as_str().map(str::to_owned));
        })/>
        <h3>{t("o_builtin_species")}</h3>
        <form class="filters" role="search" on:submit=|e| e.prevent_default()>
            <input type="search" aria-label=t("pl_search") placeholder=t("pl_search")
                prop:value=search on:input=move |e| search.set(event_target_value(&e))/>
            <label><input type="checkbox" prop:checked=for_cats on:change=move |e| for_cats.set(event_target_checked(&e))/>" "{t("pl_safe_cats")}</label>
            <label><input type="checkbox" prop:checked=for_dogs on:change=move |e| for_dogs.set(event_target_checked(&e))/>" "{t("pl_safe_dogs")}</label>
        </form>
        <Show when=move || for_cats.get() || for_dogs.get()>
            <p class="note">{t("pl_safe_note")}</p>
        </Show>
        {cards}
    }
}

/// What kind of plant it is. A name of the catalog is stored as the botanical one.
#[component]
fn SpeciesForm(
    path: String,
    saved: Signal<Option<String>>,
    list: RwSignal<Vec<Preset>>,
    act: Act,
) -> impl IntoView {
    let draft = RwSignal::new(None::<String>);
    let shown = move || {
        draft.get().unwrap_or_else(|| {
            let stored = saved.get().unwrap_or_default();
            list.with(|l| species_name(l, &stored).0).unwrap_or(stored)
        })
    };
    Effect::new(move |_| {
        // What was typed is saved now, or somebody else changed it.
        saved.track();
        draft.set(None);
    });
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let typed = shown();
        let species = list.with_untracked(|l| {
            l.iter()
                .find(|p| p.is(&typed))
                .map_or(typed.trim().to_owned(), |p| p.scientific_name.clone())
        });
        let species = (!species.is_empty()).then_some(species);
        act.send(
            Method::PATCH,
            path.clone(),
            Some(json!({"species": species})),
        );
    };
    view! {
        <form class="controls species-form" on:submit=save>
            <label>{t("pl_species")}" "
                <input type="text" list="species-list" maxlength="120" prop:value=shown on:input=move |e| draft.set(Some(event_target_value(&e)))/>
            </label>
            <datalist id="species-list">
                {move || list.get().into_iter().map(|p| view! { <option value=bounded(p.name(current()))>{p.scientific_name.clone()}</option> }).collect_view()}
            </datalist>
            <button type="submit" disabled=move || act.busy.get() || draft.with(Option::is_none)>{t("save")}</button>
        </form>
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
                .map_or_else(|| "-".into(), |i| format!("{i:.0} / 100"));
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
    let species = Memo::new(move |_| live.data.with(|p| p.as_ref()?.species.clone()));
    let preset = Memo::new(move |_| list.with(|l| species.with(|s| preset_of(l, s.as_deref()))));
    let applied = move || live.data.with(|p| p.as_ref()?.applied_preset_id.clone());
    // Starting values are numbers for soil moisture too, so they are offered
    // only once this sensor was compared with this pot, and never set alone.
    let calibrated = Memo::new(move |_| index.with(|i| i.as_ref().is_some_and(|i| i.ready)));
    let apply = move |_| {
        if let Some(chosen) = preset
            .get_untracked()
            .filter(|_| sure(t("pl_preset_confirm")))
        {
            act.send(
                Method::POST,
                path("/apply-preset"),
                Some(json!({"preset_id": chosen, "overwrite": true})),
            );
        }
    };
    let identity = move || {
        let p = live.data.get()?;
        let named = p
            .species
            .as_deref()
            .map(|s| list.with(|l| species_name(l, s)));
        let nodes: Vec<_> = p
            .nodes()
            .into_iter()
            .map(|id| {
                let title = nodes.data.with(|page| {
                    page.as_ref().and_then(|page| {
                        page.nodes
                            .iter()
                            .find(|n| n.node_id == id)
                            .map(NodeInfo::title)
                    })
                });
                let href = Route::Node(id.clone()).href();
                view! { <a href=href>{title.unwrap_or(id)}</a>" " }
            })
            .collect();
        let raw = p.moisture_index.as_ref();
        let points = raw.map_or(0, |m| {
            u8::from(m.needs_water_raw.is_some()) + u8::from(m.watered_raw.is_some())
        });
        let (tone, reference) = match (raw.is_some_and(|m| m.ready), points) {
            (true, _) => ("good", "pl_cal_ready"),
            (_, 0) => ("late", "pl_cal_none"),
            _ => ("late", "pl_cal_half"),
        };
        Some(facts(vec![
            (
                "pl_species",
                match named {
                    Some((name, botanical)) => {
                        view! { {name.map(|n| format!("{n}, "))}<i>{botanical}</i> }.into_any()
                    }
                    None => t("pl_no_species").into_any(),
                },
            ),
            (
                "h_nodes",
                if nodes.is_empty() {
                    t("pl_no_node").into_any()
                } else {
                    nodes.into_any()
                },
            ),
            (
                "pl_calibration",
                view! { <b class=format!("badge state {tone}")>{t(reference)}</b> }.into_any(),
            ),
            (
                "pl_auto",
                if p.auto_watering_enabled {
                    t("pl_is_on")
                } else {
                    t("pl_is_off")
                }
                .into_any(),
            ),
        ]))
    };
    // Charts start anew only when the plant gets another sensor.
    let history = Memo::new(move |_| {
        live.data.with(|p| {
            let p = p.as_ref()?;
            let first = p
                .bindings
                .iter()
                .find(|b| b.role == "control")
                .or(p.bindings.first());
            let node = first.map(|b| b.node_id.clone())?;
            let all: Vec<_> = p
                .nodes()
                .into_iter()
                .filter(|n| p.bindings.iter().any(|b| b.node_id == *n))
                .collect();
            let wanted: Vec<_> = p
                .bindings
                .iter()
                .map(|b| (b.node_id.clone(), b.sensor_id.clone(), b.kind.clone()))
                .collect();
            Some((node, all, wanted))
        })
    });
    let chosen_node = RwSignal::new(None::<String>);
    let charts = move || {
        let Some((first, all, wanted)) = history.get() else {
            return view! { <p class="muted">{t("pl_no_bindings")}</p> }.into_any();
        };
        let node = chosen_node
            .get()
            .filter(|n| all.contains(n))
            .unwrap_or(first);
        let wanted = wanted
            .into_iter()
            .filter(|w| w.0 == node)
            .map(|w| (w.1, w.2))
            .collect::<Vec<_>>();
        let choice = (all.len() > 1).then(|| {
            let options = all.into_iter().map(|n| {
                let on = n == node;
                view! { <option value=n.clone() selected=on>{n.clone()}</option> }
            }).collect_view();
            view! { <label>{t("node")}" "<select on:change=move |e| chosen_node.set(Some(event_target_value(&e)))>{options}</select></label> }
        });
        view! { {choice}<NodeHistory node=node.clone() wanted ctx/> }.into_any()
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
        <Show when=move || known.get()>
            <section class="panel block about identity">
                {move || match live.data.with(|p| p.as_ref().and_then(|p| p.cover_photo_id.clone())) {
                    Some(photo) => view! { <figure><img class="large" src=crate::owner::photo_src(&photo, "full") alt=""/></figure> }.into_any(),
                    None => preset.with(|p| figure(p.as_deref())).into_any(),
                }}
                <div>{identity}</div>
            </section>
        </Show>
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
            <CareRecommendations preset/>
            <crate::grow_view::LampCards plant=id.get_value() ctx/>
            <crate::grow_view::PlantLighting plant=id.get_value() ctx/>
            <crate::features::rain::view::PlantRain plant=id.get_value() ctx/>
            <crate::setup_view::PlantScales plant=id.get_value() ctx/>
            <crate::grow_view::PlantDiary plant=id.get_value() ctx/>
            <crate::owner::PlantExtras id=id.get_value() ctx/>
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
                <SpeciesForm path=base.get_value() saved=Signal::derive(move || species.get()) list act/>
                <Show when=move || preset.with(Option::is_some)>
                    <h3>{t("pl_start")}</h3>
                    <p class="muted">{t("pl_preset_note")}</p>
                    <Show when=move || calibrated.get() fallback=|| view! { <p class="note">{t("pl_start_locked")}</p> }>
                        <p class="controls">
                            <button id="apply-preset" on:click=apply disabled=act.busy>{t("pl_apply")}</button>
                            {move || applied().map(|_| view! { <small class="muted">{t("pl_applied")}</small> })}
                        </p>
                    </Show>
                </Show>
                <p class="controls"><button class="danger" on:click=remove>{t("pl_remove")}</button></p>
            </section>
            <section class="plant-history"><h2>{t("pl_history")}</h2>{charts}</section>
            <Recent sieve=Sieve { plant: id.get_value(), ..Sieve::default() } ctx/>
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
                node.map(|n| n.title()),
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
