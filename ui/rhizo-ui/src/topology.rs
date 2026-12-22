//! What the connection diagram shows, without drawing it.
//!
//! The simple diagram needs only what the Hub says about a Node. The wiring is
//! an export of a Bench Wiring drawing (`scripts/wiring-export.py`). It is used
//! only where its parts are the models that the Node itself reports.
use crate::hardware::{NodeInfo, Part, node_tone, part_tone};
use crate::i18n::{coded, t};
use crate::measurements::bounded;
use serde::Deserialize;
use std::collections::BTreeMap;

/// A box of the diagram. Without readings, so it is drawn again only when
/// something about the connection changes.
#[derive(Clone, Debug, PartialEq)]
pub struct Spot {
    pub id: String,
    pub title: String,
    pub named: bool,
    pub kinds: String,
    pub model: String,
    pub bus: String,
    pub tone: &'static str,
    pub state: String,
    pub evidence: String,
    pub sensor: bool,
    bench_type: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Topology {
    pub node_id: String,
    pub title: String,
    pub named: bool,
    pub board: String,
    pub tone: &'static str,
    pub state: String,
    pub faulted: bool,
    pub parts: Vec<Spot>,
    bench_type: Option<String>,
}

/// How a Component looks. Behind a sleeping Node nothing works right now, but
/// a fault stays a fault.
fn look(node: &NodeInfo, part: &Part) -> (&'static str, String) {
    if node.state == "sleeping" && part_tone(&part.state) == "good" {
        ("sleeping", coded("h_state", "sleeping"))
    } else {
        (part_tone(&part.state), coded("h_part", &part.state))
    }
}

impl Topology {
    pub fn new(node: &NodeInfo) -> Self {
        let parts = node.components.iter().map(|p| {
            let (tone, state) = look(node, p);
            Spot {
                id: p.id.clone(),
                title: p.title(),
                named: p.name.as_deref().is_some_and(|n| !n.is_empty()),
                kinds: p.kind_names(),
                model: p.hardware(),
                bus: p
                    .bus
                    .as_deref()
                    .map_or_else(|| t("h_not_reported").into(), |b| coded("h_bus", b)),
                tone,
                state,
                evidence: coded("h_ev", &p.evidence),
                sensor: p.class == "sensor",
                bench_type: p.bench_type.clone(),
            }
        });
        Self {
            node_id: node.node_id.clone(),
            title: node.title(),
            named: node.name.as_deref().is_some_and(|n| !n.is_empty()),
            board: node.board_label(),
            tone: node_tone(&node.state),
            state: coded("h_state", &node.state),
            faulted: node.faulted,
            parts: parts.collect(),
            bench_type: node.board.as_ref().and_then(|b| b.bench_type.clone()),
        }
    }

    /// Which side of the Node each Component is on: what measures on the left,
    /// what acts on the right. One kind alone is split in halves.
    pub fn sides(&self) -> (Vec<Spot>, Vec<Spot>) {
        let (left, right): (Vec<_>, Vec<_>) = self.parts.iter().cloned().partition(|p| p.sensor);
        if !left.is_empty() && !right.is_empty() {
            return (left, right);
        }
        let mut left = [left, right].concat();
        let right = left.split_off(left.len() / 2);
        (left, right)
    }
}

impl Spot {
    /// The short text under the pointer.
    pub fn hint(&self) -> String {
        [
            format!("{} ({})", self.title, bounded(&self.id)),
            format!("{}: {}", t("type"), self.kinds),
            format!("{}: {}", t("h_model"), self.model),
            format!("{}: {}", t("h_bus"), self.bus),
            format!("{}: {}, {}", t("status"), self.state, self.evidence),
        ]
        .join("\n")
    }
}

#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wiring {
    node_id: String,
    pub diagram: String,
    pub diagram_updated_at: String,
    pub node: String,
    components: BTreeMap<String, String>,
    parts: BTreeMap<String, Drawn>,
    wired: BTreeMap<String, Wired>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
struct Drawn {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    label: BTreeMap<String, String>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wired {
    pub steps: Vec<Step>,
    /// Wires from the Node to the Component past the parts between.
    pub aside: Vec<Link>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Step {
    pub part: String,
    pub links: Vec<Link>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Link {
    pub from: String,
    pub to: String,
    pub kind: String,
}

/// When the source drawing was last saved.
#[derive(Clone, PartialEq, Deserialize)]
pub struct Saved {
    #[serde(rename = "updatedAt")]
    pub updated_at: String,
}

impl Wiring {
    /// A file for this Node whose name for the drawing can go into an address.
    pub fn accept(self, node: &str) -> Option<Self> {
        let slug = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"-_".contains(&c);
        (self.node_id == node && !self.diagram.is_empty() && self.diagram.bytes().all(slug))
            .then_some(self)
    }

    /// Whether the drawn board is the reported one. Two unknown boards are not
    /// the same board.
    pub fn fits(&self, node: &Topology) -> bool {
        self.is(&self.node, node.bench_type.as_deref())
    }

    fn is(&self, part: &str, reported: Option<&str>) -> bool {
        reported.is_some() && self.parts.get(part).map(|p| p.kind.as_str()) == reported
    }

    /// The wires of a Component, unless another model is drawn.
    pub fn of(&self, part: &Spot) -> Option<&Wired> {
        let drawn = self.components.get(&part.id)?;
        self.is(drawn, part.bench_type.as_deref())
            .then(|| self.wired.get(&part.id))?
    }

    /// The name of a part and what the drawing calls it.
    pub fn name(&self, part: &str, language: &str) -> (String, String) {
        self.parts.get(part).map_or_else(
            || (bounded(part), String::new()),
            |p| {
                let label = p.label.get(language).or_else(|| p.label.get("en"));
                (
                    bounded(&p.name),
                    label.map(|l| bounded(l)).unwrap_or_default(),
                )
            },
        )
    }

    pub fn url(&self) -> String {
        format!("http://localhost:8765/diagrams/{}", self.diagram)
    }
}

pub fn link_tone(kind: &str) -> &'static str {
    match kind {
        "power" => "power",
        "ground" => "ground",
        _ => "signal",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn part(id: &str, class: &str, state: &str, bench: Option<&str>) -> Value {
        json!({
            "id": id, "name": null, "class": class, "kinds": ["soil_moisture"], "point": "soil",
            "model": "sen0601", "product": "DFRobot SEN0601", "bench_type": bench, "in_catalog": true,
            "bus": "rs485_modbus", "state": state, "last_state": state, "evidence": "responding",
            "calibrated": null, "errors": 0, "actions": []
        })
    }

    fn node(state: &str, board: Option<&str>, parts: Vec<Value>) -> NodeInfo {
        serde_json::from_value(json!({
            "node_id": "node-579814", "name": "Basil", "state": state, "faulted": false,
            "problems": [], "manifest": board.is_some(),
            "board": board.map(|b| json!({"id": "x", "name": null, "chip": "esp32c3", "bench_type": b})),
            "firmware": {}, "power_mode": "always_on", "telemetry_interval_seconds": 10,
            "config": {"desired_version": 1}, "actions": [], "components": parts
        }))
        .unwrap()
    }

    fn exported() -> Wiring {
        serde_json::from_str(include_str!("../../../docs/wiring/nodes/node-579814.json")).unwrap()
    }

    #[test]
    fn sensors_and_actuators_take_sides() {
        let sides = |parts: Vec<(&str, &str)>| {
            let parts = parts
                .into_iter()
                .map(|(id, class)| part(id, class, "working", None))
                .collect();
            let (left, right) = Topology::new(&node("online", None, parts)).sides();
            (left.len(), right.len())
        };
        assert_eq!(sides(vec![]), (0, 0));
        assert_eq!(sides(vec![("a", "sensor")]), (0, 1));
        assert_eq!(sides(vec![("a", "sensor"), ("p", "actuator")]), (1, 1));
        let many = vec![("a", "sensor"), ("b", "sensor"), ("c", "sensor")];
        assert_eq!(sides(many), (1, 2));
    }

    #[test]
    fn a_sleeping_node_has_no_working_component_and_keeps_its_faults() {
        let parts = vec![
            part("a", "sensor", "working", None),
            part("b", "sensor", "fault", None),
        ];
        let shown = Topology::new(&node("sleeping", None, parts));
        assert_eq!(
            (shown.parts[0].tone, shown.parts[1].tone),
            ("sleeping", "bad")
        );
    }

    #[test]
    fn the_real_drawing_fits_only_the_reported_models() {
        let wiring = exported().accept("node-579814").unwrap();
        assert!(exported().accept("node-01").is_none());
        let view = |board, bench| {
            Topology::new(&node(
                "online",
                board,
                vec![part("soil-1", "sensor", "working", bench)],
            ))
        };
        let real = view(Some("esp"), Some("sen0601"));
        assert!(wiring.fits(&real));
        let wired = wiring.of(&real.parts[0]).unwrap();
        assert_eq!(wired.steps.len(), 2);
        assert_eq!(wiring.name("iso", "de").0, "DFRobot DFR0845");
        assert!(wiring.name("iso", "de").1.starts_with("DFR0845"));

        assert!(!wiring.fits(&view(Some("esp32c6xiao"), None)));
        assert!(!wiring.fits(&view(None, None)));
        assert!(
            wiring
                .of(&view(Some("esp"), Some("sen0641")).parts[0])
                .is_none()
        );
        assert!(wiring.of(&view(Some("esp"), None).parts[0]).is_none());
    }

    #[test]
    fn a_name_for_another_address_is_refused() {
        for bad in ["", "../x", "a b", "a?b", "A"] {
            let mut wiring = exported();
            wiring.diagram = bad.into();
            assert!(wiring.accept("node-579814").is_none(), "{bad}");
        }
    }
}
