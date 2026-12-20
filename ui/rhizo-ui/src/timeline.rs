//! Timeline events and how they are named, grouped and placed. Pure.
use crate::model::{Event, event_label, millis};
use serde::Deserialize;

/// (id, name). The order is also the priority when markers merge.
pub const CATEGORIES: [(&str, &str); 6] = [
    ("automatic_watering", "Automatic watering"),
    ("manual_watering", "Manual device watering"),
    ("external_watering", "Manual external watering"),
    ("suspected_watering", "Suspected watering"),
    ("weather", "Weather"),
    ("other", "Other events"),
];

/// The event types Edge knows, from `GET /event-types`. Names, icons and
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
            _ => Err(format!("{} must be a number.", self.label)),
        }
    }
}

#[derive(Clone, PartialEq, Deserialize)]
pub struct Timeline {
    pub watering_detector: String,
    pub truncated: bool,
    pub items: Vec<Item>,
}

/// Type, origin and verification are separate facts, as Edge sends them.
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
}

impl Item {
    fn device(e: &Event) -> Self {
        Self {
            id: format!("device:{}:{}", e.t, e.kind),
            source: "device_events".into(),
            category: "other".into(),
            kind: e.kind.clone(),
            origin: "device_event".into(),
            verification: "recorded".into(),
            time_basis: "edge_clock".into(),
            detail: Some(e.reason()).filter(|r| !r.is_empty()),
            t: e.t,
            quantity: (e.kind == "sensor_invalid")
                .then(|| e.detail.as_ref()?["kind"].as_str().map(Into::into))
                .flatten(),
            ..Self::default()
        }
    }

    pub fn title(&self) -> String {
        if let Some(label) = &self.label {
            return label.clone();
        }
        match (self.kind.as_str(), self.category.as_str()) {
            ("pump_run", "automatic_watering") => "Automatic watering",
            ("pump_run", "manual_watering") => "Manual device watering",
            ("pump_run", _) => "Pump run, cause unknown",
            ("pump_calibration", _) => "Pump calibration run",
            ("suspected_watering", _) => "Suspected watering",
            (kind, _) => event_label(kind).map_or("Event", |(name, _)| name),
        }
        .into()
    }

    /// The icon of this type, or of its category.
    pub fn icon(&self) -> &str {
        self.icon.as_deref().unwrap_or(&self.category)
    }

    pub fn origin_text(&self) -> &'static str {
        match self.origin.as_str() {
            "edge_automation" => "Edge automation",
            "offline_automation" => "Device automation while offline",
            "user" => "User",
            "detector" => "Moisture detector",
            "external" => "External source",
            "device_event" => "Device event log",
            _ => "Unknown origin",
        }
    }

    pub fn verification_text(&self) -> &'static str {
        match self.verification.as_str() {
            "device_confirmed" => "Confirmed by the device",
            "interrupted" => "Interrupted, amount unknown",
            "user_reported" => "Reported by you",
            "suspected" => "Suspected, not confirmed",
            "user_confirmed" => "Confirmed by you",
            "dismissed" => "Dismissed",
            "recorded" => "Recorded",
            "source_reported" => "Reported by the source, not checked",
            _ => "Not verified",
        }
    }

    /// Why the time may be off, for times nobody measured directly.
    pub fn time_note(&self) -> Option<&'static str> {
        Some(match self.time_basis.as_str() {
            "result_receipt" => "Start worked out from the run time and the device report",
            "command_sent" => "Time of the command. The run itself was not timed",
            "reconnect_time" => "The device had no clock. This is when it reconnected",
            "sensor_data" => "Time estimated from the moisture readings",
            _ => return None,
        })
    }

    pub fn dismissed(&self) -> bool {
        self.verification == "dismissed"
    }

    pub fn concerns(&self, quantity: &str) -> bool {
        self.quantity.as_deref().is_none_or(|q| q == quantity)
    }

    /// "40 mL", or for a pump run also what was asked for.
    pub fn amount(&self) -> Option<String> {
        let ml = |v: f64| crate::model::brief(v);
        match (self.volume_ml, self.requested_ml) {
            (Some(v), Some(asked)) if (v - asked).abs() >= 0.5 => {
                Some(format!("{} of {} mL", ml(v), ml(asked)))
            }
            (Some(v), _) => Some(format!("{} mL", ml(v))),
            (None, Some(asked)) => Some(format!("{} mL requested", ml(asked))),
            (None, None) => None,
        }
    }
}

/// "8 s", "5 min", "1 h 30 min".
pub fn span_label(ms: i64) -> String {
    let s = (ms + 500) / 1000;
    match s {
        0 => format!("{ms} ms"),
        1..60 => format!("{s} s"),
        60..3600 if s % 60 == 0 => format!("{} min", s / 60),
        60..3600 => format!("{} min {} s", s / 60, s % 60),
        3600..86400 if s / 60 % 60 == 0 => format!("{} h", s / 3600),
        3600..86400 => format!("{} h {} min", s / 3600, s / 60 % 60),
        _ => format!("{} d {} h", s / 86400, s / 3600 % 24),
    }
}

/// One list in time order from the timeline and the device event log.
pub fn merge(timeline: Option<&Timeline>, device: &[Event]) -> Vec<Item> {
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
    out.extend(device.iter().map(Item::device));
    out.sort_by_key(|i| i.t);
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
        match out.last_mut() {
            Some(c) if left - c.left < apart => {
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
            "verification":"device_confirmed", "start":start, "time_basis":"result_receipt",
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
        let device = [Event {
            t: 10_000,
            kind: "device_restart".into(),
            detail: None,
        }];
        let all = merge(Some(&timeline), &device);
        assert_eq!(all.len(), 3);
        let c = cluster(&all, (0, 100_000), 2.);
        assert_eq!(c.len(), 2);
        assert_eq!((c[0].items.len(), c[0].category), (2, "external_watering"));
        assert_eq!((c[1].left, c[1].category), (50., "automatic_watering"));
        assert!(cluster(&all, (60_000, 70_000), 2.).is_empty());
    }

    #[test]
    fn names_follow_provenance_and_never_upgrade_a_guess() {
        let mut i = item("automatic_watering", "1970-01-01T00:00:00Z");
        assert_eq!(i.title(), "Automatic watering");
        i.category = "manual_watering".into();
        assert_eq!(i.title(), "Manual device watering");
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
