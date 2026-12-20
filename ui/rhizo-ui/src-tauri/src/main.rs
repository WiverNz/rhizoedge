fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .runtime(tauri_runtime_wry::Wry::default())
        .run(tauri::generate_context!())
}
