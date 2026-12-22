//! Grow lights and the derived environment, as Edge reports them.
//!
//! `GET /devices/{id}/lights` and `GET /devices/{id}/environment`. Kept apart
//! from the browser code so the parsing and formatting are tested on the host.
use crate::measurements::{bounded, number};
use serde::Deserialize;

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Lights {
    pub lights: Vec<Light>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Light {
    pub actuator_id: String,
    pub mode: String,
    #[serde(default)]
    pub manual_output_percent: u8,
    pub manual_until: Option<String>,
    pub schedule: Option<Schedule>,
    pub desired_output_percent: u8,
    pub last_sent_output_percent: Option<u8>,
    pub measured_output_percent: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Schedule {
    pub on: String,
    pub off: String,
    pub output_percent: u8,
    #[serde(default)]
    pub utc_offset_minutes: i16,
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
pub struct Environment {
    #[serde(default)]
    pub air: Vec<Air>,
    #[serde(default)]
    pub light: Vec<Par>,
    #[serde(default)]
    pub illuminance: Vec<Lux>,
    #[serde(default)]
    pub power: Vec<Power>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Air {
    pub point: String,
    pub temperature_c: f64,
    pub relative_humidity: Option<f64>,
    pub vpd_kpa: Option<f64>,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Par {
    pub point: String,
    pub ppfd_umol_m2_s: Option<f64>,
    pub dli_24h_mol_m2: f64,
    pub covered_hours_24h: f64,
    pub dli_today_mol_m2: f64,
    pub covered_hours_today: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Lux {
    pub point: String,
    pub lux: f64,
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Power {
    pub point: String,
    pub voltage_v: Option<f64>,
    pub current_a: Option<f64>,
    pub power_w: Option<f64>,
    pub energy_24h_wh: f64,
    pub covered_hours_24h: f64,
}

impl Environment {
    pub fn is_empty(&self) -> bool {
        self.air.is_empty()
            && self.light.is_empty()
            && self.illuminance.is_empty()
            && self.power.is_empty()
    }
}

/// A value with its unit, or a dash when absent.
pub fn with_unit(value: Option<f64>, digits: usize, unit: &str) -> String {
    value.map_or_else(
        || "—".to_owned(),
        |v| format!("{} {unit}", crate::i18n::decimal(format!("{v:.digits$}"))),
    )
}

/// `HH:MM` to minutes, accepting what a time input produces.
pub fn minutes(text: &str) -> Option<u16> {
    let (h, m) = text.split_once(':')?;
    let (h, m) = (h.parse::<u16>().ok()?, m.parse::<u16>().ok()?);
    (h < 24 && m < 60).then_some(h * 60 + m)
}

/// Body for an "off" or a manual level. `None` for an out-of-range level.
pub fn manual_body(level: u8) -> Option<serde_json::Value> {
    (level <= 100).then(|| {
        if level == 0 {
            serde_json::json!({"mode": "off"})
        } else {
            serde_json::json!({"mode": "manual", "output_percent": level})
        }
    })
}

/// Body for a daily schedule in the browser's current UTC offset.
pub fn schedule_body(
    on: &str,
    off: &str,
    level: u8,
    utc_offset_minutes: i16,
) -> Option<serde_json::Value> {
    (minutes(on).is_some() && minutes(off).is_some() && (1..=100).contains(&level)).then(|| {
        serde_json::json!({
            "mode": "schedule",
            "schedule": {"on": on, "off": off, "output_percent": level, "utc_offset_minutes": utc_offset_minutes},
        })
    })
}

/// A light's id for display.
pub fn light_name(light: &Light) -> String {
    bounded(&light.actuator_id)
}

/// The level Edge last measured, as applied by the device.
pub fn measured(light: &Light) -> String {
    light
        .measured_output_percent
        .map_or_else(|| "—".to_owned(), |v| format!("{} %", number(v)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn edge_light_and_environment_responses_parse() {
        let lights: Lights = serde_json::from_str(
            r#"{"device_id":"plant-node-01","lights":[
              {"actuator_id":"light-1","mode":"manual","manual_output_percent":60,"manual_until":null,"schedule":null,
               "desired_output_percent":60,"last_sent_output_percent":60,"last_sent_at":"2026-12-22T10:00:00.000Z",
               "measured_output_percent":60.0,"lease_seconds":180},
              {"actuator_id":"light-2","mode":"schedule","manual_output_percent":0,"manual_until":null,
               "schedule":{"on":"06:00","off":"22:00","output_percent":80,"utc_offset_minutes":60},
               "desired_output_percent":0,"last_sent_output_percent":null,"last_sent_at":null,
               "measured_output_percent":null,"lease_seconds":180}]}"#,
        )
        .unwrap();
        assert_eq!(lights.lights.len(), 2);
        assert_eq!(measured(&lights.lights[0]), "60 %");
        assert_eq!(measured(&lights.lights[1]), "—");
        assert_eq!(lights.lights[1].schedule.as_ref().unwrap().on, "06:00");

        let env: Environment = serde_json::from_str(
            r#"{"device_id":"d","air":[{"sensor_id":"air-0","point":"air","temperature_c":25.0,"relative_humidity":60.0,"vpd_kpa":1.267,"at":"x"}],
               "light":[{"sensor_id":"par-10","point":"canopy","ppfd_umol_m2_s":200.0,"dli_24h_mol_m2":0.12,"covered_hours_24h":0.17,"dli_today_mol_m2":0.12,"covered_hours_today":0.17}],
               "illuminance":[],"power":[{"sensor_id":"power-40","point":"light-1","voltage_v":24.0,"current_a":0.78,"power_w":18.7,"energy_24h_wh":3.0,"covered_hours_24h":0.17}],
               "assumptions":{}}"#,
        )
        .unwrap();
        assert!(!env.is_empty());
        assert_eq!(with_unit(env.air[0].vpd_kpa, 2, "kPa"), "1.27 kPa");
        assert_eq!(with_unit(None, 1, "W"), "—");
        assert!(Environment::default().is_empty());
    }

    #[test]
    fn request_bodies_are_bounded() {
        assert_eq!(manual_body(0).unwrap()["mode"], "off");
        assert_eq!(manual_body(55).unwrap()["output_percent"], 55);
        assert!(manual_body(101).is_none());
        let s = schedule_body("06:00", "22:30", 80, 60).unwrap();
        assert_eq!(s["schedule"]["utc_offset_minutes"], 60);
        assert!(schedule_body("25:00", "22:00", 80, 0).is_none());
        assert!(schedule_body("06:00", "22:00", 0, 0).is_none());
        assert_eq!(minutes("23:59"), Some(1439));
    }
}
