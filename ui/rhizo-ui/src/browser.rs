//! REST reads and the few browser services the dashboard needs.
use crate::plot::{formatted, zone_label};
pub use gloo_net::http::Method;
use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use leptos::prelude::*;
use serde::de::DeserializeOwned;
use wasm_bindgen::{JsCast, JsValue};
use web_sys::{RequestCache, RequestCredentials, RequestMode};

pub const EDGE: &str = match option_env!("RHIZO_UI_EDGE") {
    Some(url) => url,
    None => "http://127.0.0.1:18080",
};

#[derive(Clone, PartialEq)]
pub enum Failure {
    /// No response could be read.
    Connection(String),
    /// The route does not exist, as on an older Edge.
    NoRoute,
    Message(String),
}

impl Failure {
    pub fn text(self) -> String {
        match self {
            Self::Connection(text) | Self::Message(text) => text,
            Self::NoRoute => "This Edge version lacks the requested data.".into(),
        }
    }
}

// Fetch hides CORS details. An opaque, credential-free liveness GET
// distinguishes a reachable host from an outright connection failure.
// Never read telemetry with this mode.
async fn connection_error() -> String {
    if EDGE.is_empty() {
        return "Cannot connect to the telemetry service.".into();
    }
    let probe = Request::get(&format!("{EDGE}/health/live"))
        .mode(RequestMode::NoCors)
        .credentials(RequestCredentials::Omit)
        .cache(RequestCache::NoStore)
        .send()
        .await;
    if probe.is_ok() {
        let origin = window().location().origin().unwrap_or_default();
        format!("Edge host reachable, but API access failed. Check CORS for {origin}.")
    } else {
        format!("Cannot connect to {EDGE}. Check Edge and the network connection.")
    }
}

async fn send(path: &str) -> Result<gloo_net::http::Response, Failure> {
    let url = format!("{EDGE}/api/v1{path}");
    let Ok(response) = Request::get(&url).cache(RequestCache::NoStore).send().await else {
        return Err(Failure::Connection(connection_error().await));
    };
    accept(response).await
}

async fn accept(response: gloo_net::http::Response) -> Result<gloo_net::http::Response, Failure> {
    match response.status() {
        200 | 201 | 204 => Ok(response),
        502..=504 if EDGE.is_empty() => Err(Failure::Connection(
            "Edge unavailable. Check the Edge container and its network.".into(),
        )),
        408 => Err(Failure::Message("Edge took too long to answer".into())),
        status => {
            // Edge explains its own errors. A missing route has no such body.
            let body = response.json::<serde_json::Value>().await.ok();
            let message = body.as_ref().and_then(|b| b["error"]["message"].as_str());
            Err(match (status, message) {
                (404, None) => Failure::NoRoute,
                (_, Some(message)) => Failure::Message(format!("Edge: {message}")),
                _ => Failure::Message(format!("Edge returned HTTP {status}")),
            })
        }
    }
}

/// Changes an annotation. The only requests here that are not reads, and only
/// for paths under `annotations`.
pub async fn write(
    method: Method,
    path: &str,
    body: Option<serde_json::Value>,
) -> Result<(), String> {
    use futures::future::{Either, select};
    let url = format!("{EDGE}/api/v1/devices{path}");
    let request = async {
        let request = gloo_net::http::RequestBuilder::new(&url).method(method);
        let request = match &body {
            Some(body) => request.json(body),
            None => request.build(),
        }
        .map_err(|_| "The event could not be sent".to_owned())?;
        let Ok(response) = request.send().await else {
            return Err(connection_error().await);
        };
        accept(response).await.map(drop).map_err(Failure::text)
    };
    match select(Box::pin(request), TimeoutFuture::new(8000)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err("Edge did not answer. The event may have been saved.".into()),
    }
}

/// Empty where the browser offers none. Edge then chooses the id.
pub fn random_id() -> String {
    window()
        .crypto()
        .map(|c| c.random_uuid())
        .unwrap_or_default()
}

/// Reads a path under `/devices`.
pub async fn get<T: DeserializeOwned>(path: &str, limit_ms: u32) -> Result<T, Failure> {
    get_path(&format!("/devices{path}"), limit_ms).await
}

pub async fn get_path<T: DeserializeOwned>(path: &str, limit_ms: u32) -> Result<T, Failure> {
    use futures::future::{Either, select};
    let request = async {
        send(path)
            .await?
            .json()
            .await
            .map_err(|_| Failure::Message("Malformed Edge response".into()))
    };
    match select(Box::pin(request), TimeoutFuture::new(limit_ms)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err(Failure::Connection("Edge request timed out".into())),
    }
}

/// Fetches a file before saving it, so an error appears in the page instead of
/// replacing it. This also works for the cross-origin desktop build.
pub async fn download(path: &str, name: &str) -> Result<(), String> {
    let response = send(&format!("/devices{path}"))
        .await
        .map_err(Failure::text)?;
    let failed = |_: JsValue| "The download was interrupted".to_owned();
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

pub const THEMES: [(&str, &str); 3] = [("system", "System"), ("light", "Light"), ("dark", "Dark")];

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
pub enum Zone {
    Local,
    Utc,
}

impl Zone {
    /// Milliseconds east of UTC at an instant, including daylight saving.
    pub fn offset(self, ms: i64) -> i64 {
        match self {
            Self::Utc => 0,
            Self::Local => {
                let date = js_sys::Date::new(&JsValue::from_f64(ms as f64));
                -(date.get_timezone_offset() * 60_000.) as i64
            }
        }
    }
    pub fn format(self, ms: i64, format: &str) -> String {
        formatted(ms + self.offset(ms), format)
    }
    /// Date, time and zone, for a value that stands alone.
    pub fn full(self, ms: i64) -> String {
        // The year, unless it is this one.
        let year = self.format(ms, "%Y") != self.format(now(), "%Y");
        let format = if year {
            "%b %-d %Y, %H:%M:%S"
        } else {
            "%b %-d, %H:%M:%S"
        };
        format!(
            "{} {}",
            self.format(ms, format),
            zone_label(self.offset(ms))
        )
    }
}
