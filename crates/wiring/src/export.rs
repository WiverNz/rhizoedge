//! Picks the wiring of one Node out of the answers of Bench Wiring.
use crate::{End, Link, Part, Texts, Wire, Wiring};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};

struct Pin {
    name: String,
    role: String,
    at: [f64; 2],
}

pub(crate) fn text(value: &Value) -> String {
    value.as_str().unwrap_or_default().to_owned()
}

/// Bench Wiring stores a text in one language or in several.
pub(crate) fn texts(value: &Value) -> Texts {
    match value {
        Value::String(one) => Texts::from([("en".to_owned(), one.clone())]),
        Value::Object(many) => many
            .iter()
            .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_owned())))
            .collect(),
        _ => Texts::new(),
    }
}

fn point(value: &Value) -> [f64; 2] {
    [0, 1].map(|i| value[i].as_f64().unwrap_or_default())
}

/// Joins pairs of contacts to nets.
fn nets(pairs: &Value) -> Vec<BTreeSet<String>> {
    let mut nets: Vec<BTreeSet<String>> = Vec::new();
    for pair in pairs.as_array().into_iter().flatten() {
        let mut joined: BTreeSet<String> =
            pair.as_array().into_iter().flatten().map(text).collect();
        let (touching, apart) = nets.into_iter().partition(|n| !n.is_disjoint(&joined));
        nets = apart;
        joined.extend::<Vec<_>>(touching.into_iter().flatten().collect());
        nets.push(joined);
    }
    nets
}

fn split(contact: &str) -> (&str, &str) {
    contact.split_once(':').unwrap_or((contact, ""))
}

/// The steps from `start` to every part that `nets` lead to.
fn steps(start: &str, known: &BTreeMap<String, u32>, nets: &[&Net]) -> BTreeMap<String, u32> {
    let mut found = known.clone();
    found.entry(start.to_owned()).or_insert(0);
    let mut queue: VecDeque<_> = found.keys().cloned().collect();
    // Near ones first.
    queue.make_contiguous().sort_by_key(|p| found[p]);
    while let Some(here) = queue.pop_front() {
        let next = found[&here] + 1;
        for net in nets
            .iter()
            .filter(|n| n.contacts.iter().any(|c| c.0 == here))
        {
            for (part, _) in &net.contacts {
                if !found.contains_key(part) {
                    found.insert(part.clone(), next);
                    queue.push_back(part.clone());
                }
            }
        }
    }
    found
}

struct Net {
    contacts: Vec<(String, String)>,
    kind: &'static str,
    color: Option<String>,
}

/// The wiring of a Node.
///
/// `drawing` is a stored diagram, `plan` the answer of `/api/solder-plan` for it,
/// and `catalog` the answers of `/api/catalog/components/{type}?pins=all`.
///
/// # Errors
///
/// Says which linked part the drawing does not have.
pub fn export(
    link: &Link,
    revision: &str,
    drawing: &Value,
    plan: &Value,
    catalog: &HashMap<String, Value>,
) -> Result<Wiring, String> {
    let mut parts = BTreeMap::new();
    let mut pins: BTreeMap<String, BTreeMap<String, Pin>> = BTreeMap::new();
    // The plan leaves out breadboards, loose jumpers and instruments. The board
    // it adds is not in the drawing.
    let kept: BTreeSet<&str> = plan["devices"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|d| d["id"].as_str())
        .collect();
    for device in drawing["devices"].as_array().into_iter().flatten() {
        let (id, kind) = (text(&device["id"]), text(&device["type"]));
        let entry = catalog.get(&kind).unwrap_or(&Value::Null);
        if !kept.contains(id.as_str()) || entry["category"] == "cable" {
            continue;
        }
        let canvas = &entry["dimensions"]["canvas"];
        parts.insert(
            id.clone(),
            Part {
                name: entry["name"].as_str().unwrap_or(&kind).to_owned(),
                kind,
                label: texts(&device["label"]),
                size: ["width", "height"].map(|k| canvas[k].as_f64().unwrap_or(200.)),
                column: None,
                pins: BTreeMap::new(),
            },
        );
        let list = entry["pins"]["list"].as_array().into_iter().flatten();
        let list = list.map(|p| {
            let pin = Pin {
                name: text(&p["name"]),
                role: text(&p["role"]),
                at: point(&p["position"]),
            };
            (text(&p["id"]), pin)
        });
        pins.insert(id, list.collect());
    }
    for part in std::iter::once(&link.node).chain(link.components.values()) {
        if !parts.contains_key(part) {
            return Err(format!("{} has no part {part}", link.diagram));
        }
    }

    let mut colors: Vec<(String, String)> = Vec::new();
    for wire in drawing["wires"].as_array().into_iter().flatten() {
        for end in ["from", "to"] {
            if let (Some(end), Some(color)) = (wire[end].as_str(), wire["color"].as_str())
                && crate::is_color(color)
            {
                colors.push((end.to_owned(), color.to_owned()));
            }
        }
    }
    let nets: Vec<Net> = nets(&plan["requiredNets"])
        .into_iter()
        .filter_map(|net| {
            // One contact of each part is enough: a part joins the others inside.
            let mut contacts: Vec<(String, String)> = Vec::new();
            for contact in &net {
                let (part, pin) = split(contact);
                let known = pins.get(part).is_some_and(|p| p.contains_key(pin));
                if known && !contacts.iter().any(|c| c.0 == part) {
                    contacts.push((part.to_owned(), pin.to_owned()));
                }
            }
            let role =
                |test: fn(&str) -> bool| contacts.iter().any(|(a, b)| test(&pins[a][b].role));
            let kind = if role(|r| r == "ground") {
                "ground"
            } else if role(|r| r.starts_with("supply")) {
                "power"
            } else {
                "signal"
            };
            let color = colors
                .iter()
                .find(|(end, _)| net.contains(end))
                .map(|(_, color)| color.clone());
            (contacts.len() > 1).then_some(Net {
                contacts,
                kind,
                color,
            })
        })
        .collect();

    // Signals first: a shared ground would lead straight past a converter.
    let signals: Vec<&Net> = nets.iter().filter(|n| n.kind == "signal").collect();
    let by_signal = steps(&link.node, &BTreeMap::new(), &signals);
    let columns = steps(&link.node, &by_signal, &nets.iter().collect::<Vec<_>>());

    let mut wires = Vec::new();
    for mut net in nets {
        let far = |part: &str| columns.get(part).copied().unwrap_or(u32::MAX);
        net.contacts
            .sort_by_key(|(part, _)| (far(part), part.clone()));
        let end = |(part, pin): &(String, String)| {
            let at = &pins[part][pin];
            // Not for GND or 3V3: the drawing joins those pins inside the board
            // and does not say which one is used.
            let name = if at.role == "gpio" {
                format!("{} ({pin})", at.name)
            } else {
                at.name.clone()
            };
            End {
                part: part.clone(),
                pin: pin.clone(),
                name,
            }
        };
        for other in &net.contacts[1..] {
            wires.push(Wire {
                from: end(&net.contacts[0]),
                to: end(other),
                kind: net.kind.to_owned(),
                color: net.color.clone(),
            });
        }
    }
    let order = |w: &Wire| {
        ["signal", "power", "ground"]
            .iter()
            .position(|k| *k == w.kind)
    };
    wires.sort_by(|a, b| {
        let key = |w: &Wire| {
            (
                w.from.part.clone(),
                w.to.part.clone(),
                order(w),
                w.from.name.clone(),
            )
        };
        key(a).cmp(&key(b))
    });
    for wire in &wires {
        for end in [&wire.from, &wire.to] {
            if let Some(part) = parts.get_mut(&end.part) {
                part.pins
                    .insert(end.pin.clone(), pins[&end.part][&end.pin].at);
            }
        }
    }
    for (id, part) in &mut parts {
        part.column = columns.get(id).copied();
    }
    Ok(Wiring {
        diagram: link.diagram.clone(),
        revision: revision.to_owned(),
        drawn_at: text(&drawing["updatedAt"]),
        node: link.node.clone(),
        components: link.components.clone(),
        parts,
        wires,
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;

    fn catalog() -> HashMap<String, Value> {
        let part = |category: &str, pins: &[(&str, &str, &str)]| {
            let pins: Vec<_> = pins
                .iter()
                .enumerate()
                .map(|(i, (id, name, role))| json!({"id": id, "name": name, "role": role, "position": [0, i]}))
                .collect();
            json!({"name": category, "category": category, "pins": {"list": pins},
                   "dimensions": {"canvas": {"width": 10, "height": 20}}})
        };
        HashMap::from([
            (
                "mcu".into(),
                part(
                    "controller",
                    &[
                        ("J1", "IO4", "gpio"),
                        ("G", "GND", "ground"),
                        ("V", "3V3", "supply"),
                    ],
                ),
            ),
            (
                "conv".into(),
                part(
                    "communication",
                    &[
                        ("T", "T", "input"),
                        ("O", "OUT", "output"),
                        ("-", "-", "ground"),
                    ],
                ),
            ),
            (
                "probe".into(),
                part(
                    "sensor",
                    &[
                        ("S", "S", "output"),
                        ("GND", "GND", "ground"),
                        ("VCC", "VCC", "supply-input"),
                    ],
                ),
            ),
            ("lead".into(), part("cable", &[("1", "1", "unspecified")])),
        ])
    }

    fn run(pairs: Value, components: &[(&str, &str)]) -> Result<Wiring, String> {
        let devices = json!([
            {"id": "m", "type": "mcu", "label": "Board"}, {"id": "c", "type": "conv"},
            {"id": "p1", "type": "probe"}, {"id": "p2", "type": "probe"},
            {"id": "w", "type": "lead"}, {"id": "bb", "type": "breadboard"}
        ]);
        let drawing = json!({"title": {"en": "T"}, "updatedAt": "2026-12-22T00:00:00Z", "devices": devices,
            "wires": [{"from": "bb:a1", "to": "w:1", "color": "#00ff00"}]});
        let kept: Vec<_> = devices
            .as_array()
            .unwrap()
            .iter()
            .take(5)
            .cloned()
            .collect();
        let plan = json!({"devices": kept, "requiredNets": pairs});
        let link = Link {
            diagram: "bench".into(),
            node: "m".into(),
            components: components
                .iter()
                .map(|(a, b)| ((*a).into(), (*b).into()))
                .collect(),
        };
        let wiring = export(&link, "r1", &drawing, &plan, &catalog())?;
        wiring.check().unwrap();
        Ok(wiring)
    }

    #[test]
    fn a_shared_ground_does_not_hide_the_converter() {
        let wiring = run(
            json!([
                ["m:J1", "w:1"],
                ["w:1", "c:T"],
                ["c:O", "p1:S"],
                ["m:G", "c:-"],
                ["m:G", "p1:GND"],
                ["m:V", "p1:VCC"]
            ]),
            &[("soil-0", "p1")],
        )
        .unwrap();
        let columns: Vec<_> = ["m", "c", "p1", "p2"]
            .map(|p| wiring.parts[p].column)
            .into();
        assert_eq!(columns, [Some(0), Some(1), Some(2), None]);
        // Cables and breadboards are followed, not shown.
        assert_eq!(wiring.parts.len(), 4);
        assert_eq!(wiring.wires.len(), 5);
        let first = wiring.wires.iter().find(|w| w.from.pin == "J1").unwrap();
        assert_eq!(
            (first.from.name.as_str(), first.to.name.as_str()),
            ("IO4 (J1)", "T")
        );
        assert_eq!(first.color.as_deref(), Some("#00ff00"));
        assert_eq!(wiring.parts["m"].label["en"], "Board");
    }

    #[test]
    fn components_on_one_contact_stay_side_by_side() {
        let wiring = run(
            json!([["m:J1", "p1:S"], ["m:J1", "p2:S"]]),
            &[("a", "p1"), ("b", "p2")],
        )
        .unwrap();
        assert_eq!(wiring.parts["p1"].column, wiring.parts["p2"].column);
        assert_eq!(wiring.wires.len(), 2);
    }

    #[test]
    fn a_part_that_is_not_drawn_is_named() {
        assert!(
            run(json!([]), &[("a", "nothing")])
                .unwrap_err()
                .contains("nothing")
        );
    }

    #[test]
    fn what_comes_from_outside_is_checked() {
        let good = run(json!([["m:J1", "p1:S"]]), &[("a", "p1")]).unwrap();
        let bad: [fn(&mut Wiring); 6] = [
            |w| w.diagram = "../x".into(),
            |w| w.node = "gone".into(),
            |w| w.wires[0].color = Some("url(x)".into()),
            |w| w.wires[0].to.pin = "gone".into(),
            |w| w.parts.get_mut("m").unwrap().size[0] = f64::NAN,
            |w| w.parts.get_mut("m").unwrap().name = "x".repeat(301),
        ];
        for (i, change) in bad.into_iter().enumerate() {
            let mut wiring = good.clone();
            change(&mut wiring);
            assert!(wiring.check().is_err(), "{i}");
        }
    }
}
