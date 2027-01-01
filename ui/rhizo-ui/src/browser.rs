//! REST reads and the few browser services the dashboard needs.
use crate::i18n::{hub_error, refusal, t};
use crate::plot::{formatted, zone_label};
pub use gloo_net::http::Method;
use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{RequestCache, RequestCredentials, RequestMode};

pub const HUB: &str = match option_env!("RHIZO_UI_HUB") {
    Some(url) => url,
    None => "http://127.0.0.1:18080",
};

#[derive(Clone, PartialEq)]
pub enum Failure {
    /// No response could be read.
    Connection(String),
    /// The route does not exist, as on an older Hub.
    NoRoute,
    Message(String),
}

impl Failure {
    pub fn text(self) -> String {
        match self {
            Self::Connection(text) | Self::Message(text) => text,
            Self::NoRoute => t("no_route").into(),
        }
    }
}

// Fetch hides CORS details. An opaque, credential-free liveness GET
// distinguishes a reachable host from an outright connection failure.
// Never read telemetry with this mode.
async fn connection_error() -> String {
    if HUB.is_empty() {
        return t("connection").into();
    }
    let probe = Request::get(&format!("{HUB}/health/live"))
        .mode(RequestMode::NoCors)
        .credentials(RequestCredentials::Omit)
        .cache(RequestCache::NoStore)
        .send()
        .await;
    if probe.is_ok() {
        let origin = window().location().origin().unwrap_or_default();
        msg!("cors", origin)
    } else {
        msg!("network", HUB)
    }
}

async fn send(path: &str) -> Result<gloo_net::http::Response, Failure> {
    let url = format!("{HUB}/api/v1{path}");
    let Ok(response) = Request::get(&url).cache(RequestCache::NoStore).send().await else {
        return Err(Failure::Connection(connection_error().await));
    };
    accept(response).await
}

async fn accept(response: gloo_net::http::Response) -> Result<gloo_net::http::Response, Failure> {
    match response.status() {
        200 | 201 | 202 | 204 => Ok(response),
        502..=504 if HUB.is_empty() => Err(Failure::Connection(t("proxy").into())),
        408 => Err(Failure::Message(t("slow").into())),
        status => {
            // Hub explains its own errors. A missing route has no such body.
            let body = response.json::<serde_json::Value>().await.ok();
            let error = body.as_ref().map(|b| &b["error"]);
            let message = error.and_then(|e| e["message"].as_str());
            Err(match (status, message) {
                (404, None) => Failure::NoRoute,
                (_, Some(message)) => {
                    let error = error.unwrap_or(&serde_json::Value::Null);
                    let text = refusal(
                        error["code"].as_str().unwrap_or_default(),
                        error["details"]["reason"].as_str(),
                    )
                    .unwrap_or_else(|| hub_error(message));
                    Failure::Message(format!("{}: {text}", t("hub")))
                }
                _ => Failure::Message(msg!("http", status)),
            })
        }
    }
}

/// Changes something under `/nodes`: an annotation or a light setting.
pub async fn write(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<(), String> {
    write_path(method, &format!("/nodes{path}"), body).await
}

pub async fn write_path(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<(), String> {
    write_once(method, path, body, None).await.map_err(|e| e.0)
}

/// The only requests here that are not reads. With a key the Hub acts at most
/// once, however often the same request is sent. The error says whether the
/// outcome is known: without an answer the same key must be used again.
pub async fn write_once(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
    key: Option<&str>,
) -> Result<(), (String, bool)> {
    use futures::future::{Either, select};
    let url = format!("{HUB}/api/v1{path}");
    let request = async {
        let mut request = gloo_net::http::RequestBuilder::new(&url).method(method);
        if let Some(key) = key {
            request = request.header("Idempotency-Key", key);
        }
        let request = match &body {
            Some(body) => request.json(body),
            None => request.build(),
        }
        .map_err(|_| (t("send").to_owned(), true))?;
        let Ok(response) = request.send().await else {
            return Err((connection_error().await, false));
        };
        accept(response).await.map(drop).map_err(|e| {
            let known = !matches!(e, Failure::Connection(_));
            (e.text(), known)
        })
    };
    match select(Box::pin(request), TimeoutFuture::new(8000)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err((t("unsure").into(), false)),
    }
}

/// A JSON change whose answer the page needs, such as a new id.
pub async fn send_json(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<serde_json::Value, String> {
    let url = format!("{HUB}/api/v1{path}");
    let request = gloo_net::http::RequestBuilder::new(&url).method(method);
    let request = match body {
        Some(body) => request.json(&body),
        None => request.build(),
    }
    .map_err(|_| t("send").to_owned())?;
    let Ok(response) = request.send().await else {
        return Err(connection_error().await);
    };
    let response = accept(response).await.map_err(Failure::text)?;
    if response.status() == 204 {
        return Ok(serde_json::Value::Null);
    }
    response.json().await.map_err(|_| t("malformed").to_owned())
}

/// Sends a picture as it is. The Hub checks it and removes its metadata.
pub async fn upload(
    method: Method,
    path: &str,
    file: web_sys::File,
) -> Result<serde_json::Value, String> {
    if file.size() > 15.0 * 1024.0 * 1024.0 {
        return Err(t("o_too_large").into());
    }
    let url = format!("{HUB}/api/v1{path}");
    let kind = file.type_();
    let request = gloo_net::http::RequestBuilder::new(&url)
        .method(method)
        .header(
            "Content-Type",
            if kind.is_empty() {
                "application/octet-stream"
            } else {
                &kind
            },
        )
        .body(wasm_bindgen::JsValue::from(file))
        .map_err(|_| t("send").to_owned())?;
    let Ok(response) = request.send().await else {
        return Err(connection_error().await);
    };
    let response = accept(response).await.map_err(Failure::text)?;
    response.json().await.map_err(|_| t("malformed").to_owned())
}

/// Empty where the browser offers none. Hub then chooses the id.
pub fn random_id() -> String {
    window()
        .crypto()
        .map(|c| c.random_uuid())
        .unwrap_or_default()
}

/// Reads a path under `/nodes`.
pub async fn get<T: DeserializeOwned>(path: &str, limit_ms: u32) -> Result<T, Failure> {
    get_path(&format!("/nodes{path}"), limit_ms).await
}

pub async fn get_path<T: DeserializeOwned>(path: &str, limit_ms: u32) -> Result<T, Failure> {
    use futures::future::{Either, select};
    let request = async {
        send(path)
            .await?
            .json()
            .await
            .map_err(|_| Failure::Message(t("malformed").into()))
    };
    match select(Box::pin(request), TimeoutFuture::new(limit_ms)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Failure::Connection(t("timeout").into())),
    }
}

/// Fetches a file before saving it, so an error appears in the page instead of
/// replacing it. This also works for the cross-origin desktop build.
pub async fn download(path: &str, name: &str) -> Result<(), String> {
    let response = send(&format!("/nodes{path}"))
        .await
        .map_err(Failure::text)?;
    let failed = |_: JsValue| t("download").to_owned();
    let promise = web_sys::Response::from(response).blob().map_err(failed)?;
    let blob: web_sys::Blob = wasm_bindgen_futures::JsFuture::from(promise)
        .await
        .map_err(failed)?
        .unchecked_into();
    let url = web_sys::Url::create_object_url_with_blob(&blob).map_err(failed)?;
    let link: web_sys::HtmlAnchorElement = document()
        .create_element("a")
        .map_err(failed)?
        .unchecked_into();
    link.set_href(&url);
    link.set_download(name);
    link.click();
    // Revoking at once can cancel the save in some browsers.
    leptos::task::spawn_local(async move {
        TimeoutFuture::new(60_000).await;
        let _ = web_sys::Url::revoke_object_url(&url);
    });
    Ok(())
}

pub fn now() -> i64 {
    js_sys::Date::now() as i64
}

/// Settings live in this browser only. Blocked storage means defaults.
pub fn setting(key: &str) -> Option<String> {
    window()
        .local_storage()
        .ok()??
        .get_item(&format!("rhizo-ui-{key}"))
        .ok()?
}

pub fn save_setting(key: &str, value: &str) {
    if let Ok(Some(storage)) = window().local_storage() {
        let _ = storage.set_item(&format!("rhizo-ui-{key}"), value);
    }
}

pub const THEMES: [(&str, &str); 3] = [("system", "system"), ("light", "light"), ("dark", "dark")];

pub fn saved_theme() -> String {
    setting("theme")
        .filter(|t| THEMES.iter().any(|(id, _)| id == t))
        .unwrap_or_else(|| "system".into())
}

/// The style sheet follows the OS unless this attribute names a theme.
pub fn apply_theme(theme: &str) {
    if let Some(root) = document().document_element() {
        let _ = if theme == "system" {
            root.remove_attribute("data-theme")
        } else {
            root.set_attribute("data-theme", theme)
        };
    }
}

#[derive(Clone, Copy, PartialEq)]
pub struct Zone {
    pub utc: bool,
    pub show_offset: bool,
}

impl Zone {
    /// Milliseconds east of UTC at an instant, including daylight saving.
    pub fn offset(self, ms: i64) -> i64 {
        if self.utc { 0 } else { Self::local_offset(ms) }
    }
    pub fn local_offset(ms: i64) -> i64 {
        let date = js_sys::Date::new(&JsValue::from_f64(ms as f64));
        -(date.get_timezone_offset() * 60_000.) as i64
    }
    pub fn format(self, ms: i64, format: &str) -> String {
        formatted(ms + self.offset(ms), format)
    }
    /// Date and time in the selected zone, with an optional UTC offset.
    pub fn full(self, ms: i64) -> String {
        // The year, unless it is this one.
        let year = self.format(ms, "%Y") != self.format(now(), "%Y");
        let format = if year {
            "%b %-d %Y, %H:%M:%S"
        } else {
            "%b %-d, %H:%M:%S"
        };
        let mut stamp = self.format(ms, format);
        if self.show_offset {
            stamp.push(' ');
            stamp.push_str(&zone_label(self.offset(ms)));
        }
        stamp
    }
}
