//! How the Components of a Node are drawn in Bench Wiring, in the form that the
//! Hub stores and the UI draws.
//!
//! Bench Wiring keeps the drawing, the part catalog, the pictures and the
//! tracing of nets. [`export`] only picks out what concerns one Node. A drawing
//! shows intended wiring. It never says what is really connected.
mod details;
mod export;
pub use details::{Contact, Details, Diagram, Document, Example, LANGUAGES, details, is_web};
pub use export::export;

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// A text by language, `en` at least.
pub type Texts = BTreeMap<String, String>;

/// Which drawn part is what. Only a person knows this, so it is never guessed.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Link {
    /// Stable physical bench ID.
    pub bench: String,
    /// The drawn part that is the board of the Node.
    pub node: String,
    /// The drawn part of each Component.
    pub components: BTreeMap<String, String>,
}

/// The drawn wiring of one Node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wiring {
    /// Name of the drawing.
    pub diagram: String,
    /// Revision of the drawing in Bench Wiring.
    pub revision: String,
    /// When the drawing was saved.
    pub drawn_at: String,
    /// The part that is the board of the Node.
    pub node: String,
    /// The part of each Component.
    pub components: BTreeMap<String, String>,
    /// Everything drawn except cables, breadboards and instruments.
    pub parts: BTreeMap<String, Part>,
    /// Connections between parts, with cables and breadboards already followed.
    pub wires: Vec<Wire>,
}

/// A drawn part.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Part {
    /// Type in the catalog of Bench Wiring, `bench_type` in the hardware catalog.
    #[serde(rename = "type")]
    pub kind: String,
    /// Product name.
    pub name: String,
    /// What the drawing calls it.
    pub label: Texts,
    /// Size without a picture.
    pub size: [f64; 2],
    /// Steps from the board, for the layout. `None` when nothing leads there.
    pub column: Option<u32>,
    /// Places of the wired contacts, in the coordinates of its picture.
    pub pins: BTreeMap<String, [f64; 2]>,
}

/// One connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wire {
    /// The end nearer to the board.
    pub from: End,
    /// The other end.
    pub to: End,
    /// `signal`, `power` or `ground`.
    pub kind: String,
    /// Color of the drawn wire, `#rrggbb`.
    pub color: Option<String>,
}

/// One end of a connection.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct End {
    /// Id of the part.
    pub part: String,
    /// Id of the contact.
    pub pin: String,
    /// What to call the contact.
    pub name: String,
}

/// Whether a text can be a name of a part type, a drawing or a part.
#[must_use]
pub fn is_id(text: &str) -> bool {
    (1..=80).contains(&text.len())
        && text
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
}

fn is_color(text: &str) -> bool {
    text.strip_prefix('#')
        .is_some_and(|hex| matches!(hex.len(), 3 | 6) && hex.bytes().all(|c| c.is_ascii_hexdigit()))
}

impl Wiring {
    /// What is wrong with a wiring from outside.
    ///
    /// # Errors
    ///
    /// Names the first problem.
    pub fn check(&self) -> Result<(), &'static str> {
        if !is_id(&self.diagram) || !is_id(&self.revision) {
            return Err("invalid name or revision of the drawing");
        }
        if self.parts.len() > 100 || self.wires.len() > 1000 || self.components.len() > 100 {
            return Err("too many parts or wires");
        }
        let texts = self
            .parts
            .values()
            .flat_map(|p| p.label.values())
            .chain(self.parts.values().map(|p| &p.name))
            .chain(self.wires.iter().flat_map(|w| [&w.from.name, &w.to.name]))
            .chain([&self.drawn_at]);
        if texts.into_iter().any(|t| t.chars().count() > 300) {
            return Err("a text is too long");
        }
        let sizes = self.parts.values().flat_map(|p| {
            p.size
                .iter()
                .chain(p.pins.values().flatten())
                .copied()
                .collect::<Vec<_>>()
        });
        if sizes.into_iter().any(|n| !n.is_finite() || n.abs() > 1e5) {
            return Err("a size is out of range");
        }
        if self
            .parts
            .iter()
            .any(|(id, p)| !is_id(id) || !is_id(&p.kind) || p.column.is_some_and(|c| c > 100))
        {
            return Err("invalid part");
        }
        if !self.parts.contains_key(&self.node)
            || self
                .components
                .iter()
                .any(|(id, part)| !is_id(id) || !self.parts.contains_key(part))
        {
            return Err("a linked part is not in the drawing");
        }
        let known = |e: &End| {
            self.parts
                .get(&e.part)
                .is_some_and(|p| p.pins.contains_key(&e.pin))
        };
        if self.wires.iter().any(|w| {
            !known(&w.from)
                || !known(&w.to)
                || !matches!(w.kind.as_str(), "signal" | "power" | "ground")
                || w.color.as_deref().is_some_and(|c| !is_color(c))
        }) {
            return Err("invalid wire");
        }
        Ok(())
    }
}

/// Recognises the same picture again. Not a protection against forgery.
#[must_use]
pub fn version(text: &str) -> String {
    // FNV-1a, 64 bit.
    let hash = text.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
        (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3)
    });
    format!("{hash:016x}")
}

/// The `viewBox` of a picture: left, top, width and height.
#[must_use]
pub fn view_box(svg: &str) -> Option<[f64; 4]> {
    let head = svg.trim_start().strip_prefix("<svg")?.split('>').next()?;
    let value = head.split("viewBox=\"").nth(1)?.split('"').next()?;
    let numbers: Vec<f64> = value
        .split([' ', ','])
        .filter(|n| !n.is_empty())
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let area: [f64; 4] = numbers.try_into().ok()?;
    (area.iter().all(|n| n.is_finite() && n.abs() <= 1e5) && area[2] > 0. && area[3] > 0.)
        .then_some(area)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;

    #[test]
    fn a_picture_needs_a_view_box() {
        assert_eq!(
            view_box(r#"<svg xmlns="x" viewBox="-7 0 20.5 30"><g/></svg>"#),
            Some([-7., 0., 20.5, 30.])
        );
        for bad in [
            "",
            "<p>",
            "<svg><g viewBox=\"0 0 1 1\"/></svg>",
            r#"<svg viewBox="0 0 0 1">"#,
            r#"<svg viewBox="0 0 1">"#,
            r#"<svg viewBox="0 0 inf 1">"#,
        ] {
            assert_eq!(view_box(bad), None, "{bad}");
        }
    }

    #[test]
    fn versions_differ() {
        assert_eq!(version("a"), version("a"));
        assert_ne!(version("a"), version("b"));
        assert!(is_id(&version("")));
    }
}

pub mod history;
