#[cfg(target_arch = "wasm32")]
mod dashboard;
#[cfg_attr(not(target_arch = "wasm32"), allow(dead_code))]
mod model;

#[cfg(target_arch = "wasm32")]
fn main() {
    leptos::mount::mount_to_body(dashboard::Dashboard);
}

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    eprintln!("Use trunk serve to run the WASM dashboard.");
}
