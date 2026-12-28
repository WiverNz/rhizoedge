//! The registry of annotation types: the one place that names them.
//!
//! The API validates against it, the database stores any id, and the dashboard
//! reads it from `GET /event-types`. A new type is an entry here and needs no
//! schema change. Never remove an id that may be stored. Set `recordable` to
//! false instead, and old events keep their name.
//!
//! **Types starting with `suspected_` are inferences.** The database allows them
//! only together with the verification `suspected` or `dismissed`, and nothing
//! else with those, so no entry here can turn a guess into a fact.
use rhizo_storage::BeginWrite as _;
use serde_json::{Map, Value, json};

/// The prefix the schema ties to an unconfirmed verification.
pub const INFERRED: &str = "suspected_";

/// What the Node itself did: start, restart, shutdown, sleep, wake.
pub const LIFECYCLE: &str = "node_lifecycle";
/// Whether the Hub can reach the Node. Says nothing about its power.
pub const CONNECTIVITY: &str = "connectivity";
/// The Hub catching up on what the Node did while out of reach.
pub const RECOVERY: &str = "recovery";
/// What the grow lights did and whether sensors confirmed it.
pub const LIGHTING: &str = "lighting";
/// Categories of what Nodes and the Hub record. Never a person.
pub const RECORDED: [&str; 4] = [LIFECYCLE, CONNECTIVITY, RECOVERY, LIGHTING];

/// (group, label, categories): a coarser filter over the categories. The
/// dashboard's filter bar mirrors this in `ui/rhizo-ui/src/timeline.rs`.
pub const GROUPS: [(&str, &str, &[&str]); 5] = [
    (
        "watering",
        "Watering",
        &[
            "automatic_watering",
            "manual_watering",
            "external_watering",
            "suspected_watering",
        ],
    ),
    ("weather", "Weather", &["weather"]),
    ("lighting", "Lighting", &[LIGHTING]),
    ("node", "Node", &[LIFECYCLE, CONNECTIVITY, RECOVERY]),
    ("other", "Other", &["other"]),
];

/// The group of a category. One the groups do not name is "other".
#[must_use]
pub fn group_of(category: &str) -> &'static str {
    GROUPS
        .iter()
        .find(|(_, _, members)| members.contains(&category))
        .map_or("other", |(id, _, _)| id)
}

/// What an optional detail may hold.
#[derive(Clone, Copy, Debug)]
pub enum Kind {
    /// A number in a unit, within limits that only catch typing errors.
    Number {
        /// Shown after the number.
        unit: &'static str,
        /// Smallest accepted value.
        min: f64,
        /// Largest accepted value.
        max: f64,
    },
    /// Free text of at most this many characters.
    Text(usize),
    /// One of these (id, label) pairs.
    Choice(&'static [(&'static str, &'static str)]),
}

/// One optional, structured detail of a type.
#[derive(Clone, Copy, Debug)]
pub struct Field {
    /// Key in `details`.
    pub id: &'static str,
    /// Name shown to a person.
    pub label: &'static str,
    /// Accepted values.
    pub kind: Kind,
}

/// One annotation type.
#[derive(Clone, Copy, Debug)]
pub struct EventType {
    /// Stored id. Never reused for another meaning.
    pub id: &'static str,
    /// Name shown to a person.
    pub label: &'static str,
    /// Timeline filter it belongs to.
    pub category: &'static str,
    /// Icon name. A client that does not know it shows a plain marker.
    pub icon: &'static str,
    /// Whether a person may record it.
    pub recordable: bool,
    /// Whether it has a water amount.
    pub volume: bool,
    /// Whether it says nothing without a note.
    pub needs_note: bool,
    /// Optional details.
    pub fields: &'static [Field],
}

const fn plain(id: &'static str, label: &'static str, icon: &'static str) -> EventType {
    EventType {
        id,
        label,
        category: "other",
        icon,
        recordable: true,
        volume: false,
        needs_note: false,
        fields: &[],
    }
}

/// A type only a Node or the Hub records, under the kind it is stored as.
const fn recorded(
    id: &'static str,
    label: &'static str,
    category: &'static str,
    icon: &'static str,
) -> EventType {
    EventType {
        category,
        recordable: false,
        ..plain(id, label, icon)
    }
}

const fn number(
    id: &'static str,
    label: &'static str,
    unit: &'static str,
    range: (f64, f64),
) -> Field {
    Field {
        id,
        label,
        kind: Kind::Number {
            unit,
            min: range.0,
            max: range.1,
        },
    }
}

const TEMPERATURE: Field = number("temperature_c", "Temperature", "°C", (-90., 60.));

/// Every type, in the order the form offers them.
pub const TYPES: &[EventType] = &[
    EventType {
        category: "external_watering",
        volume: true,
        ..plain(
            "external_watering",
            "Manual external watering",
            "watering_can",
        )
    },
    EventType {
        fields: &[
            Field {
                id: "from_location",
                label: "From",
                kind: Kind::Text(100),
            },
            Field {
                id: "to_location",
                label: "To",
                kind: Kind::Text(100),
            },
        ],
        ..plain("plant_moved", "Plant moved", "plant_moved")
    },
    plain("sensor_moved", "Sensor moved", "marker"),
    plain("calibration", "Calibration", "marker"),
    plain("soil_changed", "Soil changed", "marker"),
    plain("maintenance", "Maintenance", "marker"),
    EventType {
        category: "weather",
        fields: &[
            number("wind_kmh", "Wind", "km/h", (0., 500.)),
            number("rain_mm", "Rain", "mm", (0., 2000.)),
            Field {
                id: "hail",
                label: "Hail",
                kind: Kind::Choice(&[("yes", "yes"), ("no", "no")]),
            },
        ],
        ..plain("storm", "Storm", "storm")
    },
    // Rain that the owner saw, for plants with no gauge. It explains a
    // moisture rise like any entered event, and is never shown as measured.
    EventType {
        category: "weather",
        fields: &[number("rain_mm", "Rain", "mm", (0., 2000.))],
        ..plain("rain", "Rain", "rain")
    },
    EventType {
        category: "weather",
        fields: &[
            number("snow_depth_cm", "Snow depth", "cm", (0., 1500.)),
            TEMPERATURE,
        ],
        ..plain("snow", "Snow", "snow")
    },
    EventType {
        category: "weather",
        fields: &[
            Field {
                id: "condition",
                label: "Condition",
                kind: Kind::Choice(&[
                    ("heat", "Heat"),
                    ("frost", "Frost"),
                    ("drought", "Drought"),
                    ("heavy_rain", "Heavy rain"),
                    ("strong_sun", "Strong sun"),
                    ("fog", "Fog"),
                    ("other", "Other"),
                ]),
            },
            TEMPERATURE,
        ],
        ..plain("unusual_weather", "Unusual weather", "weather")
    },
    EventType {
        needs_note: true,
        ..plain("note", "Custom note", "marker")
    },
    EventType {
        category: "suspected_watering",
        recordable: false,
        ..plain("suspected_watering", "Suspected watering", "suspected")
    },
    // What Nodes report, by the kind `node_events` stores. Each needs
    // evidence: `boot` is the first message of a new boot id, `node_restart` a
    // status with a boot id other than the last one (a timer wake is a
    // `node_woke` instead), sleep and wake the Node's own announcement. `offline` is a lost connection (the broker's
    // will): it never means lost power. `node_shutdown` is an offline status
    // the Node itself sent with `reason: "shutdown"`.
    recorded("boot", "Node started", LIFECYCLE, "power"),
    recorded("node_restart", "Node restarted", LIFECYCLE, "restart"),
    recorded(
        "node_shutdown",
        "Shut down by the Node",
        LIFECYCLE,
        "shutdown",
    ),
    recorded(
        "node_slept",
        "Went to sleep as announced",
        LIFECYCLE,
        "sleep",
    ),
    recorded("node_woke", "Woke up", LIFECYCLE, "wake"),
    // The Node reported another power mode than before.
    recorded("power_save_on", "Power saving on", LIFECYCLE, "sleep"),
    recorded("power_save_off", "Power saving off", LIFECYCLE, "wake"),
    recorded(
        "node_wake_missed",
        "Missed its wake-up",
        LIFECYCLE,
        "missed",
    ),
    recorded("online", "Connected", CONNECTIVITY, "connected"),
    recorded("offline", "Connection lost", CONNECTIVITY, "disconnected"),
    recorded("stale", "No recent data", CONNECTIVITY, "stale"),
    recorded(
        "node.isolated",
        "Isolated, working alone",
        CONNECTIVITY,
        "isolated",
    ),
    recorded(
        "node.reconciled",
        "History reconciled",
        RECOVERY,
        "reconciled",
    ),
    recorded(
        "history_unavailable",
        "History not available",
        RECOVERY,
        "history_gap",
    ),
    recorded("sensor_invalid", "Reading rejected", "other", "marker"),
    // A lamp's light run: the Hub's switch log, shown as a band.
    recorded("light_run", "Grow light on", LIGHTING, "light"),
    recorded(
        "light_not_confirmed",
        "Grow light not confirmed",
        LIGHTING,
        "light_warning",
    ),
    recorded("light_verified", "Grow light confirmed", LIGHTING, "light"),
    recorded(
        "light_limit",
        "Grow light limit reached",
        LIGHTING,
        "light_warning",
    ),
    // Rain from a gauge (PRD 190) and what it did to automatic watering.
    recorded("rain_period", "Rain", "weather", "rain"),
    recorded("rain_started", "Rain started", "weather", "rain"),
    recorded("rain_ended", "Rain ended", "weather", "rain"),
    recorded(
        "rain_sensor_fault",
        "Rain gauge fault",
        "weather",
        "rain_warning",
    ),
    recorded(
        "watering_postponed_rain",
        "Watering postponed: rain",
        "weather",
        "rain",
    ),
    recorded(
        "watering_skipped_rain",
        "Watering skipped: rain",
        "weather",
        "rain",
    ),
    recorded("watering_resumed", "Watering resumed", "weather", "rain"),
    // Node cameras (PRD 200): what the picture checks found.
    recorded(
        "camera_picture_missed",
        "Picture missed",
        "other",
        "camera_warning",
    ),
    recorded(
        "camera_picture_dark",
        "Picture too dark",
        "other",
        "camera_warning",
    ),
    recorded(
        "camera_picture_overexposed",
        "Picture overexposed",
        "other",
        "camera_warning",
    ),
    recorded(
        "camera_picture_blurred",
        "Picture blurred",
        "other",
        "camera_warning",
    ),
    recorded(
        "camera_view_changed",
        "Camera view changed",
        "other",
        "camera_warning",
    ),
    recorded("camera_fault", "Camera fault", "other", "camera_warning"),
];

/// The type of a stored Node event, or `None` for a kind that is not
/// shown on the timeline. An offline status names its own reason.
#[must_use]
pub fn for_node_event(kind: &str, detail: Option<&Value>) -> Option<&'static EventType> {
    let reason = detail.and_then(|d| d["reason"].as_str());
    let id = match (kind, reason) {
        ("offline", Some("shutdown")) => "node_shutdown",
        _ => kind,
    };
    find(id).filter(|t| !t.recordable && !t.id.starts_with(INFERRED))
}

/// Rewrites the `event_types` table from the registry, in one transaction, so
/// SQL classifies events exactly as this build does.
///
/// # Errors
///
/// If the database refuses the write.
pub async fn sync(pool: &sqlx::SqlitePool) -> Result<(), sqlx::Error> {
    let mut tx = pool.begin_write().await?;
    sqlx::query("DELETE FROM event_types")
        .execute(&mut *tx)
        .await?;
    for t in TYPES {
        sqlx::query("INSERT INTO event_types(type_id,label,category,category_group,icon,recordable) VALUES(?,?,?,?,?,?)")
            .bind(t.id)
            .bind(t.label)
            .bind(t.category)
            .bind(group_of(t.category))
            .bind(t.icon)
            .bind(t.recordable)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await
}

/// The type with this id.
#[must_use]
pub fn find(id: &str) -> Option<&'static EventType> {
    TYPES.iter().find(|t| t.id == id)
}

impl EventType {
    /// Checks details from a request. Blank values count as not given.
    ///
    /// # Errors
    ///
    /// Returns a message for the person when a detail is unknown or invalid.
    pub fn check(&self, details: Map<String, Value>) -> Result<Option<Value>, String> {
        let mut out = Map::new();
        for (key, value) in details {
            let Some(field) = self.fields.iter().find(|f| f.id == key) else {
                return Err(format!("{} has no detail {key}", self.label));
            };
            let value = match (&field.kind, value) {
                (_, Value::Null) => continue,
                (_, Value::String(s)) if s.trim().is_empty() => continue,
                (Kind::Number { unit, min, max }, value) => {
                    match value.as_f64().filter(|v| (min..=max).contains(&v)) {
                        Some(_) => value,
                        None => {
                            return Err(format!(
                                "{} must be between {min} and {max} {unit}",
                                field.label
                            ));
                        }
                    }
                }
                (Kind::Text(max), Value::String(s)) if s.trim().chars().count() <= *max => {
                    s.trim().into()
                }
                (Kind::Text(max), _) => {
                    return Err(format!("{} can have at most {max} characters", field.label));
                }
                (Kind::Choice(options), value) => {
                    if !options.iter().any(|(id, _)| value == *id) {
                        return Err(format!("{} must be one of the listed values", field.label));
                    }
                    value
                }
            };
            out.insert(key, value);
        }
        Ok((!out.is_empty()).then_some(Value::Object(out)))
    }

    /// Stored details as readable lines, in registry order. A detail this
    /// version does not know is still shown, by its id.
    #[must_use]
    pub fn describe(&self, details: &Value) -> Vec<String> {
        let Some(details) = details.as_object() else {
            return Vec::new();
        };
        let plain = |v: &Value| match (v.as_str(), v.as_f64()) {
            (Some(text), _) => text.to_owned(),
            // 95, not 95.0.
            (_, Some(number)) => number.to_string(),
            _ => v.to_string(),
        };
        let known = self.fields.iter().filter_map(|f| {
            let value = details.get(f.id)?;
            let text = match f.kind {
                Kind::Number { unit, .. } => format!("{} {unit}", plain(value)),
                Kind::Text(_) => plain(value),
                Kind::Choice(options) => options
                    .iter()
                    .find(|(id, _)| value == *id)
                    .map_or_else(|| plain(value), |(_, label)| (*label).to_owned()),
            };
            Some(format!("{}: {text}", f.label))
        });
        let unknown = details
            .iter()
            .filter(|(key, _)| !self.fields.iter().any(|f| f.id == *key))
            .map(|(key, value)| format!("{key}: {}", plain(value)));
        known.chain(unknown).collect()
    }
}

/// The registry as the API serves it.
#[must_use]
pub fn to_json() -> Value {
    let field = |f: &Field| {
        let mut out = json!({"id":f.id, "label":f.label});
        match f.kind {
            Kind::Number { unit, min, max } => {
                out["kind"] = "number".into();
                out["unit"] = unit.into();
                out["min"] = min.into();
                out["max"] = max.into();
            }
            Kind::Text(max) => {
                out["kind"] = "text".into();
                out["max_length"] = max.into();
            }
            Kind::Choice(options) => {
                out["kind"] = "choice".into();
                out["options"] = options
                    .iter()
                    .map(|(id, label)| json!({"id":id, "label":label}))
                    .collect();
            }
        }
        out
    };
    let types: Vec<_> = TYPES
        .iter()
        .map(|t| {
            json!({
                "id":t.id, "label":t.label, "category":t.category,
                "group":group_of(t.category), "icon":t.icon,
                "recordable":t.recordable, "inferred":t.id.starts_with(INFERRED),
                "volume":t.volume, "needs_note":t.needs_note,
                "fields":t.fields.iter().map(field).collect::<Vec<_>>(),
            })
        })
        .collect();
    let groups: Vec<_> = GROUPS
        .iter()
        .map(|(id, label, members)| json!({"id":id, "label":label, "categories":members}))
        .collect();
    json!({"types":types, "groups":groups})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn details(value: Value) -> Map<String, Value> {
        value.as_object().unwrap().clone()
    }

    #[test]
    fn the_registry_is_consistent() {
        for (i, t) in TYPES.iter().enumerate() {
            assert!(TYPES[..i].iter().all(|o| o.id != t.id), "{} twice", t.id);
            assert!(t.id.len() <= 64 && !t.label.is_empty());
            // A person records facts. Guesses come from a detector, and what a
            // Node did comes from the Node.
            if t.id.starts_with(INFERRED) || RECORDED.contains(&t.category) {
                assert!(!t.recordable, "{}", t.id);
            }
            // Every category has exactly one group.
            let homes = GROUPS.iter().filter(|g| g.2.contains(&t.category)).count();
            assert_eq!(homes, 1, "{} in {}", t.id, t.category);
            assert!(!t.id.starts_with("pump"), "pump runs are not annotations");
        }
    }

    #[test]
    fn node_events_are_typed_by_what_the_node_reported() {
        let of = |kind: &str, detail: Value| for_node_event(kind, Some(&detail)).map(|t| t.id);
        assert_eq!(
            of("offline", json!({"reason":"connection_lost"})),
            Some("offline")
        );
        assert_eq!(
            of("offline", json!({"reason":"shutdown"})),
            Some("node_shutdown")
        );
        // An unknown reason is a lost connection (protocol §5), never a shutdown.
        assert_eq!(
            of("offline", json!({"reason":"power_cut"})),
            Some("offline")
        );
        assert_eq!(
            for_node_event("offline", None).map(|t| t.id),
            Some("offline")
        );
        assert_eq!(
            of("node_restart", json!({"reason":"cold_boot"})),
            Some("node_restart")
        );
        let restart = find("node_restart").unwrap();
        assert_eq!((restart.category, restart.recordable), (LIFECYCLE, false));
        assert_eq!(find("online").unwrap().category, CONNECTIVITY);
        assert_eq!(find("node.reconciled").unwrap().category, RECOVERY);
        assert_eq!(
            of("sensor_invalid", json!({"kind":"soil_ec"})),
            Some("sensor_invalid")
        );
        assert_eq!(group_of(LIFECYCLE), "node");
        assert_eq!(group_of("manual_watering"), "watering");
        assert_eq!(group_of("a later category"), "other");
        // Hourly hold markers, kinds the timeline does not show, and what only a
        // person records stay out.
        for kind in [
            "reconciling",
            "config_drift",
            "boot_id_thrash",
            "storm",
            "note",
        ] {
            assert_eq!(for_node_event(kind, None).map(|t| t.id), None, "{kind}");
        }
    }

    #[test]
    fn details_are_checked_against_the_type() {
        let storm = find("storm").unwrap();
        let good = details(json!({"wind_kmh":85.5,"rain_mm":null,"hail":"yes"}));
        let stored = storm.check(good).unwrap().unwrap();
        assert_eq!(stored, json!({"wind_kmh":85.5,"hail":"yes"}));
        assert_eq!(storm.describe(&stored), ["Wind: 85.5 km/h", "Hail: yes"]);
        assert_eq!(storm.describe(&json!({"wind_kmh":95.0})), ["Wind: 95 km/h"]);
        for bad in [
            json!({"wind_kmh":-1}),
            json!({"wind_kmh":"fast"}),
            json!({"hail":"maybe"}),
            json!({"snow_depth_cm":3}),
        ] {
            assert!(storm.check(details(bad.clone())).is_err(), "{bad}");
        }
        let moved = find("plant_moved").unwrap();
        assert!(
            moved
                .check(details(json!({"to_location":"x".repeat(101)})))
                .is_err()
        );
        assert!(moved.check(details(json!({"to_location":7}))).is_err());
        assert_eq!(moved.check(details(json!({"to_location":"  "}))), Ok(None));
        assert_eq!(
            moved.describe(&json!({"to_location":"balcony","floor":2})),
            ["To: balcony", "floor: 2"],
            "a detail from a newer version is not hidden"
        );
    }
}
