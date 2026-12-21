//! A generic, read-only list of everything a device declares, joined with its
//! latest readings by sensor, point and kind. It renders kinds and units the UI
//! has never seen, and it grants no control: actuators are listed, never
//! operated.
use crate::model::{Device, Sample, exact};

/// Kinds of the MQTT v1 contract (`MeasurementKind`). Anything else is shown
/// as an unknown kind.
pub const KNOWN_KINDS: [&str; 13] = [
    "soil_moisture",
    "soil_temperature",
    "soil_ec",
    "soil_ph",
    "ambient_temperature",
    "ambient_humidity",
    "illuminance",
    "pot_weight",
    "tank_level",
    "leak_state",
    "nitrate_concentration",
    "battery_voltage",
    "battery_percent",
];

/// Edge's stale floor for an always-on device (`STALE_FLOOR_SECONDS`).
const STALE_FLOOR_SECONDS: f64 = 900.;
/// Longest device-supplied text shown, in characters.
const MAX_TEXT: usize = 48;

#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// No value: never received, or a fault sample.
    Absent,
    Bool(bool),
    Number(f64),
    /// A value of an unexpected JSON type, as bounded text.
    Other(String),
}

/// Why a row looks the way it does. Each state is shown differently.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Declared, but no reading has been stored.
    Missing,
    /// The newest reading is older than the device's freshness limit.
    Stale,
    Fault,
    Suspect,
    Uncalibrated,
    Ok,
    /// A quality string this UI does not know.
    Unrecognized,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    /// Empty for a sample without a sensor ID.
    pub sensor: String,
    pub point: String,
    pub kind: String,
    /// As sent; empty when nothing was received.
    pub unit: String,
    pub reading: Reading,
    pub state: State,
    /// The raw quality string, for an unrecognized one.
    pub quality: String,
    /// False for a stream the device did not declare.
    pub declared: bool,
    pub known_kind: bool,
    /// The sensor's own health report, where the device sent one.
    pub healthy: Option<bool>,
    pub age_seconds: Option<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Actuator {
    pub id: String,
    pub point: String,
    pub kinds: Vec<String>,
}

/// Declared streams first, in declaration order, then undeclared ones.
/// `elapsed_seconds` is the time since the readings were fetched.
pub fn rows(device: &Device, latest: &[Sample], elapsed_seconds: f64) -> Vec<Row> {
    let mut declared: Vec<(String, String, String, Option<bool>)> = Vec::new();
    let mut declare = |sensor: &str, point: &str, kind: &str, healthy: Option<bool>| {
        if !declared
            .iter()
            .any(|(s, p, k, _)| s == sensor && p == point && k == kind)
        {
            declared.push((sensor.into(), point.into(), kind.into(), healthy));
        }
    };
    for s in &device.sensors {
        for kind in &s.kinds {
            declare(&s.sensor_id, &s.point, kind, Some(s.healthy && s.present));
        }
    }
    for c in device.capabilities.iter().filter(|c| c.class == "sensor") {
        for kind in &c.kinds {
            declare(&c.id, c.point.as_deref().unwrap_or(""), kind, None);
        }
    }

    let stale_after = device
        .telemetry_interval_seconds
        .map_or(STALE_FLOOR_SECONDS, |i| {
            (i as f64 * 3.).max(STALE_FLOOR_SECONDS)
        });
    let row =
        |sensor: &str, point: &str, kind: &str, healthy, declared, sample: Option<&Sample>| {
            let age = sample
                .and_then(|s| s.age_seconds)
                .map(|a| a + elapsed_seconds.max(0.));
            let quality = sample.map(|s| s.quality.clone()).unwrap_or_default();
            let state = match sample {
                None => State::Missing,
                Some(_) if device.stale => State::Stale,
                Some(_) if !device.sleeping() && age.is_some_and(|a| a >= stale_after) => {
                    State::Stale
                }
                Some(_) => match quality.as_str() {
                    "ok" => State::Ok,
                    "fault" => State::Fault,
                    "suspect" => State::Suspect,
                    "uncalibrated" => State::Uncalibrated,
                    _ => State::Unrecognized,
                },
            };
            Row {
                sensor: sensor.into(),
                point: point.into(),
                kind: kind.into(),
                unit: sample.map(|s| s.unit.clone()).unwrap_or_default(),
                reading: sample.map_or(Reading::Absent, |s| reading(s.value.as_ref())),
                state,
                quality,
                declared,
                known_kind: KNOWN_KINDS.contains(&kind),
                healthy,
                age_seconds: age,
            }
        };
    let matches = |s: &Sample, sensor: &str, point: &str, kind: &str| {
        s.sensor_id.as_deref() == Some(sensor) && s.point == point && s.kind == kind
    };

    let mut out: Vec<Row> = declared
        .iter()
        .map(|(sensor, point, kind, healthy)| {
            let sample = latest.iter().find(|s| matches(s, sensor, point, kind));
            row(sensor, point, kind, *healthy, true, sample)
        })
        .collect();
    let mut undeclared: Vec<Row> = latest
        .iter()
        .filter(|s| {
            !declared
                .iter()
                .any(|(sensor, point, kind, _)| matches(s, sensor, point, kind))
        })
        .map(|s| {
            let sensor = s.sensor_id.as_deref().unwrap_or("");
            row(sensor, &s.point, &s.kind, None, false, Some(s))
        })
        .collect();
    undeclared.sort_by(|a, b| (&a.sensor, &a.point, &a.kind).cmp(&(&b.sensor, &b.point, &b.kind)));
    out.extend(undeclared);
    out
}

/// Declared actuators. Shown for information only.
pub fn actuators(device: &Device) -> Vec<Actuator> {
    device
        .capabilities
        .iter()
        .filter(|c| c.class == "actuator")
        .map(|c| Actuator {
            id: c.id.clone(),
            point: c.point.clone().unwrap_or_default(),
            kinds: c.kinds.clone(),
        })
        .collect()
}

fn reading(value: Option<&serde_json::Value>) -> Reading {
    match value {
        None | Some(serde_json::Value::Null) => Reading::Absent,
        Some(serde_json::Value::Bool(b)) => Reading::Bool(*b),
        Some(v) => v
            .as_f64()
            .map_or_else(|| Reading::Other(bounded(&v.to_string())), Reading::Number),
    }
}

/// Device text for display: control and direction-override characters removed,
/// at most `MAX_TEXT` characters. The view inserts it as text, never as HTML.
pub fn bounded(text: &str) -> String {
    let clean: Vec<char> = text
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(*c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
        .collect();
    if clean.len() > MAX_TEXT {
        clean[..MAX_TEXT - 1].iter().chain(['…'].iter()).collect()
    } else {
        clean.into_iter().collect()
    }
}

/// A unit symbol for a contract unit; anything else as bounded raw text.
pub fn unit_label(unit: &str) -> String {
    match unit {
        "vwc_percent" | "percent" => "%".into(),
        "celsius" => "°C".into(),
        "us_cm" => "µS/cm".into(),
        "ph" => "pH".into(),
        "percent_rh" => "% RH".into(),
        "lux" => "lx".into(),
        "gram" => "g".into(),
        "mg_l" => "mg/L".into(),
        "volt" => "V".into(),
        "boolean" => String::new(),
        other => bounded(other),
    }
}

/// A number as reported, without widening noise. Zero stays "0".
pub fn number(v: f64) -> String {
    exact(v)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Edge test `vendor_sensor_round_trips_without_granting_control`
    /// returns this device and these latest rows.
    fn vendor() -> (Device, Vec<Sample>) {
        let device = serde_json::from_str(
            r#"{"device_id":"plant-node-01","name":null,"status":"online","connectivity":"online",
            "stale":false,"expected_wake_at":null,"last_seen_at":"2026-12-22T10:00:00.000Z",
            "sample_age_seconds":1.0,"telemetry_interval_seconds":60,"firmware_version":"rhizo-node-0.1.1",
            "sensors":[],
            "capabilities":[{"id":"leaf-1","class":"sensor","point":"canopy","kinds":["vendor_leaf_wetness"]}]}"#,
        )
        .unwrap();
        let latest = serde_json::from_str::<Vec<Sample>>(
            r#"[{"device_id":"plant-node-01","sensor_id":"leaf-1","point":"canopy",
            "kind":"vendor_leaf_wetness","value":37.5,"unit":"percent","quality":"ok",
            "received_at":"2026-12-22T10:00:00.000Z","age_seconds":1.0}]"#,
        )
        .unwrap();
        (device, latest)
    }

    fn sample(
        sensor: &str,
        kind: &str,
        value: serde_json::Value,
        unit: &str,
        quality: &str,
        age: f64,
    ) -> Sample {
        Sample {
            sensor_id: Some(sensor.into()),
            point: sensor.into(),
            kind: kind.into(),
            value: Some(value),
            unit: unit.into(),
            quality: quality.into(),
            received_at: "2026-12-22T10:00:00.000Z".into(),
            age_seconds: Some(age),
            calibration_ref: None,
            origin: None,
        }
    }

    #[test]
    fn a_vendor_kind_is_listed_with_its_raw_name_and_unit() {
        let (device, latest) = vendor();
        let rows = rows(&device, &latest, 0.);
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(
            (row.sensor.as_str(), row.point.as_str()),
            ("leaf-1", "canopy")
        );
        assert_eq!(row.kind, "vendor_leaf_wetness");
        assert!(row.declared && !row.known_kind);
        assert_eq!(row.reading, Reading::Number(37.5));
        assert_eq!(row.state, State::Ok);
        assert_eq!(unit_label(&row.unit), "%");
        assert!(actuators(&device).is_empty());
    }

    #[test]
    fn missing_stale_fault_uncalibrated_false_and_zero_stay_distinct() {
        let (mut device, _) = vendor();
        device.capabilities.clear();
        device.sensors = serde_json::from_str(
            r#"[{"sensor_id":"soil-1","point":"soil-1","kinds":["soil_moisture","soil_temperature","soil_ec"],"healthy":true,"present":true,"calibrated":false,"errors":0},
               {"sensor_id":"leak-1","point":"leak-1","kinds":["leak_state"],"healthy":true,"present":true,"calibrated":null,"errors":0},
               {"sensor_id":"tank-1","point":"tank-1","kinds":["tank_level"],"healthy":true,"present":true,"calibrated":null,"errors":0},
               {"sensor_id":"bat-1","point":"bat-1","kinds":["battery_voltage"],"healthy":true,"present":true,"calibrated":null,"errors":0}]"#,
        )
        .unwrap();
        let null = serde_json::Value::Null;
        let latest = vec![
            sample(
                "soil-1",
                "soil_moisture",
                0.0.into(),
                "vwc_percent",
                "uncalibrated",
                5.,
            ),
            sample("soil-1", "soil_temperature", null, "celsius", "fault", 5.),
            sample("leak-1", "leak_state", false.into(), "boolean", "ok", 5.),
            sample("tank-1", "tank_level", 0.0.into(), "percent", "ok", 5.),
            sample("bat-1", "battery_voltage", 3.7.into(), "volt", "ok", 179.),
        ];
        let by = |rows: &[Row], sensor: &str, kind: &str| {
            rows.iter()
                .find(|r| r.sensor == sensor && r.kind == kind)
                .cloned()
                .unwrap()
        };
        let rows = rows(&device, &latest, 1.);
        let moisture = by(&rows, "soil-1", "soil_moisture");
        assert_eq!(
            (moisture.state, moisture.reading),
            (State::Uncalibrated, Reading::Number(0.))
        );
        let temperature = by(&rows, "soil-1", "soil_temperature");
        assert_eq!(
            (temperature.state, temperature.reading),
            (State::Fault, Reading::Absent)
        );
        let ec = by(&rows, "soil-1", "soil_ec");
        assert_eq!(
            (ec.state, ec.reading, ec.age_seconds),
            (State::Missing, Reading::Absent, None)
        );
        let leak = by(&rows, "leak-1", "leak_state");
        assert_eq!(
            (leak.state, leak.reading),
            (State::Ok, Reading::Bool(false))
        );
        let tank = by(&rows, "tank-1", "tank_level");
        assert_eq!((tank.state, tank.reading), (State::Ok, Reading::Number(0.)));
        assert_eq!(number(0.), "0");
        // 179 + 1 s reaches three 60 s intervals, under the 900 s floor: fresh.
        assert_eq!(by(&rows, "bat-1", "battery_voltage").state, State::Ok);
        let later = super::rows(&device, &latest, 721.);
        assert_eq!(by(&later, "bat-1", "battery_voltage").state, State::Stale);
        assert_eq!(by(&later, "soil-1", "soil_ec").state, State::Missing);
        device.stale = true;
        assert_eq!(
            by(&super::rows(&device, &latest, 0.), "leak-1", "leak_state").state,
            State::Stale
        );
    }

    #[test]
    fn undeclared_streams_unknown_text_and_actuators_are_marked_not_operable() {
        let (mut device, mut latest) = vendor();
        device.capabilities.push(
            serde_json::from_str(
                r#"{"id":"pump-1","class":"actuator","point":null,"kinds":["irrigation_pump"]}"#,
            )
            .unwrap(),
        );
        let mut odd = sample(
            "x",
            "\u{202e}<b>vendor</b>\u{7}",
            "text".into(),
            "furlong_per_fortnight",
            "weird",
            1.,
        );
        odd.sensor_id = None;
        latest.push(odd);
        let rows = rows(&device, &latest, 0.);
        let last = rows.last().unwrap();
        assert!(!last.declared && !last.known_kind);
        assert_eq!(last.sensor, "");
        // Shown as text by the view, so the markup is inert.
        assert_eq!(bounded(&last.kind), "<b>vendor</b>");
        assert_eq!(last.state, State::Unrecognized);
        assert_eq!(last.reading, Reading::Other("\"text\"".into()));
        assert_eq!(unit_label(&last.unit), "furlong_per_fortnight");
        assert_eq!(bounded(&"a".repeat(100)).chars().count(), MAX_TEXT);
        assert_eq!(
            actuators(&device),
            [Actuator {
                id: "pump-1".into(),
                point: String::new(),
                kinds: vec!["irrigation_pump".into()]
            }]
        );
    }

    #[test]
    fn an_older_edge_without_capabilities_still_parses() {
        let device: Device = serde_json::from_str(
            r#"{"device_id":"d","name":null,"status":"online","connectivity":"online","stale":false,
            "expected_wake_at":null,"last_seen_at":null,"sample_age_seconds":null,
            "telemetry_interval_seconds":null,"firmware_version":null,"sensors":[]}"#,
        )
        .unwrap();
        assert!(device.capabilities.is_empty());
        assert!(rows(&device, &[], 0.).is_empty());
    }
}
