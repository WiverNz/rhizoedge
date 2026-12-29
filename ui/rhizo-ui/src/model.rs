//! Hub responses and the rules that do not need a browser.
use crate::i18n::{decimal, t};
use chrono::DateTime;
use serde::Deserialize;
use std::collections::BTreeMap;

pub const SOIL: [&str; 3] = ["soil_moisture", "soil_temperature", "soil_ec"];

/// How a quantity of the contract is shown. The order is the order on the page.
pub struct Quantity {
    pub kind: &'static str,
    title: &'static str,
    unit: &'static str,
    css: &'static str,
    /// Smallest height of the chart axis, so noise does not fill it.
    pub least: f64,
    pub not_negative: bool,
    /// Decimals of the large reading.
    decimals: usize,
}

const fn quantity(
    kind: &'static str,
    title: &'static str,
    unit: &'static str,
    css: &'static str,
    least: f64,
    not_negative: bool,
    decimals: usize,
) -> Quantity {
    Quantity {
        kind,
        title,
        unit,
        css,
        least,
        not_negative,
        decimals,
    }
}

/// Every numeric quantity with a name of its own. Another one needs no entry: it
/// gets a card and a chart under the name and unit the Node sends.
pub const QUANTITIES: [Quantity; 29] = [
    quantity("soil_moisture", "moisture", "%", "moisture", 1., true, 1),
    quantity(
        "soil_temperature",
        "temperature",
        "°C",
        "temperature",
        1.,
        false,
        1,
    ),
    quantity("soil_ec", "ec", "µS/cm", "ec", 10., true, 0),
    quantity("illuminance", "e_lux", "lx", "q-light", 50., true, 0),
    quantity("ppfd", "e_ppfd", "µmol/m²/s", "q-light", 10., true, 0),
    quantity(
        "ambient_temperature",
        "q_air_temperature",
        "°C",
        "temperature",
        1.,
        false,
        1,
    ),
    quantity(
        "ambient_humidity",
        "q_air_humidity",
        "%",
        "q-air",
        2.,
        true,
        1,
    ),
    quantity("soil_ph", "q_ph", "pH", "q-other", 0.5, true, 2),
    quantity(
        "nitrate_concentration",
        "q_nitrate",
        "mg/L",
        "q-other",
        5.,
        true,
        1,
    ),
    quantity("pot_weight", "q_weight", "g", "q-other", 20., true, 0),
    quantity("tank_level", "q_tank", "%", "q-air", 2., true, 1),
    quantity(
        "battery_voltage",
        "q_battery_voltage",
        "V",
        "q-other",
        0.2,
        true,
        2,
    ),
    quantity(
        "battery_percent",
        "q_battery_percent",
        "%",
        "q-other",
        2.,
        true,
        0,
    ),
    // A fuel gauge (ADR-036). Current and power are signed: positive into the
    // battery. Capacities are the gauge's own estimates.
    quantity(
        "battery_current",
        "q_battery_current",
        "A",
        "q-other",
        0.02,
        false,
        3,
    ),
    quantity(
        "battery_power",
        "q_battery_power",
        "W",
        "q-other",
        0.05,
        false,
        3,
    ),
    quantity(
        "battery_remaining_capacity",
        "q_battery_remaining_capacity",
        "mAh",
        "q-other",
        50.,
        true,
        0,
    ),
    quantity(
        "battery_full_capacity",
        "q_battery_full_capacity",
        "mAh",
        "q-other",
        50.,
        true,
        0,
    ),
    quantity(
        "battery_temperature",
        "q_battery_temperature",
        "°C",
        "q-air",
        1.,
        false,
        1,
    ),
    quantity(
        "battery_health",
        "q_battery_health",
        "%",
        "q-other",
        2.,
        true,
        0,
    ),
    quantity(
        "battery_gauge_event",
        "q_battery_gauge_event",
        "",
        "q-other",
        1.,
        true,
        0,
    ),
    quantity(
        "light_output",
        "q_light_output",
        "%",
        "q-light",
        5.,
        true,
        0,
    ),
    quantity(
        "load_voltage",
        "q_load_voltage",
        "V",
        "q-other",
        0.5,
        true,
        2,
    ),
    quantity(
        "load_current",
        "q_load_current",
        "A",
        "q-other",
        0.2,
        false,
        2,
    ),
    quantity("load_power", "q_load_power", "W", "q-other", 1., true, 1),
    // A USB PD sink's contract: what the charger agreed to, not a measurement.
    quantity("pd_voltage", "q_pd_voltage", "V", "q-other", 0.5, true, 0),
    quantity("pd_current", "q_pd_current", "A", "q-other", 0.25, true, 2),
    // A gauge's counters: steps, not a rate. The rain chart shows mm per hour.
    quantity(
        "rainfall_total",
        "q_rainfall_total",
        "mm",
        "q-other",
        0.5,
        true,
        1,
    ),
    quantity("rain_tips", "q_rain_tips", "", "q-other", 2., true, 0),
    quantity(
        "rain_gauge_uptime",
        "q_rain_gauge_uptime",
        "min",
        "q-other",
        10.,
        true,
        0,
    ),
];

/// Yes-or-no kinds have no line to draw.
const SWITCHES: [&str; 2] = ["leak_state", "tank_high"];

/// Title of a quantity. One without a translation keeps the Node's own name.
pub fn quantity_title(kind: &str) -> String {
    QUANTITIES
        .iter()
        .find(|q| q.kind == kind)
        .map_or_else(|| crate::measurements::bounded(kind), |q| t(q.title).into())
}

/// A value as precise as its card shows it, two decimals for an unknown kind.
pub fn rounded(kind: &str, value: f64) -> String {
    let digits = QUANTITIES
        .iter()
        .find(|q| q.kind == kind)
        .map_or(2, |q| q.decimals);
    decimal(format!("{value:.digits$}"))
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Node {
    pub node_id: String,
    pub name: Option<String>,
    pub status: String,
    pub connectivity: String,
    pub stale: bool,
    pub expected_wake_at: Option<String>,
    pub last_seen_at: Option<String>,
    pub sample_age_seconds: Option<f64>,
    /// How often the Node samples and publishes.
    pub telemetry_interval_seconds: Option<i64>,
    pub firmware_version: Option<String>,
    /// As the Node last reported it: `always_on` or `battery`.
    pub power_mode: Option<String>,
    /// Set once the Node has announced a sleep.
    pub wake_interval_seconds: Option<u32>,
    /// Its own power report, which has the interval before that.
    pub power: Option<PowerReport>,
    pub sensors: Vec<Sensor>,
    /// Normalized declarations. Absent from older Hub servers.
    #[serde(default)]
    pub capabilities: Vec<Capability>,
}

/// Absent from a Hub that cannot store names.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Hub {
    pub hub_id: String,
    pub name: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Capability {
    pub id: String,
    /// Chosen by a person.
    pub name: Option<String>,
    /// `sensor` or `actuator`.
    pub class: String,
    #[serde(default)]
    pub kinds: Vec<String>,
    pub point: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct PowerReport {
    pub wake_interval_seconds: Option<u32>,
}

/// Inbox objects already contain the IDs joined by the Hub, sometimes with a SIM prefix.
pub fn notice_label(object: &str, name_for: impl FnOnce(&str) -> Option<String>) -> String {
    let ids = object.strip_prefix("[SIM] ").unwrap_or(object);
    let id = ids.split(" / ").next().unwrap_or_default();
    let name = name_for(id);
    match name.as_deref().map(str::trim) {
        Some(name) if !name.is_empty() && name != id => {
            let (head, rest) = object.split_at(object.len() - ids.len() + id.len());
            format!("{head} ({name}){rest}")
        }
        _ => object.to_owned(),
    }
}

impl Node {
    pub fn sleeping(&self) -> bool {
        self.connectivity == "sleeping" || self.status == "sleeping"
    }

    /// A component as people know it: its name beside its id, or the id.
    pub fn component(&self, id: &str) -> String {
        use crate::measurements::bounded;
        let name = self.capabilities.iter().find(|c| c.id == id);
        match name.and_then(|c| c.name.as_deref()) {
            Some(name) => format!("{} ({})", bounded(name), bounded(id)),
            None => bounded(id),
        }
    }

    pub fn badge(&self) -> (&'static str, &'static str) {
        match self.status.as_str() {
            _ if self.sleeping() => ("sleeping", t("asleep")),
            "online" if self.stale => ("late", t("stale")),
            "online" => ("good", t("online")),
            "offline" => ("offline", t("offline")),
            "stale" => ("late", t("stale")),
            _ => ("unknown", t("unknown_state")),
        }
    }
}

/// A last will can omit the sensor list. Use persisted sample times, never
/// registry contact time, to locate the last soil measurements.
pub fn last_soil_sample(rows: &[Sample]) -> Option<(i64, f64)> {
    rows.iter()
        .filter(|r| SOIL.contains(&r.kind.as_str()))
        .filter_map(|r| Some((millis(&r.received_at)?, r.age_seconds?)))
        .max_by_key(|(at, _)| *at)
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Sensor {
    pub sensor_id: String,
    pub point: String,
    pub kinds: Vec<String>,
    pub healthy: bool,
    pub present: bool,
    pub calibrated: Option<bool>,
    pub errors: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Sample {
    pub sensor_id: Option<String>,
    pub point: String,
    pub kind: String,
    pub value: Option<serde_json::Value>,
    pub unit: String,
    pub quality: String,
    pub received_at: String,
    pub age_seconds: Option<f64>,
    pub calibration_ref: Option<String>,
    pub origin: Option<String>,
}

/// Raw rows from a Hub without the `series` route.
#[derive(Clone, Deserialize)]
pub struct History {
    pub as_of: String,
    pub interval_seconds: i64,
    pub stale_after_seconds: i64,
    pub truncated: bool,
    pub complete_from: Option<String>,
    pub measurements: Vec<Sample>,
}

/// Times inside streams and events are UTC epoch milliseconds.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Series {
    pub as_of: String,
    pub start: String,
    pub end: String,
    pub bucket_seconds: i64,
    pub interval_seconds: i64,
    pub stale_after_seconds: i64,
    pub streams: Vec<Stream>,
    pub events: Events,
    /// Set for a window converted from `History`.
    #[serde(skip)]
    pub legacy: bool,
    /// Set only if stored history before this instant is gone. Time in which
    /// nothing was recorded is not partial, it is a gap.
    pub complete_from: Option<String>,
    pub first_sample_at: Option<String>,
    /// Where less detail is stored than this range asks for.
    #[serde(default)]
    pub coarser: Vec<Coarser>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Coarser {
    pub from: i64,
    pub to: i64,
    pub seconds: i64,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Events {
    pub items: Vec<Event>,
    /// Earlier events in the window are not listed.
    pub complete_from: Option<i64>,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Event {
    pub t: i64,
    /// As stored. `typed` refines it, for example a shutdown among offlines.
    pub kind: String,
    pub detail: Option<serde_json::Value>,
    /// From Hub's registry; absent from older servers, which show "other".
    #[serde(rename = "type", default)]
    pub typed: Option<String>,
    #[serde(default)]
    pub category: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
}

#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Stream {
    pub sensor_id: Option<String>,
    pub point: String,
    pub kind: String,
    /// Absent from an older Hub.
    #[serde(default)]
    pub unit: Option<String>,
    pub stats: Option<Stats>,
    pub scales: Vec<Scale>,
    pub excluded: BTreeMap<String, u64>,
    pub faults: Vec<Fault>,
    #[serde(default)]
    pub suspects: Vec<Fault>,
    pub newest: Option<Newest>,
    pub points: Vec<Point>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Stats {
    pub count: u64,
    pub min: f64,
    pub max: f64,
    pub avg: f64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Scale {
    pub quality: String,
    pub calibration_ref: Option<String>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Fault {
    pub start: i64,
    pub end: i64,
    pub n: u64,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Newest {
    pub t: i64,
    pub origin: String,
    pub calibration_ref: Option<String>,
}

/// One sample, or the mean of the samples in a bucket.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Point {
    pub t: i64,
    pub v: f64,
    pub s: usize,
    pub last: Option<i64>,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub n: Option<u64>,
    pub gap: Option<String>,
    pub breaks: Option<u32>,
}

impl Point {
    /// Whether the line runs on from the previous point. Announced sleep between
    /// two readings is the Node's normal cadence, not missing data.
    pub fn joined(&self) -> bool {
        self.gap.is_none() || self.after_sleep()
    }
    pub fn after_sleep(&self) -> bool {
        self.gap.as_deref() == Some("sleep")
    }
    pub fn until(&self) -> i64 {
        self.last.unwrap_or(self.t)
    }
    pub fn mid(&self) -> i64 {
        self.t + (self.until() - self.t) / 2
    }
    pub fn low(&self) -> f64 {
        self.min.unwrap_or(self.v)
    }
    pub fn high(&self) -> f64 {
        self.max.unwrap_or(self.v)
    }
}

pub fn millis(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.timestamp_millis())
}

pub fn rfc3339(ms: i64) -> String {
    DateTime::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
        .unwrap_or_default()
}

impl Sample {
    pub fn valid(&self) -> Option<f64> {
        let (unit, min, max) = match self.kind.as_str() {
            "soil_moisture" => ("vwc_percent", 0., 100.),
            "soil_temperature" => ("celsius", -20., 80.),
            "soil_ec" => ("us_cm", 0., 20000.),
            // The Hub checked the unit and range of the other known kinds.
            _ => (self.unit.as_str(), f64::MIN, f64::MAX),
        };
        self.value.as_ref()?.as_f64().filter(|v| {
            self.unit == unit
                && (min..=max).contains(v)
                && matches!(self.quality.as_str(), "ok" | "suspect" | "uncalibrated")
                && millis(&self.received_at).is_some()
        })
    }
}

impl Series {
    pub fn window(&self) -> Option<(i64, i64)> {
        let window = (millis(&self.start)?, millis(&self.end)?);
        (window.0 < window.1
            && millis(&self.as_of).is_some()
            && self.bucket_seconds >= 0
            && (1..=86400).contains(&self.interval_seconds)
            && self.stale_after_seconds > 0)
            .then_some(window)
    }

    /// Silence longer than this is a gap. Hub applies the same limit.
    pub fn join_ms(&self) -> i64 {
        self.interval_seconds * 1500
    }

    /// Converts the raw 24 hour response of an older Hub, with the same rules
    /// as the `series` route: leave out and break, never fill.
    pub fn from_history(history: History, start: i64, end: i64) -> Option<Self> {
        let mut out = Self {
            start: rfc3339(start),
            end: rfc3339(end),
            as_of: history.as_of,
            bucket_seconds: 0,
            interval_seconds: history.interval_seconds,
            stale_after_seconds: history.stale_after_seconds,
            streams: Vec::new(),
            events: Events::default(),
            legacy: true,
            // A Hub that does not say where it cut returned the newest rows.
            complete_from: history.complete_from.or_else(|| {
                let oldest = history.measurements.first();
                oldest
                    .filter(|_| history.truncated)
                    .map(|r| r.received_at.clone())
            }),
            first_sample_at: None,
            coarser: Vec::new(),
        };
        out.window()?;
        let join = out.join_ms();
        // Per stream: an excluded row since the last point, and a running fault.
        let mut state: Vec<(bool, bool)> = Vec::new();
        for row in history.measurements {
            let Some(t) = millis(&row.received_at).filter(|t| (start..=end).contains(t)) else {
                continue;
            };
            let value = row.valid();
            let found = out.streams.iter().position(|s| {
                s.kind == row.kind && s.point == row.point && s.sensor_id == row.sensor_id
            });
            let index = found.unwrap_or_else(|| {
                out.streams.push(Stream {
                    sensor_id: row.sensor_id.clone(),
                    point: row.point.clone(),
                    kind: row.kind.clone(),
                    unit: Some(row.unit.clone()),
                    ..Stream::default()
                });
                state.push((false, false));
                out.streams.len() - 1
            });
            let (stream, (broken, in_fault)) = (&mut out.streams[index], &mut state[index]);
            let origin = row.origin.unwrap_or_default();
            let reason = match (origin.as_str(), row.quality.as_str(), value) {
                ("live", "fault", _) => Some("fault"),
                ("live", "suspect", _) => Some("suspect"),
                ("live", _, None) => Some("invalid"),
                ("live", ..) => None,
                _ => Some("replay"),
            };
            stream.newest = Some(Newest {
                t,
                origin,
                calibration_ref: row.calibration_ref.clone(),
            });
            let Some(v) = value.filter(|_| reason.is_none()) else {
                let reason = reason.unwrap_or("invalid");
                *stream.excluded.entry(reason.into()).or_default() += 1;
                *broken = true;
                let continues = std::mem::replace(in_fault, reason == "fault");
                match stream.faults.last_mut() {
                    Some(run) if *in_fault && continues => (run.end, run.n) = (t, run.n + 1),
                    _ if *in_fault => stream.faults.push(Fault {
                        start: t,
                        end: t,
                        n: 1,
                    }),
                    _ => {}
                }
                continue;
            };
            *in_fault = false;
            let scale = Scale {
                quality: row.quality,
                calibration_ref: row.calibration_ref,
            };
            let s = match stream.scales.iter().position(|known| *known == scale) {
                Some(s) => s,
                None => {
                    stream.scales.push(scale);
                    stream.scales.len() - 1
                }
            };
            let gap = stream.points.last().and_then(|p| {
                if *broken {
                    Some("excluded")
                } else if t - p.t > join {
                    Some("silence")
                } else {
                    (p.s != s).then_some("scale")
                }
            });
            *broken = false;
            let stats = stream.stats.get_or_insert(Stats {
                count: 0,
                min: v,
                max: v,
                avg: 0.,
            });
            stats.count += 1;
            stats.min = stats.min.min(v);
            stats.max = stats.max.max(v);
            stats.avg += (v - stats.avg) / stats.count as f64;
            stream.points.push(Point {
                t,
                v,
                s,
                last: None,
                min: None,
                max: None,
                n: None,
                gap: gap.map(Into::into),
                breaks: None,
            });
        }
        Some(out)
    }
}

/// One plotted stream. An empty sensor marks a quantity the Node lacks.
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    /// Index into `QUANTITIES`, or its length for an unknown kind.
    rank: usize,
    pub kind: String,
    pub point: String,
    pub sensor: String,
    /// As sent, for an unknown kind only.
    sent_unit: String,
}

impl Key {
    pub fn new(kind: &str, point: &str, sensor: &str) -> Self {
        Self {
            rank: QUANTITIES
                .iter()
                .position(|q| q.kind == kind)
                .unwrap_or(QUANTITIES.len()),
            kind: kind.into(),
            point: point.into(),
            sensor: sensor.into(),
            sent_unit: String::new(),
        }
    }
    pub fn matches(&self, kind: &str, point: &str, sensor: Option<&str>) -> bool {
        self.kind == kind && self.point == point && self.sensor == sensor.unwrap_or("")
    }
    pub fn absent(&self) -> bool {
        self.point.is_empty()
    }
    pub fn soil(&self) -> bool {
        SOIL.contains(&self.kind.as_str())
    }
    fn known(&self) -> Option<&'static Quantity> {
        QUANTITIES.get(self.rank)
    }
    pub fn title(&self) -> String {
        quantity_title(&self.kind)
    }
    pub fn unit(&self) -> String {
        self.known().map_or_else(
            || crate::measurements::unit_label(&self.sent_unit),
            |q| q.unit.into(),
        )
    }
    pub fn css(&self) -> &'static str {
        self.known().map_or("q-other", |q| q.css)
    }
    /// The smallest axis height, and whether the axis stops at zero.
    pub fn axis(&self) -> (f64, bool) {
        self.known()
            .map_or((1., false), |q| (q.least, q.not_negative))
    }
    /// The large reading on a card.
    pub fn reading(&self, v: f64) -> String {
        match self.known() {
            Some(q) => decimal(format!("{v:.*}", q.decimals)),
            None => brief(v),
        }
    }
}

/// A card and a chart for each numeric quantity a Node declares, has sent last or
/// has history of. Soil quantities it lacks are shown as missing, unless the Node
/// measures only other things.
pub fn keys(node: &Node, latest: &[Sample], series: &[Stream]) -> Vec<Key> {
    let known = |kind: &str| QUANTITIES.iter().any(|q| q.kind == kind);
    let mut out = std::collections::BTreeSet::new();
    // An unknown kind counts once a number has arrived.
    for s in &node.sensors {
        for kind in s.kinds.iter().filter(|k| known(k)) {
            out.insert(Key::new(kind, &s.point, &s.sensor_id));
        }
    }
    let numeric = |r: &&Sample| {
        known(&r.kind)
            || !SWITCHES.contains(&r.kind.as_str())
                && r.value.as_ref().is_some_and(serde_json::Value::is_number)
    };
    for r in latest.iter().filter(numeric) {
        out.insert(Key::new(
            &r.kind,
            &r.point,
            r.sensor_id.as_deref().unwrap_or(""),
        ));
    }
    for s in series
        .iter()
        .filter(|s| known(&s.kind) || !s.points.is_empty())
    {
        out.insert(Key::new(
            &s.kind,
            &s.point,
            s.sensor_id.as_deref().unwrap_or(""),
        ));
    }
    if out.is_empty() || out.iter().any(Key::soil) {
        for kind in SOIL {
            if !out.iter().any(|k| k.kind == kind) {
                out.insert(Key::new(kind, "", ""));
            }
        }
    }
    let unit = |k: &Key| {
        let sample = latest
            .iter()
            .find(|r| k.matches(&r.kind, &r.point, r.sensor_id.as_deref()))
            .map(|r| r.unit.clone());
        sample.or_else(|| {
            series
                .iter()
                .find(|s| k.matches(&s.kind, &s.point, s.sensor_id.as_deref()))
                .and_then(|s| s.unit.clone())
        })
    };
    out.into_iter()
        .map(|mut k| {
            if k.known().is_none() {
                k.sent_unit = unit(&k).unwrap_or_default();
            }
            k
        })
        .collect()
}

// Current status identifies the adapter, not the provenance of every past row.
// Never use the Node ID (which users can reuse) or MQTT origin as evidence.
pub fn source(
    version: Option<&str>,
    point: &str,
    id: &str,
    sensor: Option<&Sensor>,
) -> &'static str {
    if point == "m9-bench" {
        return "Bench simulation";
    }
    let Some(version) = version else {
        return "Source unknown";
    };
    if point == "default"
        && matches!(id, "soil-0" | "ec-0")
        && version.split('.').count() == 3
        && version.split('.').all(|n| n.parse::<u32>().is_ok())
    {
        return "Simulator";
    }
    if version.starts_with("rhizo-node-")
        && point == id
        && id
            .strip_prefix("soil-")
            .and_then(|a| a.parse::<u8>().ok())
            .is_some_and(|a| (1..=254).contains(&a))
        && let Some(s) = sensor
    {
        if SOIL.iter().all(|k| s.kinds.iter().any(|v| v == k)) {
            return "SEN0601 hardware (inferred)";
        }
        if s.kinds == ["soil_moisture"] {
            return "Simulated adapter";
        }
    }
    "Source unknown"
}

/// `source`, with a check against the samples. The fake and real adapters can
/// reuse a moisture stream, but a real register read, even a failed one, always
/// emits all three channels together.
pub fn stream_source(node: &Node, latest: &[Sample], key: &Key) -> &'static str {
    let sensor = node
        .sensors
        .iter()
        .find(|s| s.sensor_id == key.sensor && s.point == key.point);
    let label = source(
        node.firmware_version.as_deref(),
        &key.point,
        &key.sensor,
        sensor,
    );
    let sample = latest
        .iter()
        .find(|r| key.matches(&r.kind, &r.point, r.sensor_id.as_deref()));
    let complete = |r: &Sample| {
        SOIL.iter().all(|k| {
            latest.iter().any(|other| {
                other.kind == *k
                    && other.sensor_id == r.sensor_id
                    && other.point == r.point
                    && other.received_at == r.received_at
            })
        })
    };
    if label.starts_with("SEN0601") && sample.is_some_and(|r| !complete(r)) {
        "Source unknown"
    } else {
        label
    }
}

/// CSS class and short badge text for a source label.
pub fn source_badge(label: &str) -> (&'static str, &'static str) {
    if label.starts_with("SEN0601") {
        ("hardware", t("real_source"))
    } else if label == "Source unknown" {
        ("unknown", t("unknown_source"))
    } else {
        ("simulator", t("simulated"))
    }
}

/// Text and tone for a recorded event. `None` is not shown on charts.
pub fn event_label(kind: &str) -> Option<(&'static str, &'static str)> {
    Some(match kind {
        "offline" => (t("disconnect"), "bad"),
        "stale" => (t("stale_event"), "bad"),
        "node.isolated" => (t("isolation"), "bad"),
        "node_wake_missed" => (t("missed"), "bad"),
        "sensor_invalid" => (t("rejected"), "bad"),
        "online" => (t("connect"), "good"),
        "node.reconciled" => (t("reconciled"), "good"),
        "node_restart" => (t("restart"), "note"),
        "boot" => (t("boot"), "note"),
        "node_slept" => (t("sleep"), "note"),
        "node_woke" => (t("wake"), "note"),
        "power_save_on" => (t("save_on"), "note"),
        "power_save_off" => (t("save_off"), "note"),
        "node_shutdown" => (t("shutdown_event"), "note"),
        "history_unavailable" => (t("history_gap"), "bad"),
        "rain_started" => (t("rain_ev_started"), "note"),
        "rain_ended" => (t("rain_ev_ended"), "note"),
        "rain_sensor_fault" => (t("rain_ev_fault"), "bad"),
        "watering_postponed_rain" => (t("rain_ev_postponed"), "note"),
        "watering_skipped_rain" => (t("rain_ev_skipped"), "note"),
        "watering_resumed" => (t("rain_ev_resumed"), "good"),
        _ => return None,
    })
}

impl Event {
    /// The boot and restart rows of one reboot share a receipt time.
    pub fn repeats(&self, others: &[Event]) -> bool {
        self.kind == "boot"
            && others
                .iter()
                .any(|e| e.kind == "node_restart" && (e.t - self.t).abs() < 2000)
    }
    pub fn reason(&self) -> String {
        self.detail
            .as_ref()
            .and_then(|d| d["reason"].as_str().or(d["kind"].as_str()))
            .unwrap_or_default()
            .replace('_', " ")
    }
}

/// Nodes report 32-bit values. Print what was reported, without the digits
/// that widening to 64 bits adds.
pub fn exact(v: f64) -> String {
    decimal((v as f32).to_string())
}

/// At most two decimals, for the summary above a chart.
pub fn brief(v: f64) -> String {
    decimal(((v * 100.).round() / 100.).to_string())
}

pub fn mean(key: &Key, v: f64) -> String {
    if key.kind == "soil_ec" {
        decimal(format!("{v:.1}"))
    } else {
        decimal(format!("{v:.2}"))
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn notice_names_only_the_matching_node() {
        let lookup = |id: &str| (id == "node-86d3d4").then(|| "D01-N02 P2 Thor".into());
        assert_eq!(
            notice_label("node-86d3d4", lookup),
            "node-86d3d4 (D01-N02 P2 Thor)"
        );
        assert_eq!(
            notice_label("[SIM] node-86d3d4 / pump", lookup),
            "[SIM] node-86d3d4 (D01-N02 P2 Thor) / pump"
        );
        assert_eq!(notice_label("other", lookup), "other");
        assert_eq!(notice_label("node", |_| Some(" ".into())), "node");
        assert_eq!(notice_label("node", |id| Some(id.into())), "node");
    }

    pub fn row(second: i64, value: Option<f64>, quality: &str, origin: &str) -> Sample {
        Sample {
            sensor_id: Some("s".into()),
            point: "p".into(),
            kind: "soil_ec".into(),
            value: value.map(Into::into),
            unit: "us_cm".into(),
            quality: quality.into(),
            received_at: rfc3339(second * 1000),
            age_seconds: None,
            calibration_ref: None,
            origin: Some(origin.into()),
        }
    }

    pub fn converted(rows: Vec<Sample>, interval: i64) -> Series {
        let history = History {
            as_of: rfc3339(600_000),
            interval_seconds: interval,
            stale_after_seconds: 900,
            truncated: false,
            complete_from: None,
            measurements: rows,
        };
        Series::from_history(history, 0, 600_000).unwrap()
    }

    #[test]
    fn only_a_declared_three_channel_node_is_hardware() {
        let mut sensor = Sensor {
            sensor_id: "soil-1".into(),
            point: "soil-1".into(),
            kinds: vec!["soil_moisture".into()],
            healthy: true,
            present: true,
            errors: 0,
            calibrated: None,
        };
        let node = Some("rhizo-node-0.1.0");
        assert_eq!(
            source(node, "soil-1", "soil-1", Some(&sensor)),
            "Simulated adapter"
        );
        sensor.kinds = SOIL.map(String::from).to_vec();
        assert!(source(node, "soil-1", "soil-1", Some(&sensor)).starts_with("SEN0601"));
        assert_eq!(
            source(None, "soil-1", "soil-1", Some(&sensor)),
            "Source unknown"
        );
        assert_eq!(source(Some("0.1.0"), "default", "ec-0", None), "Simulator");
        assert_eq!(source(node, "m9-bench", "", None), "Bench simulation");
        assert_eq!(source_badge("Bench simulation").0, "simulator");
    }

    #[test]
    fn a_new_sensor_gets_a_chart_without_a_change_here() {
        let node = |sensors: &str| -> Node {
            serde_json::from_str(&format!(
                r#"{{"node_id":"n","status":"online","connectivity":"connected","stale":false,"sensors":[{sensors}]}}"#
            ))
            .unwrap()
        };
        let lux = r#"{"sensor_id":"lux-0","point":"canopy","kinds":["illuminance"],"healthy":true,"present":true,"errors":0}"#;
        let soil = r#"{"sensor_id":"soil-1","point":"soil-1","kinds":["soil_moisture"],"healthy":true,"present":true,"errors":0}"#;
        let kinds = |keys: &[Key]| keys.iter().map(|k| k.kind.clone()).collect::<Vec<_>>();
        assert_eq!(kinds(&keys(&node(lux), &[], &[])), ["illuminance"]);
        assert_eq!(kinds(&keys(&node(""), &[], &[])), SOIL);
        let mut uv = row(0, Some(5.5), "ok", "live");
        (uv.kind, uv.unit) = ("uv_index".into(), "index".into());
        let mut leak = uv.clone();
        (leak.kind, leak.value) = ("leak_state".into(), Some(false.into()));
        let all = keys(&node(&format!("{lux},{soil}")), &[uv, leak], &[]);
        assert_eq!(
            kinds(&all),
            [
                "soil_moisture",
                "soil_temperature",
                "soil_ec",
                "illuminance",
                "uv_index"
            ]
        );
        let last = all.last().unwrap();
        assert_eq!(
            (last.title(), last.unit()),
            ("uv_index".into(), "index".into())
        );
        assert!(all[1].absent() && !all[3].absent());
    }

    #[test]
    fn unrelated_boolean_streams_do_not_break_soil_decoding() {
        let row: Sample = serde_json::from_str(r#"{"point":"tray","kind":"leak_state","unit":"boolean","value":false,"quality":"ok","received_at":"1970-01-01T00:00:00Z"}"#).unwrap();
        assert!(row.valid().is_none());
    }

    #[test]
    fn older_hub_rows_keep_gaps_faults_and_replay_apart() {
        let series = converted(
            vec![
                row(0, Some(0.), "ok", "live"),
                row(10, Some(10.), "ok", "live"),
                row(20, None, "fault", "live"),
                row(30, None, "fault", "live"),
                row(40, Some(20.), "ok", "live"),
                row(90, Some(30.), "ok", "live"),
                row(100, Some(30.), "uncalibrated", "live"),
                row(110, Some(999.), "ok", "replay"),
            ],
            10,
        );
        let stream = &series.streams[0];
        let gaps: Vec<_> = stream.points.iter().map(|p| p.gap.as_deref()).collect();
        assert_eq!(
            gaps,
            [None, None, Some("excluded"), Some("silence"), Some("scale")]
        );
        assert_eq!(stream.faults.len(), 1);
        assert_eq!(stream.faults[0].n, 2);
        assert_eq!(stream.excluded["replay"], 1);
        let stats = stream.stats.as_ref().unwrap();
        assert_eq!((stats.count, stats.min, stats.max), (5, 0., 30.));
        assert!((stats.avg - 18.).abs() < 1e-9);
        assert_eq!(stream.newest.as_ref().unwrap().origin, "replay");
    }

    #[test]
    fn a_wrong_unit_is_not_a_reading() {
        let mut sample = row(0, Some(5.), "ok", "live");
        assert_eq!(sample.valid(), Some(5.));
        sample.unit = "celsius".into();
        assert!(sample.valid().is_none());
        assert!(
            converted(vec![sample], 10).streams[0]
                .excluded
                .contains_key("invalid")
        );
    }

    #[test]
    fn reported_values_are_printed_without_widening_noise() {
        assert_eq!(exact(15.699999809265137), "15.7");
        assert_eq!(exact(184.), "184");
        assert_eq!(brief(41.033394), "41.03");
    }

    #[test]
    fn one_reboot_is_one_marker_and_unknown_kinds_have_none() {
        let event = |kind: &str, t| Event {
            t,
            kind: kind.into(),
            ..Event::default()
        };
        let all = [event("boot", 1000), event("node_restart", 1200)];
        assert!(all[0].repeats(&all));
        assert!(!event("boot", 90_000).repeats(&all));
        assert!(event_label("reconciling").is_none());
    }
}
