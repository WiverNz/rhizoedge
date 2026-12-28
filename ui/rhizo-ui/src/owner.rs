//! What the owner adds by hand (PRD 132): pictures, own species, hardware that
//! stands near a Node or plant, own hardware models, the arrangement on the
//! diagram, and the Component setup of a Node.
//!
//! None of it is a built-in catalog. Pictures stay on the Hub. A piece of
//! hardware drawn next to a Node is not wired to it unless the owner says how.
use crate::browser::*;
use crate::dashboard::Ctx;
use crate::hardware::*;
use crate::i18n::{coded, t};
use crate::manage::{Live, encode, stamp};
use crate::measurements::bounded;
use leptos::{prelude::*, task::spawn_local};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use wasm_bindgen::JsCast;

/// The text of a JSON string, safe to show.
pub(crate) fn text(v: &Value) -> String {
    v.as_str().map(bounded).unwrap_or_default()
}
pub(crate) fn opt(v: &Value) -> Option<String> {
    v.as_str().filter(|s| !s.is_empty()).map(bounded)
}

/// A stored picture: `full` or `thumb`.
pub fn photo_src(id: &str, variant: &str) -> String {
    format!("{HUB}/api/v1/photos/{}/{variant}", encode(id))
}

/// The file chosen in a file field, which is emptied for the next choice.
fn picked(e: &leptos::ev::Event) -> Option<web_sys::File> {
    let input: web_sys::HtmlInputElement = e.target()?.dyn_into().ok()?;
    let file = input.files()?.get(0);
    input.set_value("");
    file
}

/// What one form is doing: whether it waits for the Hub, and what went wrong.
#[derive(Clone, Copy)]
pub(crate) struct Busy {
    pub(crate) busy: RwSignal<bool>,
    pub(crate) problem: RwSignal<Option<String>>,
}
impl Busy {
    pub(crate) fn new() -> Self {
        Self {
            busy: RwSignal::new(false),
            problem: RwSignal::new(None),
        }
    }
    pub(crate) fn run(
        self,
        work: impl std::future::Future<Output = Result<Value, String>> + 'static,
        done: impl FnOnce(Value) + 'static,
    ) {
        if self.busy.get_untracked() {
            return;
        }
        self.busy.set(true);
        self.problem.set(None);
        spawn_local(async move {
            let result = work.await;
            let _ = self.busy.try_set(false);
            match result {
                Ok(v) => done(v),
                Err(m) => {
                    let _ = self.problem.try_set(Some(m));
                }
            }
        });
    }
    pub(crate) fn alert(self) -> impl IntoView {
        move || {
            self.problem
                .get()
                .map(|m| view! { <p class="alert" role="alert">{m}</p> })
        }
    }
}

/// A JSON change that owns its path, for work that outlives the caller.
pub(crate) fn sj(
    method: Method,
    path: String,
    body: Option<Value>,
) -> impl std::future::Future<Output = Result<Value, String>> + 'static {
    async move { send_json(method, &path, body).await }
}
/// An upload that owns its path.
fn up(
    method: Method,
    path: String,
    file: web_sys::File,
) -> impl std::future::Future<Output = Result<Value, String>> + 'static {
    async move { upload(method, &path, file).await }
}

pub(crate) fn sure(text: &str) -> bool {
    window().confirm_with_message(text).unwrap_or(false)
}

pub(crate) fn go(route: &Route) {
    let _ = window().location().set_hash(&route.href());
}

/// Reads a JSON answer once.
pub(crate) fn fetched(path: impl Into<String>) -> RwSignal<Option<Value>> {
    let out = RwSignal::new(None);
    let path = path.into();
    spawn_local(async move {
        if let Ok(v) = get_path::<Value>(&path, 8000).await {
            let _ = out.try_set(Some(v));
        }
    });
    out
}

/// A choice kept for the next form, such as the Node to add hardware to.
pub fn prefill(value: Value) {
    save_setting("prefill", &value.to_string());
}
fn take_prefill() -> Value {
    let value = setting("prefill")
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(Value::Null);
    save_setting("prefill", "null");
    value
}

// ----------------------------------------------------------------- photos

/// Pictures of one plant or piece of hardware, by date. With `on_cover`, one
/// can be chosen for its card.
#[component]
pub fn PhotoGallery(
    kind: &'static str,
    subject: String,
    #[prop(into)] cover: Signal<Option<String>>,
    #[prop(optional)] on_cover: Option<Callback<Option<String>>>,
) -> impl IntoView {
    let list = RwSignal::new(Vec::<Value>::new());
    let kick = RwSignal::new(0u32);
    let busy = Busy::new();
    let subject = StoredValue::new(subject);
    Effect::new(move |_| {
        kick.track();
        let path = format!(
            "/photos?subject_kind={kind}&subject_id={}",
            encode(&subject.get_value())
        );
        spawn_local(async move {
            if let Ok(v) = get_path::<Value>(&path, 8000).await {
                let photos = v["photos"].as_array().cloned().unwrap_or_default();
                let _ = list.try_set(photos);
            }
        });
    });
    let reload = move || kick.update(|n| *n += 1);
    let add = move |e: leptos::ev::Event| {
        let Some(file) = picked(&e) else { return };
        let path = format!(
            "/photos?subject_kind={kind}&subject_id={}",
            encode(&subject.get_value())
        );
        busy.run(up(Method::POST, path, file), move |photo| {
            // The first picture becomes the cover by itself.
            if let (Some(on_cover), None) = (on_cover, cover.get_untracked()) {
                on_cover.run(photo["photo_id"].as_str().map(str::to_owned));
            }
            reload();
        });
    };
    let groups = move || {
        let mut by_day: BTreeMap<String, Vec<Value>> = BTreeMap::new();
        for p in list.get() {
            let day = p["taken_at"]
                .as_str()
                .unwrap_or_default()
                .get(..10)
                .unwrap_or("")
                .to_owned();
            by_day.entry(day).or_default().push(p);
        }
        by_day
            .into_iter()
            .rev()
            .map(|(day, photos)| {
                let cards = photos
                    .into_iter()
                    .map(|p| {
                        let id = p["photo_id"].as_str().unwrap_or_default().to_owned();
                        let is_cover = cover.get().as_deref() == Some(id.as_str());
                        let (a, b, c, d) = (id.clone(), id.clone(), id.clone(), id.clone());
                        let caption = text(&p["caption"]);
                        view! {
                            <figure class="snap" class:cover=is_cover>
                                <a href=photo_src(&id, "full") target="_blank" rel="noopener">
                                    <img src=photo_src(&id, "thumb") alt=caption.clone() loading="lazy"/>
                                </a>
                                <figcaption>
                                    {(!caption.is_empty()).then(|| view! { <span>{caption.clone()}</span> })}
                                    {is_cover.then(|| view! { <b class="badge good">{t("o_cover")}</b> })}
                                    {p["cloud"].as_str().map(|c| {
                                        let tone = match c { "synced" => "good", "rejected" => "bad", _ => "late" };
                                        view! { <small class=format!("badge {tone}")>{coded("o_cloud", c)}</small> }
                                    })}
                                    <span class="snap-actions">
                                        {on_cover.filter(|_| !is_cover).map(|f| view! {
                                            <button type="button" on:click=move |_| f.run(Some(a.clone()))>{t("o_make_cover")}</button>
                                        })}
                                        <label class="button">{t("o_replace")}
                                            <input type="file" class="sr-only" accept="image/jpeg,image/png,image/webp"
                                                on:change=move |e| {
                                                    if let Some(file) = picked(&e) {
                                                        let path = format!("/photos/{}/image", encode(&b));
                                                        busy.run(up(Method::PUT, path, file), move |_| reload());
                                                    }
                                                }/>
                                        </label>
                                        <input type="date" aria-label=t("o_taken") value=p["taken_at"].as_str().unwrap_or("").get(..10).unwrap_or("").to_owned()
                                            on:change=move |e| {
                                                let day = event_target_value(&e);
                                                if day.len() == 10 {
                                                    let path = format!("/photos/{}", encode(&c));
                                                    let body = json!({"taken_at": format!("{day}T12:00:00Z")});
                                                    busy.run(sj(Method::PATCH, path, Some(body)), move |_| reload());
                                                }
                                            }/>
                                        <button type="button" class="danger" on:click=move |_| {
                                            if sure(t("o_delete_photo")) {
                                                let path = format!("/photos/{}", encode(&d));
                                                busy.run(sj(Method::DELETE, path, None), move |_| reload());
                                            }
                                        }>{t("delete")}</button>
                                    </span>
                                </figcaption>
                            </figure>
                        }
                    })
                    .collect_view();
                view! { <h3 class="snap-day">{day}</h3><div class="snap-grid">{cards}</div> }
            })
            .collect_view()
    };
    view! {
        <section class="panel block photos">
            <h2>{t("o_photos")}
                <label class="button primary upload details">{t("o_upload")}
                    <input type="file" class="sr-only" accept="image/jpeg,image/png,image/webp" on:change=add disabled=busy.busy/>
                </label>
            </h2>
            <p class="note">{t("o_photos_local")}</p>
            {busy.alert()}
            <Show when=move || busy.busy.get()><p class="muted" role="status">{t("o_uploading")}</p></Show>
            <Show when=move || list.with(Vec::is_empty)><p class="muted">{t("o_no_photos")}</p></Show>
            {groups}
        </section>
    }
}

// ------------------------------------------------------------ plant extras

/// A description, an own species, pictures and hardware near the plant.
#[component]
pub fn PlantExtras(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/plants/{}", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let species = fetched("/species");
    let busy = Busy::new();
    let draft = RwSignal::new(None::<String>);
    let id = StoredValue::new(id);
    let details = move |body: Value| {
        let path = format!("/plants/{}/details", encode(&id.get_value()));
        busy.run(sj(Method::PATCH, path, Some(body)), move |_| {
            draft.set(None);
            live.reload();
        });
    };
    let saved = move || {
        live.data
            .with(|p| p.as_ref().map(|p| text(&p["description"])))
            .unwrap_or_default()
    };
    let cover_id = Signal::derive(move || {
        live.data
            .with(|p| p.as_ref().and_then(|p| opt(&p["cover_photo_id"])))
    });
    let own = move || {
        live.data
            .with(|p| p.as_ref().and_then(|p| opt(&p["user_species_id"])))
            .unwrap_or_default()
    };
    let equipment = Live::<Value>::new(
        ctx,
        Signal::derive(move || format!("/equipment?plant_id={}", encode(&id.get_value()))),
    );
    view! {
        <section class="panel block plant-extras">
            <h2>{t("o_about")}</h2>
            <form class="controls stacked" on:submit=move |e| {
                e.prevent_default();
                details(json!({"description": draft.get_untracked().unwrap_or_else(saved)}));
            }>
                <label>{t("o_description")}
                    <textarea rows="3" maxlength="4000" prop:value=move || draft.get().unwrap_or_else(saved)
                        on:input=move |e| draft.set(Some(event_target_value(&e)))></textarea>
                </label>
                <button type="submit" disabled=move || busy.busy.get() || draft.with(Option::is_none)>{t("save")}</button>
            </form>
            <label>{t("o_own_species")}" "
                <select on:change=move |e| {
                    let v = event_target_value(&e);
                    details(json!({"user_species_id": (!v.is_empty()).then_some(v)}));
                }>
                    <option value="" selected=move || own().is_empty()>{t("o_none")}</option>
                    {move || species.get().map(|s| s["species"].as_array().cloned().unwrap_or_default().into_iter().map(|sp| {
                        let sid = sp["species_id"].as_str().unwrap_or_default().to_owned();
                        let chosen = sid == own();
                        view! { <option value=sid selected=chosen>{text(&sp["name"])}</option> }
                    }).collect_view())}
                </select>
            </label>
            {busy.alert()}
        </section>
        <PhotoGallery kind="plant" subject=id.get_value() cover=cover_id
            on_cover=Callback::new(move |photo: Option<String>| details(json!({"cover_photo_id": photo})))/>
        <section class="panel block">
            <h2>{t("o_nearby")}
                <a class="button details" href=Route::EquipmentItem("new".into()).href()
                    on:click=move |_| prefill(json!({"plant_ids": [id.get_value()]}))>{t("o_add_equipment")}</a>
            </h2>
            {move || equipment.data.get().map(|v| equipment_table(&v["equipment"]))}
        </section>
    }
}

// --------------------------------------------------------- own species

/// The owner's species in the plant catalog, apart from the built-in ones.
#[component]
pub fn OwnSpecies(#[prop(into)] choose: Callback<Value>) -> impl IntoView {
    let list = RwSignal::new(Vec::<Value>::new());
    let kick = RwSignal::new(0u32);
    Effect::new(move |_| {
        kick.track();
        spawn_local(async move {
            if let Ok(v) = get_path::<Value>("/species", 8000).await {
                let _ = list.try_set(v["species"].as_array().cloned().unwrap_or_default());
            }
        });
    });
    let busy = Busy::new();
    let open = RwSignal::new(false);
    let (name, botanical, about) = (
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
        RwSignal::new(String::new()),
    );
    let create = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = json!({"name": name.get_untracked(), "scientific_name": botanical.get_untracked(), "description": about.get_untracked()});
        busy.run(send_json(Method::POST, "/species", Some(body)), move |_| {
            name.set(String::new());
            botanical.set(String::new());
            about.set(String::new());
            open.set(false);
            kick.update(|n| *n += 1);
        });
    };
    let remove = move |sid: String| {
        if sure(t("o_delete_species")) {
            busy.run(
                sj(Method::DELETE, format!("/species/{}", encode(&sid)), None),
                move |_| kick.update(|n| *n += 1),
            );
        }
    };
    view! {
        <section class="own-species">
            <h3>{t("o_my_species")}
                <button type="button" class="details" on:click=move |_| open.update(|o| *o = !*o)>{t("o_add_species")}</button>
            </h3>
            <p class="note">{t("o_species_apart")}</p>
            <Show when=move || open.get()>
                <form class="panel block controls stacked" on:submit=create>
                    <label>{t("h_name")}<input type="text" required maxlength="80" prop:value=name on:input=move |e| name.set(event_target_value(&e))/></label>
                    <label>{t("o_scientific")}<input type="text" maxlength="120" prop:value=botanical on:input=move |e| botanical.set(event_target_value(&e))/></label>
                    <label>{t("o_description")}<textarea rows="2" maxlength="4000" prop:value=about on:input=move |e| about.set(event_target_value(&e))></textarea></label>
                    <button type="submit" class="primary" disabled=busy.busy>{t("save")}</button>
                </form>
            </Show>
            {busy.alert()}
            <div class="items">
                {move || list.get().into_iter().map(|sp| {
                    let sid = sp["species_id"].as_str().unwrap_or_default().to_owned();
                    let photo = sp["photo_id"].as_str().map(|p| photo_src(p, "thumb"));
                    let chosen = sp.clone();
                    view! {
                        <div class="panel item species mine">
                            <button type="button" class="plain" on:click=move |_| choose.run(chosen.clone())>
                                {match photo {
                                    Some(src) => view! { <img class="shot" src=src alt="" loading="lazy"/> }.into_any(),
                                    None => view! { <span class="shot none" aria-hidden="true"></span> }.into_any(),
                                }}
                                <strong>{text(&sp["name"])}</strong>
                                <small><i>{text(&sp["scientific_name"])}</i></small>
                            </button>
                            <small class="badge">{t("o_mine")}</small>
                            <a href=Route::Species(sid.clone()).href()>{t("o_open_species")}</a>
                            <button type="button" class="link danger" on:click=move |_| remove(sid.clone())>{t("delete")}</button>
                        </div>
                    }
                }).collect_view()}
            </div>
        </section>
    }
}

/// One own species: its details, its photos and the plants of it.
#[component]
pub fn SpeciesPage(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/species/{}", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    let plants = Live::<Value>::new(ctx, Signal::derive(|| "/plants?limit=500".into()));
    let draft = RwSignal::new(None::<Value>);
    let busy = Busy::new();
    let id = StoredValue::new(id);
    let field = move |key: &'static str| {
        move || {
            draft
                .with(|d| d.as_ref().map(|d| text(&d[key])))
                .unwrap_or_else(|| {
                    live.data
                        .with(|s| s.as_ref().map(|s| text(&s[key])).unwrap_or_default())
                })
        }
    };
    let set = move |key: &'static str| {
        move |e: leptos::ev::Event| {
            let v = event_target_value(&e);
            let mut d = draft.get_untracked().unwrap_or_else(|| json!({}));
            d[key] = json!(v);
            draft.set(Some(d));
        }
    };
    let path = move || format!("/species/{}", encode(&id.get_value()));
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let Some(body) = draft.get_untracked() else {
            return;
        };
        busy.run(sj(Method::PATCH, path(), Some(body)), move |v| {
            draft.set(None);
            live.data.set(Some(v));
        });
    };
    let cover = Signal::derive(move || {
        live.data
            .with(|s| s.as_ref().and_then(|s| opt(&s["photo_id"])))
    });
    let set_cover = Callback::new(move |photo: Option<String>| {
        busy.run(
            sj(Method::PATCH, path(), Some(json!({"photo_id": photo}))),
            move |v| live.data.set(Some(v)),
        );
    });
    let mine = move || {
        plants.data.with(|p| {
            let list = p.as_ref()?["plants"].as_array()?.clone();
            let own: Vec<Value> = list
                .into_iter()
                .filter(|p| p["user_species_id"] == id.get_value().as_str())
                .collect();
            Some(if own.is_empty() {
                view! { <p class="muted">{t("o_no_plants_of_species")}</p> }.into_any()
            } else {
                view! { <ul>{own.into_iter().map(|p| {
                    let pid = text(&p["plant_id"]);
                    view! { <li><a href=Route::Plant(pid).href()>{text(&p["name"])}</a></li> }
                }).collect_view()}</ul> }
                .into_any()
            })
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Plants.href()>{t("h_plants")}</a>" / "<a href=Route::NewPlant.href()>{t("o_my_species")}</a>" / "</p>
        <h2 class="page-title">{field("name")}" "<small class="badge">{t("o_mine")}</small></h2>
        {live.notice()}
        <Show when=move || live.data.with(Option::is_some)>
            <section class="panel block about identity">
                {move || cover.get().map(|p| view! { <figure><img class="large" src=photo_src(&p, "full") alt=""/></figure> })}
                <form class="controls stacked" on:submit=save>
                    <label>{t("h_name")}<input type="text" required maxlength="80" prop:value=field("name") on:input=set("name")/></label>
                    <label>{t("o_scientific")}<input type="text" maxlength="120" prop:value=field("scientific_name") on:input=set("scientific_name")/></label>
                    <label>{t("o_description")}<textarea rows="3" maxlength="4000" prop:value=field("description") on:input=set("description")></textarea></label>
                    <button type="submit" class="primary" disabled=move || busy.busy.get() || draft.with(Option::is_none)>{t("save")}</button>
                    {busy.alert()}
                </form>
            </section>
            <PhotoGallery kind="species" subject=id.get_value() cover on_cover=set_cover/>
            <section class="panel block"><h2>{t("h_plants")}</h2>{mine}</section>
        </Show>
    }
}

// --------------------------------------------------------- equipment

/// The kind of hardware a built-in catalog category stands for.
pub fn category_for(catalog: &str) -> &'static str {
    match catalog {
        "lighting" => "grow_light",
        "cameras" => "camera",
        "power" => "power_supply",
        "pumps" => "pump",
        "soil_sensors" | "air_sensors" | "light_sensors" | "level_sensors" | "leak_sensors"
        | "weather_sensors" => "sensor",
        "microcontrollers" | "communication" | "drivers" | "displays" => "module",
        _ => "other",
    }
}

fn category_label(c: &str) -> String {
    coded("o_cat", c)
}

fn equipment_table(items: &Value) -> AnyView {
    let items = items.as_array().cloned().unwrap_or_default();
    if items.is_empty() {
        return view! { <p class="muted">{t("o_no_equipment")}</p> }.into_any();
    }
    let rows = items
        .into_iter()
        .map(|e| {
            let id = e["equipment_id"].as_str().unwrap_or_default().to_owned();
            let model = opt(&e["model_name"])
                .or_else(|| opt(&e["catalog_name"]))
                .or_else(|| {
                    let m = [opt(&e["manufacturer"]), opt(&e["model"])];
                    let joined: Vec<_> = m.into_iter().flatten().collect();
                    (!joined.is_empty()).then(|| joined.join(" "))
                })
                .unwrap_or_else(|| "-".into());
            let wired = e["electrically_connected"] == true;
            let place = [opt(&e["node_id"]), opt(&e["location"])]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join(" · ");
            view! {
                <tr>
                    <td data-label=t("h_name")><span class="who-plant">
                        {e["thumb"].as_str().map(|_| view! { <img class="thumb" src=photo_src(e["photo_id"].as_str().unwrap_or_default(), "thumb") alt=""/> })}
                        <a href=Route::EquipmentItem(id).href()>{text(&e["name"])}</a></span></td>
                    <td data-label=t("type")>{category_label(e["category"].as_str().unwrap_or("other"))}</td>
                    <td data-label=t("h_model")>{model}</td>
                    <td data-label=t("o_place")>{if place.is_empty() { "-".into() } else { place }}</td>
                    <td data-label=t("o_connection")>{if wired {
                        view! { <b class="badge check">{coded("o_conn", e["connection"]["method"].as_str().unwrap_or("other"))}</b> }.into_any()
                    } else {
                        view! { <span class="muted">{t("o_not_wired")}</span> }.into_any()
                    }}</td>
                    <td data-label=t("status")>{coded("o_plan", e["plan_state"].as_str().unwrap_or("installed"))}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <table class="list">
            <thead><tr><th>{t("h_name")}</th><th>{t("type")}</th><th>{t("h_model")}</th><th>{t("o_place")}</th><th>{t("o_connection")}</th><th>{t("status")}</th></tr></thead>
            <tbody>{rows}</tbody>
        </table>
    }
    .into_any()
}

/// Devices > Hardware: everything registered by hand.
#[component]
pub fn EquipmentList(ctx: Ctx) -> impl IntoView {
    let category = RwSignal::new(String::new());
    let path = Signal::derive(move || {
        let c = category.get();
        if c.is_empty() {
            "/equipment".into()
        } else {
            format!("/equipment?category={}", encode(&c))
        }
    });
    let live = Live::<Value>::new(ctx, path);
    let categories = fetched("/equipment/categories");
    view! {
        <h2 class="page-title">{t("o_equipment")}
            <a class="button primary details" href=Route::EquipmentItem("new".into()).href()>{t("o_add_equipment")}</a>
        </h2>
        <p class="note">{t("o_equipment_note")}</p>
        <form class="filters" on:submit=|e| e.prevent_default()>
            <label>{t("type")}" "
                <select on:change=move |e| category.set(event_target_value(&e))>
                    <option value="">{t("o_all")}</option>
                    {move || categories.get().map(|c| c["categories"].as_array().cloned().unwrap_or_default().into_iter().map(|c| {
                        let id = c["category"].as_str().unwrap_or_default().to_owned();
                        view! { <option value=id.clone()>{category_label(&id)}</option> }
                    }).collect_view())}
                </select>
            </label>
        </form>
        {live.notice()}
        <section class="panel block">{move || live.data.get().map(|v| equipment_table(&v["equipment"]))}</section>
    }
}

/// The characteristics of a category, as fields bound to `specs` of a draft.
fn spec_fields(categories: RwSignal<Option<Value>>, draft: RwSignal<Value>) -> impl IntoView {
    move || {
        let category = draft.with(|d| d["category"].as_str().unwrap_or("other").to_owned());
        let fields = categories.with(|c| {
            c.as_ref()
                .and_then(|c| c["categories"].as_array())
                .and_then(|list| list.iter().find(|x| x["category"] == category.as_str()))
                .and_then(|x| x["fields"].as_array().cloned())
                .unwrap_or_default()
        });
        let inputs = fields
            .into_iter()
            .map(|f| {
                let key = f["key"].as_str().unwrap_or_default().to_owned();
                let kind = f["type"].as_str().unwrap_or("text").to_owned();
                let unit = f["unit"].as_str().unwrap_or_default().to_owned();
                let label = format!("{}{}", coded("o_f", &key), if unit.is_empty() { String::new() } else { format!(", {unit}") });
                let (k1, k2) = (key.clone(), key.clone());
                let current = move || draft.with(|d| d["specs"][&k1].clone());
                let set = move |v: Value| draft.update(|d| {
                    if !d["specs"].is_object() {
                        d["specs"] = json!({});
                    }
                    d["specs"][&k2] = v;
                });
                match kind.as_str() {
                    "bool" => view! {
                        <label class="check"><input type="checkbox" prop:checked=move || current() == true
                            on:change=move |e| set(json!(event_target_checked(&e)))/>{label}</label>
                    }.into_any(),
                    "number" | "integer" => {
                        let step = if kind == "integer" { "1" } else { "any" };
                        view! {
                            <label>{label}<input type="number" step=step min=f["min"].to_string() max=f["max"].to_string()
                                prop:value=move || current().as_f64().map(|n| n.to_string()).unwrap_or_default()
                                on:input=move |e| {
                                    let raw = event_target_value(&e);
                                    set(raw.parse::<f64>().ok().map_or(Value::Null, |n| {
                                        if kind == "integer" { json!(n as i64) } else { json!(n) }
                                    }));
                                }/></label>
                        }.into_any()
                    }
                    "time" => view! {
                        <label>{label}<input type="time" prop:value=move || current().as_str().unwrap_or("").to_owned()
                            on:input=move |e| { let v = event_target_value(&e); set(if v.is_empty() { Value::Null } else { json!(v) }); }/></label>
                    }.into_any(),
                    _ => view! {
                        <label>{label}<input type="text" maxlength="120" prop:value=move || current().as_str().unwrap_or("").to_owned()
                            on:input=move |e| set(json!(event_target_value(&e)))/></label>
                    }.into_any(),
                }
            })
            .collect_view();
        let custom = move || {
            let own = draft.with(|d| d["specs"]["custom"].as_array().cloned().unwrap_or_default());
            own.into_iter().enumerate().map(|(i, c)| {
                let field = move |which: &'static str| move |e: leptos::ev::Event| {
                    let v = event_target_value(&e);
                    draft.update(|d| d["specs"]["custom"][i][which] = json!(v));
                };
                view! {
                    <span class="pair">
                        <input type="text" maxlength="60" aria-label=t("o_char_name") placeholder=t("o_char_name") value=text(&c["name"]) on:input=field("name")/>
                        <input type="text" maxlength="120" aria-label=t("o_char_value") placeholder=t("o_char_value") value=text(&c["value"]) on:input=field("value")/>
                        <button type="button" on:click=move |_| draft.update(|d| {
                            if let Some(list) = d["specs"]["custom"].as_array_mut() { list.remove(i); }
                        })>{t("o_remove")}</button>
                    </span>
                }
            }).collect_view()
        };
        view! {
            <fieldset class="specs"><legend>{t("o_specs")}</legend>
                {inputs}
                {custom}
                <button type="button" on:click=move |_| draft.update(|d| {
                    if !d["specs"].is_object() { d["specs"] = json!({}); }
                    let list = d["specs"]["custom"].as_array().cloned().unwrap_or_default();
                    let mut list = list;
                    list.push(json!({"name": "", "value": ""}));
                    d["specs"]["custom"] = json!(list);
                })>{t("o_add_char")}</button>
            </fieldset>
        }
    }
}

/// Removes empty values so the Hub stores what was said.
fn cleaned(mut body: Value) -> Value {
    if let Some(specs) = body["specs"].as_object_mut() {
        specs.retain(|_, v| !(v.is_null() || v.as_str() == Some("")));
        if let Some(Value::Array(own)) = specs.get_mut("custom") {
            own.retain(|c| c["name"].as_str().is_some_and(|s| !s.trim().is_empty()));
        }
    }
    if let Some(map) = body.as_object_mut() {
        map.retain(|_, v| !(v.as_str() == Some("")));
        for key in [
            "equipment_id",
            "model_id",
            "source",
            "instances",
            "thumb",
            "created_at",
            "updated_at",
            "driver_support",
            "electrically_connected",
            "catalog_name",
            "catalog_bench_type",
            "model_name",
        ] {
            map.remove(key);
        }
    }
    body
}

/// A field of a draft bound to one text key.
fn text_field(
    draft: RwSignal<Value>,
    key: &'static str,
    label: &'static str,
    max: u32,
) -> impl IntoView {
    view! {
        <label>{t(label)}<input type="text" maxlength=max.to_string()
            prop:value=move || draft.with(|d| d[key].as_str().unwrap_or("").to_owned())
            on:input=move |e| draft.update(|d| d[key] = json!(event_target_value(&e)))/></label>
    }
}

/// One piece of hardware: new, or one that exists.
#[component]
pub fn EquipmentEdit(id: String, ctx: Ctx) -> impl IntoView {
    let _ = ctx;
    let new = id == "new";
    let draft = RwSignal::new(
        json!({"name": "", "category": "grow_light", "specs": {}, "plant_ids": [], "plan_state": "installed"}),
    );
    if new {
        let given = take_prefill();
        if let Some(map) = given.as_object() {
            draft.update(|d| {
                for (k, v) in map {
                    d[k] = v.clone();
                }
            });
        }
    }
    let loaded = RwSignal::new(new);
    let id = StoredValue::new(id);
    if !new {
        spawn_local(async move {
            if let Ok(v) =
                get_path::<Value>(&format!("/equipment/{}", encode(&id.get_value())), 8000).await
            {
                let _ = draft.try_set(v);
                let _ = loaded.try_set(true);
            }
        });
    }
    let categories = fetched("/equipment/categories");
    let catalog = fetched("/hardware/catalog");
    let models = fetched("/hardware/models");
    let nodes = fetched("/hardware/nodes?limit=200");
    let plants = fetched("/plants?limit=500");
    let busy = Busy::new();
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = cleaned(draft.get_untracked());
        let (method, path) = if new {
            (Method::POST, "/equipment".to_owned())
        } else {
            (
                Method::PUT,
                format!("/equipment/{}", encode(&id.get_value())),
            )
        };
        busy.run(sj(method, path, Some(body)), move |saved| {
            if let Some(sid) = saved["equipment_id"].as_str() {
                if new {
                    go(&Route::EquipmentItem(sid.to_owned()));
                } else {
                    draft.set(saved);
                }
            }
        });
    };
    let remove = move |_| {
        if sure(t("o_delete_equipment")) {
            busy.run(
                sj(
                    Method::DELETE,
                    format!("/equipment/{}", encode(&id.get_value())),
                    None,
                ),
                |_| go(&Route::Equipment),
            );
        }
    };
    let node_components = move || {
        let node = draft.with(|d| d["node_id"].as_str().unwrap_or("").to_owned());
        nodes.with(|n| {
            n.as_ref()
                .and_then(|n| n["nodes"].as_array())
                .and_then(|list| list.iter().find(|x| x["node_id"] == node.as_str()))
                .and_then(|x| x["components"].as_array().cloned())
                .unwrap_or_default()
        })
    };
    let source = move || {
        draft.with(|d| {
            if d["model_id"].is_string() {
                "model"
            } else if d["catalog_id"].is_string() {
                "catalog"
            } else {
                "manual"
            }
        })
    };
    let form = move || {
        view! {
            <form class="panel block controls stacked equipment-form" on:submit=save>
                <label>{t("h_name")}<input type="text" required maxlength="80"
                    prop:value=move || draft.with(|d| d["name"].as_str().unwrap_or("").to_owned())
                    on:input=move |e| draft.update(|d| d["name"] = json!(event_target_value(&e)))/></label>
                <label>{t("type")}
                    <select on:change=move |e| draft.update(|d| { d["category"] = json!(event_target_value(&e)); d["specs"] = json!({}); })>
                        {move || categories.get().map(|c| c["categories"].as_array().cloned().unwrap_or_default().into_iter().map(|c| {
                            let cid = c["category"].as_str().unwrap_or_default().to_owned();
                            let chosen = draft.with_untracked(|d| d["category"] == cid.as_str());
                            view! { <option value=cid.clone() selected=chosen>{category_label(&cid)}</option> }
                        }).collect_view())}
                    </select>
                </label>
                <fieldset><legend>{t("o_source")}</legend>
                    <label>{t("o_from_catalog")}
                        <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| { d["catalog_id"] = if v.is_empty() { Value::Null } else { json!(v) }; if !v.is_empty() { d["model_id"] = Value::Null; } }); }>
                            <option value="">{t("o_none")}</option>
                            {move || catalog.get().map(|c| c["items"].as_array().cloned().unwrap_or_default().into_iter().map(|item| {
                                let cid = item["id"].as_str().unwrap_or_default().to_owned();
                                let chosen = draft.with_untracked(|d| d["catalog_id"] == cid.as_str());
                                view! { <option value=cid selected=chosen>{text(&item["entry"]["name"])}</option> }
                            }).collect_view())}
                        </select>
                    </label>
                    <label>{t("o_from_models")}
                        <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| { d["model_id"] = if v.is_empty() { Value::Null } else { json!(v) }; if !v.is_empty() { d["catalog_id"] = Value::Null; } }); }>
                            <option value="">{t("o_none")}</option>
                            {move || models.get().map(|m| m["models"].as_array().cloned().unwrap_or_default().into_iter().map(|m| {
                                let mid = m["model_id"].as_str().unwrap_or_default().to_owned();
                                let chosen = draft.with_untracked(|d| d["model_id"] == mid.as_str());
                                view! { <option value=mid selected=chosen>{text(&m["name"])}</option> }
                            }).collect_view())}
                        </select>
                    </label>
                    <small class="muted">{move || coded("o_src", source())}</small>
                </fieldset>
                {text_field(draft, "manufacturer", "o_manufacturer", 120)}
                {text_field(draft, "model", "h_model", 120)}
                {spec_fields(categories, draft)}
                <label>{t("o_notes")}<textarea rows="3" maxlength="4000"
                    prop:value=move || draft.with(|d| d["notes"].as_str().unwrap_or("").to_owned())
                    on:input=move |e| draft.update(|d| d["notes"] = json!(event_target_value(&e)))></textarea></label>
                {text_field(draft, "location", "o_location", 120)}
                <fieldset><legend>{t("o_belongs")}</legend>
                    <label class="check"><input type="checkbox" prop:checked=move || draft.with(|d| d["at_hub"] == true)
                        on:change=move |e| draft.update(|d| d["at_hub"] = json!(event_target_checked(&e)))/>{t("hub")}</label>
                    <label>{t("node")}
                        <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| d["node_id"] = if v.is_empty() { Value::Null } else { json!(v) }); }>
                            <option value="">{t("o_none")}</option>
                            {move || nodes.get().map(|n| n["nodes"].as_array().cloned().unwrap_or_default().into_iter().map(|n| {
                                let nid = n["node_id"].as_str().unwrap_or_default().to_owned();
                                let chosen = draft.with_untracked(|d| d["node_id"] == nid.as_str());
                                let label = opt(&n["name"]).unwrap_or_else(|| nid.clone());
                                view! { <option value=nid selected=chosen>{label}</option> }
                            }).collect_view())}
                        </select>
                    </label>
                    <div class="checks" role="group" aria-label=t("h_plants")>
                        {move || plants.get().map(|p| p["plants"].as_array().cloned().unwrap_or_default().into_iter().map(|p| {
                            let pid = p["plant_id"].as_str().unwrap_or_default().to_owned();
                            let (a, b) = (pid.clone(), pid.clone());
                            view! {
                                <label class="check"><input type="checkbox"
                                    prop:checked=move || draft.with(|d| d["plant_ids"].as_array().is_some_and(|l| l.iter().any(|x| x == a.as_str())))
                                    on:change=move |e| {
                                        let on = event_target_checked(&e);
                                        draft.update(|d| {
                                            let mut list: Vec<Value> = d["plant_ids"].as_array().cloned().unwrap_or_default();
                                            list.retain(|x| x != b.as_str());
                                            if on { list.push(json!(b)); }
                                            d["plant_ids"] = json!(list);
                                        });
                                    }/>{text(&p["name"])}</label>
                            }
                        }).collect_view())}
                    </div>
                </fieldset>
                <fieldset><legend>{t("o_connection")}</legend>
                    <p class="note">{t("o_connection_note")}</p>
                    <label>{t("o_how_connected")}
                        <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| {
                            if v == "none" { d["connection"] = Value::Null; } else {
                                if !d["connection"].is_object() { d["connection"] = json!({}); }
                                d["connection"]["method"] = json!(v);
                            }
                        }); }>
                            {move || categories.get().map(|c| c["connections"].as_array().cloned().unwrap_or_default().into_iter().map(|m| {
                                let mid = m.as_str().unwrap_or_default().to_owned();
                                let chosen = draft.with_untracked(|d| d["connection"]["method"].as_str().unwrap_or("none") == mid);
                                view! { <option value=mid.clone() selected=chosen>{coded("o_conn", &mid)}</option> }
                            }).collect_view())}
                        </select>
                    </label>
                    <Show when=move || draft.with(|d| d["connection"].is_object())>
                        <label>{t("o_conn_detail")}<input type="text" maxlength="120"
                            prop:value=move || draft.with(|d| d["connection"]["detail"].as_str().unwrap_or("").to_owned())
                            on:input=move |e| draft.update(|d| d["connection"]["detail"] = json!(event_target_value(&e)))/></label>
                        <label>{t("o_conn_component")}
                            <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| d["connection"]["component_id"] = if v.is_empty() { Value::Null } else { json!(v) }); }>
                                <option value="">{t("o_none")}</option>
                                {move || node_components().into_iter().map(|c| {
                                    let cid = c["id"].as_str().unwrap_or_default().to_owned();
                                    let chosen = draft.with_untracked(|d| d["connection"]["component_id"] == cid.as_str());
                                    view! { <option value=cid.clone() selected=chosen>{opt(&c["name"]).unwrap_or_else(|| cid.clone())}</option> }
                                }).collect_view()}
                            </select>
                        </label>
                    </Show>
                </fieldset>
                <label>{t("status")}
                    <select on:change=move |e| draft.update(|d| d["plan_state"] = json!(event_target_value(&e)))>
                        {["installed", "planned"].map(|s| {
                            let chosen = draft.with_untracked(|d| d["plan_state"].as_str().unwrap_or("installed") == s);
                            view! { <option value=s selected=chosen>{coded("o_plan", s)}</option> }
                        }).collect_view()}
                    </select>
                </label>
                <p class="controls">
                    <button type="submit" class="primary" disabled=busy.busy>{t("save")}</button>
                    {(!new).then(|| view! { <button type="button" class="danger" on:click=remove>{t("delete")}</button> })}
                </p>
                {busy.alert()}
            </form>
        }
    };
    let cover = Signal::derive(move || draft.with(|d| opt(&d["photo_id"])));
    let set_cover = Callback::new(move |photo: Option<String>| {
        draft.update(|d| d["photo_id"] = json!(photo));
        let body = cleaned(draft.get_untracked());
        busy.run(
            sj(
                Method::PUT,
                format!("/equipment/{}", encode(&id.get_value())),
                Some(body),
            ),
            move |saved| draft.set(saved),
        );
    });
    view! {
        <p class="crumbs"><a href=Route::Equipment.href()>{t("o_equipment")}</a>" / "</p>
        <h2 class="page-title">{move || if new { t("o_add_equipment").to_owned() } else { draft.with(|d| text(&d["name"])) }}</h2>
        {move || (!new && draft.with(|d| d["category"] == "grow_light")).then(|| view! {
            <p class="note">{t("g_lamp_entry_note")}" "<a class="button" href=Route::GrowLight(id.get_value()).href()>{t("g_setup")}</a></p>
        })}
        <Show when=move || loaded.get() fallback=|| view! { <p class="muted">{t("h_loading")}</p> }>{form}</Show>
        {(!new).then(|| view! { <PhotoGallery kind="equipment" subject=id.get_value() cover on_cover=set_cover/> })}
    }
}

// ------------------------------------------------------------ own models

/// The owner's models, in the hardware catalog but apart from it.
#[component]
pub fn OwnModels() -> impl IntoView {
    let models = fetched("/hardware/models");
    view! {
        <section class="panel block own-models">
            <h2>{t("o_my_models")}
                <a class="button primary details" href=Route::Model("new".into()).href()>{t("o_add_model")}</a>
            </h2>
            <p class="note">{t("o_models_note")}</p>
            {move || models.get().map(|m| {
                let list = m["models"].as_array().cloned().unwrap_or_default();
                if list.is_empty() {
                    return view! { <p class="muted">{t("o_no_models")}</p> }.into_any();
                }
                view! {
                    <div class="items">
                        {list.into_iter().map(|m| {
                            let mid = m["model_id"].as_str().unwrap_or_default().to_owned();
                            view! {
                                <a class="panel item" href=Route::Model(mid).href()>
                                    {match m["photo_id"].as_str() {
                                        Some(p) => view! { <img class="shot" src=photo_src(p, "thumb") alt="" loading="lazy"/> }.into_any(),
                                        None => view! { <span class="shot none" aria-hidden="true"></span> }.into_any(),
                                    }}
                                    <strong>{text(&m["name"])}</strong>
                                    <small>{category_label(m["category"].as_str().unwrap_or("other"))}" · "{msg!("o_instances", m["instances"].as_i64().unwrap_or(0))}</small>
                                    <small class="badge">{if m["driver_model"].is_string() { t("o_driver_linked") } else { t("o_no_driver") }}</small>
                                </a>
                            }
                        }).collect_view()}
                    </div>
                }.into_any()
            })}
        </section>
    }
}

/// One own model: its details, its pieces, its picture.
#[component]
pub fn ModelEdit(id: String, ctx: Ctx) -> impl IntoView {
    let new = id == "new";
    let draft =
        RwSignal::new(json!({"name": "", "category": "other", "specs": {}, "interfaces": []}));
    let loaded = RwSignal::new(new);
    let id = StoredValue::new(id);
    if !new {
        spawn_local(async move {
            if let Ok(v) = get_path::<Value>(
                &format!("/hardware/models/{}", encode(&id.get_value())),
                8000,
            )
            .await
            {
                let _ = draft.try_set(v);
                let _ = loaded.try_set(true);
            }
        });
    }
    let categories = fetched("/equipment/categories");
    let catalog = fetched("/hardware/catalog");
    let pieces = Live::<Value>::new(ctx, Signal::derive(|| "/equipment".into()));
    let busy = Busy::new();
    let save = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let body = cleaned(draft.get_untracked());
        let (method, path) = if new {
            (Method::POST, "/hardware/models".to_owned())
        } else {
            (
                Method::PUT,
                format!("/hardware/models/{}", encode(&id.get_value())),
            )
        };
        busy.run(sj(method, path, Some(body)), move |saved| {
            if let Some(mid) = saved["model_id"].as_str() {
                if new {
                    go(&Route::Model(mid.to_owned()));
                } else {
                    draft.set(saved);
                }
            }
        });
    };
    let remove = move |_| {
        if sure(t("o_delete_model")) {
            busy.run(
                sj(
                    Method::DELETE,
                    format!("/hardware/models/{}", encode(&id.get_value())),
                    None,
                ),
                |_| go(&Route::Catalog),
            );
        }
    };
    let add_piece = move |_| {
        let d = draft.get_untracked();
        let count = pieces.data.with_untracked(|p| {
            p.as_ref()
                .and_then(|p| {
                    p["equipment"]
                        .as_array()
                        .map(|l| l.iter().filter(|e| e["model_id"] == d["model_id"]).count())
                })
                .unwrap_or(0)
        });
        let body = json!({
            "name": format!("{} {}", d["name"].as_str().unwrap_or(""), count + 1),
            "category": d["category"], "model_id": d["model_id"],
            "manufacturer": d["manufacturer"], "model": d["model"], "specs": d["specs"],
        });
        busy.run(
            send_json(Method::POST, "/equipment", Some(cleaned(body))),
            move |saved| {
                if let Some(sid) = saved["equipment_id"].as_str() {
                    go(&Route::EquipmentItem(sid.to_owned()));
                }
            },
        );
    };
    let form = move || {
        view! {
            <form class="panel block controls stacked" on:submit=save>
                <label>{t("h_name")}<input type="text" required maxlength="80"
                    prop:value=move || draft.with(|d| d["name"].as_str().unwrap_or("").to_owned())
                    on:input=move |e| draft.update(|d| d["name"] = json!(event_target_value(&e)))/></label>
                <label>{t("type")}
                    <select on:change=move |e| draft.update(|d| { d["category"] = json!(event_target_value(&e)); d["specs"] = json!({}); })>
                        {move || categories.get().map(|c| c["categories"].as_array().cloned().unwrap_or_default().into_iter().map(|c| {
                            let cid = c["category"].as_str().unwrap_or_default().to_owned();
                            let chosen = draft.with_untracked(|d| d["category"] == cid.as_str());
                            view! { <option value=cid.clone() selected=chosen>{category_label(&cid)}</option> }
                        }).collect_view())}
                    </select>
                </label>
                {text_field(draft, "manufacturer", "o_manufacturer", 120)}
                {text_field(draft, "model", "h_model", 120)}
                <label>{t("o_description")}<textarea rows="3" maxlength="4000"
                    prop:value=move || draft.with(|d| d["description"].as_str().unwrap_or("").to_owned())
                    on:input=move |e| draft.update(|d| d["description"] = json!(event_target_value(&e)))></textarea></label>
                {spec_fields(categories, draft)}
                <fieldset><legend>{t("o_interfaces")}</legend>
                    <div class="checks">
                        {move || categories.get().map(|c| c["interfaces"].as_array().cloned().unwrap_or_default().into_iter().map(|i| {
                            let name = i.as_str().unwrap_or_default().to_owned();
                            let (a, b) = (name.clone(), name.clone());
                            view! {
                                <label class="check"><input type="checkbox"
                                    prop:checked=move || draft.with(|d| d["interfaces"].as_array().is_some_and(|l| l.iter().any(|x| x == a.as_str())))
                                    on:change=move |e| {
                                        let on = event_target_checked(&e);
                                        draft.update(|d| {
                                            let mut list: Vec<Value> = d["interfaces"].as_array().cloned().unwrap_or_default();
                                            list.retain(|x| x != b.as_str());
                                            if on { list.push(json!(b)); }
                                            d["interfaces"] = json!(list);
                                        });
                                    }/>{coded("h_bus", &name)}</label>
                            }
                        }).collect_view())}
                    </div>
                </fieldset>
                <label>{t("o_doc_url")}<input type="url" maxlength="500" placeholder="https://"
                    prop:value=move || draft.with(|d| d["doc_url"].as_str().unwrap_or("").to_owned())
                    on:input=move |e| draft.update(|d| d["doc_url"] = json!(event_target_value(&e)))/></label>
                <label>{t("o_driver")}
                    <select on:change=move |e| { let v = event_target_value(&e); draft.update(|d| d["driver_model"] = if v.is_empty() { Value::Null } else { json!(v) }); }>
                        <option value="">{t("o_no_driver")}</option>
                        {move || catalog.get().map(|c| c["items"].as_array().cloned().unwrap_or_default().into_iter()
                            .filter(|i| i["entry"]["driver"].is_string() && (i["kind"] == "model" || i["kind"] == "board"))
                            .map(|i| {
                                let cid = i["id"].as_str().unwrap_or_default().to_owned();
                                let chosen = draft.with_untracked(|d| d["driver_model"] == cid.as_str());
                                view! { <option value=cid selected=chosen>{text(&i["entry"]["name"])}</option> }
                            }).collect_view())}
                    </select>
                </label>
                <p class="note">{t("o_driver_note")}</p>
                <p class="controls">
                    <button type="submit" class="primary" disabled=busy.busy>{t("save")}</button>
                    {(!new).then(|| view! {
                        <button type="button" on:click=add_piece disabled=busy.busy>{t("o_add_piece")}</button>
                        <button type="button" class="danger" on:click=remove>{t("delete")}</button>
                    })}
                </p>
                {busy.alert()}
            </form>
        }
    };
    let cover = Signal::derive(move || draft.with(|d| opt(&d["photo_id"])));
    let set_cover = Callback::new(move |photo: Option<String>| {
        draft.update(|d| d["photo_id"] = json!(photo));
        let body = cleaned(draft.get_untracked());
        busy.run(
            sj(
                Method::PUT,
                format!("/hardware/models/{}", encode(&id.get_value())),
                Some(body),
            ),
            move |saved| draft.set(saved),
        );
    });
    let mine = move || {
        pieces.data.with(|p| {
            let all = p.as_ref()?["equipment"].as_array()?.clone();
            let model = id.get_value();
            Some(json!(
                all.into_iter()
                    .filter(|e| e["model_id"] == model.as_str())
                    .collect::<Vec<_>>()
            ))
        })
    };
    view! {
        <p class="crumbs"><a href=Route::Catalog.href()>{t("c_title")}</a>" / "</p>
        <h2 class="page-title">{move || if new { t("o_add_model").to_owned() } else { draft.with(|d| text(&d["name"])) }}<small class="badge">{t("o_mine")}</small></h2>
        <Show when=move || loaded.get() fallback=|| view! { <p class="muted">{t("h_loading")}</p> }>{form}</Show>
        {(!new).then(|| view! {
            <section class="panel block"><h2>{t("o_pieces")}</h2>{move || mine().map(|v| equipment_table(&v))}</section>
            <PhotoGallery kind="hardware_model" subject=id.get_value() cover on_cover=set_cover/>
        })}
    }
}

// --------------------------------------------------------- surroundings

const W: f64 = 960.0;
const H: f64 = 560.0;

/// One box of the arrangement.
#[derive(Clone, PartialEq)]
struct Thing {
    key: String,
    label: String,
    sub: String,
    /// node, detected, configured, manual, planned, bench, plant
    kind: &'static str,
    category: String,
    href: Option<String>,
    photo: Option<String>,
    at: (f64, f64),
}

/// A line: electrical where something says it is wired, a sensing line from a
/// lamp to the light or power sensor that watches it (a logical link, not a
/// wire), else only belonging, such as a lamp placed by a plant.
#[derive(Clone, PartialEq)]
struct Link {
    from: String,
    to: String,
    electrical: bool,
    planned: bool,
    sensing: bool,
}

fn things(node: &NodeInfo, equipment: &[Value], lamps: &[Value]) -> (Vec<Thing>, Vec<Link>) {
    let mut out = vec![Thing {
        key: "node".into(),
        label: node.title(),
        sub: node.board_label(),
        kind: "node",
        category: "node".into(),
        href: Some(Route::Node(node.node_id.clone()).href()),
        photo: None,
        at: (W / 2.0 - 70.0, H / 2.0 - 35.0),
    }];
    let mut links = Vec::new();
    let mut plants: BTreeMap<String, String> = BTreeMap::new();
    for (i, p) in node.components.iter().enumerate() {
        let detected =
            matches!(p.evidence.as_str(), "detected" | "responding") && p.state == "working";
        out.push(Thing {
            key: format!("c:{}", p.id),
            label: p.title(),
            sub: p.hardware(),
            kind: if detected { "detected" } else { "configured" },
            category: "component".into(),
            href: Some(Route::Component(node.node_id.clone(), p.id.clone()).href()),
            photo: None,
            at: (30.0, 30.0 + i as f64 * 70.0),
        });
        links.push(Link {
            from: format!("c:{}", p.id),
            to: "node".into(),
            electrical: true,
            planned: false,
            sensing: false,
        });
        for plant in &p.plants {
            plants.insert(plant.plant_id.clone(), plant.name.clone());
            links.push(Link {
                from: format!("c:{}", p.id),
                to: format!("p:{}", plant.plant_id),
                electrical: false,
                planned: false,
                sensing: false,
            });
        }
    }
    for (i, e) in equipment.iter().enumerate() {
        let id = e["equipment_id"].as_str().unwrap_or_default();
        let planned = e["plan_state"] == "planned";
        let key = format!("e:{id}");
        out.push(Thing {
            key: key.clone(),
            label: text(&e["name"]),
            sub: category_label(e["category"].as_str().unwrap_or("other")),
            kind: if planned { "planned" } else { "manual" },
            category: e["category"].as_str().unwrap_or("other").to_owned(),
            href: Some(Route::EquipmentItem(id.to_owned()).href()),
            photo: e["photo_id"].as_str().map(|p| photo_src(p, "thumb")),
            at: (W - 210.0, 30.0 + i as f64 * 70.0),
        });
        if e["electrically_connected"] == true {
            let to = e["connection"]["component_id"]
                .as_str()
                .filter(|c| node.components.iter().any(|p| p.id == *c))
                .map_or_else(|| "node".to_owned(), |c| format!("c:{c}"));
            links.push(Link {
                from: key.clone(),
                to,
                electrical: true,
                planned,
                sensing: false,
            });
        }
        for plant in e["plant_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            plants
                .entry(plant.to_owned())
                .or_insert_with(|| plant.to_owned());
            links.push(Link {
                from: key.clone(),
                to: format!("p:{plant}"),
                electrical: false,
                planned,
                sensing: false,
            });
        }
    }
    // A lamp: switched by a channel (a wire), seen by its sensors (a logical link).
    for lamp in lamps {
        let key = format!("e:{}", lamp["equipment_id"].as_str().unwrap_or_default());
        if !out.iter().any(|t| t.key == key) {
            continue;
        }
        let here = |n: &Value| n.as_str() == Some(node.node_id.as_str());
        if lamp["integration"] == "controlled"
            && here(&lamp["node_id"])
            && let Some(channel) = lamp["actuator_id"].as_str()
            && !links.iter().any(|l| l.from == key && l.electrical)
        {
            links.push(Link {
                from: key.clone(),
                to: format!("c:{channel}"),
                electrical: true,
                planned: false,
                sensing: false,
            });
        }
        for sensor in lamp["sensors"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|s| here(&s["node_id"]))
        {
            if let Some(id) = sensor["sensor_id"].as_str() {
                links.push(Link {
                    from: key.clone(),
                    to: format!("c:{id}"),
                    electrical: false,
                    planned: false,
                    sensing: true,
                });
            }
        }
    }
    if let Some(w) = &node.wiring {
        let used: BTreeSet<&String> = w.drawing.components.values().collect();
        let extra = w
            .drawing
            .parts
            .keys()
            .filter(|k| **k != w.drawing.node && !used.contains(k));
        for (i, part) in extra.enumerate() {
            let (name, label) = w.drawing.name(part, crate::i18n::current());
            out.push(Thing {
                key: format!("b:{part}"),
                label: if label.is_empty() {
                    name.clone()
                } else {
                    label
                },
                sub: name,
                kind: "bench",
                category: "bench".into(),
                href: Some(Route::Diagram(node.node_id.clone()).href()),
                photo: None,
                at: (250.0 + (i % 4) as f64 * 120.0, 20.0 + (i / 4) as f64 * 64.0),
            });
        }
    }
    for (i, (plant, name)) in plants.into_iter().enumerate() {
        out.push(Thing {
            key: format!("p:{plant}"),
            label: bounded(&name),
            sub: t("o_plant").into(),
            kind: "plant",
            category: "plant".into(),
            href: Some(Route::Plant(plant).href()),
            photo: None,
            at: (
                220.0 + (i % 4) as f64 * 150.0,
                H - 90.0 - (i / 4) as f64 * 70.0,
            ),
        });
    }
    (out, links)
}

/// Where the owner put the Node, its Components and the hardware around it.
/// Moving a box changes nothing but this arrangement.
#[component]
pub fn Surroundings(id: String, ctx: Ctx) -> impl IntoView {
    let path = format!("/hardware/nodes/{}", encode(&id));
    let node = Live::<NodeInfo>::new(ctx, Signal::derive(move || path.clone()));
    let eq_path = format!("/equipment?node_id={}", encode(&id));
    let equipment = Live::<Value>::new(ctx, Signal::derive(move || eq_path.clone()));
    let lamp_path = format!("/grow-lights?node_id={}", encode(&id));
    let lamps = Live::<Value>::new(ctx, Signal::derive(move || lamp_path.clone()));
    let id = StoredValue::new(id);
    let moved = RwSignal::new(BTreeMap::<String, (f64, f64)>::new());
    let hidden = RwSignal::new(BTreeSet::<String>::new());
    let planned_view = RwSignal::new(true);
    let dirty = RwSignal::new(false);
    let picked = RwSignal::new(None::<String>);
    let busy = Busy::new();
    spawn_local(async move {
        if let Ok(v) = get_path::<Value>(
            &format!("/hardware/nodes/{}/layout", encode(&id.get_value())),
            8000,
        )
        .await
        {
            let positions = v["layout"]["positions"]
                .as_object()
                .cloned()
                .unwrap_or_default();
            let at: BTreeMap<String, (f64, f64)> = positions
                .into_iter()
                .filter_map(|(k, p)| Some((k, (p["x"].as_f64()?, p["y"].as_f64()?))))
                .collect();
            let _ = moved.try_set(at);
            let off: BTreeSet<String> = v["layout"]["hidden"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|h| h.as_str().map(str::to_owned))
                .collect();
            let _ = hidden.try_set(off);
        }
    });
    let all = Memo::new(move |_| {
        let n = node.data.get()?;
        let e = equipment.data.with(|e| {
            e.as_ref()
                .and_then(|e| e["equipment"].as_array().cloned())
                .unwrap_or_default()
        });
        let l = lamps.data.with(|l| {
            l.as_ref()
                .and_then(|l| l["grow_lights"].as_array().cloned())
                .unwrap_or_default()
        });
        Some(things(&n, &e, &l))
    });
    let shown = Memo::new(move |_| {
        let (things, links) = all.get()?;
        let at = moved.get();
        let off = hidden.get();
        let planned = planned_view.get();
        let things: Vec<Thing> = things
            .into_iter()
            .filter(|t| !off.contains(&t.category) && (planned || t.kind != "planned"))
            .map(|mut t| {
                if let Some(p) = at.get(&t.key) {
                    t.at = *p;
                }
                t
            })
            .collect();
        Some((things, links))
    });
    let svg = NodeRef::<leptos::svg::Svg>::new();
    let drag = StoredValue::new(None::<(String, f64, f64, bool)>);
    let to_svg = move |x: f64, y: f64| -> (f64, f64) {
        let Some(el) = svg.get_untracked() else {
            return (x, y);
        };
        let el: web_sys::Element = el.unchecked_into();
        let r = el.get_bounding_client_rect();
        (
            (x - r.left()) * W / r.width().max(1.0),
            (y - r.top()) * H / r.height().max(1.0),
        )
    };
    let position = move |key: &str| {
        shown.with_untracked(|s| {
            s.as_ref()
                .and_then(|(t, _)| t.iter().find(|t| t.key == key).map(|t| t.at))
        })
    };
    let save = move |_| {
        let positions: serde_json::Map<String, Value> = moved
            .get_untracked()
            .into_iter()
            .map(|(k, (x, y))| (k, json!({"x": x, "y": y})))
            .collect();
        let body = json!({"positions": positions, "hidden": hidden.get_untracked()});
        busy.run(
            sj(
                Method::PUT,
                format!("/hardware/nodes/{}/layout", encode(&id.get_value())),
                Some(body),
            ),
            move |_| dirty.set(false),
        );
    };
    let categories = Memo::new(move |_| {
        all.with(|a| {
            a.as_ref()
                .map(|(t, _)| {
                    t.iter()
                        .filter(|t| t.kind != "node")
                        .map(|t| t.category.clone())
                        .collect::<BTreeSet<_>>()
                })
                .unwrap_or_default()
        })
    });
    let drawing = move || {
        let (things, links) = shown.get()?;
        let find = |k: &str| things.iter().find(|t| t.key == k);
        let lines = links.iter().filter_map(|l| {
            let (a, b) = (find(&l.from)?, find(&l.to)?);
            let class = match (l.electrical, l.planned, l.sensing) {
                (_, _, true) => "sense",
                (true, false, _) => "wire",
                (true, true, _) => "wire planned",
                (false, ..) => "near",
            };
            Some(view! { <line class=class x1=a.at.0 + 70.0 y1=a.at.1 + 25.0 x2=b.at.0 + 70.0 y2=b.at.1 + 25.0/> })
        }).collect_view();
        let boxes = things.into_iter().map(|t| {
            let key = t.key.clone();
            let (k1, k2) = (key.clone(), key.clone());
            let chosen = picked.get().as_deref() == Some(key.as_str());
            view! {
                <g class=format!("thing {}", t.kind) class:picked=chosen transform=format!("translate({},{})", t.at.0, t.at.1)
                    tabindex="0" role="button" aria-label=format!("{} · {}", t.label, coded("o_kind", t.kind))
                    on:pointerdown=move |e| {
                        let (x, y) = to_svg(e.client_x() as f64, e.client_y() as f64);
                        if let Some((px, py)) = position(&k1) {
                            drag.set_value(Some((k1.clone(), x - px, y - py, false)));
                            if let Some(target) = e.current_target().and_then(|t| t.dyn_into::<web_sys::Element>().ok()) {
                                let _ = target.set_pointer_capture(e.pointer_id());
                            }
                        }
                    }
                    on:pointermove=move |e| {
                        let Some((key, dx, dy, _)) = drag.get_value() else { return };
                        let (x, y) = to_svg(e.client_x() as f64, e.client_y() as f64);
                        let at = ((x - dx).clamp(0.0, W - 140.0).round(), (y - dy).clamp(0.0, H - 50.0).round());
                        drag.set_value(Some((key.clone(), dx, dy, true)));
                        moved.update(|m| { m.insert(key, at); });
                        dirty.set(true);
                    }
                    on:pointerup=move |_| {
                        if let Some((key, _, _, was_moved)) = drag.get_value() {
                            if !was_moved { picked.set(Some(key)); }
                        }
                        drag.set_value(None);
                    }
                    on:keydown=move |e| {
                        let step = match e.key().as_str() {
                            "ArrowLeft" => (-10.0, 0.0), "ArrowRight" => (10.0, 0.0),
                            "ArrowUp" => (0.0, -10.0), "ArrowDown" => (0.0, 10.0),
                            "Enter" | " " => { picked.set(Some(k2.clone())); return; }
                            _ => return,
                        };
                        e.prevent_default();
                        if let Some((x, y)) = position(&k2) {
                            moved.update(|m| { m.insert(k2.clone(), ((x + step.0).clamp(0.0, W - 140.0), (y + step.1).clamp(0.0, H - 50.0))); });
                            dirty.set(true);
                        }
                    }>
                    <rect width="140" height="50" rx="8"/>
                    {t.photo.map(|src| view! { <image href=src x="4" y="5" width="40" height="40" preserveAspectRatio="xMidYMid slice"/> })}
                    <text x="48" y="21" class="label">{t.label.chars().take(16).collect::<String>()}</text>
                    <text x="48" y="38" class="sub">{t.sub.chars().take(18).collect::<String>()}</text>
                </g>
            }
        }).collect_view();
        Some(view! { <g class="links">{lines}</g>{boxes} })
    };
    let details = move || {
        let key = picked.get()?;
        let (things, links) = all.get()?;
        let thing = things.iter().find(|t| t.key == key)?.clone();
        let wired = links
            .iter()
            .any(|l| l.electrical && (l.from == key || l.to == key));
        Some(view! {
            <div class="panel block thing-details" role="region" aria-label=t("o_details")>
                <h3>{thing.label.clone()}" "<small>{coded("o_kind", thing.kind)}</small></h3>
                <p>{thing.sub.clone()}</p>
                <p class="note">{if wired || thing.kind == "node" { t("o_wired_said") } else { t("o_not_wired_said") }}</p>
                {thing.href.map(|h| view! { <a class="button" href=h>{t("h_details")}</a> })}
                <button type="button" on:click=move |_| picked.set(None)>{t("o_close")}</button>
            </div>
        })
    };
    view! {
        <section class="panel block surroundings">
            <h2>{t("o_surroundings")}
                <a class="button details" href=Route::EquipmentItem("new".into()).href()
                    on:click=move |_| prefill(json!({"node_id": id.get_value()}))>{t("o_add_equipment")}</a>
            </h2>
            <p class="note">{t("o_surroundings_note")}</p>
            <div class="controls">
                <span role="group" aria-label=t("o_view")>
                    <button type="button" aria-pressed=move || (!planned_view.get()).to_string() on:click=move |_| planned_view.set(false)>{t("o_actual")}</button>
                    <button type="button" aria-pressed=move || planned_view.get().to_string() on:click=move |_| planned_view.set(true)>{t("o_planned")}</button>
                </span>
                {move || categories.get().into_iter().map(|c| {
                    let (a, b) = (c.clone(), c.clone());
                    view! {
                        <label class="check chip"><input type="checkbox" prop:checked=move || !hidden.with(|h| h.contains(&a))
                            on:change=move |e| { let on = event_target_checked(&e); hidden.update(|h| { if on { h.remove(&b); } else { h.insert(b.clone()); } }); dirty.set(true); }/>
                            {coded("o_cat", &c)}</label>
                    }
                }).collect_view()}
                <button type="button" class="primary" on:click=save disabled=move || busy.busy.get() || !dirty.get()>{t("o_save_layout")}</button>
                <button type="button" on:click=move |_| { moved.set(BTreeMap::new()); dirty.set(true); }>{t("o_reset_layout")}</button>
            </div>
            {busy.alert()}
            <svg node_ref=svg class="arrangement" viewBox=format!("0 0 {W} {H}") role="img" aria-label=t("o_surroundings")>
                {drawing}
            </svg>
            <p class="legend-states">
                <span class="key wire">{t("o_leg_wire")}</span>
                <span class="key wire planned">{t("o_leg_planned")}</span>
                <span class="key near">{t("o_leg_near")}</span>
                <span class="key sense">{t("o_leg_sense")}</span>
                {["detected", "configured", "manual", "planned", "bench", "plant"].map(|k| view! { <span class=format!("key box {k}")>{coded("o_kind", k)}</span> }).collect_view()}
            </p>
            {details}
        </section>
    }
}

// ------------------------------------------------------------------ cloud

/// Whether the Cloud is reachable and what still waits for it. The Hub works
/// the same without it: this is history and photos, never control.
#[component]
pub fn CloudStatus(ctx: Ctx) -> impl IntoView {
    let live = Live::<Value>::new(ctx, Signal::derive(|| "/sync/status".into()));
    move || {
        let s = live.data.get()?;
        let state = s["state"].as_str().unwrap_or("off").to_owned();
        let tone = match state.as_str() {
            "ok" => "good",
            "syncing" => "late",
            "unreachable" => "bad",
            _ => "unknown",
        };
        let n = |v: &Value| v.as_i64().unwrap_or(0).to_string();
        let mut rows = vec![(
            "o_cloud_state",
            view! { <b class=format!("badge state {tone}")>{coded("o_cloud_state", &state)}</b> }
                .into_any(),
        )];
        if state != "off" {
            rows.push((
                "o_cloud_contact",
                stamp(ctx, s["last_contact_at"].as_str()).into_any(),
            ));
            rows.push((
                "o_cloud_events",
                msg!("o_cloud_waiting", n(&s["pending"]), n(&s["quarantined"])).into_any(),
            ));
            rows.push((
                "o_photos",
                msg!(
                    "o_cloud_photos",
                    n(&s["photos"]["synced"]),
                    n(&s["photos"]["pending"]),
                    n(&s["photos"]["rejected"])
                )
                .into_any(),
            ));
        }
        let error = opt(&s["last_error"]).or_else(|| opt(&s["photos"]["last_rejection"]));
        Some(view! {
            <section class="panel block cloud-status">
                <h2>{t("o_cloud_title")}</h2>
                {crate::manage::facts(rows)}
                {error.map(|e| view! { <p class="note"><span lang="en">{e}</span></p> })}
                <p class="muted">{if state == "off" { t("o_cloud_off_note") } else { t("o_cloud_note") }}</p>
            </section>
        })
    }
}

// ------------------------------------------------------ node configuration

/// Whether a pending change goes through `node.config`: the Node then stores
/// it, switches its pump and lights off and restarts to build its buses.
fn changes_restart(plan: &Value) -> bool {
    plan["changes"]
        .as_array()
        .is_some_and(|c| c.iter().any(|c| c["how"] == "node_config"))
}

fn how_badge(how: &str) -> impl IntoView + use<> {
    let tone = match how {
        "hub" | "node_config" => "good",
        "usb" | "firmware_update" => "late",
        _ => "bad",
    };
    view! { <b class=format!("badge {tone}")>{coded("o_how", how)}</b> }
}

fn issue_text(i: &Value) -> String {
    let d = &i["detail"];
    let mut out = coded("o_issue", i["code"].as_str().unwrap_or("unknown"));
    // A battery and gauge finding names its own check (ADR-036).
    if i["code"] == "gauge_battery" {
        out.push_str(&format!(
            ": {}",
            coded("bt_chk", d["code"].as_str().unwrap_or(""))
        ));
        return out;
    }
    let extra: Vec<String> = [
        "model", "bus", "address", "pin", "note", "with", "max", "supply", "group", "board",
    ]
    .iter()
    .filter_map(|k| {
        let v = &d[*k];
        match v {
            Value::Null => None,
            Value::Number(n) if *k == "address" => n.as_u64().map(|a| format!("0x{a:02x} ({a})")),
            Value::String(s) if *k == "note" => Some(coded("o_note", s)),
            Value::String(s) => Some(bounded(s)),
            other => Some(other.to_string()),
        }
    })
    .collect();
    if !extra.is_empty() {
        out.push_str(&format!(": {}", extra.join(", ")));
    }
    if let Some(plants) = d["plants"].as_array() {
        let names: Vec<String> = plants
            .iter()
            .map(|p| opt(&p["name"]).unwrap_or_else(|| text(&p["plant_id"])))
            .collect();
        out.push_str(&format!(": {}", names.join(", ")));
    }
    out
}

/// An edit of a Node's plan in progress: the plan revision it started from,
/// the rows, and whether this page already saved exactly these rows (as
/// `base`), so an apply that failed after its save is retried without a
/// second save (sixth review P1-04, seventh review P1-03).
#[derive(Clone)]
struct PlanDraft {
    base: Value,
    rows: Vec<Value>,
    saved: bool,
}

/// The Component setup of a Node: wanted, confirmed and there.
#[component]
pub fn NodeConfigPage(
    id: String,
    ctx: Ctx,
    /// Inside the guided setup: no page title and crumbs.
    #[prop(optional)]
    embedded: bool,
) -> impl IntoView {
    let path = format!("/nodes/{}/components/plan", encode(&id));
    let live = Live::<Value>::new(ctx, Signal::derive(move || path.clone()));
    // The edit in progress with the plan revision it started from (sixth
    // review P1-04): a background refresh that brings a newer revision never
    // moves the base of an open edit, so saving it over a plan saved
    // elsewhere is refused instead of overwriting it.
    let draft = RwSignal::new(None::<PlanDraft>);
    let advanced = RwSignal::new(setting("advanced").as_deref() == Some("1"));
    let catalog = fetched("/hardware/catalog");
    let models = fetched("/hardware/models");
    let busy = Busy::new();
    let id = StoredValue::new(id);
    let base = move || format!("/nodes/{}/components/plan", encode(&id.get_value()));
    // The revision of the plan last loaded (0 before any is stored).
    let shown = move || {
        live.data
            .with_untracked(|p| p.as_ref().map_or(json!(0), |p| p["revision"].clone()))
    };
    let rows = move || {
        draft.get().map_or_else(
            || {
                live.data.with(|p| {
                    p.as_ref()
                        .and_then(|p| p["desired"]["components"].as_array().cloned())
                        .unwrap_or_default()
                })
            },
            |d| d.rows,
        )
    };
    // The revision every request names: the open edit's base, else the plan
    // shown.
    let revision = move || {
        draft
            .with_untracked(|d| d.as_ref().map(|d| d.base.clone()))
            .unwrap_or_else(shown)
    };
    // Starts an edit from what is shown, or goes on with the open one.
    let set_rows = move |list: Vec<Value>| {
        draft.set(Some(PlanDraft {
            base: revision(),
            rows: list,
            saved: false,
        }));
    };
    let edit = move |f: Box<dyn FnOnce(&mut Vec<Value>)>| {
        // Nothing changes under a request in flight (the editor is disabled
        // then; this also covers an event already queued).
        if busy.busy.get_untracked() {
            return;
        }
        let mut list = rows();
        f(&mut list);
        set_rows(list);
    };
    let edit = StoredValue::new_local(edit);
    let after = move |v: Value| {
        draft.set(None);
        live.data.set(Some(v));
    };
    let save = move || {
        let body = json!({"components": rows(), "revision": revision()});
        busy.run(sj(Method::PUT, base(), Some(body)), after);
    };
    let apply = move |_| {
        if !sure(t("o_send_sure")) {
            return;
        }
        let shown = revision();
        let sent_rows = rows();
        let body = json!({"components": sent_rows.clone(), "revision": shown});
        let (put, post) = (base(), format!("{}/apply", base()));
        // An open edit not saved yet is saved first; one this page already
        // saved (an apply that failed after its save) is applied as it is.
        let unsaved = draft.with_untracked(|d| d.as_ref().is_some_and(|d| !d.saved));
        busy.run(
            async move {
                // Applied over the revision this page saved, or showed: a
                // plan saved elsewhere since is refused, not sent.
                let revision = if unsaved {
                    // The revision this save committed, not whatever the
                    // view read after it shows.
                    let saved =
                        send_json(Method::PUT, &put, Some(body)).await?["saved_revision"].clone();
                    // Saved whatever the apply does next (seventh review
                    // P1-03): the edit goes on from this revision, so a
                    // correction after a refused apply is not refused as
                    // changed elsewhere, and a retry sends no second save.
                    let _ = draft.try_update(|d| {
                        if let Some(d) = d {
                            d.base = saved.clone();
                            d.saved = d.rows == sent_rows;
                        }
                    });
                    saved
                } else {
                    shown
                };
                send_json(Method::POST, &post, Some(json!({"revision": revision}))).await
            },
            after,
        );
    };
    let rollback = move |_| {
        if sure(t("o_rollback_sure")) {
            busy.run(
                sj(
                    Method::POST,
                    format!("{}/rollback", base()),
                    Some(json!({"revision": revision()})),
                ),
                after,
            );
        }
    };
    let discard = move |_| {
        busy.run(
            sj(
                Method::POST,
                format!("{}/discard", base()),
                Some(json!({"revision": revision()})),
            ),
            after,
        )
    };
    // The Hub fills in addresses, channels and ids from the board's table.
    let auto = move |_| {
        let body = json!({"components": rows()});
        // The revision the suggestion starts from, taken now (seventh review
        // P2-02): a refresh while it is worked out does not become its base.
        let started = revision();
        busy.run(
            sj(Method::POST, format!("{}/suggest", base()), Some(body)),
            move |v| {
                if let Some(list) = v["components"].as_array().cloned() {
                    draft.set(Some(PlanDraft {
                        base: started,
                        rows: list,
                        saved: false,
                    }));
                }
            },
        );
    };
    let history = Live::<Value>::new(
        ctx,
        Signal::derive(move || {
            format!("/nodes/{}/components/plan/history", encode(&id.get_value()))
        }),
    );
    let restore = move |hid: i64| {
        if !sure(t("o_restore_note")) {
            return;
        }
        let body = json!({"history_id": hid, "revision": revision()});
        busy.run(
            sj(Method::POST, format!("{}/restore", base()), Some(body)),
            move |v| {
                after(v);
                history.reload();
            },
        );
    };
    // Battery profiles and the gauge modules among the catalog's models.
    let batteries = Live::<Value>::new(ctx, Signal::derive(|| "/energy/batteries".to_owned()));
    let model_options = move || {
        let mut out: Vec<(String, String)> = catalog.with(|c| {
            c.as_ref()
                .and_then(|c| c["items"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|i| i["kind"] != "board" && i["entry"]["bus"].is_string())
                .map(|i| (text(&i["id"]), text(&i["entry"]["name"])))
                .collect()
        });
        out.extend(models.with(|m| {
            m.as_ref()
                .and_then(|m| m["models"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .map(|m| {
                    (
                        text(&m["model_id"]),
                        format!("{} ({})", text(&m["name"]), t("o_mine")),
                    )
                })
                .collect::<Vec<_>>()
        }));
        out
    };
    let add = move |model: String| {
        if model.is_empty() {
            return;
        }
        edit.with_value(|e| {
            e(Box::new(move |list: &mut Vec<Value>| {
                let base = model
                    .split(['-', '_'])
                    .next()
                    .unwrap_or("part")
                    .chars()
                    .filter(char::is_ascii_alphanumeric)
                    .take(12)
                    .collect::<String>();
                let n = (0..)
                    .find(|n| {
                        !list
                            .iter()
                            .any(|c| c["id"] == format!("{base}-{n}").as_str())
                    })
                    .unwrap_or(0);
                list.push(json!({"id": format!("{base}-{n}"), "model": model, "enabled": true}));
            }))
        });
    };
    let editor = move || {
        let list = rows();
        let options = model_options();
        let adv = advanced.get();
        let placed = live.data.with(|p| {
            p.as_ref()
                .and_then(|p| p["placements"].as_array().cloned())
                .unwrap_or_default()
        });
        let body = list.into_iter().enumerate().map(|(i, c)| {
            let options = options.clone();
            let field = move |key: &'static str, kind: &'static str| move |e: leptos::ev::Event| {
                let raw = event_target_value(&e);
                edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| {
                    let v = match kind {
                        "address" => raw.trim().strip_prefix("0x").map_or_else(|| raw.trim().parse::<u16>().ok(), |h| u16::from_str_radix(h, 16).ok()).map_or(Value::Null, |a| json!(a)),
                        "pins" => json!(raw.split([',', ' ']).filter_map(|p| p.trim().parse::<u8>().ok()).collect::<Vec<_>>()),
                        _ if raw.trim().is_empty() && key != "id" => Value::Null,
                        _ => json!(raw.trim()),
                    };
                    if v.is_null() { if let Some(o) = list[i].as_object_mut() { o.remove(key); } } else { list[i][key] = v; }
                })));
            };
            let model = c["model"].as_str().unwrap_or("").to_owned();
            let known = options.iter().any(|(k, _)| *k == model);
            // The driver the Hub resolved for this Component: an owner's model
            // linked to a built-in driver gets that driver's fields.
            // From the model chosen in this row now, saved or not (review P2);
            // a model without a link is its own driver.
            let driver = live.data.with_untracked(|p| p.as_ref().and_then(|p| p["model_drivers"][model.as_str()].as_str().map(str::to_owned))).unwrap_or_else(|| model.clone());
            // The load cells that fit this driver, as the Hub lists them (MOD-06).
            let cells: Vec<String> = live.data.with_untracked(|p| {
                p.as_ref().and_then(|p| p["load_cells"].as_array().cloned()).unwrap_or_default()
            }).iter().filter(|c| c["modules"].as_array().is_some_and(|m| m.iter().any(|x| x == driver.as_str()))).filter_map(|c| c["key"].as_str().map(str::to_owned)).collect();
            let place = placed.iter().find(|p| p["component_id"] == c["id"]).map(|p| {
                let group = p["group"].as_str().map(|g| coded("o_group", g)).unwrap_or_default();
                let pins = crate::setup_view::pins_line(p);
                if pins.is_empty() { group } else { format!("{group}: {pins}") }
            });
            // Modbus addresses are written in decimal, I2C ones in hex.
            let modbus = matches!(driver.as_str(), "sen0601" | "sen0641");
            let switch = driver == "dfr0457";
            let contact = driver == "sen0368";
            // A NAU7802 has channels 1 (A+/A-) and 2 (B+/B-, board rev C);
            // its converter settings go with channel 1.
            let nau = driver == "nau7802";
            let scale = nau || driver == "kit0176";
            let nau_a = nau && c["channel"].as_u64() != Some(2);
            let sc = c["scale"].clone();
            // A fuel gauge module (ADR-036): its battery and charge current.
            // The module itself first; its driver's entry only for a model the
            // list does not name (a module's chip has other facts: a bare
            // BQ27441 lists no charge current, the Babysitter does).
            let modules = batteries.data.with(|b| b.as_ref().and_then(|b| b["modules"].as_array().cloned()).unwrap_or_default());
            let gauge = modules.iter().find(|m| m["model"] == model.as_str())
                .or_else(|| modules.iter().find(|m| m["model"] == driver.as_str())).cloned();
            let gc = c["gauge"].clone();
            let gauge_field = move |key: &'static str| move |e: leptos::ev::Event| {
                let raw = event_target_value(&e);
                edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| {
                    let v = match key {
                        "battery" if !raw.is_empty() => json!(raw),
                        "low_power" => match raw.as_str() { "on" => json!(true), "off" => json!(false), _ => Value::Null },
                        "capacity_mah" | "charge_ma" => raw.trim().replace(',', ".").parse::<f64>().ok().filter(|x| *x > 0.0).map_or(Value::Null, |x| json!(x)),
                        _ => Value::Null,
                    };
                    if !list[i]["gauge"].is_object() { list[i]["gauge"] = json!({}); }
                    if v.is_null() { if let Some(o) = list[i]["gauge"].as_object_mut() { o.remove(key); } } else { list[i]["gauge"][key] = v; }
                    if list[i]["gauge"].as_object().is_some_and(serde_json::Map::is_empty) { if let Some(o) = list[i].as_object_mut() { o.remove("gauge"); } }
                })));
            };
            let scale_field = move |key: &'static str| move |e: leptos::ev::Event| {
                let raw = event_target_value(&e);
                edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| {
                    let v = match key {
                        "low_power" => match raw.as_str() { "on" => json!(true), "off" => json!(false), _ => Value::Null },
                        "load_cell" if !raw.is_empty() => json!(raw),
                        "bridge_ohm" => raw.trim().replace(',', ".").parse::<f64>().ok().filter(|r| *r > 0.0).map_or(Value::Null, |r| json!(r)),
                        _ => raw.parse::<u64>().map_or(Value::Null, |n| json!(n)),
                    };
                    if !list[i]["scale"].is_object() { list[i]["scale"] = json!({}); }
                    if v.is_null() { if let Some(o) = list[i]["scale"].as_object_mut() { o.remove(key); } } else { list[i]["scale"][key] = v; }
                    if list[i]["scale"].as_object().is_some_and(serde_json::Map::is_empty) { if let Some(o) = list[i].as_object_mut() { o.remove("scale"); } }
                })));
            };
            let pick = move |key: &'static str, label: &'static str, values: &'static [u64], now: Option<u64>| view! {
                <label>{t(label)}" "<select on:change=scale_field(key)>
                    <option value="" selected=now.is_none()>{t("sc_default")}</option>
                    {values.iter().map(|v| view! { <option value=v.to_string() selected=now == Some(*v)>{v.to_string()}</option> }).collect_view()}
                </select></label>
            };
            let role_now = c["role"].as_str().unwrap_or("").to_owned();
            let role_field = move |e: leptos::ev::Event| {
                let raw = event_target_value(&e);
                edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| {
                    if raw.is_empty() { if let Some(o) = list[i].as_object_mut() { o.remove("role"); } } else { list[i]["role"] = json!(raw); }
                })));
            };
            let channel_field = move |e: leptos::ev::Event| {
                let raw = event_target_value(&e);
                edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| {
                    match raw.trim().parse::<u8>() { Ok(n) => list[i]["channel"] = json!(n), Err(_) => { if let Some(o) = list[i].as_object_mut() { o.remove("channel"); } } }
                })));
            };
            view! {
                <tr class:off=c["enabled"] == false>
                    <td data-label=t("o_component_id")><input type="text" maxlength="32" value=text(&c["id"]) on:change=field("id", "text")/></td>
                    <td data-label=t("h_model")>
                        <select on:change=field("model", "text")>
                            {(!known).then(|| view! { <option value=model.clone() selected>{if model == "unknown" { t("h_not_reported").to_owned() } else { bounded(&model) }}</option> })}
                            {options.into_iter().map(|(k, name)| { let chosen = k == model; view! { <option value=k selected=chosen>{name}</option> } }).collect_view()}
                        </select>
                    </td>
                    <td data-label=t("o_group_h")><small>{place.unwrap_or_else(|| "-".into())}</small></td>
                    {adv.then(|| view! {
                        <td data-label=t("o_channel")>{(switch || nau).then(|| view! { <input type="number" min="1" max=if nau { "2" } else { "4" } size="2" value=c["channel"].as_u64().map(|a| a.to_string()).unwrap_or_default() on:change=channel_field/> })}</td>
                        <td data-label=t("o_role")>{(switch || contact).then(|| {
                            let choices: &[&str] = if switch { &["", "pump_switch"] } else { &["", "tank_high"] };
                            view! { <select on:change=role_field>{choices.iter().map(|r| view! { <option value=*r selected=*r == role_now>{if r.is_empty() { if switch { t("o_role_light").to_owned() } else { t("o_role_tank").to_owned() } } else { coded("o_role", r) }}</option> }).collect_view()}</select> }
                        })}</td>
                        <td data-label=t("o_address")><input type="text" size="5" placeholder=if modbus { "1" } else { "0x44" } value=c["address"].as_u64().map(|a| if modbus { a.to_string() } else { format!("0x{a:02x}") }).unwrap_or_default() on:change=field("address", "address")/></td>
                        <td data-label=t("o_pins")><input type="text" size="6" placeholder="4, 5" value=c["pins"].as_array().map(|p| p.iter().map(|x| x.to_string()).collect::<Vec<_>>().join(", ")).unwrap_or_default() on:change=field("pins", "pins")/></td>
                        <td data-label=t("o_point")><input type="text" size="8" maxlength="32" value=text(&c["point"]) on:change=field("point", "text")/></td>
                        <td data-label=t("sc_converter")>{nau.then(|| {
                            let cell_now = text(&sc["load_cell"]);
                            view! { <span class="controls">
                                <label>{t("sc_load_cell")}" "<select on:change=scale_field("load_cell")>
                                    <option value="" selected=cell_now.is_empty()>{t("o_choose")}</option>
                                    {cells.iter().map(|k| view! { <option value=k.clone() selected=cell_now == *k>{coded("sc_cell", &k.replace('-', "_"))}</option> }).collect_view()}
                                </select></label>
                                <label>{t("sc_bridge_ohm")}" "<input type="number" step="any" min="1" size="6" value=sc["bridge_ohm"].as_f64().map(|r| r.to_string()).unwrap_or_default() on:change=scale_field("bridge_ohm")/></label>
                            </span> }
                        })}{nau_a.then(|| view! {
                            <span class="controls">
                                {pick("gain", "sc_gain", &[1, 2, 4, 8, 16, 32, 64, 128], sc["gain"].as_u64())}
                                {pick("rate", "sc_rate", &[10, 20, 40, 80, 320], sc["rate"].as_u64())}
                                {pick("ldo_mv", "sc_ldo", &[2400, 2700, 3000], sc["ldo_mv"].as_u64())}
                                <label>{t("sc_low_power")}" "<select on:change=scale_field("low_power")>
                                    <option value="" selected=sc["low_power"].is_null()>{t("sc_default")}</option>
                                    <option value="on" selected=sc["low_power"] == true>{t("sc_on")}</option>
                                    <option value="off" selected=sc["low_power"] == false>{t("sc_off")}</option>
                                </select></label>
                            </span>
                        })}{(driver == "kit0176").then(|| view! { <small class="muted">{t("sc_kit_note")}</small> })}
                        {gauge.map(|m| {
                            let now = text(&gc["battery"]);
                            let list = batteries.data.with(|b| b.as_ref().and_then(|b| b["batteries"].as_array().cloned()).unwrap_or_default());
                            let charges = m["facts"]["charge_ma"].as_array().cloned().unwrap_or_default();
                            // The battery's preferred setting (LaskaKit: 500 mA, below its 0.2C).
                            let preferred = batteries.data.with(|b| b.as_ref().and_then(|b| b["pairs"].as_array().and_then(|l| l.iter().find(|p| p["battery"] == now.as_str() && p["module"] == model.as_str()).and_then(|p| p["preferred_charge_ma"].as_f64()))));
                            let configurable = m["configurable"] == true;
                            let sleeps = m["gauge"] == "max17043";
                            view! { <span class="controls">
                                <label>{t("bt_battery")}" "<select on:change=gauge_field("battery")>
                                    <option value="" selected=now.is_empty()>{t("bt_no_battery")}</option>
                                    {list.into_iter().map(|b| { let id = text(&b["id"]); let on = id == now; view! { <option value=id selected=on>{bounded(b["name"].as_str().unwrap_or(""))}</option> } }).collect_view()}
                                </select></label>
                                {configurable.then(|| view! {
                                    <label>{t("bt_capacity")}" "<input type="number" step="any" min="1" size="6" value=gc["capacity_mah"].as_f64().map(|x| x.to_string()).unwrap_or_default() on:change=gauge_field("capacity_mah")/></label>
                                })}
                                {(!charges.is_empty()).then(|| { let ch = gc["charge_ma"].as_f64(); view! {
                                    <label>{t("bt_charge")}" "<select on:change=gauge_field("charge_ma")>
                                        <option value="" selected=ch.is_none()>{preferred.map_or_else(|| t("sc_default").to_owned(), |p| crate::i18n::message("bt_preferred", &[&p]))}</option>
                                        {charges.iter().filter_map(Value::as_f64).map(|x| view! { <option value=x.to_string() selected=ch == Some(x)>{format!("{x} mA")}{(preferred == Some(x)).then(|| format!(" · {}", t("bt_preferred_short")))}</option> }).collect_view()}
                                    </select></label>
                                } })}
                                {sleeps.then(|| view! {
                                    <label>{t("bt_low_power")}" "<select on:change=gauge_field("low_power")>
                                        <option value="" selected=gc["low_power"].is_null()>{t("sc_default")}</option>
                                        <option value="on" selected=gc["low_power"] == true>{t("sc_on")}</option>
                                        <option value="off" selected=gc["low_power"] == false>{t("sc_off")}</option>
                                    </select></label>
                                })}
                            </span> }
                        })}</td>
                    })}
                    {(scale && !adv).then(|| view! { <td><small class="muted">{t("sc_plan_note")}</small></td> })}
                    <td data-label=t("o_in_service")><input type="checkbox" checked=c["enabled"] != false aria-label=t("o_in_service")
                        on:change=move |e| { let on = event_target_checked(&e); edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| list[i]["enabled"] = json!(on)))); }/></td>
                    <td><button type="button" on:click=move |_| edit.with_value(|f| f(Box::new(move |list: &mut Vec<Value>| { list.remove(i); })))>{t("o_remove")}</button></td>
                </tr>
            }
        }).collect_view();
        let options = model_options();
        // The whole editor is disabled while a save, apply or suggestion is
        // under way (eighth review P1-01): an edit made then would be lost
        // when its answer replaces the draft.
        view! {
            <fieldset class="plan-edit" prop:disabled=move || busy.busy.get()>
            <table class="list config">
                <thead><tr><th>{t("o_component_id")}</th><th>{t("h_model")}</th><th>{t("o_group_h")}</th>
                    {adv.then(|| view! { <th>{t("o_channel")}</th><th>{t("o_role")}</th><th>{t("o_address")}</th><th>{t("o_pins")}</th><th>{t("o_point")}</th><th>{t("sc_converter")}</th> })}
                    <th>{t("o_in_service")}</th><th></th></tr></thead>
                <tbody>{body}</tbody>
            </table>
            <p class="controls">
                <label>{t("o_add_component")}" "
                    <select on:change=move |e| { let v = event_target_value(&e); add(v); }>
                        <option value="" selected>{t("o_choose")}</option>
                        {options.into_iter().map(|(k, name)| view! { <option value=k>{name}</option> }).collect_view()}
                    </select>
                </label>
            </p>
            </fieldset>
        }
    };
    let state = move || {
        let p = live.data.get()?;
        let applied = if p["applied"].is_object() {
            msg!("o_applied_at", stamp(ctx, p["applied_at"].as_str()))
        } else {
            t("o_nothing_confirmed").into()
        };
        let sent = p["sent"]["config_version"]
            .as_i64()
            .filter(|_| p["status"] == "applying")
            .map(|v| msg!("o_sent_waiting", v));
        let problem = p["problem"].as_str().map(|c| {
            let mut out = coded("o_problem", c);
            if let Some(r) = p["rejection"]["reason"].as_str() {
                out.push_str(&format!(" {}", coded("o_reject", r)));
            }
            out
        });
        let remote = p["remote_peripherals"] == true;
        let status = p["status"].as_str().unwrap_or("applied").to_owned();
        let expected = p["expected"] == true;
        Some(view! {
            <section class="panel block config-state">
                {expected.then(|| view! { <p class="banner info" role="status">{t("o_expected")}</p> })}
                <p>{t("o_status")}": "{crate::setup_view::plan_badge(&status)}</p>
                <dl class="facts">
                    <dt>{t("o_desired")}</dt><dd>{msg!("o_revision", p["revision"].as_i64().unwrap_or(0))}{p["desired_at"].as_str().map(|a| format!(" · {}", stamp(ctx, Some(a))))}</dd>
                    <dt>{t("o_applied")}</dt><dd>{applied}</dd>
                    <dt>{t("o_observed")}</dt><dd>{msg!("o_components_seen", p["observed"].as_array().map_or(0, Vec::len))}" · "{coded("h_state", p["node_state"].as_str().unwrap_or("unknown"))}</dd>
                    <dt>{t("o_remote")}</dt><dd>{if p["remote_hardware"] == true { t("o_remote_hw") } else if remote { t("o_remote_yes") } else { t("o_remote_no") }}</dd>
                </dl>
                {sent.map(|s| view! { <p class="banner" role="status">{s}</p> })}
                {problem.map(|s| view! { <p class="alert" role="alert">{s}</p> })}
            </section>
        })
    };
    let pending = move || {
        let p = live.data.get()?;
        let changes = p["changes"].as_array().cloned().unwrap_or_default();
        let issues = p["issues"].as_array().cloned().unwrap_or_default();
        let change_rows = changes.into_iter().map(|c| {
            let lines = c["provision"].as_array().map(|l| l.iter().map(text).collect::<Vec<_>>().join("\n")).unwrap_or_default();
            let how = c["how"].as_str().unwrap_or("usb").to_owned();
            view! {
                <li>
                    <b>{coded("o_change", c["kind"].as_str().unwrap_or(""))}</b>" "{text(&c["component_id"])}" · "{text(&c["model"])}" "{how_badge(&how)}
                    <small class="muted">{coded("o_how_note", &how)}</small>
                    {(!lines.is_empty()).then(|| view! { <pre class="provision">{lines}</pre> })}
                </li>
            }
        }).collect_view();
        let issue_rows = issues.iter().map(|i| {
            let tone = match i["severity"].as_str() { Some("error") => "bad", Some("warning") => "late", _ => "check" };
            view! { <li><b class=format!("badge {tone}")>{coded("o_sev", i["severity"].as_str().unwrap_or("info"))}</b>" "{text(&i["component_id"])}" "{issue_text(i)}</li> }
        }).collect_view();
        Some(view! {
            {changes_restart(&p).then(|| view! { <p class="note">{t("o_restart_note")}</p> })}
            <section class="panel block"><h2>{t("o_pending")}</h2>
                {if p["changes"].as_array().is_none_or(Vec::is_empty) { view! { <p class="muted">{t("o_no_pending")}</p> }.into_any() } else { view! { <ul class="changes">{change_rows}</ul> }.into_any() }}
            </section>
            <section class="panel block"><h2>{t("o_checks")}</h2>
                {if issues.is_empty() { view! { <p class="muted">{t("o_checks_ok")}</p> }.into_any() } else { view! { <ul class="issues">{issue_rows}</ul> }.into_any() }}
            </section>
        })
    };
    let observed = move || {
        let p = live.data.get()?;
        let rows = p["observed"].as_array().cloned().unwrap_or_default().into_iter().map(|c| view! {
            <tr>
                <td>{opt(&c["name"]).unwrap_or_else(|| text(&c["id"]))}<small>{text(&c["id"])}</small></td>
                <td>{opt(&c["product"]).or_else(|| opt(&c["model"])).unwrap_or_else(|| t("h_not_reported").into())}</td>
                <td>{coded("h_part", c["state"].as_str().unwrap_or("unknown"))}<small>{coded("h_ev", c["evidence"].as_str().unwrap_or("configured"))}</small></td>
                <td>{if c["in_service"] == false { t("o_out_of_service") } else { t("o_in_service") }}</td>
            </tr>
        }).collect_view();
        let applied = p["applied"]["components"].as_array().map(|l| {
            l.iter()
                .map(|c| format!("{} ({})", text(&c["id"]), text(&c["model"])))
                .collect::<Vec<_>>()
                .join(", ")
        });
        Some(view! {
            <section class="panel block"><h2>{t("o_observed")}</h2>
                <table class="list"><thead><tr><th>{t("h_name")}</th><th>{t("h_model")}</th><th>{t("status")}</th><th>{t("o_in_service")}</th></tr></thead><tbody>{rows}</tbody></table>
                <h3>{t("o_applied")}</h3><p>{applied.unwrap_or_else(|| t("o_nothing_confirmed").into())}</p>
            </section>
        })
    };
    let past = move || {
        let h = history.data.get()?;
        let rows = h["history"].as_array().cloned().unwrap_or_default();
        Some(view! {
            <section class="panel block"><h2>{t("o_history")}</h2>
                {if rows.is_empty() { view! { <p class="muted">{t("o_no_history")}</p> }.into_any() } else { view! {
                    <table class="list"><thead><tr><th>{t("o_hist_when")}</th><th>{t("o_hist_what")}</th><th>{t("h_components")}</th><th></th></tr></thead><tbody>
                    {rows.into_iter().take(30).map(|r| {
                        let hid = r["id"].as_i64().unwrap_or(0);
                        let ids = r["plan"]["components"].as_array().map(|l| l.iter().map(|c| text(&c["id"])).collect::<Vec<_>>().join(", "));
                        let can = r["plan"].is_object();
                        let detail = r["detail"].as_str().map(|d| match r["event"].as_str() { Some("rejected") => coded("o_reject", d), Some("failed") => coded("o_problem", d), _ => bounded(d) });
                        view! { <tr>
                            <td>{stamp(ctx, r["at"].as_str())}</td>
                            <td>{coded("o_hist", r["event"].as_str().unwrap_or(""))}{r["config_version"].as_i64().map(|v| format!(" v{v}"))}{detail.map(|d| view! { <small class="muted">" "{d}</small> })}</td>
                            <td><small>{ids.unwrap_or_default()}</small></td>
                            <td>{can.then(|| view! { <button type="button" on:click=move |_| restore(hid) disabled=busy.busy>{t("o_restore")}</button> })}</td>
                        </tr> }
                    }).collect_view()}
                    </tbody></table>
                }.into_any() }}
            </section>
        })
    };
    let ready = Memo::new(move |_| {
        live.data
            .with(|p| p.as_ref().is_some_and(|p| p["ready"] == true))
    });
    view! {
        {(!embedded).then(|| view! {
            <p class="crumbs"><a href=Route::Nodes.href()>{t("h_nodes")}</a>" / "<a href=move || Route::Node(id.get_value()).href()>{move || id.get_value()}</a>" / "</p>
        })}
        <h2 class="page-title">{(!embedded).then(|| t("o_change_config"))}
            <a class="details" href=move || Route::Wiring(id.get_value()).href()>{t("o_wiring_open")}</a>
            <label class="check details"><input type="checkbox" prop:checked=advanced on:change=move |e| {
                let on = event_target_checked(&e);
                save_setting("advanced", if on { "1" } else { "0" });
                advanced.set(on);
            }/>{t("o_advanced")}</label>
        </h2>
        <p class="note">{t("o_config_note")}</p>
        {live.notice()}
        {state}
        <section class="panel block"><h2>{t("o_desired")}</h2>
            {editor}
            <p class="controls">
                <button type="button" on:click=move |_| save() disabled=move || busy.busy.get() || draft.with(Option::is_none)>{t("o_save_plan")}</button>
                <button type="button" class="primary" on:click=apply disabled=move || busy.busy.get() || (!ready.get() && draft.with(Option::is_none))>{t("o_send")}</button>
                <button type="button" on:click=auto disabled=busy.busy title=t("o_auto_note")>{t("o_auto")}</button>
                <button type="button" on:click=rollback disabled=busy.busy>{t("o_rollback")}</button>
                <button type="button" on:click=discard disabled=busy.busy>{t("o_discard")}</button>
            </p>
            <p class="note">{t("o_pump_off_note")}</p>
            {busy.alert()}
        </section>
        {pending}
        {observed}
        {past}
    }
}
