use crate::browser::*;
use crate::chart::Chart;
use crate::events::{EventBar, EventForm, EventList, Form};
use crate::model::*;
use crate::plot::*;
use crate::timeline::{EventType, Item, Registry as EventTypes, Timeline, merge};
use gloo_timers::future::TimeoutFuture;
use leptos::{prelude::*, task::spawn_local};
use serde::Deserialize;
use std::collections::BTreeSet;

/// Seconds between refreshes a viewer can choose. The choice is stored in this
/// browser and changes neither the device nor Edge.
const REFRESH: [i64; 4] = [5, 10, 30, 60];
const REFRESH_DEFAULT: i64 = 10;
const MINUTE: i64 = 60_000;
const MIN_WINDOW: i64 = MINUTE;
/// The longest range Edge serves.
const MAX_WINDOW: i64 = 3600 * 1440 * MINUTE;
/// How often to look for the series route again on an older Edge.
const LEGACY_RETRY: i64 = 5 * MINUTE;
const PRESETS: [(i64, &str, &str); 9] = [
    (15, "15m", "15 minutes"),
    (60, "1h", "1 hour"),
    (360, "6h", "6 hours"),
    (720, "12h", "12 hours"),
    (1440, "24h", "24 hours"),
    (4320, "3d", "3 days"),
    (10_080, "7d", "7 days"),
    (43_200, "30d", "30 days"),
    (525_600, "1y", "1 year"),
];

#[derive(Deserialize)]
struct Registry {
    devices: Vec<Device>,
}
#[derive(Deserialize)]
struct Latest {
    measurements: Vec<Sample>,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Window {
    /// The last so many minutes, moving with time.
    Live(i64),
    Fixed(i64, i64),
}

impl Window {
    fn query(self) -> String {
        match self {
            Self::Live(minutes) => format!("minutes={minutes}"),
            Self::Fixed(a, b) => format!("start={}&end={}", rfc3339(a), rfc3339(b)),
        }
    }
}

/// Signals shared by the page. All are owned by `Dashboard`.
#[derive(Clone, Copy)]
pub struct Ctx {
    pub series: RwSignal<Option<Series>>,
    pub range: Memo<Option<(i64, i64)>>,
    pub ticks: Memo<Vec<(f64, String)>>,
    /// Every event in the window, in time order, and those not filtered out.
    pub items: Memo<Vec<Item>>,
    pub shown: Memo<Vec<Item>>,
    /// Categories switched off, and `dismissed`.
    pub hidden: RwSignal<BTreeSet<String>>,
    pub timeline: RwSignal<Option<Timeline>>,
    pub timeline_error: RwSignal<Option<String>>,
    /// What Edge lets a person record. Read once, it changes only with Edge.
    pub types: RwSignal<Vec<EventType>>,
    /// The event picked on a chart, for the list to show.
    pub picked: RwSignal<Option<String>>,
    /// The clicked chart and time.
    pub pin: RwSignal<Option<(usize, i64)>>,
    pub form: RwSignal<Option<Form>>,
    pub plot_width: RwSignal<f64>,
    pub zone: RwSignal<Zone>,
    pub cursor: RwSignal<Option<i64>>,
    pub selection: RwSignal<Option<(i64, i64)>>,
    /// Read by assistive technology after keyboard movement.
    pub announce: RwSignal<String>,
    devices: RwSignal<Vec<Device>>,
    selected: RwSignal<String>,
    latest: RwSignal<Vec<Sample>>,
    /// Browser time of the last registry response. Ages count on from here, so
    /// a wrong browser clock does not matter.
    fetched: RwSignal<i64>,
    window: RwSignal<Window>,
    /// The window before the first zoom.
    unzoomed: RwSignal<Option<Window>>,
    /// The last preset, for returning to live data.
    preset: RwSignal<i64>,
    error: RwSignal<Option<String>>,
    series_error: RwSignal<Option<String>>,
    loading: RwSignal<bool>,
    now: RwSignal<i64>,
    generation: StoredValue<u64>,
    busy: StoredValue<bool>,
    series_due: StoredValue<i64>,
    /// Seconds between refreshes.
    refresh: RwSignal<i64>,
    legacy_until: RwSignal<i64>,
}

impl Ctx {
    fn show(self, window: Window) {
        self.window.set(window);
        self.cursor.set(None);
        self.pin.set(None);
        self.selection.set(None);
        self.request();
    }

    fn choose(self, window: Window) {
        self.unzoomed.set(None);
        if let Window::Live(minutes) = window {
            self.preset.set(minutes);
        }
        self.show(window);
    }

    pub fn zoom(self, a: i64, b: i64) {
        let (mut a, mut b) = (a.min(b), a.max(b));
        if b - a < MIN_WINDOW {
            a = (a + b - MIN_WINDOW) / 2;
            b = a + MIN_WINDOW;
        }
        if self.unzoomed.get_untracked().is_none() {
            self.unzoomed.set(Some(self.window.get_untracked()));
        }
        self.show(Window::Fixed(a, b));
    }

    /// Zooms around the cursor, or the middle of the range.
    pub fn scale(self, factor: f64) {
        let Some((start, end)) = self.range.get_untracked() else {
            return;
        };
        let t = self.cursor.get_untracked().unwrap_or((start + end) / 2);
        let length = (((end - start) as f64 * factor) as i64).clamp(MIN_WINDOW, MAX_WINDOW);
        let share = (t - start) as f64 / (end - start) as f64;
        // There is nothing to show after the present.
        let latest = self
            .series
            .with_untracked(|s| s.as_ref().and_then(|s| millis(&s.as_of)))
            .unwrap_or(end)
            .max(end);
        let a = (t - (share * length as f64) as i64).min(latest - length);
        self.zoom(a, a + length);
        self.cursor.set(Some(t));
    }

    pub fn reset_zoom(self) {
        if let Some(window) = self.unzoomed.get_untracked() {
            self.unzoomed.set(None);
            self.show(window);
        }
    }

    pub fn move_cursor(self, t: i64) {
        self.cursor.set(Some(t));
        self.selection.update(|s| {
            if let Some(s) = s {
                s.1 = t;
            }
        });
    }

    fn select(self, id: String) {
        self.selected.set(id);
        // Another device's values must never appear under this name.
        self.latest.set(Vec::new());
        self.series.set(None);
        self.series_error.set(None);
        self.timeline.set(None);
        self.timeline_error.set(None);
        self.picked.set(None);
        self.pin.set(None);
        self.cursor.set(None);
        self.request();
    }

    /// Loads at once and discards any answer still on its way.
    fn request(self) {
        self.generation.update_value(|n| *n += 1);
        self.series_due.set_value(0);
        self.loading.set(true);
        self.load();
    }

    fn load(self) {
        self.busy.set_value(true);
        let generation = self.generation.get_value();
        spawn_local(async move {
            let result = self.fetch(generation).await;
            if generation != self.generation.get_value() {
                return;
            }
            self.error.set(result.err());
            self.loading.set(false);
            self.busy.set_value(false);
        });
    }

    /// Edge may be slow or gone. Whatever is on screen stays until new data
    /// arrives, and its age keeps counting.
    async fn fetch(self, generation: u64) -> Result<(), String> {
        let current = move || generation == self.generation.get_value();
        let mut devices = get::<Registry>("", 4000)
            .await
            .map_err(Failure::text)?
            .devices;
        if !current() {
            return Ok(());
        }
        devices.sort_by(|a, b| a.device_id.cmp(&b.device_id));
        if self.selected.with_untracked(String::is_empty)
            // Prefer a reporting node over historical simulator entries.
            && let Some(first) = devices.iter().min_by_key(|d| d.stale || d.status != "online")
        {
            self.selected.set(first.device_id.clone());
        }
        let id = self.selected.get_untracked();
        let known = devices.iter().any(|d| d.device_id == id);
        self.devices.set(devices);
        self.fetched.set(now());
        if !known {
            return Err("Waiting for device registration".into());
        }
        if !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err("Invalid device identifier".into());
        }
        let latest = async {
            let path = format!("/{id}/measurements/latest");
            let latest = get::<Latest>(&path, 4000).await.map_err(Failure::text)?;
            if current() {
                self.latest.set(latest.measurements);
                self.fetched.set(now());
            }
            Ok(())
        };
        let series = async {
            if now() < self.series_due.get_value() {
                return;
            }
            let window = self.window.get_untracked();
            let result = self.fetch_series(&id, window).await;
            if !current() {
                return;
            }
            match result {
                Ok(series) => {
                    // A long range changes slowly. Refresh it by half buckets.
                    let wait = (series.bucket_seconds * 500)
                        .clamp(self.refresh.get_untracked() * 1000, 5 * MINUTE);
                    let finished = matches!(window, Window::Fixed(_, end)
                        if millis(&series.as_of).is_some_and(|t| t > end + MINUTE));
                    let due = if finished {
                        i64::MAX
                    } else {
                        now() + wait - 1000
                    };
                    self.series_due.set_value(due);
                    self.series_error.set(None);
                    self.series.set(Some(series));
                }
                Err(message) => self.series_error.set(Some(message)),
            }
        };
        futures::join!(latest, series, self.load_timeline(&id)).0
    }

    async fn fetch_series(self, id: &str, window: Window) -> Result<Series, String> {
        if now() >= self.legacy_until.get_untracked() {
            let path = format!("/{id}/measurements/series?{}", window.query());
            match get::<Series>(&path, 12_000).await {
                Ok(series) => {
                    self.legacy_until.set(0);
                    return match series.window() {
                        Some(_) => Ok(series),
                        None => Err("Invalid history metadata".into()),
                    };
                }
                Err(Failure::NoRoute) => self.legacy_until.set(now() + LEGACY_RETRY),
                Err(other) => return Err(other.text()),
            }
        }
        // An older Edge has raw rows for the last 24 hours only.
        let minutes = match window {
            Window::Live(minutes) => minutes,
            Window::Fixed(start, _) => ((now() - start) / MINUTE + 1).max(1),
        };
        if minutes > 1440 {
            return Err(
                "This Edge version serves the last 24 hours only. Update Edge for longer ranges."
                    .into(),
            );
        }
        let path = format!("/{id}/measurements/history?minutes={minutes}");
        let history = get::<History>(&path, 8000).await.map_err(Failure::text)?;
        let (start, end) = match window {
            Window::Fixed(start, end) => (start, end),
            Window::Live(minutes) => {
                let end = millis(&history.as_of).ok_or("Invalid history metadata")?;
                (end - minutes * MINUTE, end)
            }
        };
        Series::from_history(history, start, end).ok_or("Invalid history metadata".into())
    }

    async fn load_timeline(self, id: &str) {
        if self.types.with_untracked(Vec::is_empty)
            && let Ok(registry) = get_path::<EventTypes>("/event-types", 8000).await
        {
            self.types.set(registry.types);
        }
        let window = self.window.get_untracked();
        let result = get::<Timeline>(&format!("/{id}/timeline?{}", window.query()), 8000).await;
        // A newer choice of device or range has its own request.
        if self.window.get_untracked() != window || self.selected.with_untracked(|s| s != id) {
            return;
        }
        match result {
            Ok(timeline) => {
                self.timeline_error.set(None);
                if self
                    .timeline
                    .with_untracked(|t| t.as_ref() != Some(&timeline))
                {
                    self.timeline.set(Some(timeline));
                }
            }
            Err(Failure::NoRoute) => self.timeline.set(None),
            // The registry request already reports a lost connection.
            Err(Failure::Connection(_)) => {}
            Err(other) => self.timeline_error.set(Some(other.text())),
        }
    }

    /// Creates, replaces or, without a body, deletes an annotation.
    pub async fn write(
        self,
        id: Option<String>,
        body: Option<serde_json::Value>,
    ) -> Result<(), String> {
        let device = self.selected.get_untracked();
        let method = match (&id, &body) {
            (None, _) => Method::POST,
            (Some(_), Some(_)) => Method::PUT,
            (Some(_), None) => Method::DELETE,
        };
        let path = match id {
            Some(id) => format!("/{device}/annotations/{id}"),
            None => format!("/{device}/annotations"),
        };
        let result = write(method, &path, body).await;
        self.load_timeline(&device).await;
        result
    }

    /// Only an Edge with a timeline can store events.
    pub fn can_write(self) -> bool {
        self.timeline.with(Option::is_some) && !self.types.with(Vec::is_empty)
    }

    pub fn toggle(self, id: &str) {
        self.hidden.update(|h| {
            if !h.remove(id) {
                h.insert(id.into());
            }
        });
        let list: Vec<_> = self.hidden.get_untracked().into_iter().collect();
        save_setting("hidden-events", &list.join(","));
    }

    /// `None` means now, or the end of a range in the past.
    pub fn open_new(self, t: Option<i64>) {
        if !self.can_write() {
            return;
        }
        let end = self.range.get_untracked().map_or(now(), |r| r.1);
        self.pin.set(None);
        self.form.set(Some(Form {
            item: None,
            t: t.unwrap_or(end).min(now()),
            id: random_id(),
        }));
    }

    pub fn open_edit(self, item: Item) {
        self.form.set(Some(Form {
            t: item.t,
            item: Some(item),
            id: String::new(),
        }));
    }

    pub fn point_at(self, t: i64, id: String) {
        self.picked.set(Some(id));
        self.cursor.set(Some(t));
    }

    /// Soil sensors an event can be about, as (sensor, point).
    pub fn sensors(self) -> Vec<(String, String)> {
        self.devices.with_untracked(|all| {
            let id = self.selected.get_untracked();
            all.iter()
                .filter(|d| d.device_id == id)
                .flat_map(|d| &d.sensors)
                .filter(|s| s.kinds.iter().any(|k| SOIL.contains(&k.as_str())))
                .map(|s| (s.sensor_id.clone(), s.point.clone()))
                .collect()
        })
    }

    /// Badge class and text for where this device's data comes from.
    pub fn source(self) -> Option<(&'static str, &'static str)> {
        let d = self.device()?;
        let labels: BTreeSet<_> = self.latest.with(|latest| {
            keys(&d, latest, &[])
                .iter()
                .filter(|k| !k.absent())
                .map(|k| source_badge(stream_source(&d, latest, k)))
                .collect()
        });
        let mut labels = labels.into_iter();
        match (labels.next(), labels.next()) {
            (Some(one), None) => Some(one),
            (Some(_), Some(_)) => Some(("unknown", "Mixed sources")),
            _ => Some(("unknown", "Unknown source")),
        }
    }

    fn device(self) -> Option<Device> {
        let id = self.selected.get();
        self.devices
            .with(|all| all.iter().find(|d| d.device_id == id).cloned())
    }

    /// Seconds since the last response from Edge.
    fn since_fetch(self) -> f64 {
        (self.now.get() - self.fetched.get()).max(0) as f64 / 1000.
    }
}

/// Roughly the width of a plot, to space markers. The page has no wider column.
fn plot_width() -> f64 {
    let page = window().inner_width().ok().and_then(|w| w.as_f64());
    page.unwrap_or(1280.).min(1280.) - 126.
}

#[component]
pub fn Dashboard() -> impl IntoView {
    let series = RwSignal::new(None::<Series>);
    let zone = RwSignal::new(if setting("zone").as_deref() == Some("utc") {
        Zone::Utc
    } else {
        Zone::Local
    });
    let range = Memo::new(move |_| series.with(|s| s.as_ref().and_then(Series::window)));
    let timeline = RwSignal::new(None::<Timeline>);
    let hidden = RwSignal::new(
        setting("hidden-events")
            .unwrap_or_else(|| "dismissed".into())
            .split(',')
            .filter(|s| !s.is_empty())
            .map(Into::into)
            .collect::<BTreeSet<String>>(),
    );
    let items = Memo::new(move |_| {
        let device: Vec<Event> = series.with(|s| {
            let Some(s) = s else { return Vec::new() };
            let all = &s.events.items;
            all.iter()
                .filter(|e| event_label(&e.kind).is_some() && !e.repeats(all))
                .cloned()
                .collect()
        });
        timeline.with(|t| merge(t.as_ref(), &device))
    });
    let ctx = Ctx {
        series,
        range,
        ticks: Memo::new(move |_| {
            let zone = zone.get();
            range
                .get()
                .map_or(Vec::new(), |r| time_ticks(r, |t| zone.offset(t), 6))
        }),
        items,
        shown: Memo::new(move |_| {
            hidden.with(|h| {
                items.with(|all| {
                    all.iter()
                        .filter(|i| {
                            !h.contains(i.category.as_str())
                                && !(i.dismissed() && h.contains("dismissed"))
                        })
                        .cloned()
                        .collect()
                })
            })
        }),
        hidden,
        timeline,
        timeline_error: RwSignal::new(None),
        types: RwSignal::new(Vec::new()),
        picked: RwSignal::new(None),
        pin: RwSignal::new(None),
        form: RwSignal::new(None),
        plot_width: RwSignal::new(plot_width()),
        zone,
        cursor: RwSignal::new(None),
        selection: RwSignal::new(None),
        announce: RwSignal::new(String::new()),
        devices: RwSignal::new(Vec::new()),
        selected: RwSignal::new(String::new()),
        latest: RwSignal::new(Vec::new()),
        fetched: RwSignal::new(now()),
        window: RwSignal::new(Window::Live(60)),
        unzoomed: RwSignal::new(None),
        preset: RwSignal::new(60),
        error: RwSignal::new(None),
        series_error: RwSignal::new(None),
        loading: RwSignal::new(true),
        now: RwSignal::new(now()),
        generation: StoredValue::new(0),
        busy: StoredValue::new(false),
        series_due: StoredValue::new(0),
        refresh: RwSignal::new(
            setting("refresh")
                .and_then(|s| s.parse().ok())
                .filter(|s| REFRESH.contains(s))
                .unwrap_or(REFRESH_DEFAULT),
        ),
        legacy_until: RwSignal::new(0),
    };
    ctx.request();
    spawn_local(async move {
        let mut polled = now();
        loop {
            TimeoutFuture::new(1000).await;
            ctx.now.set(now());
            let width = plot_width();
            if ctx.plot_width.get_untracked() != width {
                ctx.plot_width.set(width);
            }
            // Let a slow request finish instead of replacing it.
            if now() - polled >= ctx.refresh.get_untracked() * 1000 && !ctx.busy.get_value() {
                polled = now();
                ctx.load();
            }
        }
    });

    let streams = Memo::new(move |_| {
        let Some(device) = ctx.device() else {
            return Vec::new();
        };
        ctx.latest.with(|latest| {
            series.with(|s| keys(&device, latest, s.as_ref().map_or(&[], |s| &s.streams)))
        })
    });
    let charted = move || {
        let mut keys = streams.get();
        keys.retain(|k| !k.absent());
        keys
    };

    view! {
        <main>
            <Header ctx/>
            <Status ctx/>
            {move || ctx.error.get().map(|message| {
                let shown = if ctx.latest.with(Vec::is_empty) { "" } else { " Showing the last data received." };
                view! { <p class="banner" role="status">{message}" · Retrying automatically."{shown}</p> }
            })}
            <section class="cards" aria-label="Latest readings">
                <For each=move || streams.get() key=Clone::clone children=move |key| view! { <Card key ctx/> }/>
            </section>
            <Toolbar ctx/>
            <EventBar ctx/>
            {move || ctx.series_error.get().map(|message| view! {
                <p class="banner" role="status">"History unavailable · "{message}</p>
            })}
            <Coverage ctx/>
            <section class="charts" class:loading=ctx.loading aria-label="History" aria-busy=move || ctx.loading.get().to_string()>
                <For each=charted key=Clone::clone children=move |key| view! { <Chart key ctx/> }/>
            </section>
            <Legend/>
            <EventList ctx/>
            <Storage/>
            {move || ctx.form.get().map(|form| view! { <EventForm form ctx/> })}
            <p class="sr-only" aria-live="polite">{ctx.announce}</p>
            <footer>
                {if EDGE.is_empty() { "Local Edge" } else { EDGE }}
                " · Telemetry is read only. You can add events, nothing here controls a device"
            </footer>
        </main>
    }
}

#[component]
fn Header(ctx: Ctx) -> impl IntoView {
    let theme = RwSignal::new(saved_theme());
    view! {
        <header class="top">
            <b><img src="icon.png" width="32" height="32" alt=""/>"Rhizo Edge"</b>
            <h1>"Soil telemetry"</h1>
            <label>"Time zone "
                <select id="zone" on:change=move |e| {
                    let id = event_target_value(&e);
                    save_setting("zone", &id);
                    ctx.zone.set(if id == "utc" { Zone::Utc } else { Zone::Local });
                }>
                    <option value="local" selected=ctx.zone.get_untracked() == Zone::Local>
                        {format!("Local ({})", zone_label(Zone::Local.offset(now())))}
                    </option>
                    <option value="utc" selected=ctx.zone.get_untracked() == Zone::Utc>"UTC"</option>
                </select>
            </label>
            <label>"Refresh "
                <select id="refresh" title="How often this page asks Edge for data. It does not change how often the device measures."
                    on:change=move |e| {
                        let seconds = event_target_value(&e).parse().unwrap_or(REFRESH_DEFAULT);
                        save_setting("refresh", &seconds.to_string());
                        ctx.refresh.set(seconds);
                    }>
                    {REFRESH.map(|s| view! { <option value=s.to_string() selected=ctx.refresh.get_untracked() == s>{format!("{s} s")}</option> }).collect_view()}
                </select>
            </label>
            <label>"Theme "
                <select id="theme" on:change=move |e| {
                    let id = event_target_value(&e);
                    save_setting("theme", &id);
                    apply_theme(&id);
                    theme.set(id);
                }>
                    {THEMES.map(|(id, name)| view! { <option value=id selected=theme.get_untracked() == id>{name}</option> }).collect_view()}
                </select>
            </label>
        </header>
    }
}

#[component]
fn Status(ctx: Ctx) -> impl IntoView {
    let options = Memo::new(move |_| {
        ctx.devices.with(|all| {
            all.iter()
                .map(|d| {
                    let name = d.name.clone().filter(|n| !n.is_empty());
                    let label =
                        name.map_or(d.device_id.clone(), |n| format!("{n} ({})", d.device_id));
                    (d.device_id.clone(), label)
                })
                .collect::<Vec<_>>()
        })
    });
    let state = Memo::new(move |_| {
        let d = ctx.device()?;
        // A registry answer from a minute ago no longer says what is online.
        let lost = ctx.error.with(Option::is_some) && ctx.since_fetch() > 30.;
        let (tone, text) = match d.status.as_str() {
            _ if lost => ("unknown", "Unknown, Edge not reachable"),
            "online" if d.stale => ("bad", "Online, telemetry stale"),
            "online" => ("good", "Online"),
            "offline" => ("bad", "Offline"),
            _ => ("unknown", "Unknown"),
        };
        Some((
            tone,
            text,
            d.connectivity,
            d.firmware_version,
            d.telemetry_interval_seconds,
        ))
    });
    let source = Memo::new(move |_| ctx.source());
    let contact = move || {
        let d = ctx.device()?;
        let Some(at) = d.last_seen_at.as_deref().and_then(millis) else {
            return Some("never".to_owned());
        };
        let age = d.sample_age_seconds? + ctx.since_fetch();
        Some(format!("{} · {}", age_label(age), ctx.zone.get().full(at)))
    };
    view! {
        <section class="status" aria-label="Device">
            <label>"Device "
                <select id="device" on:change=move |e| ctx.select(event_target_value(&e))
                    prop:value=move || { options.track(); ctx.selected.get() }>
                    {move || options.get().into_iter().map(|(id, label)| {
                        let chosen = ctx.selected.with_untracked(|s| *s == id);
                        view! { <option value=id selected=chosen>{label}</option> }
                    }).collect_view()}
                </select>
            </label>
            {move || state.get().map(|(tone, text, connectivity, firmware, interval)| view! {
                <b class=format!("badge state {tone}")>{text}</b>
                {source.get().map(|(class, text)| view! { <b class=format!("badge source {class}")>{text}</b> })}
                <span class="muted">{connectivity}" · Firmware "{firmware.unwrap_or("unknown".into())}
                    {interval.map(|s| format!(" · Measures every {}", duration_label(s)))}</span>
            })}
            <span class="contact">"Last contact "<b>{move || contact().unwrap_or("unknown".into())}</b></span>
        </section>
    }
}

#[component]
fn Card(key: Key, ctx: Ctx) -> impl IntoView {
    let (title, unit, css, absent) = (key.title(), key.unit(), key.css(), key.absent());
    let key = StoredValue::new(key);
    let sample = Memo::new(move |_| {
        let key = key.get_value();
        ctx.latest.with(|all| {
            all.iter()
                .find(|r| key.matches(&r.kind, &r.point, r.sensor_id.as_deref()))
                .cloned()
        })
    });
    let age = move || {
        sample.with(|r| {
            r.as_ref()?
                .age_seconds
                .filter(|a| a.is_finite() && *a >= 0.)
                .map(|a| a + ctx.since_fetch())
        })
    };
    // Same limits as Edge, plus an early hint after three missed samples.
    let freshness = move || {
        let (late, stale) = ctx.series.with(|s| {
            s.as_ref().map_or((900., 900.), |s| {
                let stale = s.stale_after_seconds as f64;
                ((s.interval_seconds * 3) as f64, stale)
            })
        });
        match age() {
            None => ("unknown", "No reading"),
            Some(a) if a >= stale => ("bad", "Stale"),
            Some(a) if a > late => ("late", "Delayed"),
            Some(_) => ("good", "Fresh"),
        }
    };
    let value = Memo::new(move |_| sample.with(|r| r.as_ref().and_then(Sample::valid)));
    let quality = move || {
        let mut text = sample.with(|r| match r {
            None => "No reading".to_owned(),
            Some(r) => match (r.valid(), r.quality.as_str()) {
                (_, "fault") => "Sensor fault".into(),
                (None, _) => "Missing or invalid".into(),
                (_, "uncalibrated") => "Raw value, not calibrated".into(),
                (_, "ok") => "Quality ok".into(),
                _ => format!("Quality {}", r.quality),
            },
        });
        // The latest row has no origin. The series names it for its newest row.
        let at = sample.with(|r| r.as_ref().and_then(|r| millis(&r.received_at)));
        ctx.series.with(|s| {
            let newest = key.with_value(|k| {
                s.as_ref()?
                    .streams
                    .iter()
                    .find(|s| k.matches(&s.kind, &s.point, s.sensor_id.as_deref()))?
                    .newest
                    .as_ref()
            });
            if let Some(newest) = newest.filter(|n| Some(n.t) == at) {
                if let Some(reference) = &newest.calibration_ref {
                    text.push_str(&format!(" · {reference}"));
                }
                if newest.origin != "live" {
                    text.push_str(" · Replay");
                }
            }
        });
        text
    };
    let uncalibrated =
        move || sample.with(|r| r.as_ref().is_some_and(|r| r.quality == "uncalibrated"));
    let sensor = move || {
        let device = ctx.device()?;
        let key = key.get_value();
        let label = ctx
            .latest
            .with(|latest| stream_source(&device, latest, &key));
        let sensor = device
            .sensors
            .iter()
            .find(|s| s.sensor_id == key.sensor && s.point == key.point);
        let health = sensor.map_or("health unknown".into(), |s| {
            let state = if !s.present {
                "not present"
            } else if !s.healthy {
                "sensor fault"
            } else {
                "healthy"
            };
            match s.errors {
                0 => state.to_owned(),
                1 => format!("{state}, 1 error"),
                n => format!("{state}, {n} errors"),
            }
        });
        let bad = sensor.is_some_and(|s| !s.present || !s.healthy);
        Some(view! {
            <span title=format!("{} / {}", key.sensor, key.point)>{label}</span>
            <span class:alert=bad>{health}</span>
        })
    };
    view! {
        <article class=format!("panel card {css}")>
            <h2>{title}</h2>
            <p class="value" class:dim=move || freshness().0 == "bad">
                {move || value.get().map_or("N/A".into(), |v| format!("{v:.*}", usize::from(css != "ec")))}
                " "<small>{unit}</small>
            </p>
            {if absent {
                view! { <p class="muted">"This device reports no such sensor"</p> }.into_any()
            } else {
                view! {
                    <p class="badges">
                        <b class=move || format!("badge state {}", freshness().0)>{move || freshness().1}</b>
                        <Show when=uncalibrated><b class="badge warn">"Uncalibrated"</b></Show>
                    </p>
                    <p>{move || Some(format!("{} · {}", age_label(age()?),
                        ctx.zone.get().full(sample.with(|r| millis(&r.as_ref()?.received_at))?)))}</p>
                    <p class="muted">{quality}</p>
                    <p class="muted sensor">{sensor}</p>
                }.into_any()
            }}
        </article>
    }
}

#[component]
fn Toolbar(ctx: Ctx) -> impl IntoView {
    let custom = RwSignal::new(false);
    let from = RwSignal::new(String::new());
    let to = RwSignal::new(String::new());
    let problem = RwSignal::new(None::<&'static str>);
    let saving = RwSignal::new(false);
    let save_error = RwSignal::new(None::<String>);
    let legacy = move || ctx.legacy_until.get() > 0;
    let fill = move || {
        let zone = ctx.zone.get_untracked();
        if let Some((a, b)) = ctx.range.get_untracked() {
            from.set(zone.format(a, "%Y-%m-%dT%H:%M"));
            to.set(zone.format(b, "%Y-%m-%dT%H:%M"));
        }
    };
    let apply = move |e: leptos::ev::SubmitEvent| {
        e.prevent_default();
        let zone = ctx.zone.get_untracked();
        let read = |s: RwSignal<String>| {
            parse_wall(&s.get_untracked()).map(|wall| wall_to_utc(wall, |t| zone.offset(t)))
        };
        let result = match (read(from), read(to)) {
            (Some(a), Some(b)) if a >= b => Err("The end must be after the start."),
            (Some(a), _) if a > now() => Err("The start is in the future."),
            (Some(a), Some(b)) if b - a > MAX_WINDOW => Err("Choose at most 3600 days."),
            (Some(a), Some(b)) => Ok(Window::Fixed(a, b)),
            _ => Err("Enter a start and an end."),
        };
        problem.set(result.err());
        if let Ok(window) = result {
            custom.set(false);
            ctx.choose(window);
        }
    };
    let shown = move || {
        let zone = ctx.zone.get();
        ctx.range
            .get()
            .map(|(a, b)| format!("{} to {}", zone.full(a), zone.full(b)))
    };
    // Export what the charts show: every stored sample, or every event.
    let export = move |route: &'static str, prefix: &'static str| {
        let id = ctx.selected.get_untracked();
        let Some((start, end)) = ctx.range.get_untracked() else {
            return;
        };
        let path = format!("/{id}/{route}/export?{}", Window::Fixed(start, end).query());
        let compact = |t| formatted(t, "%Y%m%dT%H%M%SZ");
        let name = format!("rhizo-{prefix}{id}-{}-{}.csv", compact(start), compact(end));
        saving.set(true);
        save_error.set(None);
        spawn_local(async move {
            save_error.set(download(&path, &name).await.err());
            saving.set(false);
        });
    };
    view! {
        <nav class="toolbar" aria-label="Time range">
            <div class="presets" role="group" aria-label="Range">
                {PRESETS.map(|(minutes, label, name)| view! {
                    <button aria-label=name title=name
                        aria-pressed=move || (ctx.window.get() == Window::Live(minutes)).to_string()
                        disabled=move || { legacy() && minutes > 1440 }
                        on:click=move |_| { custom.set(false); ctx.choose(Window::Live(minutes)) }>{label}</button>
                }).collect_view()}
                <button aria-expanded=move || custom.get().to_string()
                    aria-pressed=move || (matches!(ctx.window.get(), Window::Fixed(..)) && ctx.unzoomed.get().is_none()).to_string()
                    on:click=move |_| { fill(); problem.set(None); custom.update(|c| *c = !*c) }>"Custom"</button>
            </div>
            <Show when=move || ctx.unzoomed.get().is_some()>
                <button on:click=move |_| ctx.reset_zoom()>"Reset zoom"</button>
            </Show>
            <Show when=move || matches!(ctx.window.get(), Window::Fixed(..))
                fallback=|| view! { <b class="badge state good">"Live"</b> }>
                <button class="primary" on:click=move |_| ctx.choose(Window::Live(ctx.preset.get_untracked()))>"Return to live"</button>
            </Show>
            <button class="export" on:click=move |_| export("measurements", "")
                disabled=move || saving.get() || legacy() || ctx.range.get().is_none()
                title=move || if legacy() { "Needs a newer Edge" } else { "All stored samples in this range" }>
                {move || if saving.get() { "Preparing…" } else { "Export CSV" }}
            </button>
            <button on:click=move |_| export("timeline", "events-")
                disabled=move || saving.get() || !ctx.can_write() || ctx.range.get().is_none()
                title="All events in this range, with their origin and verification">"Export events"</button>
            <Show when=move || custom.get()>
                <form on:submit=apply>
                    <label>"From "<input type="datetime-local" required prop:value=from on:input=move |e| from.set(event_target_value(&e))/></label>
                    <label>"To "<input type="datetime-local" required prop:value=to on:input=move |e| to.set(event_target_value(&e))/></label>
                    <button class="primary" type="submit">"Apply"</button>
                    <span class="muted">{move || if ctx.zone.get() == Zone::Utc { "UTC" } else { "Local time" }}</span>
                    {move || problem.get().map(|text| view! { <span class="alert" role="alert">{text}</span> })}
                </form>
            </Show>
            {move || save_error.get().map(|text| view! { <p class="alert" role="alert">"Export failed · "{text}</p> })}
            <p class="shown">{shown}</p>
        </nav>
    }
}

/// What the shown range does and does not contain. A warning only if stored
/// history is gone. Averages and time before the first sample are not a loss.
#[component]
fn Coverage(ctx: Ctx) -> impl IntoView {
    let partial = move || {
        let zone = ctx.zone.get();
        ctx.series.with(|s| {
            let s = s.as_ref()?;
            let from = zone.full(millis(s.complete_from.as_deref()?)?);
            Some(if s.legacy {
                format!("Partial history. This older Edge returned samples since {from} only.")
            } else {
                format!("Partial history. Data before {from} has passed its retention time and was deleted.")
            })
        })
    };
    let notes = move || {
        let zone = ctx.zone.get();
        ctx.series.with(|s| {
            let Some(s) = s else { return String::new() };
            let mut notes: Vec<_> = s
                .coarser
                .iter()
                .map(|c| {
                    format!(
                        "Until {} only {} averages with minimum and maximum are stored.",
                        zone.full(c.to),
                        duration_label(c.seconds)
                    )
                })
                .collect();
            let first = s.first_sample_at.as_deref().and_then(millis);
            if let (Some(first), Some((start, _))) = (first, s.window())
                && first - start > s.join_ms().max(s.bucket_seconds * 1000)
                && s.complete_from.is_none()
            {
                notes.push(format!(
                    "The first stored sample is from {}. Nothing was recorded before.",
                    zone.full(first)
                ));
            }
            notes.join(" ")
        })
    };
    view! {
        {move || partial().map(|text| view! { <p class="banner" role="status">{text}</p> })}
        <p class="coverage">{notes}</p>
    }
}

#[derive(Clone, Deserialize)]
struct StorageReport {
    database_bytes: f64,
    free_disk_bytes: Option<f64>,
    status: String,
    tiers: Vec<Tier>,
    growth: Growth,
}
#[derive(Clone, Deserialize)]
struct Tier {
    resolution_seconds: i64,
    keep_days: Option<i64>,
}
#[derive(Clone, Deserialize)]
struct Growth {
    total_bytes_after_1_year: f64,
    per_day: Vec<Source>,
}
#[derive(Clone, Deserialize)]
struct Source {
    source: String,
    rows: i64,
    bytes: f64,
}

/// Storage diagnostics, read when opened.
#[component]
fn Storage() -> impl IntoView {
    let report = RwSignal::new(None::<Result<StorageReport, String>>);
    let load = move |_| {
        spawn_local(async move {
            let result = get_path::<StorageReport>("/storage", 8000).await;
            report.set(Some(result.map_err(Failure::text)));
        });
    };
    let size = |bytes: f64| {
        if bytes >= 1e9 {
            format!("{:.1} GB", bytes / 1e9)
        } else {
            format!("{:.1} MB", bytes / 1e6)
        }
    };
    let table = move |r: StorageReport| {
        let status = match r.status.as_str() {
            "ok" => "Within limits",
            "low_disk" => "Low disk space. Full detail is kept for fewer days",
            "over_limit" => "Above the size limit. Full detail is kept for fewer days",
            _ => "Unknown",
        };
        let tiers = r.tiers.into_iter().map(|t| {
            let name = if t.resolution_seconds == 0 {
                "Every sample".to_owned()
            } else {
                format!("{} averages", duration_label(t.resolution_seconds))
            };
            let kept = t
                .keep_days
                .map_or("kept for good".into(), |d| format!("kept {d} days"));
            view! { <tr><td>{name}</td><td>{kept}</td></tr> }
        });
        let sources = r.growth.per_day.into_iter().map(|s| {
            view! { <tr><td>{s.source.replace('_', " ")}</td><td>{format!("{} rows, about {} a day", s.rows, size(s.bytes))}</td></tr> }
        });
        view! {
            <table>
                <tr><td>"Status"</td><td>{status}</td></tr>
                <tr><td>"Database"</td><td>{size(r.database_bytes)}</td></tr>
                <tr><td>"Free disk space"</td><td>{r.free_disk_bytes.map_or("unknown".into(), size)}</td></tr>
                <tr><td>"In one year, at this rate"</td><td>{format!("about {}", size(r.growth.total_bytes_after_1_year))}</td></tr>
                {tiers.collect_view()}
                {sources.collect_view()}
            </table>
        }
    };
    view! {
        <details class="panel storage" on:toggle=load>
            <summary>"Storage"</summary>
            {move || report.get().map(|r| match r {
                Ok(r) => table(r).into_any(),
                Err(text) => view! { <p class="muted">{text}</p> }.into_any(),
            })}
            <p class="muted">"Events, waterings and notes are never deleted automatically."</p>
        </details>
    }
}

#[component]
fn Legend() -> impl IntoView {
    view! {
        <p class="legend">
            <span><i class="key gap"></i>"No valid sample"</span>
            <span><i class="key fault"></i>"Sensor fault"</span>
            <span><i class="key suspect"></i>"Suspect readings, not plotted"</span>
            <span>"Click to add an event. Drag to zoom, double-click to reset. Keyboard: arrows, + and -, Space then Enter, A, Esc."</span>
        </p>
    }
}
