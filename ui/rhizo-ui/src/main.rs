#[macro_use]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod i18n;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod activity;
#[cfg(target_arch = "wasm32")]
mod activity_view;
#[cfg(any(target_arch = "wasm32", test))]
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod assets;
#[cfg(target_arch = "wasm32")]
mod assets_view;
#[cfg(target_arch = "wasm32")]
mod battery_view;
#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(any(target_arch = "wasm32", test))]
mod catalog;
#[cfg(target_arch = "wasm32")]
mod catalog_view;
#[cfg(target_arch = "wasm32")]
mod chart;
#[cfg(target_arch = "wasm32")]
mod dashboard;
#[cfg(target_arch = "wasm32")]
mod diagram;
#[cfg(target_arch = "wasm32")]
mod energy_view;
#[cfg(target_arch = "wasm32")]
mod events;
#[cfg(target_arch = "wasm32")]
mod firmware_view;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod grow;
#[cfg(target_arch = "wasm32")]
mod grow_view;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod hardware;
mod led_table;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod lighting;
#[cfg(target_arch = "wasm32")]
mod manage;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod measurements;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod model;
#[cfg(target_arch = "wasm32")]
mod nav_icons;
#[cfg(target_arch = "wasm32")]
mod notices;
#[cfg(target_arch = "wasm32")]
mod owner;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod plant;
#[cfg(target_arch = "wasm32")]
mod plants;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod plot;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod rain;
#[cfg(target_arch = "wasm32")]
mod rain_view;
#[cfg(target_arch = "wasm32")]
mod setup_view;
#[cfg(target_arch = "wasm32")]
mod subnav;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod timeline;
#[cfg(any(target_arch = "wasm32", test))]
mod topology;

#[cfg(target_arch = "wasm32")]
fn main() {
    // Before the first paint, so a saved theme does not flash.
    browser::apply_theme(&browser::saved_theme());
    leptos::mount::mount_to_body(dashboard::Dashboard);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("Use trunk serve to run the WASM dashboard.");
}
