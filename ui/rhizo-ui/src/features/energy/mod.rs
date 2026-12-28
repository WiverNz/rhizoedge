//! Energy and autonomy (PRD 210): the overview, one Node's page, the
//! calculator, their messages and styles. Declared here only (MOD-15).
#[cfg(target_arch = "wasm32")]
use leptos::prelude::*;

use super::FeaturePage;
use crate::hardware::{Menu, Route};

#[cfg(target_arch = "wasm32")]
pub mod view;

/// `#/hardware/energy`: every Node's energy.
pub const OVERVIEW: FeaturePage = FeaturePage {
    key: "energy",
    address: "hardware/energy",
    menu: Menu::Section,
    label: "en_title",
    scope: "energy",
    node_id: None,
    #[cfg(target_arch = "wasm32")]
    view: |_, ctx| view! { <view::Energy ctx/> }.into_any(),
};

/// `#/hardware/nodes/{node}/energy`: one Node's energy.
pub const NODE: FeaturePage = FeaturePage {
    key: "node-energy",
    address: "hardware/nodes/{}/energy",
    menu: Menu::Device(Route::Feature("energy", Vec::new())),
    label: "en_title",
    scope: "energy",
    node_id: Some(0),
    #[cfg(target_arch = "wasm32")]
    view: |ids, ctx| {
        let node = ids.first().cloned().unwrap_or_default();
        view! { <view::NodeEnergy node ctx/> }.into_any()
    },
};

/// The energy page of `node`.
#[must_use]
pub fn of_node(node: &str) -> Route {
    NODE.route(&[node])
}

/// The energy overview.
#[must_use]
pub fn overview() -> Route {
    OVERVIEW.route(&[])
}
