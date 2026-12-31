//! The hardware catalog: what Rhizo Edge knows about, and one page for each.
use crate::catalog::*;
use crate::dashboard::Ctx;
use crate::diagram::{Look, Sheet, Viewer, address, badge, load_pictures};
use crate::hardware::*;
use crate::i18n::{coded, current, t};
use crate::manage::{Live, encode, facts};
use crate::measurements::bounded;
use leptos::prelude::*;

/// The picture of a part, or a plain mark where there is none.
fn picture(ctx: Ctx, kind: Option<String>, class: &'static str, name: String) -> impl IntoView {
    move || {
        ctx.pictures.with(|all| {
            let kind = kind.as_deref()?;
            Some(address(kind, all.get(kind)?))
        })
        .map_or_else(
            || view! { <span class=format!("{class} none") role="img" aria-label=t("c_no_picture")>"?"</span> }.into_any(),
            |source| view! { <img class=class src=source alt=name.clone() loading="lazy"/> }.into_any(),
        )
    }
}

fn support(entry: &Entry) -> impl IntoView + use<> {
    let step = entry.best();
    badge(support_tone(step), coded("c_sup", step))
}

fn card(ctx: Ctx, item: &Item) -> impl IntoView + use<> {
    let about = item.description.as_ref().and_then(|d| say(d, current()));
    let count = |n: usize, text: &'static str| {
        (n > 0).then(|| view! { <small class="count">{t(text)}": "<b>{n}</b></small> })
    };
    view! {
        <a class="panel item" href=Route::Hardware(item.id.clone()).href()>
            {picture(ctx, item.entry.bench_type.clone(), "shot", bounded(&item.entry.name))}
            <strong>{bounded(&item.entry.name)}</strong>
            <span>{support(&item.entry)}</span>
            {about.map(|text| view! { <small>{text}</small> })}
            <span class="tags">{item.interfaces().into_iter().map(|i| view! { <code>{i}</code> }).collect_view()}</span>
            <span class="counts">{count(item.configured, "c_configured")}{count(item.detected, "c_detected")}{count(item.drawn, "c_drawn")}</span>
        </a>
    }
}

#[component]
pub fn Hardware(ctx: Ctx) -> impl IntoView {
    load_pictures(ctx);
    let live = Live::<Catalog>::new(ctx, Signal::derive(|| "/hardware/catalog".into()));
    let shelf = ctx.shelf;
    // Lists of the filters change only with the catalog.
    let options = Memo::new(move |_| {
        live.data.with(|c| {
            c.as_ref().map_or_else(Default::default, |c| {
                let here: Vec<_> = CATEGORIES
                    .iter()
                    .filter(|name| c.items.iter().any(|i| i.entry.category == **name))
                    .copied()
                    .collect();
                (here, c.makers(), c.interfaces())
            })
        })
    });
    let choose = move |edit: fn(&mut Shelf, String)| {
        move |e: leptos::ev::Event| shelf.update(|s| edit(s, event_target_value(&e)))
    };
    let filters = move || {
        let (categories, makers, interfaces) = options.get();
        let now = shelf.get_untracked();
        let list = |all: Vec<(String, String)>, chosen: &str| {
            let rows = all.into_iter().map(|(id, name)| {
                let on = id == chosen;
                view! { <option value=id selected=on>{name}</option> }
            });
            view! { <option value="">{t("h_all")}</option>{rows.collect_view()} }
        };
        let plain = |all: Vec<String>| all.into_iter().map(|v| (v.clone(), bounded(&v))).collect();
        let named = |prefix: &str, all: &[&str]| {
            all.iter()
                .map(|c| ((*c).to_owned(), coded(prefix, c)))
                .collect()
        };
        view! {
            <label>{t("c_category")}" "<select id="category" on:change=choose(|s, v| s.category = v)>{list(named("c_cat", &categories), &now.category)}</select></label>
            <label>{t("c_maker")}" "<select id="maker" on:change=choose(|s, v| s.maker = v)>{list(plain(makers), &now.maker)}</select></label>
            <label>{t("c_interface")}" "<select id="interface" on:change=choose(|s, v| s.interface = v)>{list(plain(interfaces), &now.interface)}</select></label>
            <label>{t("c_support")}" "<select id="support" on:change=choose(|s, v| s.support = v)>{list(named("c_sup", &SUPPORT), &now.support)}</select></label>
        }
    };
    let groups = Memo::new(move |_| {
        live.data
            .with(|c| c.as_ref().map(|c| shelf.with(|s| c.groups(s, current()))))
    });
    let shelves = move || {
        let groups = groups.get()?;
        if groups.is_empty() {
            return Some(view! { <p class="panel block muted">{t("c_none")}</p> }.into_any());
        }
        let all = groups.iter().map(|(name, items)| {
            view! {
                <section class="shelf">
                    <h2>{coded("c_cat", name)}" "<small class="muted">{items.len()}</small></h2>
                    <div class="items">{items.iter().map(|i| card(ctx, i)).collect_view()}</div>
                </section>
            }
        });
        Some(all.collect_view().into_any())
    };
    view! {
        <h2 class="page-title">{t("c_title")}</h2>
        <p class="muted">{t("c_note")}</p>
        <form class="filters" role="search" on:submit=|e| e.prevent_default()>
            <input type="search" aria-label=t("c_search") placeholder=t("c_search")
                prop:value=move || shelf.with(|s| s.text.clone()) on:input=choose(|s, v| s.text = v)/>
            {filters}
            <label><input type="checkbox" id="used" prop:checked=move || shelf.with(|s| s.used)
                on:change=move |e| shelf.update(|s| s.used = event_target_checked(&e))/>" "{t("c_used")}</label>
        </form>
        {live.notice()}
        <crate::owner::OwnModels/>
        {shelves}
    }
}

/// A list of texts, or nothing at all.
fn bullets(
    title: &'static str,
    class: &'static str,
    lang: Option<&'static str>,
    rows: Vec<String>,
) -> impl IntoView {
    (!rows.is_empty()).then(|| {
        let rows = rows
            .into_iter()
            .map(|r| view! { <li>{r}</li> })
            .collect_view();
        view! { <h3>{t(title)}</h3><ul class=class lang=lang>{rows}</ul> }
    })
}

fn link(url: String, text: String) -> impl IntoView {
    view! { <a href=url target="_blank" rel="noopener noreferrer">{text}</a> }
}

/// What this project did with the part. Not a word of it comes from the maker.
fn status(page: &Page) -> impl IntoView + use<> {
    let entry = &page.entry;
    let done = entry.support();
    let steps = SUPPORT
        .iter()
        .skip(1)
        .filter(|s| **s != "planned" || done.contains(s))
        .map(|step| {
            let has = done.contains(step);
            let mark = if has { t("yes") } else { t("no") };
            view! { <li class:off=!has>{badge(if has { support_tone(step) } else { "unknown" }, mark.into())}" "{coded("c_sup", step)}</li> }
        })
        .collect_view();
    let evidence = entry.evidence.as_ref().map(|e| {
        view! { <p>{msg!("c_evidence", e.date)}" "<code>{e.document.clone()}</code></p> }
    });
    let driver = entry.driver.as_ref().map_or_else(
        || view! { <p class="muted">{t("c_no_driver")}</p> }.into_any(),
        |d| view! { <p>{t("c_driver")}": "<code>{d.clone()}</code></p> }.into_any(),
    );
    let notes: Vec<_> = entry
        .notes
        .iter()
        .filter_map(|n| say(n, current()))
        .collect();
    view! {
        <section class="panel block support">
            <h2>{t("c_status")}</h2>
            <ul class="steps">{steps}</ul>
            {driver}{evidence}
            {bullets("c_limits", "", None, notes)}
        </section>
    }
}

fn uses(page: &Page) -> impl IntoView + use<> {
    let rows = page
        .uses
        .iter()
        .map(|u| {
            let node = label(u.node_name.as_deref(), &u.node_id);
            let part = u.component_id.as_ref().map(|id| {
                let href = Route::Component(u.node_id.clone(), id.clone()).href();
                view! { " / "<a href=href>{label(u.component_name.as_deref(), id)}</a> }
            });
            let mark = |on: bool| if on { t("yes") } else { t("no") };
            view! {
                <tr>
                    <td data-label=t("node")><a href=Route::Node(u.node_id.clone()).href()>{node}</a>{part}</td>
                    <td data-label=t("c_configured")>{mark(u.configured)}</td>
                    <td data-label=t("c_detected")>{mark(u.detected)}</td>
                    <td data-label=t("c_drawn")>{mark(u.drawn)}</td>
                </tr>
            }
        })
        .collect_view();
    let body = if page.uses.is_empty() {
        view! { <p class="muted">{t("c_unused")}</p> }.into_any()
    } else {
        view! {
            <table class="list">
                <thead><tr><th>{t("node")}</th><th>{t("c_configured")}</th><th>{t("c_detected")}</th><th>{t("c_drawn")}</th></tr></thead>
                <tbody>{rows}</tbody>
            </table>
            <p class="muted">{t("c_uses_note")}</p>
        }
        .into_any()
    };
    view! { <section class="panel block uses"><h2>{t("c_uses")}</h2>{body}</section> }
}

fn partners(page: &Page) -> impl IntoView + use<> {
    let rows = page
        .partners
        .iter()
        .map(|p| {
            let (tone, text) = if p.verified {
                ("good", "c_tried")
            } else {
                ("unknown", "c_fits")
            };
            view! { <li><a href=Route::Hardware(p.id.clone()).href()>{bounded(&p.name)}</a>" "{badge(tone, t(text).into())}</li> }
        })
        .collect_view();
    let title = if page.kind == "board" {
        "c_parts"
    } else {
        "c_boards"
    };
    let body = if page.partners.is_empty() {
        view! { <p class="muted">{t("c_no_partners")}</p> }.into_any()
    } else {
        view! { <ul class="plain-list">{rows}</ul><p class="muted">{t("c_fits_note")}</p> }
            .into_any()
    };
    view! { <section class="panel block"><h2>{t(title)}</h2>{body}</section> }
}

/// Contacts, limits and buses.
fn technical(d: &Details) -> impl IntoView + use<> {
    let pins = d
        .pins
        .iter()
        .map(|p| {
            let other = p
                .functions
                .iter()
                .map(|f| bounded(f))
                .collect::<Vec<_>>()
                .join(", ");
            view! {
                <tr>
                    <td data-label=t("c_pin")><code>{bounded(&p.name)}</code></td>
                    <td data-label=t("c_pin_role")>{role(&p.role)}</td>
                    <td data-label=t("c_signal") lang="en">{p.signal.clone()}</td>
                    <td data-label=t("c_functions")>{other}</td>
                </tr>
            }
        })
        .collect_view();
    let contacts = if d.pins.is_empty() {
        let text = if d.pin_count > 0 {
            msg!("c_many_pins", d.pin_count)
        } else {
            missing()
        };
        view! { <p class="muted">{text}</p> }.into_any()
    } else {
        view! {
            <table class="list">
                <thead><tr><th>{t("c_pin")}</th><th>{t("c_pin_role")}</th><th>{t("c_signal")}</th><th>{t("c_functions")}</th></tr></thead>
                <tbody>{pins}</tbody>
            </table>
        }
        .into_any()
    };
    let limits = d
        .limits
        .iter()
        .map(|l| {
            view! {
                <tr>
                    <td data-label=t("c_pin")><code>{l.contacts.join(", ")}</code></td>
                    <td data-label=t("c_quantity") lang="en">{l.quantity.clone()}</td>
                    <td data-label=t("c_range")>{l.range()}</td>
                    <td data-label=t("c_certainty")>{certainty(&l.status)}</td>
                </tr>
            }
        })
        .collect_view();
    let protocols = d
        .protocols
        .iter()
        .map(|p| {
            let or = |v: Option<String>| v.unwrap_or_else(|| "-".into());
            view! {
                <tr>
                    <td data-label=t("c_interface")>{bounded(&p.name)}</td>
                    <td data-label=t("c_address")>{or(p.address.clone())}</td>
                    <td data-label=t("c_addresses")>{or(p.addresses.clone())}</td>
                    <td data-label=t("c_baud")>{or(p.baud.map(|b| b.to_string()))}</td>
                </tr>
            }
        })
        .collect_view();
    view! {
        <section class="panel block contacts-table"><h2>{t("c_pins")}</h2>{contacts}</section>
        {(!d.limits.is_empty()).then(|| view! {
            <section class="panel block"><h2>{t("c_electrical")}</h2>
                <table class="list"><thead><tr><th>{t("c_pin")}</th><th>{t("c_quantity")}</th><th>{t("c_range")}</th><th>{t("c_certainty")}</th></tr></thead><tbody>{limits}</tbody></table>
            </section>
        })}
        {(!d.protocols.is_empty()).then(|| view! {
            <section class="panel block"><h2>{t("c_buses")}</h2>
                <table class="list"><thead><tr><th>{t("c_interface")}</th><th>{t("c_address")}</th><th>{t("c_addresses")}</th><th>{t("c_baud")}</th></tr></thead><tbody>{protocols}</tbody></table>
            </section>
        })}
    }
}

#[component]
pub fn HardwarePage(id: String, ctx: Ctx) -> impl IntoView {
    load_pictures(ctx);
    let catalog_id = StoredValue::new(id.clone());
    let path = format!("/hardware/catalog/{}", encode(&id));
    let live = Live::<Page>::new(ctx, Signal::derive(move || path.clone()));
    // The state of a Node changes often, the description hardly ever.
    let fixed = Memo::new(move |_| {
        live.data.with(|p| {
            let mut page = p.clone()?;
            page.uses.clear();
            Some(page)
        })
    });
    let used = Memo::new(move |_| live.data.with(Clone::clone));
    let chosen = RwSignal::new(0usize);
    let sheet = Memo::new(move |_| {
        fixed.with(|p| {
            let details = p.as_ref()?.details.as_ref()?;
            Some(Sheet::example(&details.examples.get(chosen.get())?.drawing))
        })
    });
    let head = move || {
        let p = fixed.get()?;
        let (e, d) = (&p.entry, p.details.as_ref());
        let word = |v: Option<String>| {
            v.filter(|v| !v.is_empty())
                .unwrap_or_else(missing)
                .into_any()
        };
        let spoken = |pick: fn(&Details) -> &Texts| d.and_then(|d| say(pick(d), current()));
        let interfaces = d.map(|d| d.interfaces.clone()).filter(|i| !i.is_empty());
        let interfaces = interfaces.unwrap_or_else(|| {
            e.buses
                .iter()
                .chain(&e.bus)
                .map(|b| coded("h_bus", b))
                .collect()
        });
        let mut rows = vec![
            ("c_category", coded("c_cat", &e.category).into_any()),
            ("c_maker", word(e.manufacturer.clone().or(d.and_then(|d| d.manufacturer.clone())))),
            ("h_model", word(d.and_then(|d| d.model.clone()))),
            ("h_chip", word(d.and_then(|d| d.chip.clone()).or(e.chip.clone()))),
            ("c_interfaces", word(Some(interfaces.join(", ")))),
            ("c_supply", match d.and_then(|d| d.supply.as_ref()) {
                Some(s) => view! { <span lang="en">{s.text.clone()}</span>" "<small>{certainty(&s.status)}</small> }.into_any(),
                None => missing().into_any(),
            }),
            ("c_size", match d.and_then(|d| d.size_mm.clone()) {
                Some(([w, h], sure)) => {
                    let n = |v: f64| crate::i18n::decimal(v.to_string());
                    view! { {format!("{} × {} mm", n(w), n(h))}" "<small>{certainty(&sure)}</small> }.into_any()
                }
                None => missing().into_any(),
            }),
        ];
        if !e.kinds.is_empty() {
            rows.push((
                if e.acts() { "c_actions" } else { "c_measures" },
                e.kind_names().into_any(),
            ));
        }
        // How it is set up through the Hub, what else it needs, how it is
        // calibrated and checked, and what has to be checked by hand.
        if let Some(st) = e.setup.as_ref() {
            let list = |key: &str, prefix: &'static str| -> String {
                st[key]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .filter_map(|v| v.as_str())
                    .map(|v| coded(prefix, v))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            if let Some(how) = st["how"].as_str() {
                let feature = st["feature"]
                    .as_str()
                    .map(|f| format!(" ({f})"))
                    .unwrap_or_default();
                rows.push((
                    "c_setup_how",
                    view! { {coded("o_how", how)}{feature} }.into_any(),
                ));
            }
            let requires: Vec<String> = st["requires"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|v| v.as_str())
                .map(|r| r.to_owned())
                .collect();
            if !requires.is_empty() {
                let links = requires
                    .into_iter()
                    .map(|r| {
                        let href = Route::Hardware(r.clone()).href();
                        view! { <a href=href>{r}</a>" " }.into_any()
                    })
                    .collect_view();
                rows.push(("c_requires", links.into_any()));
            }
            let extras = list("extras", "xp");
            if !extras.is_empty() {
                rows.push(("c_extras", extras.into_any()));
            }
            if let Some(cal) = st["calibration"].as_str() {
                rows.push(("c_calibration", coded("c_cal", cal).into_any()));
            }
            if let Some(status) = st["pinout"]["status"].as_str() {
                let source = st["pinout"]["source"].as_str().map(|u| u.to_owned());
                rows.push((
                    "c_pinout",
                    view! { {coded("pin", status)}{source.map(|u| view! { " "<small class="muted">{u}</small> })} }.into_any(),
                ));
            }
            let conflicts: Vec<String> = st["conflicts"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|c| c["code"].as_str())
                .map(|c| coded("conf", c))
                .collect();
            if !conflicts.is_empty() {
                rows.push((
                    "c_conflicts",
                    view! { <span class="alert">{conflicts.join(" ")}</span> }.into_any(),
                ));
            }
            let diag = list("diagnostics", "dg_offer");
            if !diag.is_empty() {
                rows.push(("c_diagnostics", diag.into_any()));
            }
            let checks = list("checks", "chk");
            if !checks.is_empty() {
                rows.push(("c_checks", checks.into_any()));
            }
            if let Some(w) = st["walkthrough"].as_str() {
                let url = format!("http://localhost:8765/documents/{w}");
                rows.push((
                    "c_walkthrough",
                    view! { <a href=url target="_blank" rel="noopener">{w.to_owned()}</a> }
                        .into_any(),
                ));
            }
        }
        Some(view! {
            <section class="panel block about">
                <figure>
                    {picture(ctx, e.bench_type.clone(), "large", bounded(&e.name))}
                    {e.bench_type.as_deref().map(crate::assets_view::drawing_credit)}
                </figure>
                <div>
                    {spoken(|d| &d.description).map(|text| view! { <p>{text}</p> })}
                    {spoken(|d| &d.summary).map(|text| view! { <p>{text}</p> })}
                    {spoken(|d| &d.uses).map(|text| view! { <p><b>{t("c_purpose")}": "</b>{text}</p> })}
                    {d.is_none().then(|| view! { <p class="note">{t("c_no_details")}</p> })}
                    {facts(rows)}
                </div>
            </section>
            {status(&p)}
        })
    };
    let more = move || {
        let p = fixed.get()?;
        let d = p.details.as_ref();
        let care = d.map(|d| {
            let spoken = d
                .warnings
                .iter()
                .chain([&d.care])
                .filter_map(|w| say(w, current()))
                .collect();
            let mut english = d.requirements.clone();
            english.extend(d.limitations.clone());
            view! {
                <section class="panel block care"><h2>{t("c_care")}</h2>
                    {bullets("c_warnings", "", None, spoken)}
                    {bullets("c_rules", "", Some("en"), english)}
                    {bullets("c_unverified", "", Some("en"), d.unverified.clone())}
                    <p class="muted">{t("c_english")}</p>
                </section>
            }
        });
        let documents = d.map_or(Vec::new(), |d| d.documents.clone());
        let documents = if documents.is_empty() {
            view! { <p class="muted">{missing()}</p> }.into_any()
        } else {
            let rows = documents.into_iter().map(|doc| {
                view! { <li>{link(doc.url, doc.title)}" "<small class="muted">{coded("c_doc", &doc.kind)}</small></li> }
            });
            view! { <ul class="plain-list">{rows.collect_view()}</ul> }.into_any()
        };
        let drawings = d
            .map_or(Vec::new(), |d| d.diagrams.clone())
            .into_iter()
            .map(|g| {
                let title = say(&g.title, current()).unwrap_or_else(|| g.id.clone());
                view! { <li>{link(bench_drawing(&g.id), title)}</li> }
            })
            .collect_view();
        let bench = p.entry.bench_type.as_ref().map_or_else(
            || view! { <p class="muted">{t("c_not_drawn")}</p> }.into_any(),
            |kind| view! { <ul class="plain-list">{drawings}<li>{link(bench_data(kind), t("c_bench_data").into())}</li></ul><p class="muted">{t("c_bench_note")}</p> }.into_any(),
        );
        Some(view! {
            {partners(&p)}
            {d.map(technical)}
            {care}
            <section class="panel block"><h2>{t("c_documents")}</h2>{documents}</section>
            <section class="panel block"><h2>"Bench Wiring"</h2>{bench}</section>
        })
    };
    let titles = Memo::new(move |_| {
        fixed.with(|p| {
            let details = p.as_ref().and_then(|p| p.details.as_ref());
            details.map_or(Vec::new(), |d| {
                let title =
                    |e: &Example| say(&e.title, current()).unwrap_or_else(|| t("c_example").into());
                d.examples.iter().map(title).collect::<Vec<_>>()
            })
        })
    });
    let look = Look::new();
    view! {
        <p class="crumbs"><a href=Route::Catalog.href()>{t("c_title")}</a>" / "</p>
        <h2 class="page-title">{move || fixed.with(|p| p.as_ref().map(|p| bounded(&p.entry.name)))}
            " "<small>{move || fixed.with(|p| p.as_ref().map(|p| support(&p.entry)))}</small>
            {move || fixed.with(|p| p.as_ref().map(|p| {
                let entry = &p.entry;
                let body = serde_json::json!({
                    "catalog_id": catalog_id.get_value(),
                    "category": crate::owner::category_for(&entry.category),
                    "name": entry.name,
                    "manufacturer": entry.manufacturer,
                });
                view! {
                    <a class="button primary details" href=crate::hardware::Route::EquipmentItem("new".into()).href()
                        on:click=move |_| crate::owner::prefill(body.clone())>{t("o_add_piece")}</a>
                }
            }))}
        </h2>
        {live.notice()}
        {head}
        {move || used.with(|p| p.as_ref().map(uses))}
        <Show when=move || !titles.with(Vec::is_empty)>
            <section class="panel block wiring"><h2>{t("c_examples")}</h2>
                <Show when=move || titles.with(|t| t.len() > 1)>
                    <label>{t("c_example")}" "<select id="example" on:change=move |e| {
                        chosen.set(event_target_value(&e).parse().unwrap_or(0));
                        look.refit();
                    }>
                        {move || titles.get().into_iter().enumerate().map(|(i, name)| view! { <option value=i.to_string() selected={i == chosen.get_untracked()}>{name}</option> }).collect_view()}
                    </select></label>
                </Show>
                <Viewer sheet look ctx/>
                <p class="muted">{t("c_example_note")}</p>
            </section>
        </Show>
        {more}
    }
}
