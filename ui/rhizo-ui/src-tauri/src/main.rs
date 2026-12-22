use tauri::{Url, webview::NewWindowResponse};

fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .runtime(tauri_runtime_wry::Wry::default())
        .setup(|app| {
            let window = &app.config().app.windows[0];
            tauri::WebviewWindowBuilder::from_config(app.handle(), window)?
                .on_new_window(|url, _| {
                    // The page gets no second window. A drawing opens in the
                    // browser, any other address nowhere.
                    if is_drawing(&url)
                        && let Err(error) = open(&url)
                    {
                        eprintln!("cannot open the browser: {error}");
                    }
                    NewWindowResponse::Deny
                })
                .build()?;
            Ok(())
        })
        .run(tauri::generate_context!())
}

/// Bench Wiring on this computer, and only a plain name of a drawing.
fn is_drawing(url: &Url) -> bool {
    let name = url.path().strip_prefix("/diagrams/");
    url.origin().ascii_serialization() == "http://localhost:8765"
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none()
        && name.is_some_and(|name| {
            !name.is_empty()
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_".contains(&c))
        })
}

fn open(url: &Url) -> std::io::Result<()> {
    #[cfg(windows)]
    let (program, first) = ("rundll32.exe", Some("url.dll,FileProtocolHandler"));
    #[cfg(target_os = "macos")]
    let (program, first) = ("open", None::<&str>);
    #[cfg(not(any(windows, target_os = "macos")))]
    let (program, first) = ("xdg-open", None::<&str>);
    std::process::Command::new(program)
        .args(first)
        .arg(url.as_str())
        .spawn()
        .map(drop)
}

#[cfg(test)]
mod tests {
    use super::is_drawing;

    #[test]
    fn only_drawings_open_outside() {
        let check = |url: &str| is_drawing(&url.parse().unwrap());
        assert!(check("http://localhost:8765/diagrams/current-bench-state"));
        for other in [
            "http://localhost:8765/",
            "http://localhost:8765/diagrams/",
            "http://localhost:8765/diagrams/a/b",
            "http://localhost:8765/diagrams/a?b=c",
            "http://localhost:8765/diagrams/a%20b",
            "http://localhost:9000/diagrams/a",
            "http://user@localhost:8765/diagrams/a",
            "https://example.org/diagrams/a",
            "file:///C:/Windows/System32/calc.exe",
        ] {
            assert!(!check(other), "{other}");
        }
    }
}
