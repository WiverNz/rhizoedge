//! A plant as the Hub describes it, and what can be bound to it.
use crate::hardware::*;
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Clone, PartialEq, Deserialize)]
pub struct PlantPage {
    pub plants: Vec<PlantInfo>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct PlantInfo {
    pub plant_id: String,
    pub name: String,
    pub species: Option<String>,
    pub state: Option<String>,
    pub auto_watering_enabled: bool,
    pub actuator: Option<Bound>,
    #[serde(default)]
    pub lockouts: Vec<Lockout>,
    #[serde(default)]
    pub latest: BTreeMap<String, Reading>,
    pub moisture_index: Option<Index>,
    #[serde(default)]
    pub bindings: Vec<Binding>,
    pub water_budget: Budget,
    pub last_watering: Option<Dose>,
    pub applied_preset_id: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Bound {
    pub node_id: String,
    pub actuator_id: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Lockout {
    pub reason: String,
    pub hold_until: Option<String>,
    pub operator_clearable: bool,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Reading {
    pub value: Option<f64>,
    pub unit: String,
    pub quality: String,
    pub measured_at: Option<String>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Index {
    pub ready: bool,
    pub index: Option<f64>,
    pub water_below: f64,
    pub needs_water_raw: Option<f64>,
    pub watered_raw: Option<f64>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Binding {
    pub binding_id: String,
    pub node_id: String,
    pub sensor_id: String,
    pub point: String,
    pub kind: String,
    pub role: String,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Budget {
    pub delivered_last_24h_ml: f64,
    pub max_daily_ml: f64,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Dose {
    pub completed_at: Option<String>,
    pub delivered_ml: Option<f64>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Presets {
    pub presets: Vec<Preset>,
}
#[derive(Clone, PartialEq, Deserialize)]
pub struct Preset {
    pub preset_id: String,
    pub display_name: String,
}

impl PlantInfo {
    pub fn title(&self) -> String {
        label(Some(&self.name), &self.plant_id)
    }
    pub fn readings(&self) -> Vec<(String, Latest)> {
        self.latest
            .iter()
            .map(|(kind, r)| {
                // The plant answer carries yes and no as numbers.
                let value = r.value.map(|v| match r.unit.as_str() {
                    "boolean" => Value::Bool(v != 0.),
                    _ => json!(v),
                });
                let row = Latest {
                    kind: kind.clone(),
                    unit: r.unit.clone(),
                    quality: r.quality.clone(),
                    value,
                    received_at: r.measured_at.clone(),
                };
                (kind_name(kind), row)
            })
            .collect()
    }
}

/// What a sensor is used for unless a person says otherwise. The Hub checks it.
pub fn usual_role(kind: &str) -> &'static str {
    match kind {
        "soil_moisture" => "control",
        "tank_level" | "leak_state" => "required",
        _ => "advisory",
    }
}
pub const ROLES: [&str; 3] = ["control", "required", "advisory"];

/// One thing that can be bound: a measurement of a sensor, or a pump.
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub node: String,
    pub part: String,
    pub point: String,
    pub kind: String,
    pub text: String,
}
pub fn sources(nodes: &[NodeInfo], pumps: bool) -> Vec<Source> {
    let mut out = Vec::new();
    for n in nodes {
        for p in &n.components {
            let wanted = if pumps { p.pump() } else { p.class == "sensor" };
            for kind in p.kinds.iter().filter(|_| wanted) {
                out.push(Source {
                    node: n.node_id.clone(),
                    part: p.id.clone(),
                    point: p.point.clone().unwrap_or_else(|| "default".into()),
                    kind: kind.clone(),
                    text: format!("{} · {} · {}", n.title(), p.title(), kind_name(kind)),
                });
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node() -> NodeInfo {
        let part = |id: &str, class: &str, kinds: &[&str], point: Option<&str>| {
            json!({"id": id, "name": null, "class": class, "kinds": kinds, "point": point,
                "model": null, "product": null, "in_catalog": false, "bus": null, "state": "working",
                "last_state": "working", "evidence": "responding", "calibrated": null, "errors": 0, "actions": []})
        };
        serde_json::from_value(json!({
            "node_id": "node-01", "state": "online", "faulted": false, "problems": [], "manifest": true,
            "firmware": {}, "power_mode": "always_on", "telemetry_interval_seconds": 10,
            "config": {"desired_version": 0}, "actions": [],
            "components": [
                part("soil-1", "sensor", &["soil_moisture", "brand_new"], Some("soil-1")),
                part("soil-2", "sensor", &["soil_moisture"], None),
                part("pump-0", "actuator", &["irrigation_pump"], None),
                part("light-0", "actuator", &["grow_light"], None),
            ]
        }))
        .unwrap()
    }

    #[test]
    fn everything_a_node_declares_can_be_bound_without_a_list_here() {
        let nodes = [node()];
        let found: Vec<_> = sources(&nodes, false)
            .into_iter()
            .map(|s| (s.part, s.point, s.kind))
            .collect();
        let row = |a: &str, b: &str, c: &str| (a.to_owned(), b.to_owned(), c.to_owned());
        assert_eq!(
            found,
            [
                row("soil-1", "soil-1", "soil_moisture"),
                row("soil-1", "soil-1", "brand_new"),
                row("soil-2", "default", "soil_moisture"),
            ]
        );
        let pumps = sources(&nodes, true);
        assert_eq!((pumps.len(), pumps[0].part.as_str()), (1, "pump-0"));
        assert_eq!(usual_role("brand_new"), "advisory");
    }

    #[test]
    fn yes_and_no_are_not_shown_as_numbers() {
        let plant: PlantInfo = serde_json::from_value(json!({
            "plant_id": "a", "name": "A", "auto_watering_enabled": false,
            "latest": {"leak_state": {"value": 0.0, "unit": "boolean", "quality": "ok"}},
            "water_budget": {"delivered_last_24h_ml": 0.0, "max_daily_ml": 300.0}
        }))
        .unwrap();
        assert_eq!(plant.readings()[0].1.value, Some(Value::Bool(false)));
    }
}
