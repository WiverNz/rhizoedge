//! Grow lights, plant light targets and cameras, as the Hub reports them
//! (PRD 170, 180). The parts that need no browser, so they are tested on the
//! host: tones, figures and request bodies.
use serde_json::{Value, json};

/// The tone of a verification status.
pub fn tone(status: &str) -> &'static str {
    match status {
        "confirmed" => "good",
        "not_confirmed" | "reported_differs" => "bad",
        "pending" | "uncalibrated" | "inconclusive" | "stale" => "late",
        _ => "",
    }
}

/// Hours as "3.5 h", or a dash.
pub fn hours(v: Option<f64>) -> String {
    v.map_or_else(
        || "-".into(),
        |h| crate::i18n::decimal(format!("{h:.1}")) + " h",
    )
}

/// Energy as "12 Wh" or "1.25 kWh", or a dash.
pub fn energy(wh: Option<f64>) -> String {
    match wh {
        None => "-".into(),
        Some(w) if w.abs() >= 1000.0 => crate::i18n::decimal(format!("{:.2}", w / 1000.0)) + " kWh",
        Some(w) => crate::i18n::decimal(format!("{w:.0}")) + " Wh",
    }
}

/// A figure with digits and unit, or a dash.
pub fn figure(v: Option<f64>, digits: usize, unit: &str) -> String {
    v.map_or_else(
        || "-".into(),
        |v| format!("{} {unit}", crate::i18n::decimal(format!("{v:.digits$}"))),
    )
    .trim_end()
    .to_owned()
}

/// A text field as a number: empty is `None`, a comma is a decimal point.
pub fn number(text: &str) -> Result<Option<f64>, ()> {
    let t = text.trim();
    if t.is_empty() {
        return Ok(None);
    }
    t.replace(',', ".")
        .parse::<f64>()
        .ok()
        .filter(|v| v.is_finite())
        .map(Some)
        .ok_or(())
}

/// The fields of the light targets, in form order.
pub const TARGETS: [&str; 7] = [
    "dli_min",
    "dli_max",
    "ppfd_min",
    "ppfd_max",
    "photoperiod_min_h",
    "photoperiod_max_h",
    "min_dark_h",
];

/// The targets form as the body of `PUT /plants/{id}/lighting`.
pub fn targets_body(
    fields: &[String; 7],
    from_catalog: bool,
    confirm: bool,
) -> Result<Value, &'static str> {
    let mut targets = serde_json::Map::new();
    for (key, text) in TARGETS.iter().zip(fields) {
        match number(text) {
            Ok(Some(v)) => {
                targets.insert((*key).into(), json!(v));
            }
            Ok(None) => {}
            Err(()) => return Err(key),
        }
    }
    Ok(json!({"targets": targets, "from_catalog": from_catalog, "confirm": confirm}))
}

/// The targets of a JSON object as form texts.
pub fn target_texts(targets: &Value) -> [String; 7] {
    TARGETS.map(|k| {
        targets[k]
            .as_f64()
            .map(|v| v.to_string())
            .unwrap_or_default()
    })
}

/// One linked sensor row of the setup form.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct SensorRow {
    pub node_id: String,
    pub sensor_id: String,
    pub point: String,
    pub kind: String,
    pub factor: String,
}

/// What the setup form holds.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Setup {
    pub integration: String,
    pub lamp_type: String,
    pub methods: Vec<String>,
    pub node_id: String,
    pub actuator_id: String,
    pub supply: String,
    pub controller: String,
    pub strategy: String,
    pub on: String,
    pub off: String,
    pub level: String,
    pub day_start: String,
    pub max_on: String,
    pub max_day: String,
    pub min_dark: String,
    pub min_switch: String,
    pub hysteresis: String,
    pub confirm: bool,
    pub sensors: Vec<SensorRow>,
}

fn s(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}

impl Setup {
    /// From a lamp as `GET /grow-lights/{id}` returns it.
    pub fn from_lamp(l: &Value) -> Self {
        Self {
            integration: s(&l["integration"]),
            lamp_type: s(&l["lamp_type"]),
            methods: l["control_methods"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|m| m.as_str().map(Into::into))
                .collect(),
            node_id: s(&l["node_id"]),
            actuator_id: s(&l["actuator_id"]),
            supply: s(&l["supply_equipment_id"]),
            controller: s(&l["controller_equipment_id"]),
            strategy: s(&l["strategy"]),
            on: s(&l["schedule"]["on"]),
            off: s(&l["schedule"]["off"]),
            level: s(&l["schedule"]["output_percent"]),
            day_start: s(&l["day_start"]),
            max_on: s(&l["limits"]["max_on_minutes"]),
            max_day: s(&l["limits"]["max_day_minutes"]),
            min_dark: s(&l["limits"]["min_dark_minutes"]),
            min_switch: s(&l["limits"]["min_switch_seconds"]),
            hysteresis: s(&l["hysteresis_percent"]),
            confirm: false,
            sensors: l["sensors"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|x| SensorRow {
                    node_id: s(&x["node_id"]),
                    sensor_id: s(&x["sensor_id"]),
                    point: s(&x["point"]),
                    kind: s(&x["kind"]),
                    factor: s(&x["ppfd_per_klux"]),
                })
                .collect(),
        }
    }

    /// The body of `PUT /grow-lights/{id}`, or the field that is wrong.
    pub fn body(&self, utc_offset_minutes: i16) -> Result<Value, &'static str> {
        let int = |t: &str, what: &'static str| -> Result<Option<i64>, &'static str> {
            let t = t.trim();
            if t.is_empty() {
                return Ok(None);
            }
            t.parse::<i64>().map(Some).map_err(|_| what)
        };
        let opt = |t: &str| (!t.trim().is_empty()).then(|| t.trim().to_owned());
        let schedule = match (opt(&self.on), opt(&self.off)) {
            (Some(on), Some(off)) => Some(json!({
                "on": on, "off": off,
                "output_percent": int(&self.level, "level")?.unwrap_or(100),
            })),
            (None, None) => None,
            _ => return Err("schedule"),
        };
        let mut sensors = Vec::new();
        for r in self
            .sensors
            .iter()
            .filter(|r| !r.sensor_id.trim().is_empty())
        {
            let factor = number(&r.factor).map_err(|()| "factor")?;
            sensors.push(json!({
                "node_id": r.node_id.trim(), "sensor_id": r.sensor_id.trim(),
                "point": if r.point.trim().is_empty() { "default" } else { r.point.trim() },
                "kind": r.kind, "ppfd_per_klux": factor,
            }));
        }
        Ok(json!({
            "integration": self.integration, "lamp_type": opt(&self.lamp_type),
            "control_methods": self.methods,
            "supply_equipment_id": opt(&self.supply), "controller_equipment_id": opt(&self.controller),
            "node_id": opt(&self.node_id), "actuator_id": opt(&self.actuator_id),
            "strategy": self.strategy, "schedule": schedule,
            "day_start": opt(&self.day_start), "utc_offset_minutes": utc_offset_minutes,
            "limits": {
                "max_on_minutes": int(&self.max_on, "max_on")?, "max_day_minutes": int(&self.max_day, "max_day")?,
                "min_dark_minutes": int(&self.min_dark, "min_dark")?, "min_switch_seconds": int(&self.min_switch, "min_switch")?,
            },
            "hysteresis_percent": int(&self.hysteresis, "hysteresis")?,
            "confirm_adaptive": self.confirm,
            "sensors": sensors,
        }))
    }
}

/// The bar heights of a series, 0-100, for a small bar chart.
pub fn bars(values: &[Option<f64>]) -> Vec<f64> {
    let most = values.iter().flatten().fold(0.0_f64, |a, b| a.max(*b));
    values
        .iter()
        .map(|v| v.map_or(0.0, |v| if most > 0.0 { v / most * 100.0 } else { 0.0 }))
        .collect()
}

/// Plant regions as typed: `fern: 0, 0, 0.5, 1; basil: 0.5, 0, 0.5, 1`. A plant
/// without numbers gets the whole picture.
pub fn parse_regions(text: &str) -> Result<Vec<Value>, &'static str> {
    let mut out = Vec::new();
    for part in text.split(';').map(str::trim).filter(|p| !p.is_empty()) {
        let (plant, nums) = part.split_once(':').unwrap_or((part, ""));
        let plant = plant.trim();
        if plant.is_empty() {
            return Err("plant");
        }
        let n: Vec<f64> = nums
            .split(',')
            .map(str::trim)
            .filter(|n| !n.is_empty())
            .map(|n| n.parse::<f64>().map_err(|_| "number"))
            .collect::<Result<_, _>>()?;
        let [x, y, w, h] = match n.as_slice() {
            [] => [0.0, 0.0, 1.0, 1.0],
            [x, y, w, h] => [*x, *y, *w, *h],
            _ => return Err("four_numbers"),
        };
        out.push(serde_json::json!({"plant_id": plant, "x": x, "y": y, "w": w, "h": h}));
    }
    Ok(out)
}

/// The regions of a camera as [`parse_regions`] reads them.
pub fn regions_text(plants: &[Value]) -> String {
    plants
        .iter()
        .map(|p| {
            let r = &p["region"];
            let f = |k: &str| r[k].as_f64().unwrap_or(0.0);
            format!(
                "{}: {}, {}, {}, {}",
                s(&p["plant_id"]),
                f("x"),
                f("y"),
                f("w"),
                f("h")
            )
        })
        .collect::<Vec<_>>()
        .join("; ")
}

/// Days that have pictures, newest first, with how many each.
pub fn picture_days(photos: &[Value]) -> Vec<(String, usize)> {
    let mut days: Vec<(String, usize)> = Vec::new();
    for p in photos {
        let day: String = s(&p["taken_at"]).chars().take(10).collect();
        if day.len() < 10 {
            continue;
        }
        match days.iter_mut().find(|(d, _)| *d == day) {
            Some((_, n)) => *n += 1,
            None => days.push((day, 1)),
        }
    }
    days.sort_by(|a, b| b.0.cmp(&a.0));
    days
}

/// A photo or an event of the diary, in time order, newest first.
#[derive(Clone, Debug, PartialEq)]
pub enum Entry {
    Photo(Value),
    Event(Value),
}

/// Photos and events merged by time, newest first.
pub fn diary(photos: &[Value], events: &[Value]) -> Vec<Entry> {
    let mut all: Vec<(String, Entry)> = photos
        .iter()
        .map(|p| (s(&p["taken_at"]), Entry::Photo(p.clone())))
        .chain(
            events
                .iter()
                .map(|e| (s(&e["at"]), Entry::Event(e.clone()))),
        )
        .collect();
    all.sort_by(|a, b| b.0.cmp(&a.0));
    all.into_iter().map(|(_, e)| e).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn figures_and_tones() {
        assert_eq!(tone("not_confirmed"), "bad");
        assert_eq!(tone("confirmed"), "good");
        assert_eq!(energy(Some(1250.0)), "1.25 kWh");
        assert_eq!(energy(Some(18.7)), "19 Wh");
        assert_eq!(hours(None), "-");
        assert_eq!(figure(Some(238.0), 0, "µmol/m²/s"), "238 µmol/m²/s");
        assert_eq!(bars(&[Some(1.0), None, Some(4.0)]), [25.0, 0.0, 100.0]);
    }

    #[test]
    fn the_targets_form_sends_only_what_is_filled() {
        let mut f: [String; 7] = Default::default();
        f[0] = "8".into();
        f[2] = "100,5".into();
        let b = targets_body(&f, false, true).unwrap();
        assert_eq!(b["targets"], json!({"dli_min": 8.0, "ppfd_min": 100.5}));
        assert_eq!(b["confirm"], true);
        f[1] = "x".into();
        assert_eq!(targets_body(&f, false, false), Err("dli_max"));
        assert_eq!(target_texts(&json!({"dli_min": 14.0}))[0], "14");
    }

    #[test]
    fn a_lamp_round_trips_through_the_setup_form() {
        let lamp = json!({
            "integration": "controlled", "lamp_type": "led_bar", "control_methods": ["on_off"],
            "node_id": "node-01", "actuator_id": "light-1", "strategy": "scheduled",
            "schedule": {"on": "06:00", "off": "22:00", "output_percent": 100},
            "day_start": "06:00", "limits": {"max_on_minutes": 960, "min_switch_seconds": 900},
            "hysteresis_percent": 20,
            "sensors": [{"node_id": "node-01", "sensor_id": "par-10", "point": "canopy", "kind": "ppfd", "ppfd_per_klux": null}],
        });
        let setup = Setup::from_lamp(&lamp);
        let body = setup.body(60).unwrap();
        assert_eq!(body["schedule"]["on"], "06:00");
        assert_eq!(body["limits"]["max_on_minutes"], 960);
        assert_eq!(body["limits"]["max_day_minutes"], Value::Null);
        assert_eq!(body["sensors"][0]["sensor_id"], "par-10");
        assert_eq!(body["utc_offset_minutes"], 60);
        let half = Setup {
            off: String::new(),
            ..setup
        };
        assert_eq!(half.body(0), Err("schedule"));
    }

    #[test]
    fn the_diary_is_newest_first() {
        let photos = [
            json!({"taken_at": "2026-12-20T10:00:00Z"}),
            json!({"taken_at": "2026-12-22T10:00:00Z"}),
        ];
        let events = [json!({"at": "2026-12-21T08:00:00Z", "kind": "watering"})];
        let d = diary(&photos, &events);
        assert!(matches!(&d[1], Entry::Event(_)));
        assert!(matches!(&d[0], Entry::Photo(p) if p["taken_at"] == "2026-12-22T10:00:00Z"));
    }

    #[test]
    fn regions_and_picture_days() {
        let r = parse_regions("fern: 0, 0, 0.5, 1; basil").unwrap();
        assert_eq!(r[0]["w"], 0.5);
        assert_eq!(r[1]["w"], 1.0);
        assert_eq!(parse_regions("fern: 0, 1"), Err("four_numbers"));
        assert_eq!(parse_regions("x: a, b, c, d"), Err("number"));
        let shown = regions_text(&[
            json!({"plant_id": "fern", "region": {"x": 0.0, "y": 0.0, "w": 0.5, "h": 1.0}}),
        ]);
        assert_eq!(parse_regions(&shown).unwrap()[0]["w"], 0.5);
        let days = picture_days(&[
            json!({"taken_at": "2026-12-20T10:00:00Z"}),
            json!({"taken_at": "2026-12-22T09:00:00Z"}),
            json!({"taken_at": "2026-12-22T18:00:00Z"}),
        ]);
        assert_eq!(
            days,
            [("2026-12-22".to_owned(), 2), ("2026-12-20".to_owned(), 1)]
        );
    }
}
