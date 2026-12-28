//! Feature-owned pages (MOD-15). A feature is one directory: its page
//! declarations (`mod.rs`), its views, its client types, its messages
//! (`messages.json`, merged into the catalogs by `build.rs`) and its styles
//! (`style.css`, linked from `index.html`). A page is declared once, as a
//! [`FeaturePage`] in its feature, and listed once in [`PAGES`]: the address
//! it is parsed from, its links, its place in the menu, its label and how it
//! renders all come from that declaration, so a new page edits no route
//! match anywhere else.
#[cfg(target_arch = "wasm32")]
use leptos::prelude::*;

#[cfg(target_arch = "wasm32")]
use crate::dashboard::Ctx;
use crate::hardware::{Menu, Route};

pub mod energy;
pub mod rain;

/// One page of a feature.
pub struct FeaturePage {
    /// Stable key; the page's [`Route::Feature`] carries it.
    pub key: &'static str,
    /// Its address pattern, as in the built-in table: `{}` is an id. It must
    /// be more specific than any built-in address it could also match
    /// (feature pages are matched first; a test checks the table).
    pub address: &'static str,
    /// Where it sits in the menu.
    pub menu: Menu,
    /// Its label key, shown when it is a section of the devices menu.
    pub label: &'static str,
    /// Its feature's directory name: the page renders inside an element of
    /// class `feature-<scope>`, under which its `style.css` is scoped
    /// (MOD-09), so a feature's styles never reach another page.
    pub scope: &'static str,
    /// The Node an id page is about, for the notices shown on it: the index
    /// of that id, if any.
    pub node_id: Option<usize>,
    /// Renders it from its ids (in the browser; host tests check the rest).
    #[cfg(target_arch = "wasm32")]
    pub view: fn(&[String], Ctx) -> AnyView,
}

impl FeaturePage {
    /// This page with `ids` in its address.
    #[must_use]
    pub fn route(&self, ids: &[&str]) -> Route {
        Route::Feature(self.key, ids.iter().map(|s| (*s).to_owned()).collect())
    }
}

/// Every feature page, in the order its sections appear in the devices menu.
pub const PAGES: &[&FeaturePage] = &[&rain::GAUGES, &energy::OVERVIEW, &energy::NODE];

/// The page with this key.
#[must_use]
pub fn page(key: &str) -> Option<&'static FeaturePage> {
    PAGES.iter().copied().find(|p| p.key == key)
}

/// Renders a feature page, or the Hub page for a key no feature declares.
#[cfg(target_arch = "wasm32")]
pub fn render(key: &str, ids: &[String], ctx: Ctx) -> AnyView {
    match page(key) {
        Some(p) => {
            let inner = (p.view)(ids, ctx);
            view! { <div class=format!("feature-{}", p.scope)>{inner}</div> }.into_any()
        }
        None => crate::manage::page(Route::Hub, RwSignal::new(Default::default()), ctx),
    }
}

#[cfg(test)]
mod tests {
    /// MOD-09: every rule of a feature's stylesheet is scoped under its
    /// `feature-<scope>` element, so two features' styles never meet.
    #[test]
    fn feature_styles_are_scoped() {
        for (scope, css) in [("energy", include_str!("energy/style.css"))] {
            let mut body = css;
            while let Some(start) = body.find("/*") {
                let end = body[start..]
                    .find("*/")
                    .map_or(body.len(), |e| start + e + 2);
                assert!(body[..start].trim().is_empty() || !body[..start].contains('{'));
                body = &body[end..];
                if !body.trim_start().starts_with("/*") {
                    break;
                }
            }
            for rule in body.split('}').map(str::trim).filter(|r| !r.is_empty()) {
                let selectors = rule.split('{').next().unwrap_or("");
                for sel in selectors.split(',') {
                    assert!(
                        sel.trim().starts_with(&format!(".feature-{scope} ")),
                        "{scope}: `{}` is not scoped",
                        sel.trim()
                    );
                }
            }
        }
        // Every declared page names a scope.
        for p in super::PAGES {
            assert!(!p.scope.is_empty(), "{}", p.key);
        }
    }
}
