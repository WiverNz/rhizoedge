use crate::model::*;
use futures::future::{Either, select};
use gloo_net::http::Request;
use gloo_timers::future::TimeoutFuture;
use leptos::{prelude::*, task::spawn_local};
use serde::{Deserialize, de::DeserializeOwned};
use std::collections::BTreeSet;

const EDGE: &str = match option_env!("RHIZO_UI_EDGE") {
    Some(url) => url,
    None => "http://127.0.0.1:18080",
};

#[derive(Deserialize)]
struct Registry {
    devices: Vec<Device>,
}
#[derive(Deserialize)]
struct Latest {
    measurements: Vec<Sample>,
}

// Fetch hides CORS details. An opaque, credential-free liveness GET
// distinguishes a reachable host from an outright connection failure.
// Never read telemetry with this mode.
async fn connection_error() -> String {
    if EDGE.is_empty() {
        return "Cannot connect to the telemetry service.".into();
    }
    use leptos::web_sys::{RequestCache, RequestCredentials, RequestMode};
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

async fn get<T: DeserializeOwned>(path: &str) -> Result<T, String> {
    let request = async {
        let Ok(response) = Request::get(&format!("{EDGE}/api/v1/devices{path}"))
            .send()
            .await
        else {
            return Err(connection_error().await);
        };
        if EDGE.is_empty() && matches!(response.status(), 502..=504) {
            return Err("Edge unavailable. Check the Edge container and its network.".into());
        }
        if !response.ok() {
            return Err(format!("Edge returned HTTP {}", response.status()));
        }
        response
            .json()
            .await
            .map_err(|_| "Malformed Edge response".into())
    };
    match select(Box::pin(request), TimeoutFuture::new(4000)).await {
        Either::Left((result, _)) => result,
        Either::Right(_) => Err("Edge request timed out".into()),
    }
}

struct Snapshot {
    device: Device,
    latest: Vec<Sample>,
    history: Result<History, String>,
    minutes: i64,
}

async fn load(
    selected: RwSignal<String>,
    ids: RwSignal<Vec<String>>,
    minutes: i64,
) -> Result<Snapshot, String> {
    let mut devices = get::<Registry>("").await?.devices;
    // Prefer a reporting node over historical simulator entries at first load.
    devices.sort_by_key(|d| d.stale || d.status != "online");
    let names: Vec<_> = devices.iter().map(|d| d.device_id.clone()).collect();
    if ids.get_untracked() != names {
        ids.set(names)
    }
    let wanted = selected.get_untracked();
    let device = devices
        .into_iter()
        .find(|d| wanted.is_empty() || d.device_id == wanted)
        .ok_or("Waiting for device registration")?;
    let id = &device.device_id;
    if id.is_empty()
        || !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
    {
        return Err("Invalid device identifier".into());
    }
    if wanted.is_empty() {
        selected.set(id.clone())
    }
    let path = format!("/{id}/measurements");
    let latest_path = format!("{path}/latest");
    let history_path = format!("{path}/history?minutes={minutes}");
    let (latest, history) =
        futures::join!(get::<Latest>(&latest_path), get::<History>(&history_path));
    let latest = latest?.measurements;
    let history = history.and_then(|h| {
        if millis(&h.as_of).is_none()
            || !(1..=86400).contains(&h.interval_seconds)
            || h.stale_after_seconds <= 0
        {
            Err("Invalid history metadata".into())
        } else {
            Ok(h)
        }
    });
    Ok(Snapshot {
        device,
        latest,
        history,
        minutes,
    })
}

#[component]
pub fn Dashboard() -> impl IntoView {
    let selected = RwSignal::new(String::new());
    let ids = RwSignal::new(Vec::<String>::new());
    let minutes = RwSignal::new(60);
    let refresh = RwSignal::new(0u64);
    let data = RwSignal::new(None);
    let request = move || {
        data.set(None);
        refresh.update(|n| *n += 1);
    };
    Effect::new(move |_| {
        let generation = refresh.get();
        spawn_local(async move {
            let result = load(selected, ids, minutes.get_untracked()).await;
            if generation == refresh.get_untracked() {
                data.set(Some(result))
            }
        });
    });
    spawn_local(async move {
        loop {
            TimeoutFuture::new(10000).await;
            refresh.update(|n| *n += 1);
        }
    });
    view! {
        <main>
        <header><b><img src="icon.png" width="32" height="32" alt=""/>"Rhizo Edge"</b><span>"Read only · Refreshes every 10 s"</span></header>
        <h1>"Soil telemetry"</h1>
        <nav>
        <label>"Device "
        <select on:change=move|ev|{selected.set(event_target_value(&ev));request()}>
        {move||ids.get().into_iter().map(|id|view!{<option selected=selected.get()==id>{id.clone()}</option>}).collect_view()}
        </select></label>
        <div>{[(15,"15 min"),(60,"1 hour"),(360,"6 hours"),(1440,"24 hours")].into_iter().map(|(n,label)|view!{
            <button aria-pressed=move|| (minutes.get()==n).to_string() on:click=move |_|{minutes.set(n);request()}>{label}</button>
        }).collect_view()}</div>
        </nav>
        {move||data.with(|state|match state{
            None=>view!{<p>"Loading telemetry…"</p>}.into_any(),
            Some(Err(message))=>view!{<p class="warn" role="status">{message.clone()}" · Retrying automatically"</p>}.into_any(),
            Some(Ok(s))=>overview(s).into_any()
        })}
        <footer>{if EDGE.is_empty() {"Local Edge"} else {EDGE}}" · Edge receipt times in UTC · Charts omit faults, suspect samples and replay."</footer>
        </main>
    }
}

fn overview(s: &Snapshot) -> impl IntoView + use<> {
    let d = &s.device;
    let status = format!(
        "{} · {}{} · Firmware {}",
        d.status,
        d.connectivity,
        if d.stale { " · Stale device" } else { "" },
        d.firmware_version.as_deref().unwrap_or("unknown")
    );
    let notice = match &s.history {
        Err(e) => format!("History unavailable · {e}"),
        Ok(h) if h.truncated => "Partial history · newest 5,000 samples".into(),
        _ => String::new(),
    };
    let mut cards = Vec::new();
    for (kind, title, unit, color) in [
        ("soil_moisture", "Moisture", "%", "#087561"),
        ("soil_temperature", "Temperature", "°C", "#b95020"),
        ("soil_ec", "Conductivity (EC)", "µS/cm", "#375cab"),
    ] {
        let mut streams = BTreeSet::new();
        for sensor in &d.sensors {
            if sensor.kinds.iter().any(|k| k == kind) {
                streams.insert((sensor.point.as_str(), sensor.sensor_id.as_str()));
            }
        }
        for r in &s.latest {
            if r.kind == kind {
                streams.insert((&r.point, r.sensor_id.as_deref().unwrap_or("")));
            }
        }
        if streams.is_empty() {
            streams.insert(("", ""));
        }
        for (point, id) in streams {
            let sensor = d
                .sensors
                .iter()
                .find(|v| v.sensor_id == id && v.point == point);
            let matches = |r: &&Sample| {
                r.kind == kind && r.point == point && r.sensor_id.as_deref().unwrap_or("") == id
            };
            let sample = s.latest.iter().find(matches);
            let history = s.history.as_ref().ok();
            let rows: Vec<_> = history
                .into_iter()
                .flat_map(|h| h.measurements.iter())
                .filter(matches)
                .collect();
            let label = source(d.firmware_version.as_deref(), point, id, sensor);
            // The fake and real adapters can reuse a moisture stream. A real
            // register read, even a failed one, always emits all three channels.
            let label = if label.starts_with("SEN0601")
                && sample.is_some_and(|r| {
                    !SOIL.iter().all(|k| {
                        s.latest.iter().any(|other| {
                            other.kind == *k
                                && other.sensor_id == r.sensor_id
                                && other.point == point
                                && other.received_at == r.received_at
                        })
                    })
                }) {
                "Source unknown"
            } else {
                label
            };
            let stream = if point.is_empty() {
                "No sensor".into()
            } else {
                format!("{label} · {id} / {point}")
            };
            let health = sensor.map_or("Health unknown".into(), |v| {
                let state = if !v.present {
                    "Not present"
                } else if !v.healthy {
                    "Sensor fault"
                } else {
                    "Healthy"
                };
                if kind != "soil_moisture" && label.starts_with("SEN0601") {
                    return format!("{state} · {} errors", v.errors);
                }
                let calibration = match v.calibrated {
                    Some(true) => "calibrated",
                    Some(false) => "uncalibrated",
                    None => "calibration unknown",
                };
                format!("{state} · {} errors · {calibration}", v.errors)
            });
            let mut quality = String::from("No reading");
            let mut time = String::new();
            let mut value = None;
            let mut warn = true;
            if let Some(r) = sample {
                let age = r.age_seconds.filter(|a| a.is_finite() && *a >= 0.);
                let stale =
                    age.is_none_or(|a| a >= history.map_or(900, |h| h.stale_after_seconds) as f64);
                let stored = rows.last().filter(|v| v.received_at == r.received_at);
                let replay = stored.is_some_and(|v| v.origin.as_deref() != Some("live"));
                value = r.valid().filter(|_| age.is_some());
                quality = match (value, &*r.quality) {
                    (_, "fault") => "Sensor fault".into(),
                    (None, _) => "Missing or invalid".into(),
                    (_, "uncalibrated") => "Raw · uncalibrated".into(),
                    _ => r.quality.clone(),
                };
                if let Some(reference) = stored.and_then(|v| v.calibration_ref.as_ref()) {
                    quality.push_str(&format!(" · {reference}"))
                }
                if replay {
                    quality.push_str(" · Replay")
                }
                if stale {
                    quality.push_str(" · Stale")
                }
                warn = stale
                    || replay
                    || value.is_none()
                    || r.quality == "suspect"
                    || sensor.is_some_and(|v| !v.healthy || !v.present);
                if let (Some(age), Some(t)) = (age, millis(&r.received_at)) {
                    time = format!("{} UTC · {}", stamp(t, "%b %d %H:%M:%S"), age_label(age));
                }
            }
            let display = value.map_or("N/A".into(), |v| {
                if kind == "soil_ec" {
                    format!("{v:.0} {unit}")
                } else {
                    format!("{v:.1} {unit}")
                }
            });
            let plot = history.map(|h| graph(&rows, h, s.minutes));
            cards.push(view! {
                <article style=format!("--accent:{color}")>
                    <section>
                        <h2>{title}</h2><strong>{display}</strong>
                        <div class:warn=warn>{quality}</div>
                        <div>{time}</div><div>{stream}</div><div>{health}</div>
                    </section>
                    {plot}
                </article>
            });
        }
    }
    view! {
        <p class:warn=d.stale || d.status!="online">{status}</p>
        <div class="warn">{notice}</div>
        {cards}
    }
}

fn stamp(ms: i64, format: &str) -> String {
    chrono::DateTime::from_timestamp_millis(ms)
        .map(|t| t.format(format).to_string())
        .unwrap_or_default()
}

fn age_label(seconds: f64) -> String {
    let n = seconds as u64;
    match n {
        0..60 => format!("{n} s ago"),
        60..3600 => format!("{} min ago", n / 60),
        _ => format!("{} h {} min ago", n / 3600, n / 60 % 60),
    }
}

fn graph(rows: &[&Sample], history: &History, minutes: i64) -> impl IntoView + use<> {
    let end = millis(&history.as_of).unwrap_or_default();
    let start = end - minutes * 60000;
    let Some((path, low, high)) = chart(rows, start, end, history.interval_seconds) else {
        return view! {<aside>"No valid history in this range"</aside>}.into_any();
    };
    view!{
        <figure>
            <div class="axis"><span>{format!("Low {low:.2}")}</span><span>{format!("High {high:.2}")}</span></div>
            <svg viewBox="0 0 600 100" preserveAspectRatio="none" role="img" aria-label="Measurement history">
                <path d=path fill="none" stroke="currentColor" stroke-width="3" vector-effect="non-scaling-stroke" stroke-linecap="round"/>
            </svg>
            <div class="axis">{[start,(start+end)/2,end].map(|t|view!{<span>{stamp(t,"%H:%M")}</span>})}</div>
        </figure>
    }.into_any()
}
