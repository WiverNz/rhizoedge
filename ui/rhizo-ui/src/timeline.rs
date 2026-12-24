//! Timeline events and how they are named, grouped and placed. Pure.
use crate::i18n::{known, t as tr};
use crate::model::{Event, event_label, millis};
use serde::Deserialize;

/// (id, name). The order is also the priority when markers merge.
pub const CATEGORIES: [(&str, &str); 10] = [
    ("automatic_watering", "auto"),
    ("manual_watering", "manual"),
    ("external_watering", "external"),
    ("suspected_watering", "suspected"),
    ("weather", "weather"),
    ("node_lifecycle", "lifecycle"),
    ("recovery", "recovery"),
    ("connectivity", "connectivity"),
    ("lighting", "g_lighting"),
    ("other", "other_events"),
];

/// Filter groups: (id, name, icon, categories). A group chip shows or hides
/// all of its categories at once; each category keeps its own chip. Only the
/// categories are saved, so a stored filter stays valid if groups change.
pub const GROUPS: [(&str, &str, &str, &[&str]); 5] = [
    (
        "watering",
        "group_watering",
        "automatic_watering",
        &[
            "automatic_watering",
            "manual_watering",
            "external_watering",
            "suspected_watering",
        ],
    ),
    ("weather", "weather", "weather", &["weather"]),
    (
        "node",
        "group_node",
        "node_lifecycle",
        &["node_lifecycle", "connectivity", "recovery"],
    ),
    ("lighting", "g_lighting", "lighting", &["lighting"]),
    ("other", "other_events", "other", &["other"]),
];

/// The charts a grow-light event belongs on.
pub const LIGHT_QUANTITIES: [&str; 6] = [
    "ppfd",
    "illuminance",
    "light_output",
    "load_power",
    "load_current",
    "load_voltage",
];

/// What the Node and the Hub record about the Node itself.
pub const RECORDED: [&str; 3] = ["node_lifecycle", "connectivity", "recovery"];
/// Node events further apart than this start a new episode, unless the
/// Node is still away.
pub const EPISODE_GAP_MS: i64 = 120_000;
/// No episode is longer, so a Node that never comes back is not one marker.
pub const EPISODE_MAX_MS: i64 = 86_400_000;

/// The event types Hub knows, from `GET /event-types`. Names, icons and
/// details live there, so a new type needs no change in this app.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Registry {
    pub types: Vec<EventType>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct EventType {
    pub id: String,
    pub label: String,
    pub recordable: bool,
    pub volume: bool,
    pub needs_note: bool,
    pub fields: Vec<Field>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Field {
    pub id: String,
    pub label: String,
    /// `number`, `text` or `choice`. Anything newer is entered as text.
    pub kind: String,
    #[serde(default)]
    pub unit: String,
    #[serde(default)]
    pub options: Vec<Choice>,
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
}

impl Field {
    /// The entered text as the value to send. `None` when left empty.
    pub fn value(&self, text: &str) -> Result<Option<serde_json::Value>, String> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(None);
        }
        if self.kind != "number" {
            return Ok(Some(text.into()));
        }
        match text.replace(',', ".").parse::<f64>() {
            Ok(v) if v.is_finite() => Ok(Some(v.into())),
            _ => Err(msg!("numeric", known(&self.label))),
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Timeline {
    pub watering_detector: String,
    pub truncated: bool,
    pub items: Vec<Item>,
}

/// Type, origin and verification are separate facts, as Hub sends them.
#[derive(Clone, Default, PartialEq, Deserialize)]
pub struct Item {
    pub id: String,
    pub source: String,
    pub category: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub origin: String,
    pub verification: String,
    pub start: String,
    pub end: Option<String>,
    pub duration_ms: Option<i64>,
    pub time_basis: String,
    pub uncertainty_ms: Option<i64>,
    pub volume_ml: Option<f64>,
    pub requested_ml: Option<f64>,
    pub detail: Option<String>,
    pub note: Option<String>,
    pub plant_id: Option<String>,
    pub sensor_id: Option<String>,
    pub point: Option<String>,
    pub editable: bool,
    pub reviewable: bool,
    pub revision: Option<i64>,
    pub evidence: Option<serde_json::Value>,
    /// Name, icon and readable details from the registry.
    pub label: Option<String>,
    pub icon: Option<String>,
    pub details: Option<serde_json::Value>,
    pub details_text: Option<Vec<String>>,
    /// Parsed `start` and `end`.
    #[serde(skip)]
    pub t: i64,
    #[serde(skip)]
    pub until: Option<i64>,
    /// Set when the event concerns a single quantity.
    #[serde(skip)]
    pub quantity: Option<String>,
    /// The quantities whose charts show it, such as a lamp's light run on the
    /// light and power charts. Empty: every chart, or `quantity`.
    #[serde(default)]
    pub quantities: Vec<String>,
    /// The start of the restart, reconnection or sleep this Node event
    /// belongs to. Its events share one marker.
    #[serde(skip)]
    pub episode: Option<i64>,
    /// For an event that took the Node away, how long until it was back.
    #[serde(skip)]
    pub away_ms: Option<i64>,
}

impl Item {
    fn node(e: &Event) -> Self {
        let kind = e.typed.clone().unwrap_or_else(|| e.kind.clone());
        let category = e
            .category
            .as_deref()
            .filter(|c| CATEGORIES.iter().any(|(id, _)| id == c))
            .unwrap_or("other");
        let detail = match kind.as_str() {
            // Its own reason, as the Node reported it: never a guess.
            "node_restart" => e
                .detail
                .as_ref()
                .and_then(|d| d["reason"].as_str())
                .map(|r| crate::i18n::message("restart_reason", &[&wake_reason(r)])),
            "node_shutdown" => None,
            _ => Some(e.reason()).filter(|r| !r.is_empty()),
        };
        Self {
            id: format!("node:{}:{}", e.t, e.kind),
            source: "node_events".into(),
            category: category.into(),
            kind,
            icon: e.icon.clone(),
            details: e.detail.clone(),
            origin: "node_event".into(),
            verification: "recorded".into(),
            time_basis: "hub_clock".into(),
            detail,
            t: e.t,
            quantity: (e.kind == "sensor_invalid")
                .then(|| e.detail.as_ref()?["kind"].as_str().map(Into::into))
                .flatten(),
            quantities: if category == "lighting" {
                LIGHT_QUANTITIES.iter().map(|q| (*q).to_owned()).collect()
            } else {
                Vec::new()
            },
            ..Self::default()
        }
    }

    pub fn title(&self) -> String {
        if let Some(label) = &self.label {
            return known(label).to_owned();
        }
        match (self.kind.as_str(), self.category.as_str()) {
            ("pump_run", "automatic_watering") => tr("auto"),
            ("pump_run", "manual_watering") => tr("manual"),
            ("pump_run", _) => tr("pump"),
            ("pump_calibration", _) => tr("pump_cal"),
            ("suspected_watering", _) => tr("suspected"),
            (kind, _) => event_label(kind).map_or(tr("event"), |(name, _)| name),
        }
        .into()
    }

    /// The icon of this type, or of its category.
    pub fn icon(&self) -> &str {
        self.icon.as_deref().unwrap_or(&self.category)
    }

    pub fn origin_text(&self) -> &'static str {
        match self.origin.as_str() {
            "hub_automation" => tr("hub_auto"),
            "offline_automation" => tr("offline_auto"),
            "user" => tr("user"),
            "detector" => tr("detector"),
            "external" => tr("external_source"),
            "node_event" => tr("log"),
            _ => tr("origin"),
        }
    }

    pub fn verification_text(&self) -> &'static str {
        match self.verification.as_str() {
            "node_confirmed" => tr("node_confirmed"),
            "interrupted" => tr("interrupted"),
            "user_reported" => tr("reported"),
            "suspected" => tr("unconfirmed"),
            "user_confirmed" => tr("confirmed"),
            "dismissed" => tr("dismissed"),
            "recorded" => tr("recorded"),
            "source_reported" => tr("source_report"),
            _ => tr("unverified"),
        }
    }

    /// Why the time may be off, for times nobody measured directly.
    pub fn time_note(&self) -> Option<&'static str> {
        Some(match self.time_basis.as_str() {
            "result_receipt" => tr("receipt"),
            "command_sent" => tr("sent"),
            "reconnect_time" => tr("reconnected"),
            "sensor_data" => tr("estimated"),
            _ => return None,
        })
    }

    pub fn dismissed(&self) -> bool {
        self.verification == "dismissed"
    }

    /// Whether it belongs on a chart of this quantity and, if known, point. A
    /// lamp's run belongs on every light chart, but on an output or power chart
    /// only on its own.
    pub fn concerns_at(&self, quantity: &str, point: Option<&str>) -> bool {
        if !self.quantities.is_empty() {
            let per_lamp = matches!(
                quantity,
                "light_output" | "load_power" | "load_current" | "load_voltage"
            );
            let here = match (per_lamp, self.point.as_deref(), point) {
                (true, Some(mine), Some(chart)) => mine == chart,
                _ => true,
            };
            return here && self.quantities.iter().any(|q| q == quantity);
        }
        self.quantity.as_deref().is_none_or(|q| q == quantity)
    }

    /// "40 mL", or for a pump run also what was asked for.
    pub fn amount(&self) -> Option<String> {
        let ml = |v: f64| crate::model::brief(v);
        match (self.volume_ml, self.requested_ml) {
            (Some(v), Some(asked)) if (v - asked).abs() >= 0.5 => {
                Some(msg!("of", ml(v), ml(asked)))
            }
            (Some(v), _) => Some(format!("{} mL", ml(v))),
            (None, Some(asked)) => Some(msg!("requested", ml(asked))),
            (None, None) => None,
        }
    }
}

/// "8 s", "5 min", "1 h 30 min".
pub fn span_label(ms: i64) -> String {
    let s = (ms + 500) / 1000;
    match s {
        0 => msg!("millis", ms),
        1..60 => msg!("secs", s),
        60..3600 if s % 60 == 0 => msg!("mins", s / 60),
        60..3600 => format!("{} {}", msg!("mins", s / 60), msg!("secs", s % 60)),
        3600..86400 if s / 60 % 60 == 0 => msg!("hours", s / 3600),
        3600..86400 => format!("{} {}", msg!("hours", s / 3600), msg!("mins", s / 60 % 60)),
        _ => format!(
            "{} {}",
            msg!("days_short", s / 86400),
            msg!("hours", s / 3600 % 24)
        ),
    }
}

/// One list in time order from the timeline and the Node event log.
/// A reported wake reason in words. A cold boot is a power-on or a reset; the
/// Node cannot tell which, so neither is claimed.
pub fn wake_reason(reason: &str) -> String {
    match reason {
        "cold_boot" => tr("wake_cold_boot").into(),
        "watchdog" => tr("wake_watchdog").into(),
        "timer" => tr("wake_timer").into(),
        "external" => tr("wake_external").into(),
        other => other.replace('_', " "),
    }
}

fn leaves(kind: &str) -> bool {
    matches!(
        kind,
        "offline" | "stale" | "node.isolated" | "node_shutdown" | "node_slept"
    )
}

fn returns(kind: &str) -> bool {
    matches!(kind, "online" | "node_woke")
}

/// Groups Node events into episodes: what happened around one restart,
/// reconnection or sleep. Events closer than [`EPISODE_GAP_MS`] belong
/// together, and so does everything while the Node is away, up to
/// [`EPISODE_MAX_MS`]. The first event that took it away gets the time until
/// it was back. Other events are left alone. `items` must be in time order.
pub fn episodes(items: &mut [Item]) {
    // (start, last, away, index of the event that took it away)
    let mut open: Option<(i64, i64, bool, Option<usize>)> = None;
    for i in 0..items.len() {
        if items[i].source != "node_events" || !RECORDED.contains(&items[i].category.as_str()) {
            continue;
        }
        let t = items[i].t;
        let joins = open.is_some_and(|(start, last, away, _)| {
            t - start <= EPISODE_MAX_MS && (away || t - last <= EPISODE_GAP_MS)
        });
        let (start, _, mut away, mut left) = if joins {
            open.unwrap_or_default()
        } else {
            (t, t, false, None)
        };
        let kind = items[i].kind.clone();
        if leaves(&kind) && !away {
            away = true;
            left = Some(i);
        } else if returns(&kind) && away {
            if let Some(j) = left.take() {
                items[j].away_ms = Some(t - items[j].t);
                items[j].until = Some(t);
            }
            away = false;
        }
        items[i].episode = Some(start);
        open = Some((start, t, away, left));
    }
}

/// The lines that sum up one episode: how long the Node was away, why it
/// restarted when it said so, what was reconciled, then its events with
/// repeats counted instead of listed.
pub fn summary(items: &[Item]) -> (String, Vec<String>) {
    let has = |kind: &str| items.iter().any(|i| i.kind == kind);
    let title = if has("node_restart") || has("boot") || has("node_shutdown") {
        tr("episode_restart")
    } else if has("node_slept") || has("node_woke") {
        tr("episode_sleep")
    } else {
        tr("episode_connection")
    };
    let mut lines = Vec::new();
    for item in items.iter().filter(|i| leaves(&i.kind)) {
        match item.away_ms {
            Some(ms) if item.kind == "node_slept" => {
                lines.push(crate::i18n::message("asleep_for", &[&span_label(ms)]));
            }
            Some(ms) => lines.push(crate::i18n::message("offline_for", &[&span_label(ms)])),
            None if !items.iter().any(|i| i.t > item.t && returns(&i.kind)) => {
                lines.push(tr("not_back").into());
            }
            None => {}
        }
    }
    lines.extend(
        items
            .iter()
            .filter(|i| i.kind == "node_restart")
            .filter_map(|i| i.detail.clone()),
    );
    let reconciled: i64 = items
        .iter()
        .filter(|i| i.kind == "node.reconciled")
        .filter_map(|i| i.details.as_ref()?["events"].as_i64())
        .sum();
    if reconciled > 0 {
        lines.push(crate::i18n::message("reconciled_n", &[&reconciled]));
    }
    let mut counted: Vec<(String, usize)> = Vec::new();
    for item in items {
        let name = item.title();
        match counted.iter_mut().find(|(n, _)| *n == name) {
            Some((_, n)) => *n += 1,
            None => counted.push((name, 1)),
        }
    }
    lines.extend(counted.into_iter().map(
        |(name, n)| {
            if n > 1 { format!("{name} ×{n}") } else { name }
        },
    ));
    (title.into(), lines)
}

pub fn merge(timeline: Option<&Timeline>, node: &[Event]) -> Vec<Item> {
    let mut out: Vec<Item> = timeline
        .into_iter()
        .flat_map(|t| &t.items)
        .filter_map(|item| {
            Some(Item {
                t: millis(&item.start)?,
                until: item.end.as_deref().and_then(millis),
                ..item.clone()
            })
        })
        .collect();
    out.extend(node.iter().map(Item::node));
    out.sort_by_key(|i| i.t);
    episodes(&mut out);
    out
}

/// A marker for one event, or for several too close to tell apart.
#[derive(Clone, PartialEq)]
pub struct Cluster {
    pub left: f64,
    pub category: &'static str,
    pub items: Vec<Item>,
}

/// Groups events in view so that markers stay at least `apart` percent from
/// each other. The merged marker shows its most important category.
pub fn cluster(items: &[Item], (start, end): (i64, i64), apart: f64) -> Vec<Cluster> {
    let rank = |id: &str| {
        CATEGORIES
            .iter()
            .position(|(c, _)| *c == id)
            .unwrap_or(CATEGORIES.len() - 1)
    };
    let mut out: Vec<Cluster> = Vec::new();
    for item in items.iter().filter(|i| (start..=end).contains(&i.t)) {
        let left = 100. * (item.t - start) as f64 / (end - start) as f64;
        let own = rank(&item.category);
        let same_episode = |c: &Cluster| {
            item.episode.is_some() && c.items.last().and_then(|i| i.episode) == item.episode
        };
        match out.last_mut() {
            // One restart or reconnection is one marker, however far apart.
            Some(c) if left - c.left < apart || same_episode(c) => {
                c.category = CATEGORIES[own.min(rank(c.category))].0;
                c.items.push(item.clone());
            }
            _ => out.push(Cluster {
                left,
                category: CATEGORIES[own].0,
                items: vec![item.clone()],
            }),
        }
    }
    out
}

/// (left, width) in percent of a period, cut to the window.
pub fn band((from, to): (i64, i64), (start, end): (i64, i64)) -> Option<(f64, f64)> {
    let (a, b) = (from.max(start), to.min(end));
    let scale = 100. / (end - start) as f64;
    (a < b).then(|| ((a - start) as f64 * scale, (b - a) as f64 * scale))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(category: &str, start: &str) -> Item {
        serde_json::from_value(serde_json::json!({
            "id":start, "source":"x", "category":category, "type":"pump_run", "origin":"user",
            "verification":"node_confirmed", "start":start, "time_basis":"result_receipt",
            "editable":false, "reviewable":false,
        }))
        .unwrap()
    }

    #[test]
    fn dense_events_merge_and_keep_the_most_important_category() {
        let timeline = Timeline {
            watering_detector: "off".into(),
            truncated: false,
            items: vec![
                item("external_watering", "1970-01-01T00:00:10.500Z"),
                item("automatic_watering", "1970-01-01T00:00:50Z"),
                item("other", "not a time"),
            ],
        };
        let node = [Event {
            t: 10_000,
            kind: "node_restart".into(),
            ..Event::default()
        }];
        let all = merge(Some(&timeline), &node);
        assert_eq!(all.len(), 3);
        let c = cluster(&all, (0, 100_000), 2.);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].items.len(), c[0].category), (2, "external_watering"));
        assert_eq!((c[1].left, c[1].category), (50., "automatic_watering"));
        assert!(cluster(&all, (60_000, 70_000), 2.).is_empty());
    }

    fn recorded(
        t: i64,
        kind: &str,
        typed: &str,
        category: &str,
        detail: serde_json::Value,
    ) -> Event {
        Event {
            t,
            kind: kind.into(),
            detail: Some(detail).filter(|d| !d.is_null()),
            typed: Some(typed.into()),
            category: Some(category.into()),
            icon: None,
        }
    }

    #[test]
    fn a_restart_and_its_reconnection_are_one_episode_with_its_facts() {
        use serde_json::json;
        const MIN: i64 = 60_000;
        let node = [
            recorded(
                0,
                "offline",
                "offline",
                "connectivity",
                json!({"reason":"connection_lost"}),
            ),
            recorded(
                MIN,
                "node.isolated",
                "node.isolated",
                "connectivity",
                json!(null),
            ),
            // A lost connection is not lost power: the restart says why it began.
            recorded(
                9 * MIN,
                "node_restart",
                "node_restart",
                "node_lifecycle",
                json!({"reason":"cold_boot"}),
            ),
            recorded(
                9 * MIN + 500,
                "online",
                "online",
                "connectivity",
                json!(null),
            ),
            recorded(
                9 * MIN + 2000,
                "node.reconciled",
                "node.reconciled",
                "recovery",
                json!({"events":3}),
            ),
            // A quarter of an hour later is something else.
            recorded(
                25 * MIN,
                "offline",
                "offline",
                "connectivity",
                json!({"reason":"connection_lost"}),
            ),
            recorded(
                25 * MIN + 30_000,
                "online",
                "online",
                "connectivity",
                json!(null),
            ),
            recorded(
                26 * MIN,
                "sensor_invalid",
                "sensor_invalid",
                "other",
                json!({"kind":"soil_ec"}),
            ),
        ];
        let all = merge(None, &node);
        let episode: Vec<_> = all.iter().map(|i| i.episode).collect();
        assert_eq!(&episode[..5], &[Some(0); 5]);
        assert_eq!(&episode[5..7], &[Some(25 * MIN); 2]);
        assert_eq!(episode[7], None, "not a Node lifecycle event");
        assert_eq!(
            (all[0].away_ms, all[0].until),
            (Some(9 * MIN + 500), Some(9 * MIN + 500))
        );
        assert_eq!(
            all[1].away_ms, None,
            "the first event that took it away carries the time"
        );
        // Eight minutes apart on a half-hour chart, still one marker.
        let markers = cluster(&all, (0, 30 * MIN), 0.5);
        assert_eq!(
            markers.iter().map(|c| c.items.len()).collect::<Vec<_>>(),
            [5, 2, 1]
        );
        assert_eq!(markers[0].category, "node_lifecycle");
        let (title, lines) = summary(&markers[0].items);
        assert_eq!(title, "Restart");
        assert_eq!(
            lines,
            [
                "Offline for 9 min 1 s",
                "Restart reason: power-on, reset or restart",
                "3 buffered events reconciled",
                "Disconnected",
                "Isolated",
                "Restarted",
                "Connected",
                "Reconciled",
            ]
        );
    }

    #[test]
    fn repeats_are_counted_and_a_node_still_away_is_said_to_be() {
        use serde_json::json;
        let flap: Vec<_> = (0..6)
            .map(|n| {
                let (kind, detail) = if n % 2 == 0 {
                    ("offline", json!({"reason":"connection_lost"}))
                } else {
                    ("online", json!(null))
                };
                recorded(n * 10_000, kind, kind, "connectivity", detail)
            })
            .chain([recorded(
                70_000,
                "offline",
                "node_shutdown",
                "node_lifecycle",
                json!({"reason":"shutdown"}),
            )])
            .collect();
        let all = merge(None, &flap);
        assert!(all.iter().all(|i| i.episode == Some(0)));
        let (title, lines) = summary(&all);
        assert_eq!(title, "Restart");
        assert_eq!(
            lines,
            [
                "Offline for 10 s",
                "Offline for 10 s",
                "Offline for 10 s",
                "Not back yet in this range",
                "Disconnected ×3",
                "Connected ×3",
                "Shut down by the Node",
            ]
        );
        assert_eq!(all[6].title(), "Shut down by the Node");
        assert_eq!(all[6].detail, None, "a shutdown is not a lost connection");
    }

    #[test]
    fn a_lamp_run_shows_on_every_light_chart_but_only_its_own_output_chart() {
        let run = Item {
            quantities: LIGHT_QUANTITIES.iter().map(|q| (*q).to_owned()).collect(),
            point: Some("light-1".into()),
            ..Item::default()
        };
        assert!(run.concerns_at("ppfd", Some("canopy")));
        assert!(run.concerns_at("light_output", Some("light-1")));
        assert!(!run.concerns_at("light_output", Some("light-2")));
        assert!(!run.concerns_at("load_power", Some("light-2")));
        assert!(!run.concerns_at("soil_moisture", None));
    }

    #[test]
    fn every_category_is_in_exactly_one_group() {
        for (id, _) in CATEGORIES {
            let homes = GROUPS.iter().filter(|g| g.3.contains(&id)).count();
            assert_eq!(homes, 1, "{id}");
        }
        assert_eq!(
            GROUPS.iter().map(|g| g.3.len()).sum::<usize>(),
            CATEGORIES.len()
        );
    }

    #[test]
    fn an_older_hub_without_types_shows_other_events_as_before() {
        let old = Event {
            t: 0,
            kind: "node_restart".into(),
            ..Event::default()
        };
        let item = &merge(None, &[old])[0];
        assert_eq!(
            (item.category.as_str(), item.kind.as_str()),
            ("other", "node_restart")
        );
        assert_eq!(item.episode, None);
        assert_eq!(item.detail, None, "no reason is invented");
    }

    #[test]
    fn names_follow_provenance_and_never_upgrade_a_guess() {
        let mut i = item("automatic_watering", "1970-01-01T00:00:00Z");
        assert_eq!(i.title(), "Automatic watering");
        i.category = "manual_watering".into();
        assert_eq!(i.title(), "Manual pump watering");
        i.category = "other".into();
        assert_eq!(i.title(), "Pump run, cause unknown");
        i.kind = "suspected_watering".into();
        i.verification = "suspected".into();
        assert_eq!(i.verification_text(), "Suspected, not confirmed");
        i.verification = "something_new".into();
        assert_eq!(i.verification_text(), "Not verified");
        i.label = Some("Storm".into());
        assert_eq!(i.title(), "Storm");
        assert_eq!(i.icon(), "other", "without an icon the category decides");
        i.icon = Some("storm".into());
        assert_eq!(i.icon(), "storm");
    }

    #[test]
    fn details_are_read_by_kind() {
        let field = |kind: &str| Field {
            id: "wind_kmh".into(),
            label: "Wind".into(),
            kind: kind.into(),
            unit: String::new(),
            options: Vec::new(),
        };
        assert_eq!(field("number").value(" 80,5 "), Ok(Some(80.5.into())));
        assert_eq!(field("number").value("  "), Ok(None));
        assert_eq!(
            field("number").value("fast"),
            Err("Wind must be a number.".into())
        );
        assert_eq!(field("a later kind").value("x"), Ok(Some("x".into())));
    }

    #[test]
    fn spans_and_amounts_are_readable() {
        assert_eq!(span_label(8000), "8 s");
        assert_eq!(span_label(90_000), "1 min 30 s");
        assert_eq!(span_label(5_400_000), "1 h 30 min");
        let mut i = item("manual_watering", "1970-01-01T00:00:00Z");
        i.requested_ml = Some(40.);
        assert_eq!(i.amount().unwrap(), "40 mL requested");
        i.volume_ml = Some(38.25);
        assert_eq!(i.amount().unwrap(), "38.25 of 40 mL");
        assert_eq!(band((-10, 25), (0, 100)), Some((0., 25.)));
        assert_eq!(band((-10, -5), (0, 100)), None);
    }
}
