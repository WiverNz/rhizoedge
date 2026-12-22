# M12 desktop feasibility spike

This separate Cargo workspace tests Tauri 3 alpha with Wry and Windows
WebView2. It opens the same Leptos app. No CEF, IPC commands, plugins,
credentials, Node access or additional frontend are needed.

Since 2026-12-22 the window opens `http://127.0.0.1:18081`, the address of the browser
version. Both therefore have the same pages, checks and permissions, and the desktop
program needs no rebuild when the interface changes. The dashboard container must run
([start it](README.md#persistent-local-dashboard)). Without it the window shows an error.
Links to Bench Wiring on this computer and to `https` documents open in the default browser, every other new window is
refused.
The window uses no proxy: the search for one delayed the first page by 20 seconds.

```powershell
cargo run --locked --manifest-path ui/rhizo-ui/src-tauri/Cargo.toml --features custom-protocol
```

## Results and decision

The first version embedded its own copy of the page. What follows describes that one.

Windows x64 MSVC Rust 1.100.1 built both modes. The Windows build required
`icons/icon.ico`, packaged from the repository icon. With Trunk, Windows UI
Automation confirmed simulator readings, age, status and three charts in
WebView2. With embedded assets and only the Trunk origin allowed, the UI
loaded and reported Hub unavailable. Adding the Windows origin to the
isolated Hub restored all three readings and charts in the embedded build.
A second launch and selecting 15 minutes changed the plotted UTC range
from one hour to 16:29-16:44.

On 2026-12-20 the reworked dashboard ran in the embedded build without changes
to this shell. The interaction checks passed in WebView2 159 and a CSV export
was saved. The debugging session chose the download folder, so the default
save prompt of the window is still unchecked.

Keep ADR-009 and PRD-120 on Tauri 2 pending further validation. The
[Tauri 3 migration guide](https://v3.tauri.app/start/migrate/from-tauri-2/)
shows the difference from a standard Tauri 2 builder. This shell adds one
runtime dependency and one explicit runtime selection. The Cargo build
script, window config and REST client require no special integration.
This comparison uses the documented Tauri 2 API, without a second build.

The lockfile pairs Tauri and tauri-runtime-wry alpha.7 with tauri-runtime
alpha.6 and tauri-build alpha.5. Runtime types and feature locations have
already changed during the alpha. Recheck these together on upgrades.
This smoke does not establish long-running reliability, installer or
WebView2 bootstrap behavior, persistent settings or cross-platform support.
