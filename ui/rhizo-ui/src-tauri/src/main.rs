use tauri::{Url, webview::NewWindowResponse};

fn main() -> tauri::Result<()> {
    tauri::Builder::default()
        .runtime(tauri_runtime_wry::Wry::default())
        .setup(|app| {
            let window = &app.config().app.windows[0];
            tauri::WebviewWindowBuilder::from_config(app.handle(), window)?
                .on_new_window(|url, _| {
                    // The page gets no second window. A drawing or a document
                    // opens in the browser, any other address nowhere.
                    if opens_outside(&url)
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

/// What the pages link to outside: a drawing or a part in Bench Wiring on this
/// computer, and a document of a manufacturer or the source of a photo.
fn opens_outside(url: &Url) -> bool {
    if !url.username().is_empty() || url.password().is_some() {
        return false;
    }
    if url.scheme() == "https" {
        return url.port().is_none() && url.domain().is_some_and(|name| name.contains('.'));
    }
    let path = url.path();
    let name = path
        .strip_prefix("/diagrams/")
        .or_else(|| path.strip_prefix("/api/catalog/components/"));
    url.origin().ascii_serialization() == "http://localhost:8765"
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
    use super::opens_outside;

    #[test]
    fn only_drawings_and_documents_open_outside() {
        let check = |url: &str| opens_outside(&url.parse().unwrap());
        assert!(check("http://localhost:8765/diagrams/current-bench-state"));
        assert!(check("http://localhost:8765/api/catalog/components/sen0601"));
        assert!(check("https://wiki.dfrobot.com/sen0601/?tab=a#pins"));
        for other in [
            "http://localhost:8765/api/catalog/components/sen0601/picture",
            "http://localhost:8765/api/state/current",
            "http://example.org/manual.pdf",
            "https://user@example.org/manual.pdf",
            "https://example.org:8443/manual.pdf",
            "https://localhost/a",
            "https://192.168.1.1/a",
            "http://localhost:8765/",
            "http://localhost:8765/diagrams/",
            "http://localhost:8765/diagrams/a/b",
            "http://localhost:8765/diagrams/a?b=c",
            "http://localhost:8765/diagrams/a%20b",
            "http://localhost:9000/diagrams/a",
            "http://user@localhost:8765/diagrams/a",
            "file:///C:/Windows/System32/calc.exe",
        ] {
            assert!(!check(other), "{other}");
        }
    }
}
