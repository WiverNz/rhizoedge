//! The credits in the pages: below a photo, below a drawing and in the settings.
use crate::assets::{Asset, board, photo, registry};
use crate::i18n::t;
use leptos::prelude::*;

fn link(url: String, text: String) -> impl IntoView {
    view! { <a href=url target="_blank" rel="noopener noreferrer">{text}</a> }
}

/// Title with source, author, licence with its terms, and what was changed:
/// all that CC BY asks for.
fn credit(a: &'static Asset) -> impl IntoView {
    let title = a.title.clone().unwrap_or_else(|| a.id.clone());
    let license = registry().licenses.get(&a.license);
    view! {
        {link(a.source_url.clone().unwrap_or_default(), title)}
        ", "{a.author.clone()}", "
        {license.map(|l| link(l.url.clone(), l.name.clone()))}
    }
}

/// The line below the photo of a species.
pub fn photo_credit(preset: &str) -> Option<impl IntoView + use<>> {
    let a = photo(preset)?;
    Some(
        view! { <figcaption>{t("lic_photo")}": "{credit(a)}". "{t("lic_cropped")}"."</figcaption> },
    )
}

/// The line below the drawing of a part.
pub fn drawing_credit(kind: &str) -> impl IntoView + use<> {
    let after = board(kind).map(|a| view! { " "{t("lic_after")}": "{credit(a)}". "{shared(a)} });
    view! { <figcaption>{t("lic_drawing")}"."{after}</figcaption> }
}

fn shared(a: &Asset) -> Option<impl IntoView + use<>> {
    a.shared().then(|| view! { {t("lic_shared")}"." })
}

/// Everything of others, for the page about the system.
#[component]
pub fn Licenses() -> impl IntoView {
    let list = |title: &'static str, kinds: &'static [&'static str]| {
        let rows = registry().assets.iter().filter(|a| {
            a.origin == "third_party"
                && a.distribution != "repository"
                && kinds.contains(&a.kind.as_str())
        });
        let rows = rows.map(|a| {
            let photo = a.kind == "plant_photo";
            view! {
                <li>{a.species.clone().map(|s| view! { <i>{s}</i>": " })}{credit(a)}". "
                    {if photo {
                        view! { <small class="muted">{t("lic_cropped")}"."</small> }.into_any()
                    } else {
                        view! { <small class="muted" lang="en">{a.modifications.clone()}</small> }.into_any()
                    }}" "{shared(a)}</li>
            }
        });
        view! { <h4>{t(title)}</h4><ul>{rows.collect_view()}</ul> }
    };
    view! {
        <details class="licenses"><summary>{t("lic_title")}</summary>
            <p class="muted">{t("lic_note")}</p>
            {list("lic_photos", &["plant_photo"])}
            {list("lic_drawings", &["hardware_drawing"])}
            <p>{t("lic_drawings_own")}</p>
            {list("lic_font", &["font"])}
            <p>{t("lic_own")}</p>
        </details>
    }
}
