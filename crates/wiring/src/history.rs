//! Closed, read-only evidence contract. Neither raw frames nor arbitrary note
//! fields cross the bridge. This type cannot create a Node fault or clear one.
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// One revision-bound mark, wiring observation or saved measurement.
#[derive(Serialize, Deserialize, Default, Clone)]
#[serde(default, deny_unknown_fields)]
pub struct Entry {
    /// Bench activity code.
    pub event: String,
    /// Permanent diagram slug.
    pub walkthrough: String,
    /// Upstream content revision.
    pub revision: String,
    /// ISO instant reported by Bench Wiring.
    pub at: String,
    /// One-based step.
    pub step: Option<u32>,
    /// One-based action.
    pub action: Option<u32>,
    /// Only an explicit person mark or placement confirmation.
    pub owner_confirmed: bool,
    /// Mapped component or connection ID.
    pub component: Option<String>,
    /// Immutable raw evidence at /api/measurements/{id}.
    pub measurement: Option<String>,
    /// Source instrument family.
    pub instrument: Option<String>,
    /// Measurement mode.
    pub mode: Option<String>,
    /// Engineering unit.
    pub unit: Option<String>,
    /// Valid reading, absent for rejected evidence.
    pub value: Option<f64>,
    /// Declared interval in the same unit.
    pub range: Option<[f64; 2]>,
    /// Saved verdict. Never inferred from the interval.
    pub verdict: Option<String>,
}
impl Entry {
    /// Validate again at the trust boundary.
    pub fn valid(&self) -> bool {
        let token = |s: &String| crate::is_id(s) && !s.starts_with('.');
        matches!(
            self.event.as_str(),
            "started"
                | "completed"
                | "step"
                | "unmarked"
                | "connected"
                | "verified"
                | "measurement"
                | "measuring"
                | "outside"
                | "failed"
                | "passed"
                | "stopped"
                | "problem"
        ) && token(&self.walkthrough)
            && token(&self.revision)
            && self.component.as_ref().is_none_or(token)
            && self.measurement.as_ref().is_none_or(token)
            && self.step != Some(0)
            && self.action != Some(0)
            && matches!(
                self.instrument.as_deref(),
                None | Some("p4390" | "scope" | "manual")
            )
            && matches!(
                self.verdict.as_deref(),
                None | Some("pass" | "fail" | "inconclusive")
            )
            && self.unit.iter().chain(self.mode.iter()).all(|s| {
                s.len() <= 32
                    && s.chars()
                        .all(|c| c.is_alphanumeric() || " _-./%°Ωµ".contains(c))
            })
            && self.range.is_none_or(|[a, b]| a <= b)
    }
    /// Stable identity across retries and bridge restarts.
    pub fn key(&self) -> String {
        // A wire's confirmation is one fact, not one per later edit of the
        // bench state: every save gives the whole diagram a new revision.
        let part = if matches!(self.event.as_str(), "started" | "verified" | "connected") {
            "first"
        } else {
            self.measurement.as_deref().unwrap_or(&self.revision)
        };
        format!(
            "bench:{}:{}:{}:{}:{}:{}",
            self.walkthrough,
            part,
            self.step.unwrap_or_default(),
            self.action.unwrap_or_default(),
            self.component.as_deref().unwrap_or_default(),
            self.event
        )
    }
}

/// Convert a saved measurement into a summary and separate outcome facts.
/// Mapping is explicit per diagram revision and step, never a parsed note.
pub fn measurement(m: &Value, mapping: &Value) -> Vec<Entry> {
    let source = &m["source"];
    if source["kind"] != "diagram" || m["id"].as_str().is_none() {
        return vec![];
    }
    let series = &m["series"];
    let automated = m["origin"] == "instrument";
    let clean =
        !automated || (series["status"] == "complete" && series["stats"]["evidenceOk"] == true);
    let string = |v: &Value| v.as_str().map(str::to_owned);
    let unit = string(&m["unit"]);
    let range = if mapping["unit"] == m["unit"] && unit.is_some() {
        serde_json::from_value(mapping["range"].clone()).ok()
    } else {
        None
    };
    let mut entry = Entry {
        event: "measurement".into(),
        walkthrough: string(&source["id"]).unwrap_or_default(),
        revision: string(&source["revision"]).unwrap_or_default(),
        step: serde_json::from_value(m["step"]["index"].clone()).ok(),
        component: string(&mapping["component"]),
        measurement: string(&m["id"]),
        at: string(&m["measuredAt"])
            .or_else(|| string(&m["createdAt"]))
            .unwrap_or_default(),
        instrument: Some(
            if automated {
                "p4390"
            } else if m["origin"] == "capture" {
                "scope"
            } else {
                "manual"
            }
            .into(),
        ),
        mode: string(&series["stats"]["function"]).or_else(|| string(&m["quantity"])),
        unit,
        range,
        value: m["value"].as_f64().filter(|_| clean),
        verdict: string(&m["verdict"]),
        ..Entry::default()
    };
    if !entry.valid() {
        entry.mode = None;
        entry.unit = None;
        entry.range = None;
        entry.value = None
    }
    let mut out = vec![];
    if let Some(at) = series["startedAt"].as_str() {
        out.push(Entry {
            event: "measuring".into(),
            value: None,
            verdict: None,
            at: at.into(),
            ..entry.clone()
        });
    }
    out.push(entry.clone());
    if let (Some(x), Some([lo, hi])) = (entry.value, entry.range)
        && !(lo..=hi).contains(&x)
    {
        out.push(Entry {
            event: "outside".into(),
            ..entry.clone()
        });
    }
    if matches!(entry.verdict.as_deref(), Some("pass" | "fail")) {
        entry.event = if m["verdict"] == "pass" {
            "passed"
        } else {
            "failed"
        }
        .into();
        out.push(entry);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use serde_json::json;
    #[test]
    fn instrument_evidence_is_not_owner_confirmation() {
        let mut m = json!({"id":"abc","source":{"kind":"diagram","id":"walk","revision":"123"},"step":{"index":2},"origin":"instrument","unit":"V","value":5.2,"series":{"startedAt":"2026-01-01T10:00:00Z","frames":["private"],"status":"complete","stats":{"function":"DCV","evidenceOk":true}}});
        let map = json!({"range":[4.9,5.1],"component":"rail","unit":"V"});
        let facts = measurement(&m, &map);
        assert_eq!(
            facts.iter().map(|e| e.event.as_str()).collect::<Vec<_>>(),
            ["measuring", "measurement", "outside"]
        );
        assert!(facts.iter().all(|e| e.valid() && !e.owner_confirmed));
        assert!(!serde_json::to_string(&facts).unwrap().contains("private"));
        m["series"]["stats"]["evidenceOk"] = json!(false);
        assert!(
            measurement(&m, &map)
                .iter()
                .all(|e| e.value.is_none() && e.event != "outside")
        );
    }

    #[test]
    fn wire_confirmation_survives_new_revisions() {
        let wire = |revision: &str| Entry {
            event: "verified".into(),
            walkthrough: "current-bench-state".into(),
            revision: revision.into(),
            component: Some("w1".into()),
            ..Entry::default()
        };
        assert_eq!(wire("1").key(), wire("2").key());
        let step = |revision: &str| Entry {
            event: "step".into(),
            step: Some(1),
            ..wire(revision)
        };
        assert_ne!(step("1").key(), step("2").key());
    }
}
