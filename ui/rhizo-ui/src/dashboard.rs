use crate::browser::*;
use crate::chart::Chart;
use crate::events::{EventBar, EventForm, EventList, Form};
use crate::hardware::{Filter, Route};
use crate::i18n::{LANGUAGES, decimal, known, t};
use crate::model::*;
use crate::plot::*;
use crate::timeline::{EventType, Item, Registry as EventTypes, Timeline, merge};
use gloo_timers::future::TimeoutFuture;
use leptos::{prelude::*, task::spawn_local};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// Seconds between refreshes a viewer can choose. The choice is stored in this
/// browser and changes neither the Node nor Hub.
const REFRESH: [i64; 4] = [5, 10, 30, 60];
const REFRESH_DEFAULT: i64 = 10;
const MINUTE: i64 = 60_000;
const MIN_WINDOW: i64 = MINUTE;
/// The longest range the Hub serves.
const MAX_WINDOW: i64 = 3600 * 1440 * MINUTE;
/// How often to look for the series route again on an older Hub.
const LEGACY_RETRY: i64 = 5 * MINUTE;
const PRESETS: [(i64, &str, &str); 9] = [
    (15, "short_15m", "range_15m"),
    (60, "short_1h", "range_1h"),
    (360, "short_6h", "range_6h"),
    (720, "short_12h", "range_12h"),
    (1440, "short_24h", "range_24h"),
    (4320, "short_3d", "range_3d"),
    (10_080, "short_7d", "range_7d"),
    (43_200, "short_30d", "range_30d"),
    (525_600, "short_1y", "range_1y"),
];

#[derive(Deserialize)]
struct Registry {
    hub_version: Option<String>,
    hub: Option<Hub>,
    nodes: Vec<Node>,
    /// The kinds the Hub's contract recognises; absent from an older Hub.
    #[serde(default)]
    measurement_kinds: Vec<KnownKind>,
}
#[derive(Deserialize)]
struct KnownKind {
    kind: String,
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

// Keep the last live preset for "Return to live" even in a custom range.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct SavedRange {
    minutes: i64,
    custom: Option<(i64, i64)>,
}

impl SavedRange {
    fn restore() -> (Window, i64) {
        let saved = setting("range").and_then(|s| serde_json::from_str::<Self>(&s).ok());
        let Some(range) = saved.filter(|r| PRESETS.iter().any(|p| p.0 == r.minutes)) else {
            return (Window::Live(60), 60);
        };
        let window = match range.custom {
            Some((a, b)) if a >= 0 && a <= now() && b > a && b - a <= MAX_WINDOW => {
                Window::Fixed(a, b)
            }
            _ => Window::Live(range.minutes),
        };
        (window, range.minutes)
    }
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
    /// What Hub lets a person record. Read once, it changes only with Hub.
    pub types: RwSignal<Vec<EventType>>,
    /// The event picked on a chart, for the list to show.
    pub picked: RwSignal<Option<String>>,
    /// The clicked chart and time.
    pub pin: RwSignal<Option<(String, i64)>>,
    pub form: RwSignal<Option<Form>>,
    pub plot_width: RwSignal<f64>,
    pub zone: RwSignal<Zone>,
    pub cursor: RwSignal<Option<i64>>,
    pub selection: RwSignal<Option<(i64, i64)>>,
    /// Read by assistive technology after keyboard movement.
    pub announce: RwSignal<String>,
    pub hub_version: RwSignal<Option<String>>,
    pub hub: RwSignal<Option<Hub>>,
    /// Kinds the Hub recognises (MOD-05), empty until it says.
    pub known_kinds: RwSignal<Vec<String>>,
    /// Pictures of parts that the Hub has, for the diagrams.
    pub pictures: RwSignal<crate::topology::Pictures>,
    /// Filters that stay while other pages are open.
    pub shelf: RwSignal<crate::catalog::Shelf>,
    pub sieve: RwSignal<crate::activity::Sieve>,
    pub language: RwSignal<usize>,
    /// Whether its choice of Node is the one this browser remembers.
    remembers: bool,
    nodes: RwSignal<Vec<Node>>,
    selected: RwSignal<String>,
    latest: RwSignal<Vec<Sample>>,
    /// Browser time of the last registry response. Ages count on from here, so
    /// a wrong browser clock does not matter.
    fetched: RwSignal<i64>,
    samples_fetched: RwSignal<i64>,
    registry_unavailable: RwSignal<bool>,
    /// The window of the last REST request, so a late timeline answer for an
    /// older choice is dropped. A preset always ends at the present.
    query_window: RwSignal<Window>,
    window: RwSignal<Window>,
    /// The window before the first zoom.
    unzoomed: RwSignal<Option<Window>>,
    /// The last preset, for returning to live data.
    preset: RwSignal<i64>,
    error: RwSignal<Option<String>>,
    series_error: RwSignal<Option<String>>,
    loading: RwSignal<bool>,
    pub now: RwSignal<i64>,
    generation: StoredValue<u64>,
    busy: StoredValue<bool>,
    series_due: StoredValue<i64>,
    /// Seconds between refreshes.
    pub refresh: RwSignal<i64>,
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
        // Zoom and reset use show() directly and never replace this choice.
        let range = SavedRange {
            minutes: self.preset.get_untracked(),
            custom: match window {
                Window::Live(_) => None,
                Window::Fixed(a, b) => Some((a, b)),
            },
        };
        if let Ok(value) = serde_json::to_string(&range) {
            save_setting("range", &value);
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

    pub fn select(self, id: String) {
        if self.remembers {
            save_setting("node", &id);
        }
        self.selected.set(id);
        // Another Node's values must never appear under this name.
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
            if self.generation.try_get_value() != Some(generation) {
                return;
            }
            self.error.set(result.err());
            self.loading.set(false);
            self.busy.set_value(false);
        });
    }

    /// Hub may be slow or gone. Whatever is on screen stays until new data
    /// arrives, and its age keeps counting.
    async fn fetch(self, generation: u64) -> Result<(), String> {
        // A page with charts of its own may be gone by now.
        let current = move || self.generation.try_get_value() == Some(generation);
        let registry = get::<Registry>("", 4000).await;
        if !current() {
            return Ok(());
        }
        self.registry_unavailable.set(registry.is_err());
        let Registry {
            mut nodes,
            hub_version,
            hub,
            measurement_kinds,
        } = registry.map_err(Failure::text)?;
        let known: Vec<String> = measurement_kinds.into_iter().map(|k| k.kind).collect();
        if self.known_kinds.with_untracked(|k| *k != known) {
            self.known_kinds.set(known);
        }
        self.hub_version.set(hub_version);
        self.hub.set(hub);
        nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
        if self.selected.with_untracked(String::is_empty) {
            let saved = setting("node");
            let preferred = nodes
                .iter()
                .find(|d| Some(&d.node_id) == saved.as_ref())
                .or_else(|| {
                    nodes.iter().min_by_key(|d| {
                        let live = d.status == "online" && !d.stale;
                        // If all nodes are offline, prefer the most recent contact.
                        (
                            !live,
                            if live {
                                0
                            } else {
                                d.sample_age_seconds.unwrap_or(f64::MAX) as u64
                            },
                        )
                    })
                });
            if let Some(first) = preferred {
                save_setting("node", &first.node_id);
                self.selected.set(first.node_id.clone());
            }
        }
        let id = self.selected.get_untracked();
        let known = nodes.iter().any(|d| d.node_id == id);
        self.nodes.set(nodes);
        self.fetched.set(now());
        if !known {
            return Err(t("waiting").into());
        }
        if !id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
        {
            return Err(t("invalid_id").into());
        }
        let path = format!("/{id}/measurements/latest");
        let latest = get::<Latest>(&path, 4000).await;
        if !current() {
            return Ok(());
        }
        let latest = latest.map(|rows| {
            self.latest.set(rows.measurements);
            self.samples_fetched.set(now());
        });
        let window = self.window.get_untracked();
        if window != self.query_window.get_untracked() {
            self.query_window.set(window);
            self.series_due.set_value(0);
        }
        let series = async {
            if now() < self.series_due.get_value() {
                return;
            }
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
        futures::join!(series, self.load_timeline(&id));
        latest.map_err(Failure::text)
    }

    async fn fetch_series(self, id: &str, window: Window) -> Result<Series, String> {
        if now() >= self.legacy_until.get_untracked() {
            let path = format!("/{id}/measurements/series?{}", window.query());
            match get::<Series>(&path, 12_000).await {
                Ok(series) => {
                    let _ = self.legacy_until.try_set(0);
                    return match series.window() {
                        Some(_) => Ok(series),
                        None => Err(t("invalid_meta").into()),
                    };
                }
                Err(Failure::NoRoute) => {
                    let _ = self.legacy_until.try_set(now() + LEGACY_RETRY);
                }
                Err(other) => return Err(other.text()),
            }
        }
        // An older Hub has raw rows for the last 24 hours only.
        let minutes = match window {
            Window::Live(minutes) => minutes,
            Window::Fixed(start, _) => ((now() - start) / MINUTE + 1).max(1),
        };
        if minutes > 1440 {
            return Err(t("old").into());
        }
        let path = format!("/{id}/measurements/history?minutes={minutes}");
        let history = get::<History>(&path, 8000).await.map_err(Failure::text)?;
        let (start, end) = match window {
            Window::Fixed(start, end) => (start, end),
            Window::Live(minutes) => {
                let end = millis(&history.as_of).ok_or(t("invalid_meta"))?;
                (end - minutes * MINUTE, end)
            }
        };
        Series::from_history(history, start, end).ok_or(t("invalid_meta").into())
    }

    async fn load_timeline(self, id: &str) {
        if self.types.with_untracked(Vec::is_empty)
            && let Ok(registry) = get_path::<EventTypes>("/event-types", 8000).await
        {
            let _ = self.types.try_set(registry.types);
        }
        let Some(window) = self.query_window.try_get_untracked() else {
            return;
        };
        let result = get::<Timeline>(&format!("/{id}/timeline?{}", window.query()), 8000).await;
        // A newer choice of Node or range has its own request.
        if self.query_window.try_get_untracked() != Some(window)
            || self.selected.with_untracked(|s| s != id)
        {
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
        let node = self.selected.get_untracked();
        let method = match (&id, &body) {
            (None, _) => Method::POST,
            (Some(_), Some(_)) => Method::PUT,
            (Some(_), None) => Method::DELETE,
        };
        let path = match id {
            Some(id) => format!("/{node}/annotations/{id}"),
            None => format!("/{node}/annotations"),
        };
        let result = write(method, &path, body).await;
        self.load_timeline(&node).await;
        result
    }

    /// Do not use an older window's events while the new range loads.
    pub fn timeline_ready(self) -> bool {
        !self.loading.get()
            && self.timeline_error.with(Option::is_none)
            && self
                .timeline
                .with(|t| t.as_ref().is_some_and(|t| !t.truncated))
    }

    /// Only a Hub with a timeline can store events.
    pub fn can_write(self) -> bool {
        self.timeline.with(Option::is_some) && !self.types.with(Vec::is_empty)
    }

    pub fn toggle(self, id: &str) {
        self.hidden.update(|h| {
            if !h.remove(id) {
                h.insert(id.into());
            }
        });
        self.save_hidden();
    }

    /// Hides every category of a group when all are shown, else shows them all.
    pub fn toggle_all(self, ids: &[&str]) {
        self.hidden.update(|h| {
            if ids.iter().any(|id| h.contains(*id)) {
                for id in ids {
                    h.remove(*id);
                }
            } else {
                h.extend(ids.iter().map(|id| (*id).to_owned()));
            }
        });
        self.save_hidden();
    }

    fn save_hidden(self) {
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
        self.nodes.with_untracked(|all| {
            let id = self.selected.get_untracked();
            all.iter()
                .filter(|d| d.node_id == id)
                .flat_map(|d| &d.sensors)
                .filter(|s| s.kinds.iter().any(|k| SOIL.contains(&k.as_str())))
                .map(|s| (s.sensor_id.clone(), s.point.clone()))
                .collect()
        })
    }

    /// Badge class and text for where this Node's data comes from.
    pub fn source(self) -> Option<(&'static str, &'static str)> {
        let d = self.node()?;
        let labels: BTreeSet<_> = self.latest.with(|latest| {
            keys(&d, latest, &[])
                .iter()
                .filter(|k| !k.absent() && k.soil())
                .map(|k| source_badge(stream_source(&d, latest, k)))
                .collect()
        });
        let mut labels = labels.into_iter();
        match (labels.next(), labels.next()) {
            (Some(one), None) => Some(one),
            (Some(_), Some(_)) => Some(("unknown", t("mixed"))),
            _ => Some(("unknown", t("unknown_source"))),
        }
    }

    pub fn node_name(self, id: &str) -> Option<String> {
        self.nodes.with(|nodes| {
            nodes
                .iter()
                .find(|node| node.node_id == id)
                .and_then(|node| node.name.clone())
        })
    }

    fn node(self) -> Option<Node> {
        let id = self.selected.get();
        self.nodes
            .with(|all| all.iter().find(|d| d.node_id == id).cloned())
    }

    fn sample_elapsed(self) -> f64 {
        (self.now.get() - self.samples_fetched.get()).max(0) as f64 / 1000.
    }

    /// Seconds since the last registry response from Hub.
    fn since_fetch(self) -> f64 {
        (self.now.get() - self.fetched.get()).max(0) as f64 / 1000.
    }
}

/// Roughly the width of a plot, to space markers. The page has no wider column.
fn plot_width() -> f64 {
    let page = window().inner_width().ok().and_then(|w| w.as_f64());
    page.unwrap_or(1280.).min(1280.) - 126.
}

/// Everything the page of readings needs, for one Node. With `shared`, another
/// part of the page gets charts of its own and keeps the settings of this one.
fn context(shared: Option<(Ctx, String)>) -> Ctx {
    let common = shared.as_ref().map(|s| s.0);
    let language = common.map_or_else(|| RwSignal::new(crate::i18n::init()), |c| c.language);
    let series = RwSignal::new(None::<Series>);
    let zone = common.map_or_else(
        || {
            RwSignal::new(Zone {
                utc: setting("zone").as_deref() == Some("utc"),
                show_offset: setting("show-offset").as_deref() == Some("true"),
            })
        },
        |c| c.zone,
    );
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
        let node: Vec<Event> = series.with(|s| {
            let Some(s) = s else { return Vec::new() };
            let all = &s.events.items;
            all.iter()
                .filter(|e| event_label(&e.kind).is_some() && !e.repeats(all))
                .cloned()
                .collect()
        });
        timeline.with(|t| merge(t.as_ref(), &node))
    });
    let (window, preset) = SavedRange::restore();
    Ctx {
        language,
        remembers: common.is_none(),
        shelf: common.map_or_else(|| RwSignal::new(Default::default()), |c| c.shelf),
        sieve: common.map_or_else(|| RwSignal::new(Default::default()), |c| c.sieve),
        series,
        range,
        ticks: Memo::new(move |_| {
            language.track();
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
        hub_version: RwSignal::new(None),
        hub: RwSignal::new(None),
        known_kinds: RwSignal::new(Vec::new()),
        pictures: RwSignal::new(Default::default()),
        nodes: RwSignal::new(Vec::new()),
        selected: RwSignal::new(shared.map_or_else(String::new, |s| s.1)),
        latest: RwSignal::new(Vec::new()),
        fetched: RwSignal::new(now()),
        samples_fetched: RwSignal::new(now()),
        registry_unavailable: RwSignal::new(false),
        query_window: RwSignal::new(window),
        window: RwSignal::new(window),
        unzoomed: RwSignal::new(None),
        preset: RwSignal::new(preset),
        error: RwSignal::new(None),
        series_error: RwSignal::new(None),
        loading: RwSignal::new(true),
        now: common.map_or_else(|| RwSignal::new(now()), |c| c.now),
        generation: StoredValue::new(0),
        busy: StoredValue::new(false),
        series_due: StoredValue::new(0),
        refresh: common.map_or_else(
            || {
                RwSignal::new(
                    setting("refresh")
                        .and_then(|s| s.parse().ok())
                        .filter(|s| REFRESH.contains(s))
                        .unwrap_or(REFRESH_DEFAULT),
                )
            },
            |c| c.refresh,
        ),
        legacy_until: RwSignal::new(0),
    }
}

/// The bundle a page names, such as `rhizo-ui-1a2b3c`: Trunk names it by content.
fn bundle(html: &str) -> Option<&str> {
    let end = html.find("_bg.wasm")?;
    let start = html[..end].rfind("rhizo-ui-")?;
    Some(&html[start..end])
}

/// A tab left open across a deploy keeps running the old interface. Once a
/// minute the page is asked for again; when it names another bundle, a banner
/// offers a reload. Only where the Hub serves this page.
fn watch_for_new_version() -> RwSignal<bool> {
    let newer = RwSignal::new(false);
    if !crate::browser::HUB.is_empty() {
        return newer;
    }
    let page = leptos::prelude::document()
        .document_element()
        .map(|e| e.outer_html())
        .unwrap_or_default();
    let Some(running) = bundle(&page).map(str::to_owned) else {
        return newer;
    };
    spawn_local(async move {
        loop {
            TimeoutFuture::new(60_000).await;
            let Ok(answer) = gloo_net::http::Request::get("/").send().await else {
                continue;
            };
            let Ok(text) = answer.text().await else {
                continue;
            };
            if bundle(&text).is_some_and(|served| served != running) {
                let _ = newer.try_set(true);
                break;
            }
        }
    });
    newer
}

#[component]
pub fn Dashboard() -> impl IntoView {
    let ctx = context(None);
    let (language, series) = (ctx.language, ctx.series);
    let route = RwSignal::new(address());
    let filter = RwSignal::new(Filter::default());
    let newer = watch_for_new_version();
    let moved = window_event_listener(leptos::ev::hashchange, move |_| {
        route.set(address());
        leptos::prelude::window().scroll_to_with_x_and_y(0., 0.);
    });
    on_cleanup(move || moved.remove());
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
            // The hardware pages ask for what they show.
            if route.get_untracked() == Route::Telemetry
                && now() - polled >= ctx.refresh.get_untracked() * 1000
                && !ctx.busy.get_value()
            {
                polled = now();
                ctx.load();
            }
        }
    });

    let streams = Memo::new(move |_| {
        let Some(node) = ctx.node() else {
            return Vec::new();
        };
        ctx.latest.with(|latest| {
            series.with(|s| keys(&node, latest, s.as_ref().map_or(&[], |s| &s.streams)))
        })
    });
    let charted = move || {
        let mut keys = streams.get();
        keys.retain(|k| !k.absent());
        keys
    };

    // Keep polling, selection, zoom and telemetry alive across language changes.
    let telemetry = move || {
        view! {
            <Status ctx/>
            <crate::notices::Summary ctx/>
            {move || ctx.error.get().map(|message| {
                let shown = if ctx.latest.with(Vec::is_empty) { "" } else { t("last_data") };
                view! { <p class="banner" role="status">{message}" · "{t("retry")}" "{shown}</p> }
            })}
            <section class="cards" aria-label=t("latest")>
                <For each=move || streams.get() key=Clone::clone children=move |key| view! { <Card key ctx/> }/>
            </section>
            <Toolbar ctx/>
            <EventBar ctx/>
            {move || ctx.series_error.get().map(|message| view! {
                <p class="banner" role="status">{t("history_error")}" · "{message}</p>
            })}
            <Coverage ctx/>
            <section class="charts" class:loading=ctx.loading aria-label=t("history") aria-busy=move || ctx.loading.get().to_string()>
                <For each=charted key=Clone::clone children=move |key| view! { <Chart key ctx/> }/>
            </section>
            <Legend/>
            <EventList ctx/>
            <Measurements ctx/>
            <EnvironmentPanel ctx/>
            <Storage/>
            {move || ctx.form.get().map(|form| view! { <EventForm form ctx/> })}
        }
    };
    move || {
        language.track();
        view! {
            <main>
                <Header ctx route/>
                {move || crate::notices::context(ctx,route.get())}
                {move || newer.get().then(|| view! {
                    <p class="banner info" role="status">{t("ui_newer")}" "
                        <button on:click=|_| { let _ = leptos::prelude::window().location().reload(); }>{t("ui_reload")}</button></p>
                })}
                {move || {
                    let page = match route.get() {
                        Route::Telemetry => telemetry().into_any(),
                        other => crate::manage::page(other, filter, ctx),
                    };
                    view! { <div class="page">{page}</div> }
                }}
                <p class="sr-only" aria-live="polite">{ctx.announce}</p>
                <footer>
                    {if HUB.is_empty() { t("local_hub") } else { HUB }}
                    " · "{t("footer")}
                </footer>
            </main>
        }
    }
}

fn address() -> Route {
    Route::parse(&window().location().hash().unwrap_or_default())
}

/// Every page, so nobody has to know a second address, and the stop.
#[component]
fn Header(ctx: Ctx, route: RwSignal<Route>) -> impl IntoView {
    let menu = Memo::new(move |_| route.get().menu());
    let current = move |target: Route| move || menu.with(|m| m.0 == target).then_some("true");
    let tab = move |target: Route, name: &'static str, icon: crate::nav_icons::NavIcon| {
        let href = target.href();
        view! { <a href=href aria-current=current(target)>{crate::nav_icons::nav_icon(icon)}{t(name)}</a> }
    };
    let below = move |target: Route, name: &'static str| {
        let href = target.href();
        let current = Signal::derive(move || menu.with(|m| m.1.as_ref() == Some(&target)));
        view! { <crate::subnav::SubLink href current name/> }
    };
    view! {
        <header class="top">
            <b class="brand"><img src="icon.png" width="28" height="28" alt=""/>
                <span>"Rhizo Edge"{move || ctx.hub.get().and_then(|h| h.name).map(|name| view! { <small>{crate::measurements::bounded(&name)}</small> })}</span></b>
            <h1 class="sr-only">{move || match menu.get().0 {
                Route::Telemetry => t("title"),
                Route::Plants => t("h_plants"),
                Route::Activity => t("a_title"),
                Route::Notifications => t("notice_center"),
                Route::Settings => t("h_settings"),
                _ => t("h_devices"),
            }}</h1>
            <nav class="tabs" aria-label=t("h_pages")>
                {tab(Route::Telemetry, "title", crate::nav_icons::NavIcon::Chart)}
                {tab(Route::Plants, "h_plants", crate::nav_icons::NavIcon::Sprout)}
                {tab(Route::Hub, "h_devices", crate::nav_icons::NavIcon::Cpu)}
                {tab(Route::Activity, "a_title", crate::nav_icons::NavIcon::Activity)}
                <crate::notices::Bell ctx attr:aria-current=current(Route::Notifications)/>
                {tab(Route::Settings, "h_settings", crate::nav_icons::NavIcon::Settings)}
            </nav>
            <crate::manage::StopPumps/>
        </header>
        <Show when=move || menu.with(|m| m.1.is_some())>
            <crate::subnav::SubNav label="h_devices">
                {crate::hardware::device_sections().into_iter().map(|(route, key)| below(route, key)).collect_view()}
            </crate::subnav::SubNav>
        </Show>
    }
}

/// Language, zone, refresh and theme of this browser. Only here.
#[component]
fn Preferences(ctx: Ctx) -> impl IntoView {
    let theme = RwSignal::new(saved_theme());
    view! {
        <label>{t("language")}" "
            <select id="language" on:change=move |e| {
                let code = event_target_value(&e);
                if let Some(i) = LANGUAGES.iter().position(|l| l.code == code) {
                    save_setting("language", &code);
                    crate::i18n::activate(i);
                    ctx.announce.set(String::new());
                    ctx.language.set(i);
                    if ctx.error.get_untracked().is_some() || ctx.series_error.get_untracked().is_some() || ctx.timeline_error.get_untracked().is_some() { ctx.request(); }
                }
            }>
                {LANGUAGES.iter().enumerate().map(|(i, l)| view! {
                    <option lang=l.code value=l.code selected=ctx.language.get_untracked() == i>{l.name}</option>
                }).collect_view()}
            </select>
        </label>
        <label>{t("zone")}" "
            <select id="zone" on:change=move |e| {
                let id = event_target_value(&e);
                save_setting("zone", &id);
                ctx.zone.update(|zone| zone.utc = id == "utc");
            }>
                <option value="local" selected=!ctx.zone.get_untracked().utc>
                    {msg!("local", zone_label(Zone::local_offset(now())))}
                </option>
                <option value="utc" selected=ctx.zone.get_untracked().utc>"UTC"</option>
            </select>
        </label>
        <label class="check">
            <input id="show-offset" type="checkbox" prop:checked=move || ctx.zone.get().show_offset
                on:change=move |e| {
                    let show = event_target_checked(&e);
                    save_setting("show-offset", &show.to_string());
                    ctx.zone.update(|zone| zone.show_offset = show);
                }/>
            {t("show_offset")}
        </label>
        <label>{t("refresh")}" "
            <select id="refresh" title=t("refresh_tip")
                on:change=move |e| {
                    let seconds = event_target_value(&e).parse().unwrap_or(REFRESH_DEFAULT);
                    save_setting("refresh", &seconds.to_string());
                    ctx.refresh.set(seconds);
                }>
                {REFRESH.map(|s| view! { <option value=s.to_string() selected=ctx.refresh.get_untracked() == s>{msg!("secs",s)}</option> }).collect_view()}
            </select>
        </label>
        <label>{t("theme")}" "
            <select id="theme" on:change=move |e| {
                let id = event_target_value(&e);
                save_setting("theme", &id);
                apply_theme(&id);
                theme.set(id);
            }>
                {THEMES.map(|(id, name)| view! { <option value=id selected=theme.get_untracked() == id>{t(name)}</option> }).collect_view()}
            </select>
        </label>
    }
}

/// What belongs to this browser, and where the rest is set.
#[component]
pub fn Settings(ctx: Ctx) -> impl IntoView {
    view! {
        <h2 class="page-title">{t("h_settings")}</h2>
        <section class="panel block"><h2>{t("s_browser")}</h2>
            <p class="controls"><Preferences ctx/></p>
            <p class="muted">{t("s_browser_note")}</p>
        </section>
        <section class="panel block"><h2>{t("s_elsewhere")}</h2>
            <ul>
                <li><a href=Route::Hub.href()>{t("s_hub")}</a></li>
                <li><a href=Route::Nodes.href()>{t("s_nodes")}</a></li>
                <li><a href=Route::Plants.href()>{t("s_plants")}</a></li>
            </ul>
        </section>
        <Storage/>
        <About ctx/>
    }
}

/// The builds that run, for a report of a problem.
#[component]
fn About(ctx: Ctx) -> impl IntoView {
    let live = crate::manage::Live::<crate::hardware::HubStatus>::new(
        ctx,
        Signal::derive(|| "/hub/status".into()),
    );
    let program = |version: &str, debug: bool| {
        let (base, commit, dirty) = crate::catalog::build_parts(version);
        let mut kind = vec![t(if commit.is_some() {
            "s_dev"
        } else {
            "s_release"
        })];
        if dirty {
            kind.push(t("s_dirty"));
        }
        if debug {
            kind.push(t("s_debug"));
        }
        vec![
            ("h_version", base.into_any()),
            (
                "s_commit",
                commit.map_or_else(
                    || t("h_not_reported").into_any(),
                    |c| view! { <code>{c}</code> }.into_any(),
                ),
            ),
            ("s_build", kind.join(", ").into_any()),
            (
                "s_full_version",
                view! { <code>{version.to_owned()}</code> }.into_any(),
            ),
        ]
    };
    let hub = move || {
        let build = live.data.with(|h| h.as_ref().map(|h| h.build.clone()))?;
        let Some(build) = build else {
            let old = ctx.hub_version.get().unwrap_or_else(|| t("unknown").into());
            return Some(crate::manage::facts(vec![("s_full_version", old.into_any())]).into_any());
        };
        let mut rows = program(&build.version, build.debug);
        rows.push(("h_protocol", build.protocol_version.into_any()));
        rows.push(("s_platform", build.platform.into_any()));
        Some(crate::manage::facts(rows).into_any())
    };
    view! {
        <section class="panel block system"><h2>{t("s_about")}</h2>
            <h3>{t("s_interface")}</h3>
            {crate::manage::facts(program(env!("RHIZO_BUILD_VERSION"), cfg!(debug_assertions)))}
            <h3>{t("hub")}</h3>
            {live.notice()}
            {hub}
            <crate::assets_view::Licenses/>
        </section>
    }
}

/// Charts and events of one Node for the readings that `wanted` names, as
/// (sensor, kind). The same charts as on the page of readings.
#[component]
pub fn NodeHistory(node: String, wanted: Vec<(String, String)>, ctx: Ctx) -> impl IntoView {
    let ctx = context(Some((ctx, node)));
    ctx.request();
    let polled = StoredValue::new(now());
    Effect::new(move |_| {
        let time = ctx.now.get();
        if time - polled.get_value() >= ctx.refresh.get() * 1000 && !ctx.busy.get_value() {
            polled.set_value(time);
            ctx.load();
        }
    });
    let charted = Memo::new(move |_| {
        let Some(node) = ctx.node() else {
            return Vec::new();
        };
        let mut all = ctx.latest.with(|latest| {
            ctx.series
                .with(|s| keys(&node, latest, s.as_ref().map_or(&[], |s| &s.streams)))
        });
        all.retain(|k| {
            !k.absent()
                && wanted
                    .iter()
                    .any(|(part, kind)| *part == k.sensor && *kind == k.kind)
        });
        all
    });
    view! {
        <Toolbar ctx/>
        <EventBar ctx/>
        {move || ctx.error.get().or_else(|| ctx.series_error.get()).map(|message| view! {
            <p class="banner" role="status">{t("history_error")}" · "{message}</p>
        })}
        <Coverage ctx/>
        <section class="charts" class:loading=ctx.loading aria-label=t("history") aria-busy=move || ctx.loading.get().to_string()>
            <For each=move || charted.get() key=Clone::clone children=move |key| view! { <Chart key ctx/> }/>
        </section>
        <EventList ctx/>
        {move || ctx.form.get().map(|form| view! { <EventForm form ctx/> })}
    }
}

#[component]
fn Status(ctx: Ctx) -> impl IntoView {
    let options = Memo::new(move |_| {
        ctx.nodes.with(|all| {
            all.iter()
                .map(|d| {
                    let name = d.name.clone().filter(|n| !n.is_empty());
                    let label = name.map_or(d.node_id.clone(), |n| format!("{n} ({})", d.node_id));
                    let status = if ctx.registry_unavailable.get() {
                        t("unknown_state")
                    } else {
                        d.badge().1
                    };
                    (d.node_id.clone(), format!("{label} · {status}"))
                })
                .collect::<Vec<_>>()
        })
    });
    let state = Memo::new(move |_| {
        let d = ctx.node()?;
        let (tone, text) = if ctx.registry_unavailable.get() {
            ("unknown", t("lost"))
        } else {
            d.badge()
        };
        let wake = d
            .expected_wake_at
            .as_deref()
            .and_then(millis)
            .filter(|_| !ctx.registry_unavailable.get());
        Some((
            tone,
            text,
            wake,
            d.connectivity,
            d.firmware_version,
            d.telemetry_interval_seconds,
        ))
    });
    let source = Memo::new(move |_| ctx.source());
    let contact = move || {
        let d = ctx.node()?;
        let Some(at) = d.last_seen_at.as_deref().and_then(millis) else {
            return Some(view! { {t("last_contact")}" "<b>{t("never")}</b> }.into_any());
        };
        let age = d.sample_age_seconds?;
        Some(
            view! {
                <span class="contact-age">
                    <span>{t("last_contact")}" "<b>{move || age_label(age + ctx.since_fetch())}</b></span>
                    <span aria-hidden="true">{t("last_contact")}" "<b>{age_label(23.0 * 3600.0 + 59.0 * 60.0)}</b></span>
                    <span aria-hidden="true">{t("last_contact")}" "<b>{age_label(9999.0 * 86400.0 + 23.0 * 3600.0)}</b></span>
                </span>
                <b>" · "{ctx.zone.get().full(at)}</b>
            }
            .into_any(),
        )
    };
    view! {
        <section class="status" aria-label=t("node")>
            <label>{t("node")}" "
                <select id="node" on:change=move |e| ctx.select(event_target_value(&e))
                    prop:value=move || { options.track(); ctx.selected.get() }>
                    {move || options.get().into_iter().map(|(id, label)| {
                        let chosen = ctx.selected.with_untracked(|s| *s == id);
                        view! { <option value=id selected=chosen>{label}</option> }
                    }).collect_view()}
                </select>
            </label>
            {move || state.get().map(|(tone, text, wake, connectivity, firmware, interval)| view! {
                <b class=format!("badge state {tone}")>{text}</b>
                {source.get().map(|(class, text)| view! { <b class=format!("badge source {class}")>{text}</b> })}
                {wake.map(|at| view! { <span class="wake">{move || msg!("next_wake", ctx.zone.get().full(at))}</span> })}
                <span class="muted">{if tone=="sleeping" || ctx.registry_unavailable.get() { String::new() } else {format!("{} · ",known(&connectivity))}}{t("firmware")}" "{firmware.map_or_else(|| t("unknown").into_any(), |full| {
                    let version = full.strip_prefix("rhizo-node-").unwrap_or(&full);
                    let short = match version.split_once("-dev.") {
                        Some((base, hash)) if hash.len() >= 7 && hash.bytes().all(|c| c.is_ascii_hexdigit()) => format!("{base}-dev"),
                        _ => version.to_owned(),
                    };
                    view! { <span title=full>{short}</span> }.into_any()
                })}
                    {interval.map(|s| format!(" · {}",msg!("interval", duration_label(s))))}</span>
            })}
            <a class="details" href=move || Route::Node(ctx.selected.get()).href() hidden=move || ctx.selected.with(String::is_empty)>{t("h_details")}</a>
            <span class="contact">{move || contact().unwrap_or_else(|| view! { {t("last_contact")}" "<b>{t("unknown")}</b> }.into_any())}</span>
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
                .map(|a| a + ctx.sample_elapsed())
        })
    };
    // Same limits as Hub, plus an early hint after three missed samples.
    let freshness = move || {
        let (late, stale) = ctx.series.with(|s| {
            s.as_ref().map_or((900., 900.), |s| {
                let stale = s.stale_after_seconds as f64;
                ((s.interval_seconds * 3) as f64, stale)
            })
        });
        match age() {
            None => ("unknown", t("no_reading")),
            Some(a) if a > late && ctx.node().is_some_and(|d| d.sleeping()) => (
                "sleeping",
                if a >= stale { t("stale") } else { t("asleep") },
            ),
            Some(a) if a >= stale => ("late", t("stale")),
            Some(a) if a > late => ("late", t("late")),
            Some(_) => ("good", t("fresh")),
        }
    };
    let value = Memo::new(move |_| sample.with(|r| r.as_ref().and_then(Sample::valid)));
    let quality = move || {
        let mut text = sample.with(|r| match r {
            None => t("no_reading").to_owned(),
            Some(r) => match (r.valid(), r.quality.as_str()) {
                (_, "fault") => t("fault").into(),
                (None, _) => t("missing").into(),
                (_, "uncalibrated") => t("raw").into(),
                (_, "ok") => t("quality_ok").into(),
                _ => msg!("quality", known(&r.quality)),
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
                    text.push_str(" · ");
                    text.push_str(t("replay"));
                }
            }
        });
        text
    };
    let uncalibrated =
        move || sample.with(|r| r.as_ref().is_some_and(|r| r.quality == "uncalibrated"));
    let sensor = move || {
        let node = ctx.node()?;
        let key = key.get_value();
        let label = ctx.latest.with(|latest| stream_source(&node, latest, &key));
        let sensor = node
            .sensors
            .iter()
            .find(|s| s.sensor_id == key.sensor && s.point == key.point);
        let health = sensor.map_or(t("health_unknown").into(), |s| {
            let state = if !s.present {
                t("absent")
            } else if !s.healthy {
                t("sensor_fault")
            } else {
                t("healthy")
            };
            match s.errors {
                0 => state.to_owned(),
                1 => msg!("one_error", state),
                n => msg!("errors", state, n),
            }
        });
        let bad = sensor.is_some_and(|s| !s.present || !s.healthy);
        Some(view! {
            <span title=format!("{} / {}", key.sensor, key.point)>{node.component(&key.sensor)}{key.soil().then(|| format!(" · {}", known(label)))}</span>
            <span class:alert=bad>{health}</span>
        })
    };
    view! {
        <article class=format!("panel card {css}")>
            <h2>{title}</h2>
            <p class="value" class:dim=move || ctx.registry_unavailable.get() || matches!(freshness().0, "late" | "sleeping")>
                {move || value.get().map_or(t("na").into(), |v| key.with_value(|k| k.reading(v)))}
                " "<small>{unit}</small>
            </p>
            {if absent {
                view! { <p class="muted">{t("no_sensor")}</p> }.into_any()
            } else {
                view! {
                    <p class="badges">
                        <b class=move || format!("badge state {}", freshness().0)>{move || freshness().1}</b>
                        <Show when=uncalibrated><b class="badge warn">{t("uncal")}</b></Show>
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
            (Some(a), Some(b)) if a >= b => Err(t("end_before")),
            (Some(a), _) if a > now() => Err(t("start_future")),
            (Some(a), Some(b)) if b - a > MAX_WINDOW => Err(t("max_days")),
            (Some(a), Some(b)) => Ok(Window::Fixed(a, b)),
            _ => Err(t("both_dates")),
        };
        problem.set(result.err());
        if let Ok(window) = result {
            custom.set(false);
            ctx.choose(window);
        }
    };
    // A preset shows the present even when it is empty. Say when the newest
    // soil measurement arrived and offer the same duration ending there.
    let stale = move || {
        let Window::Live(minutes) = ctx.window.get() else {
            return None;
        };
        let (at, age) = ctx.latest.with(|rows| last_soil_sample(rows))?;
        let age = age + (ctx.now.get() - ctx.samples_fetched.get()).max(0) as f64 / 1000.;
        (age >= (minutes * 60) as f64).then_some((at, minutes))
    };
    let shown = move || {
        let zone = ctx.zone.get();
        ctx.range
            .get()
            .map(|(a, b)| msg!("range_join", zone.full(a), zone.full(b)))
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
        <nav class="toolbar" aria-label=t("time_range")>
            <div class="presets" role="group" aria-label=t("range")>
                {PRESETS.map(|(minutes, label, name)| view! {
                    <button aria-label=t(name) title=t(name)
                        aria-pressed=move || (ctx.window.get() == Window::Live(minutes)).to_string()
                        disabled=move || { legacy() && minutes > 1440 }
                        on:click=move |_| { custom.set(false); ctx.choose(Window::Live(minutes)) }>{t(label)}</button>
                }).collect_view()}
                <button aria-expanded=move || custom.get().to_string()
                    aria-pressed=move || (matches!(ctx.window.get(), Window::Fixed(..)) && ctx.unzoomed.get().is_none()).to_string()
                    on:click=move |_| { fill(); problem.set(None); custom.update(|c| *c = !*c) }>{t("custom")}</button>
            </div>
            <Show when=move || ctx.unzoomed.get().is_some()>
                <button on:click=move |_| ctx.reset_zoom()>{t("reset_zoom")}</button>
            </Show>
            <Show when=move || matches!(ctx.window.get(), Window::Fixed(..))
                fallback=move || view! {
                    {move || if stale().is_some() || ctx.registry_unavailable.get() || ctx.node().is_none_or(|d| d.status!="online" || d.stale || d.sleeping()) {
                        view! { <b class="badge">{t("history")}</b> }.into_any()
                    } else {
                        view! { <b class="badge state good">{t("live")}</b> }.into_any()
                    }}
                }>
                <button class="primary" on:click=move |_| ctx.choose(Window::Live(ctx.preset.get_untracked()))>{t("return_live")}</button>
            </Show>
            <button class="export" on:click=move |_| export("measurements", "")
                disabled=move || saving.get() || legacy() || ctx.range.get().is_none()
                title=move || if legacy() { t("update") } else { t("export_tip") }>
                {move || if saving.get() { t("preparing") } else { t("export") }}
            </button>
            <button on:click=move |_| export("timeline", "events-")
                disabled=move || saving.get() || !ctx.can_write() || ctx.range.get().is_none()
                title=t("export_events_tip")>{t("export_events")}</button>
            <Show when=move || custom.get()>
                <form on:submit=apply>
                    <label>{t("from")}" "<input type="datetime-local" required prop:value=from on:input=move |e| from.set(event_target_value(&e))/></label>
                    <label>{t("to")}" "<input type="datetime-local" required prop:value=to on:input=move |e| to.set(event_target_value(&e))/></label>
                    <button class="primary" type="submit">{t("apply")}</button>
                    <span class="muted">{move || if ctx.zone.get().utc { "UTC" } else { t("local_time") }}</span>
                    {move || problem.get().map(|text| view! { <span class="alert" role="alert">{text}</span> })}
                </form>
            </Show>
            {move || save_error.get().map(|text| view! { <p class="alert" role="alert">{t("export_failed")}" · "{text}</p> })}
            <p class="shown">{shown}</p>
            {move || stale().map(|(at, minutes)| view! {
                <p class="banner info" role="status">
                    {move || msg!("last_window", ctx.zone.get().full(at))}" "
                    <button on:click=move |_| {
                        // Include the last millisecond even on a half-open series endpoint.
                        let end = at + 1;
                        ctx.choose(Window::Fixed((end - minutes * MINUTE).max(0), end));
                    }>{t("show_last")}</button>
                </p>
            })}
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
                msg!("legacy_since", from)
            } else {
                msg!("expired", from)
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
                .map(|c| msg!("coarse", zone.full(c.to), duration_label(c.seconds)))
                .collect();
            let first = s.first_sample_at.as_deref().and_then(millis);
            if let (Some(first), Some((start, _))) = (first, s.window())
                && first - start > s.join_ms().max(s.bucket_seconds * 1000)
                && s.complete_from.is_none()
            {
                notes.push(msg!("first", zone.full(first)));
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
            format!("{} GB", decimal(format!("{:.1}", bytes / 1e9)))
        } else {
            format!("{} MB", decimal(format!("{:.1}", bytes / 1e6)))
        }
    };
    let table = move |r: StorageReport| {
        let status = match r.status.as_str() {
            "ok" => t("limits"),
            "low_disk" => t("disk_low"),
            "over_limit" => t("disk_over"),
            _ => t("unknown_state"),
        };
        let tiers = r.tiers.into_iter().map(|tier| {
            let name = if tier.resolution_seconds == 0 {
                t("every").to_owned()
            } else {
                msg!("averages", duration_label(tier.resolution_seconds))
            };
            let kept = tier
                .keep_days
                .map_or(t("forever").into(), |d| msg!("days", d));
            view! { <tr><td>{name}</td><td>{kept}</td></tr> }
        });
        let sources = r.growth.per_day.into_iter().map(|s| {
            view! { <tr><td>{known(&s.source.replace('_', " ")).to_owned()}</td><td>{msg!("growth", crate::i18n::count(s.rows), size(s.bytes))}</td></tr> }
        });
        view! {
            <table>
                <tr><td>{t("status")}</td><td>{status}</td></tr>
                <tr><td>{t("db")}</td><td>{size(r.database_bytes)}</td></tr>
                <tr><td>{t("free")}</td><td>{r.free_disk_bytes.map_or(t("unknown").into(), size)}</td></tr>
                <tr><td>{t("year")}</td><td>{msg!("about", size(r.growth.total_bytes_after_1_year))}</td></tr>
                {tiers.collect_view()}
                {sources.collect_view()}
            </table>
        }
    };
    view! {
        <details id="storage" class="panel storage" on:toggle=load>
            <summary>{t("storage")}</summary>
            {move || report.get().map(|r| match r {
                Ok(r) => table(r).into_any(),
                Err(text) => view! { <p class="muted">{text}</p> }.into_any(),
            })}
            <p class="muted">{t("retention")}</p>
        </details>
    }
}

/// Every declared sensor and stream, including kinds this UI does not know,
/// joined with the latest readings. Read-only: actuators get no controls.
#[component]
fn Measurements(ctx: Ctx) -> impl IntoView {
    use crate::measurements::{Reading, State, actuators, bounded, number, rows, unit_label};
    let content = move || {
        let node = ctx.node()?;
        let elapsed = ctx.sample_elapsed();
        let list = ctx.known_kinds.with(|known| {
            ctx.latest
                .with(|latest| rows(&node, latest, known, elapsed))
        });
        Some((node.clone(), list, actuators(&node)))
    };
    let kind_label = quantity_title;
    let render = move |(node, list, acts): (
        Node,
        Vec<crate::measurements::Row>,
        Vec<crate::measurements::Actuator>,
    )| {
        if list.is_empty() && acts.is_empty() {
            return view! { <p class="muted">{t("m_none")}</p> }.into_any();
        }
        let body = list
            .into_iter()
            .map(|r| {
                let value = match &r.reading {
                    Reading::Absent => "-".to_owned(),
                    Reading::Bool(true) => t("m_true").to_owned(),
                    Reading::Bool(false) => t("m_false").to_owned(),
                    Reading::Number(v) => number(*v),
                    Reading::Other(text) => text.clone(),
                };
                let (class, state) = match r.state {
                    State::Missing => ("missing", t("m_missing").to_owned()),
                    State::Stale => ("stale", t("stale").to_owned()),
                    State::Fault => ("fault", t("fault").to_owned()),
                    State::Suspect => ("suspect", t("m_suspect").to_owned()),
                    State::Uncalibrated => ("uncalibrated", t("m_uncalibrated").to_owned()),
                    State::Ok => ("ok", t("m_ok").to_owned()),
                    State::Unrecognized => (
                        "unknown",
                        format!("{} ({})", t("m_quality_unknown"), bounded(&r.quality)),
                    ),
                };
                let marks = [
                    (!r.declared).then(|| t("m_undeclared")),
                    (!r.known_kind).then(|| t("m_unknown_kind")),
                    (r.healthy == Some(false)).then(|| t("m_unhealthy")),
                ];
                let marks = marks
                    .into_iter()
                    .flatten()
                    .map(|m| view! { <b class="badge note">{m}</b> })
                    .collect_view();
                view! {
                    <tr class=format!("m-{class}")>
                        <td>{node.component(&r.sensor)}</td>
                        <td>{bounded(&r.point)}</td>
                        <td>{kind_label(&r.kind)}" "{marks}</td>
                        <td>{value}</td>
                        <td>{unit_label(&r.unit)}</td>
                        <td>{state}</td>
                    </tr>
                }
            })
            .collect_view();
        let acts = acts
            .into_iter()
            .map(|a| {
                let kinds = a
                    .kinds
                    .iter()
                    .map(|k| bounded(k))
                    .collect::<Vec<_>>()
                    .join(", ");
                view! { <li>{node.component(&a.id)}" · "{bounded(&a.point)}" · "{kinds}</li> }
            })
            .collect_view();
        view! {
            <table>
                <tr>
                    <th>{t("m_sensor")}</th><th>{t("m_point")}</th><th>{t("m_kind")}</th>
                    <th>{t("m_value")}</th><th>{t("m_unit")}</th><th>{t("m_state")}</th>
                </tr>
                {body}
            </table>
            <p class="muted">{t("m_actuators")}</p>
            <ul class="actuators">{acts}</ul>
        }
        .into_any()
    };
    view! {
        <details class="panel storage measurements">
            <summary>{t("m_title")}</summary>
            <p class="muted">{t("m_note")}</p>
            {move || content().map(render)}
        </details>
    }
}

/// VPD, PPFD and DLI, lux, and power and energy, derived by Hub.
#[component]
fn EnvironmentPanel(ctx: Ctx) -> impl IntoView {
    use crate::lighting::{Environment, with_unit};
    use crate::measurements::bounded;
    let data = RwSignal::new(None::<Result<Environment, String>>);
    let load = move |_| {
        let id = ctx.selected.get_untracked();
        let offset = -(js_sys::Date::new_0().get_timezone_offset() as i16);
        spawn_local(async move {
            let path = format!("/{id}/environment?utc_offset_minutes={offset}");
            let result = get::<Environment>(&path, 6000).await;
            data.set(Some(result.map_err(Failure::text)));
        });
    };
    let table = |e: Environment| {
        if e.is_empty() {
            return view! { <p class="muted">{t("e_none")}</p> }.into_any();
        }
        let air = e.air.into_iter().map(|a| view! {
            <tr><td>{t("e_air")}" · "{bounded(&a.point)}</td>
                <td>{with_unit(Some(a.temperature_c), 1, "°C")}" · "{with_unit(a.relative_humidity, 0, "%")}" · "{t("e_vpd")}" "{with_unit(a.vpd_kpa, 2, "kPa")}</td></tr>
        });
        let par = e.light.into_iter().map(|p| view! {
            <tr><td>{t("e_ppfd")}" · "{bounded(&p.point)}</td>
                <td>{with_unit(p.ppfd_umol_m2_s, 0, "µmol/m²/s")}" · "
                    {t("e_dli24")}" "{with_unit(Some(p.dli_24h_mol_m2), 2, "mol/m²")}" "{msg!("e_covered", crate::i18n::decimal(format!("{:.1}", p.covered_hours_24h)))}" · "
                    {t("e_dli_today")}" "{with_unit(Some(p.dli_today_mol_m2), 2, "mol/m²")}</td></tr>
        });
        let lux = e.illuminance.into_iter().map(|l| view! {
            <tr><td>{t("e_lux")}" · "{bounded(&l.point)}</td><td>{with_unit(Some(l.lux), 0, "lx")}</td></tr>
        });
        let power = e.power.into_iter().map(|p| view! {
            <tr><td>{t("e_power")}" · "{bounded(&p.point)}</td>
                <td>{with_unit(p.voltage_v, 2, "V")}" · "{with_unit(p.current_a, 3, "A")}" · "{with_unit(p.power_w, 1, "W")}" · "
                    {t("e_energy")}" "{with_unit(Some(p.energy_24h_wh), 1, "Wh")}" "{msg!("e_covered", crate::i18n::decimal(format!("{:.1}", p.covered_hours_24h)))}</td></tr>
        });
        view! { <table>{air.collect_view()}{par.collect_view()}{lux.collect_view()}{power.collect_view()}</table> }.into_any()
    };
    view! {
        <details class="panel storage environment" on:toggle=load>
            <summary>{t("e_title")}</summary>
            <p class="muted">{t("e_note")}</p>
            {move || data.get().map(|result| match result {
                Ok(e) => table(e),
                Err(text) => view! { <p class="muted">{text}</p> }.into_any(),
            })}
        </details>
    }
}

#[component]
fn Legend() -> impl IntoView {
    view! {
        <p class="legend">
            <span><i class="key interpolated"></i>{t("interpolated")}</span>
            <span><i class="key gap"></i>{t("empty_sample")}</span>
            <span><i class="key fault"></i>{t("fault")}</span>
            <span><i class="key suspect"></i>{t("suspects")}</span>
            <span>{t("help")}</span>
        </p>
    }
}
