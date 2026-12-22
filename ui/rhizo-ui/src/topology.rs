//! What the connection diagram shows, without drawing it.
//!
//! The simple diagram needs only what a Node reports. The detailed one places the
//! parts of a Bench Wiring drawing, of which the Hub keeps the last copy. A
//! drawing says how something is meant to be wired, not what is there.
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
    /// Its type in Bench Wiring, for the picture.
    pub bench_type: Option<String>,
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
    pub bench_type: Option<String>,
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

    /// Stands in for a Node where only the board of a drawing is known.
    pub fn of_drawing(drawing: &Drawing) -> Self {
        let board = drawing.name(&drawing.node, "en").0;
        Self {
            node_id: String::new(),
            title: board.clone(),
            named: false,
            board,
            tone: "between",
            state: String::new(),
            faulted: false,
            parts: Vec::new(),
            bench_type: None,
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

/// The last drawing the Hub got for a Node, and what differs from its report.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wiring {
    pub drawing: Drawing,
    pub synced_at: Option<String>,
    pub checked_at: Option<String>,
    pub problem: Option<String>,
    pub differences: Vec<Difference>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Drawing {
    pub diagram: String,
    pub drawn_at: String,
    pub node: String,
    pub components: BTreeMap<String, String>,
    pub parts: BTreeMap<String, Drawn>,
    pub wires: Vec<Wire>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Drawn {
    #[serde(rename = "type")]
    pub kind: String,
    name: String,
    label: BTreeMap<String, String>,
    size: [f64; 2],
    /// Steps from the board. `None`: drawn without wires to it.
    column: Option<usize>,
    pins: BTreeMap<String, [f64; 2]>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Wire {
    pub from: End,
    pub to: End,
    pub kind: String,
    pub color: Option<String>,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct End {
    pub part: String,
    pub pin: String,
    pub name: String,
}
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Difference {
    pub code: String,
    pub component_id: Option<String>,
    pub part: Option<String>,
}

/// A picture of a part that the Hub has, by type in Bench Wiring.
#[derive(Clone, Debug, PartialEq, Deserialize)]
pub struct Picture {
    pub version: String,
    pub view_box: [f64; 4],
}
pub type Pictures = BTreeMap<String, Picture>;

impl Drawing {
    /// Whether the drawn board is the reported one. Two unknown boards are not
    /// the same board.
    pub fn fits(&self, node: &Topology) -> bool {
        node.bench_type.is_some()
            && self.parts.get(&self.node).map(|p| &p.kind) == node.bench_type.as_ref()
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

    /// Connections between the same two parts, in the order of the drawing.
    pub fn pairs(&self) -> Vec<(&str, &str, Vec<&Wire>)> {
        let mut pairs: Vec<(&str, &str, Vec<&Wire>)> = Vec::new();
        for wire in &self.wires {
            let (from, to) = (wire.from.part.as_str(), wire.to.part.as_str());
            match pairs.iter_mut().find(|p| p.0 == from && p.1 == to) {
                Some(pair) => pair.2.push(wire),
                None => pairs.push((from, to, vec![wire])),
            }
        }
        pairs
    }

    pub fn url(&self) -> String {
        crate::catalog::bench_drawing(&self.diagram)
    }
}

pub fn link_tone(kind: &str) -> &'static str {
    match kind {
        "power" => "power",
        "ground" => "ground",
        _ => "signal",
    }
}

/// One line of the comparison: what is drawn, what the Node is set up for, and
/// what it could check. Being drawn never counts as being there.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub title: String,
    /// The Component to open, if the Node reports it.
    pub component: Option<String>,
    /// The drawn part, or `None`. Without a drawing nothing is known.
    pub drawn: Option<String>,
    pub configured: bool,
    /// Tone, state and how the Node knows. `None` where the Node says nothing.
    pub seen: Option<(&'static str, String, String)>,
    pub difference: Option<String>,
}

/// Compares the drawing with what the Node reports.
pub fn compare(node: &Topology, wiring: Option<&Wiring>, language: &str) -> Vec<Row> {
    let drawing = wiring.map(|w| &w.drawing);
    let name = |part: &str| drawing.map(|d| d.name(part, language).0);
    let differs = |component: Option<&str>, part: Option<&str>| {
        let all = &wiring?.differences;
        let hit = |d: &&Difference| match component {
            Some(id) => d.component_id.as_deref() == Some(id),
            None => d.component_id.is_none() && d.part.as_deref() == part,
        };
        all.iter().find(hit).map(|d| d.code.clone())
    };
    let board = drawing.map(|d| d.node.as_str());
    let mut rows = vec![Row {
        title: node.board.clone(),
        component: None,
        drawn: board.and_then(name),
        configured: true,
        seen: Some((node.tone, node.state.clone(), String::new())),
        difference: differs(None, board),
    }];
    rows.extend(node.parts.iter().map(|p| {
        let part = drawing.and_then(|d| d.components.get(&p.id));
        Row {
            title: p.title.clone(),
            component: Some(p.id.clone()),
            drawn: part.and_then(|part| name(part)),
            configured: true,
            seen: Some((p.tone, p.state.clone(), p.evidence.clone())),
            difference: differs(Some(&p.id), None),
        }
    }));
    let Some(drawing) = drawing else {
        return rows;
    };
    // What is only drawn: a Component the Node does not know, or a part between
    // that no Node can report.
    for part in drawing.parts.keys().filter(|p| **p != drawing.node) {
        let linked = drawing.components.iter().find(|(_, p)| *p == part);
        let id = linked.map(|(id, _)| id.as_str());
        if id.is_some_and(|id| node.parts.iter().any(|p| p.id == id)) {
            continue;
        }
        rows.push(Row {
            title: id.map_or_else(|| drawing.name(part, language).1, bounded),
            component: None,
            drawn: name(part),
            configured: false,
            seen: None,
            difference: differs(id, Some(part)),
        });
    }
    rows
}

/// A drawn part at its place.
#[derive(Clone, Debug, PartialEq)]
pub struct Placed {
    pub part: String,
    pub kind: String,
    pub name: String,
    pub label: String,
    /// The two lines above it.
    pub title: String,
    pub state: String,
    pub tone: &'static str,
    /// The Component it stands for, if the Node reports one.
    pub component: Option<Spot>,
    pub board: bool,
    /// Drawn, and the Node says something else or nothing.
    pub doubtful: bool,
    pub at: [f64; 2],
    pub size: [f64; 2],
    /// Turned by half, so that its contacts face the Node.
    pub turned: bool,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub path: String,
    pub tone: &'static str,
    pub color: Option<String>,
    pub hint: String,
}
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub size: [f64; 2],
    pub parts: Vec<Placed>,
    pub lines: Vec<Line>,
}

const GAP: [f64; 2] = [190., 70.];
/// Room for the two lines of text above a part.
pub const CAPTION: f64 = 90.;
/// A caption needs this much whatever the size of the part.
const NARROW: f64 = 300.;
/// Widths of one letter of the two lines, a little more than most have.
const LETTER: [f64; 2] = [18., 14.];

impl Scene {
    /// Places the parts in columns by their distance from the board. A part goes
    /// to the side of the board where its wires leave.
    pub fn new(
        drawing: &Drawing,
        node: &Topology,
        differences: &[Difference],
        pictures: &Pictures,
        language: &str,
    ) -> Self {
        let area = |id: &str| {
            let part = &drawing.parts[id];
            pictures
                .get(&part.kind)
                .map_or([0., 0., part.size[0], part.size[1]], |p| p.view_box)
        };
        // The place of a contact inside the picture.
        let contact = |end: &End, turned: bool| {
            let [x, y, w, h] = area(&end.part);
            let pin = drawing.parts[&end.part].pins.get(&end.pin);
            let [px, py] = pin.copied().unwrap_or([x + w / 2., y + h / 2.]);
            let at = [(px - x).clamp(0., w), (py - y).clamp(0., h)];
            if turned { [w - at[0], h - at[1]] } else { at }
        };
        let step = |id: &str| drawing.parts[id].column;
        let last = drawing.parts.values().filter_map(|p| p.column).max();
        let last = last.unwrap_or(0);

        // Signed columns: negative ones are left of the board.
        let mut columns: BTreeMap<&str, i32> = BTreeMap::new();
        columns.insert(&drawing.node, 0);
        for now in 1..=last {
            for id in drawing.parts.keys().filter(|id| step(id) == Some(now)) {
                let mut vote = 0i32;
                for wire in &drawing.wires {
                    let (near, far) = (&wire.from, &wire.to);
                    if far.part != *id || step(&near.part) != Some(now - 1) {
                        continue;
                    }
                    // Any part can use power and ground from either side.
                    let weight = if wire.kind == "signal" { 4 } else { 1 };
                    let left = if now == 1 {
                        contact(near, false)[0] < area(&near.part)[2] / 2.
                    } else {
                        columns.get(near.part.as_str()).is_some_and(|c| *c < 0)
                    };
                    vote += if left { -weight } else { weight };
                }
                let side = if vote < 0 { -1 } else { 1 };
                columns.insert(id, side * i32::try_from(now).unwrap_or(1));
            }
        }
        // Drawn without wires to the board: at the right edge.
        let right = columns.values().copied().max().unwrap_or(0) + 1;
        for id in drawing.parts.keys() {
            columns.entry(id).or_insert(right);
        }

        // A part is turned if most of its contacts look away from the board.
        let turned = |id: &str| {
            let column = columns[id];
            let (mut away, mut all) = (0i32, 0i32);
            for end in drawing.wires.iter().flat_map(|w| [&w.from, &w.to]) {
                if end.part == id {
                    let ([x, _], [_, _, w, _]) = (contact(end, false), area(id));
                    let outward = if x < w * 0.25 {
                        -1
                    } else if x > w * 0.75 {
                        1
                    } else {
                        0
                    };
                    all += 1;
                    away += outward * column.signum();
                }
            }
            away * 2 > all
        };

        // From the board outwards, each column in the order of what it hangs on.
        let mut places: BTreeMap<&str, [f64; 2]> = BTreeMap::new();
        let mut order: Vec<i32> = columns.values().copied().collect();
        order.sort_by_key(|c| (c.abs(), *c));
        order.dedup();
        // Title, state and tone. A part of an example is not between anything.
        let doubtful = |id: &str| differences.iter().any(|d| d.part.as_deref() == Some(id));
        let component = |id: &str| {
            let linked = drawing.components.iter().find(|(_, p)| *p == id);
            linked.and_then(|(id, _)| node.parts.iter().find(|p| p.id == *id))
        };
        let caption = |id: &str| {
            let (name, label) = drawing.name(id, language);
            match component(id) {
                Some(c) => (c.title.clone(), c.state.clone(), c.tone),
                None if *id == drawing.node => (node.title.clone(), node.state.clone(), node.tone),
                None if doubtful(id) => (name, t("d_only_drawn").to_owned(), "doubt"),
                None if node.node_id.is_empty() => (name, label, "between"),
                None => (name, t("d_between").to_owned(), "between"),
            }
        };
        // Names stand beside each other without being cut.
        let width = |id: &str| {
            let (title, state, _) = caption(id);
            let long = |text: &str, letter: f64| text.chars().count() as f64 * letter + 20.;
            area(id)[2]
                .max(NARROW)
                .max(long(&title, LETTER[0]))
                .max(long(&state, LETTER[1]))
        };
        let mut edges = [0., 0.];
        for column in order {
            let mut ids: Vec<(f64, &str)> = columns
                .iter()
                .filter(|(_, c)| **c == column)
                .map(|(id, _)| {
                    let mut heights = Vec::new();
                    for wire in &drawing.wires {
                        for (own, other) in [(&wire.from, &wire.to), (&wire.to, &wire.from)] {
                            if own.part == *id
                                && let Some(at) = places.get(other.part.as_str())
                            {
                                heights.push(at[1] + contact(other, false)[1]);
                            }
                        }
                    }
                    let mean = heights.iter().sum::<f64>() / heights.len().max(1) as f64;
                    (mean, *id)
                })
                .collect();
            ids.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(b.1)));
            let wide = ids.iter().map(|(_, id)| width(id)).fold(0., f64::max);
            let high: f64 = ids
                .iter()
                .map(|(_, id)| area(id)[3] + CAPTION + GAP[1])
                .sum();
            let start = match column {
                0 => {
                    edges = [-wide / 2., wide / 2.];
                    -wide / 2.
                }
                c if c < 0 => {
                    edges[0] -= GAP[0] + wide;
                    edges[0]
                }
                _ => {
                    edges[1] += GAP[0] + wide;
                    edges[1] - wide
                }
            };
            let mut y = -(high - GAP[1]) / 2. + CAPTION;
            for (_, id) in ids {
                places.insert(id, [start + (wide - area(id)[2]) / 2., y]);
                y += area(id)[3] + CAPTION + GAP[1];
            }
        }

        // Everything into view, with a margin for wires that swing out.
        let margin = 70.;
        let top = places.values().map(|p| p[1] - CAPTION).fold(0., f64::min) - margin;
        let bottom = places
            .iter()
            .map(|(id, p)| p[1] + area(id)[3])
            .fold(0., f64::max);
        let shift = [margin - edges[0], -top];
        for at in places.values_mut() {
            *at = [at[0] + shift[0], at[1] + shift[1]];
        }

        let lines = drawing
            .wires
            .iter()
            .map(|w| {
                let end = |e: &End| {
                    let ([x, y], [_, _, wide, high]) = (contact(e, turned(&e.part)), area(&e.part));
                    let place = places[e.part.as_str()];
                    // Leaves over the nearest edge.
                    let out = [
                        (x, [-1., 0.]),
                        (wide - x, [1., 0.]),
                        (y, [0., -1.]),
                        (high - y, [0., 1.]),
                    ];
                    let near = out.iter().min_by(|a, b| a.0.total_cmp(&b.0));
                    let near = near.map_or([1., 0.], |n| n.1);
                    ([place[0] + x, place[1] + y], near)
                };
                let ((a, u), (b, v)) = (end(&w.from), end(&w.to));
                let far = ((a[0] - b[0]).hypot(a[1] - b[1]) * 0.4).clamp(40., 160.);
                Line {
                    path: format!(
                        "M{:.1},{:.1} C{:.1},{:.1} {:.1},{:.1} {:.1},{:.1}",
                        a[0],
                        a[1],
                        a[0] + u[0] * far,
                        a[1] + u[1] * far,
                        b[0] + v[0] * far,
                        b[1] + v[1] * far,
                        b[0],
                        b[1]
                    ),
                    tone: link_tone(&w.kind),
                    color: w.color.clone(),
                    hint: format!("{} - {}", bounded(&w.from.name), bounded(&w.to.name)),
                }
            })
            .collect();
        let parts = places
            .iter()
            .map(|(id, at)| {
                let [_, _, w, h] = area(id);
                let (name, label) = drawing.name(id, language);
                let (title, state, tone) = caption(id);
                Placed {
                    part: (*id).to_owned(),
                    kind: drawing.parts[*id].kind.clone(),
                    name,
                    label,
                    title,
                    state,
                    tone,
                    component: component(id).cloned(),
                    board: *id == drawing.node,
                    doubtful: doubtful(id),
                    at: *at,
                    size: [w, h],
                    turned: turned(id),
                }
            })
            .collect();
        Self {
            size: [edges[1] - edges[0] + 2. * margin, bottom - top + margin],
            parts,
            lines,
        }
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

    /// The real drawing as the Hub gives it.
    fn real() -> Wiring {
        serde_json::from_str(include_str!("../tests/wiring/node-579814.json")).unwrap()
    }

    fn soil(board: Option<&str>, bench: Option<&str>) -> Topology {
        let parts = vec![part("soil-1", "sensor", "working", bench)];
        Topology::new(&node("online", board, parts))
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
    fn a_drawing_needs_the_reported_board() {
        let drawing = real().drawing;
        assert!(drawing.fits(&soil(Some("esp"), None)));
        assert!(!drawing.fits(&soil(Some("esp32c6xiao"), None)));
        assert!(!drawing.fits(&soil(None, None)));
        assert_eq!(drawing.name("iso", "de").0, "DFRobot DFR0845");
        assert_eq!(drawing.pairs()[1].2.len(), 4);
    }

    #[test]
    fn what_is_only_drawn_is_never_shown_as_seen() {
        let rows = compare(&soil(Some("esp"), Some("sen0601")), Some(&real()), "en");
        let find = |drawn: &str| {
            let hit = |r: &&Row| r.drawn.as_deref().is_some_and(|d| d.contains(drawn));
            rows.iter().find(hit).unwrap()
        };
        assert!(find("SEN0601").configured && find("SEN0601").seen.is_some());
        for (name, code) in [("SH1106", Some("not_reported")), ("DFR0845", None)] {
            let row = find(name);
            assert!(!row.configured && row.seen.is_none(), "{name}");
            assert_eq!(row.difference.as_deref(), code);
        }
        // Without a drawing only the report is left.
        let rows = compare(&soil(Some("esp"), Some("sen0601")), None, "en");
        assert_eq!(rows.len(), 2);
        assert!(
            rows.iter()
                .all(|r| r.drawn.is_none() && r.difference.is_none())
        );
    }

    #[test]
    fn parts_are_placed_without_overlap() {
        let wiring = real();
        let node = soil(Some("esp"), Some("sen0601"));
        let mut pictures = Pictures::new();
        for placed_with_pictures in [false, true] {
            if placed_with_pictures {
                let view_box = [-20., -10., 500., 160.];
                let picture = Picture {
                    version: "1".into(),
                    view_box,
                };
                pictures.insert("sen0601".into(), picture);
            }
            let scene = Scene::new(&wiring.drawing, &node, &wiring.differences, &pictures, "en");
            assert_eq!(scene.parts.len(), wiring.drawing.parts.len());
            assert_eq!(scene.lines.len(), wiring.drawing.wires.len());
            for (i, a) in scene.parts.iter().enumerate() {
                assert!(a.at[0] >= 0. && a.at[1] >= CAPTION);
                assert!(a.at[0] + a.size[0] <= scene.size[0]);
                assert!(a.at[1] + a.size[1] <= scene.size[1]);
                for b in &scene.parts[i + 1..] {
                    let apart =
                        |k: usize| a.at[k] + a.size[k] <= b.at[k] || b.at[k] + b.size[k] <= a.at[k];
                    assert!(apart(0) || apart(1), "{} covers {}", a.part, b.part);
                }
            }
            let find = |id: &str| scene.parts.iter().find(|p| p.part == id).unwrap();
            // The converter hangs on the right row of pins, the probe behind it.
            assert!(find("esp").at[0] < find("iso").at[0]);
            assert!(find("iso").at[0] < find("SOIL1").at[0]);
            assert!(find("SOIL1").component.is_some() && !find("SOIL1").doubtful);
            assert!(find("oled").doubtful && find("oled").component.is_none());
        }
    }
}
