//! The icons of the main menu: one set of line icons on a 24 grid, drawn in
//! `currentColor`, so each takes the colour of its menu item, active or not.
//! Size, line width and spacing: `.nav-icon` in `style.css`.

use leptos::prelude::*;

/// The main menu's entries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NavIcon {
    Chart,
    Sprout,
    Cpu,
    Activity,
    Bell,
    Settings,
}

/// The icon, for a menu item that names it in words beside it.
pub fn nav_icon(icon: NavIcon) -> impl IntoView {
    let path = match icon {
        // Axes and a rising line.
        NavIcon::Chart => "M4 4v16h16M8 15l3.5-4 3 2.5L19 8",
        // A stem and two leaves (the plant placeholder of `plants.rs`).
        NavIcon::Sprout => {
            "M12 21v-9M12 14C12 9 8 7 3.5 7 3.5 11.5 7 14 12 14zM12 11c0-4.5 3.5-7 8.5-7 0 4.5-3.5 7-8.5 7z"
        }
        // A chip with its pins.
        NavIcon::Cpu => {
            "M7 7h10v10H7zM10 10h4v4h-4zM10 3v4M14 3v4M10 17v4M14 17v4M3 10h4M3 14h4M17 10h4M17 14h4"
        }
        // A pulse.
        NavIcon::Activity => "M3 12h4l2.5-6 5 12 2.5-6h4",
        // A bell and its clapper.
        NavIcon::Bell => "M6.5 16.5V11a5.5 5.5 0 0 1 11 0v5.5l1.5 1.5H5zM10 20.5a2 2 0 0 0 4 0",
        // A wheel with eight teeth around a hub.
        NavIcon::Settings => {
            "M12 9a3 3 0 1 0 0 6 3 3 0 0 0 0-6zM12 5.5a6.5 6.5 0 1 0 0 13 6.5 6.5 0 0 0 0-13zM12 2.5v3M12 18.5v3M2.5 12h3M18.5 12h3M5.3 5.3l2.1 2.1M16.6 16.6l2.1 2.1M5.3 18.7l2.1-2.1M16.6 7.4l2.1-2.1"
        }
    };
    view! {
        <svg class="nav-icon" viewBox="0 0 24 24" aria-hidden="true" focusable="false">
            <path d=path/>
        </svg>
    }
}
