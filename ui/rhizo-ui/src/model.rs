use chrono::DateTime;
use serde::Deserialize;

pub const SOIL: [&str; 3] = ["soil_moisture", "soil_temperature", "soil_ec"];

#[derive(Clone, Deserialize)]
pub struct Device {
    pub device_id: String,
    pub status: String,
    pub connectivity: String,
    pub stale: bool,
    pub firmware_version: Option<String>,
    pub sensors: Vec<Sensor>,
}

#[derive(Clone, Deserialize)]
pub struct Sensor {
    pub sensor_id: String,
    pub point: String,
    pub kinds: Vec<String>,
    pub healthy: bool,
    pub present: bool,
    pub calibrated: Option<bool>,
    pub errors: u64,
}

#[derive(Clone, Deserialize)]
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

#[derive(Clone, Deserialize)]
pub struct History {
    pub as_of: String,
    pub interval_seconds: i64,
    pub stale_after_seconds: i64,
    pub truncated: bool,
    pub measurements: Vec<Sample>,
}

pub fn millis(text: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(text)
        .ok()
        .map(|t| t.timestamp_millis())
}

impl Sample {
    pub fn valid(&self) -> Option<f64> {
        let (unit, min, max) = match self.kind.as_str() {
            "soil_moisture" => ("vwc_percent", 0., 100.),
            "soil_temperature" => ("celsius", -20., 80.),
            "soil_ec" => ("us_cm", 0., 20000.),
            _ => return None,
        };
        self.value.as_ref()?.as_f64().filter(|v| {
            self.unit == unit
                && (min..=max).contains(v)
                && matches!(self.quality.as_str(), "ok" | "suspect" | "uncalibrated")
                && millis(&self.received_at).is_some()
        })
    }
}

// Current status identifies the adapter, not the provenance of every past row.
// Never use the device ID (which users can reuse) or MQTT origin as evidence.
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

// Each segment starts a new SVG subpath. Horizontal zero-length strokes with
// round caps leave isolated observations visible without inventing neighbors.
pub fn chart(rows: &[&Sample], start: i64, end: i64, interval: i64) -> Option<(String, f64, f64)> {
    use std::fmt::Write;
    let valid = |r: &&Sample| {
        let t = millis(&r.received_at)?;
        if !(start..=end).contains(&t)
            || r.quality == "suspect"
            || r.origin.as_deref() != Some("live")
        {
            return None;
        }
        Some((t, r.valid()?))
    };
    let (low, high) = rows
        .iter()
        .filter_map(valid)
        .map(|(_, v)| v)
        .fold((f64::INFINITY, f64::NEG_INFINITY), |(l, h), v| {
            (l.min(v), h.max(v))
        });
    if low > high {
        return None;
    }
    let mut path = String::new();
    let mut last = None;
    for row in rows {
        let Some((t, v)) = valid(row) else {
            last = None;
            continue;
        };
        let x = 600. * (t - start) as f64 / (end - start) as f64;
        let y = if high == low {
            50.
        } else {
            96. - 92. * (v - low) / (high - low)
        };
        let key = (&row.calibration_ref, &row.quality);
        let join =
            last.is_some_and(|(prev, k)| k == key && (0..=interval * 1500).contains(&(t - prev)));
        let _ = write!(path, "{}{x:.2},{y:.2}h0", if join { "L" } else { "M" });
        last = Some((t, key));
    }
    Some((path, low, high))
}

#[cfg(test)]
mod tests {
    use super::*;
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
    }
    #[test]
    fn unrelated_boolean_streams_do_not_break_soil_decoding() {
        let row: Sample = serde_json::from_str(r#"{"point":"tray","kind":"leak_state","unit":"boolean","value":false,"quality":"ok","received_at":"1970-01-01T00:00:00Z"}"#).unwrap();
        assert!(row.valid().is_none());
    }

    #[test]
    fn invalid_readings_and_silence_break_lines() {
        let mut a:Sample=serde_json::from_str(r#"{"point":"p","kind":"soil_ec","unit":"us_cm","value":0,"quality":"ok","origin":"live","received_at":"1970-01-01T00:00:00Z"}"#).unwrap();
        assert_eq!(a.valid(), Some(0.));
        let mut b = a.clone();
        b.received_at = "1970-01-01T00:00:30Z".into();
        let mut bad = a.clone();
        bad.quality = "fault".into();
        assert_eq!(
            chart(&[&a, &b], 0, 60000, 10)
                .unwrap()
                .0
                .matches('M')
                .count(),
            2
        );
        assert_eq!(
            chart(&[&a, &bad, &b], 0, 60000, 30)
                .unwrap()
                .0
                .matches('M')
                .count(),
            2
        );
        a.unit = "celsius".into();
        assert!(a.valid().is_none());
        b.value = None;
        assert!(chart(&[&a, &b], 0, 60000, 30).is_none());
    }
}
