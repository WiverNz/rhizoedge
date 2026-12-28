//! Rain gauges (PRD 190): the page, the plant panel, their helpers and
//! messages. Declared here only (MOD-15).
#[cfg(target_arch = "wasm32")]
use leptos::prelude::*;

use super::FeaturePage;
use crate::hardware::Menu;

pub mod model;
#[cfg(target_arch = "wasm32")]
pub mod view;

/// `#/hardware/rain`: every rain gauge.
pub const GAUGES: FeaturePage = FeaturePage {
    key: "rain",
    address: "hardware/rain",
    menu: Menu::Section,
    label: "rain_title",
    scope: "rain",
    node_id: None,
    #[cfg(target_arch = "wasm32")]
    view: |_, ctx| view! { <view::RainGauges ctx/> }.into_any(),
};
