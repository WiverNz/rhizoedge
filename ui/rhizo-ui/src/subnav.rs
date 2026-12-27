//! The secondary navigation of every section: one line under the main menu,
//! the active item underlined. The Devices pages set the look; the
//! Notifications sections use the same. Style: `.tabs.sub` in `style.css`.
//! `data-label` lets each item keep the width of its bold, current, look.

use crate::i18n::t;
use leptos::prelude::*;

/// The line under the main menu. Its items are [`SubLink`] or [`SubTab`].
#[component]
pub fn SubNav(label: &'static str, children: Children) -> impl IntoView {
    view! { <nav class="tabs sub" aria-label=t(label)>{children()}</nav> }
}

/// An item that is a page of its own, with its own address.
#[component]
pub fn SubLink(
    href: String,
    #[prop(into)] current: Signal<bool>,
    name: &'static str,
) -> impl IntoView {
    view! { <a href=href data-label=t(name) aria-current=move || current.get().then_some("page")>{t(name)}</a> }
}

/// An item that shows one part of the page it is on.
#[component]
pub fn SubTab(
    #[prop(into)] current: Signal<bool>,
    name: &'static str,
    #[prop(into)] select: Callback<()>,
) -> impl IntoView {
    view! {
        <button type="button" data-label=t(name) aria-current=move || current.get().then_some("true")
            on:click=move |_| select.run(())>{t(name)}</button>
    }
}
