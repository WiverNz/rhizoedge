#[cfg(target_arch = "wasm32")]
mod browser;
#[cfg(target_arch = "wasm32")]
mod chart;
#[cfg(target_arch = "wasm32")]
mod dashboard;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod model;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod plot;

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
