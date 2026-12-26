//! Read-only projection of permanent walkthroughs and saved measurements.
use super::*;
use rhizo_wiring::history::{Entry, measurement};

#[derive(Default)]
pub(super) struct Cursor {
    revisions: BTreeMap<String, String>,
    marked: BTreeSet<(String, u32)>,
    measurements: BTreeSet<String>,
    checked: Option<Instant>,
}

fn number(v: &Value) -> Option<u32> {
    v.as_u64()?.try_into().ok()
}

impl Bridge {
    async fn publish(&self, e: &Entry) -> Result<(), Failure> {
        // One record the Hub would refuse must not stop every later one.
        if !e.valid() {
            tracing::warn!(walkthrough = %e.walkthrough, event = %e.event, "bench summary skipped");
            return Ok(());
        }
        self.tell(Method::POST, "/bench-history", &json!(e)).await?;
        Ok(())
    }

    pub(super) async fn history(&mut self, saved: &Value) -> Result<(), Failure> {
        let map = match std::fs::read(self.args.links.with_file_name("evidence.json")) {
            Ok(bytes) => serde_json::from_slice(&bytes)?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Value::Null,
            Err(e) => return Err(e.into()),
        };
        for (slug, rev) in saved.as_object().into_iter().flatten() {
            if !rhizo_wiring::is_id(slug) || slug.starts_with('.') {
                continue;
            }
            let Some(rev) = rev.as_str().filter(|v| rhizo_wiring::is_id(v)) else {
                continue;
            };
            let previous = self.progress.revisions.get(slug);
            if previous.is_some_and(|s| s == rev) {
                continue;
            }
            let path = format!("/api/files/{slug}");
            let file = self.ask(&path, None).await?;
            if file["revision"] != rev {
                continue;
            }
            let d = &file["diagram"];
            let base = Entry {
                walkthrough: slug.clone(),
                revision: rev.into(),
                at: d["updatedAt"].as_str().unwrap_or_default().into(),
                ..Entry::default()
            };
            if slug == "current-bench-state" {
                for w in d["wires"].as_array().into_iter().flatten() {
                    let Some(id) = w["id"].as_str().filter(|id| rhizo_wiring::is_id(id)) else {
                        continue;
                    };
                    for (event, confirmed) in [
                        ("verified", w["evidence"] == "verified"),
                        ("connected", w["placementConfirmed"] == true),
                    ] {
                        if confirmed {
                            self.publish(&Entry {
                                event: event.into(),
                                component: Some(id.into()),
                                owner_confirmed: event == "connected",
                                ..base.clone()
                            })
                            .await?;
                        }
                    }
                }
            } else if let Some(steps) = d["steps"].as_array().filter(|s| !s.is_empty()) {
                let delta = if let Some(old) = previous {
                    self.ask(&format!("{path}/progress/wait?since={old}&timeout=1"), None)
                        .await?
                } else {
                    Value::Null
                };
                let marks = delta["marks"]
                    .as_array()
                    .filter(|_| delta["marksOnly"] == true && delta["revision"] == rev);
                if marks.is_some()
                    || steps.iter().any(|s| {
                        s["completed"] == true
                            || s["actions"]
                                .as_array()
                                .is_some_and(|a| a.iter().any(|v| v["completed"] == true))
                    })
                {
                    self.publish(&Entry {
                        event: "started".into(),
                        at: marks
                            .and_then(|m| m.first())
                            .and_then(|v| v["at"].as_str())
                            .unwrap_or(&base.at)
                            .into(),
                        ..base.clone()
                    })
                    .await?;
                }
                let mut before = previous.map_or("", String::as_str);
                for mark in marks.into_iter().flatten() {
                    let Some(step) = number(&mark["step"]) else {
                        continue;
                    };
                    let mut e = Entry {
                        step: Some(step),
                        action: number(&mark["action"]),
                        owner_confirmed: mark["by"] == "person" && mark["completed"] == true,
                        revision: mark["revision"].as_str().unwrap_or(rev).into(),
                        at: mark["at"].as_str().unwrap_or_default().into(),
                        event: if mark["completed"] == true {
                            "step"
                        } else {
                            "unmarked"
                        }
                        .into(),
                        ..base.clone()
                    };
                    self.publish(&e).await?;
                    // Only explicitly classified, whole-step reports describe a stop.
                    if e.action.is_none()
                        && mark["completed"] == true
                        && let Some(code @ ("stopped" | "problem" | "passed" | "failed")) =
                            map[slug][before][step.to_string()]["event"].as_str()
                    {
                        e.event = code.into();
                        self.publish(&e).await?;
                    }
                    before = mark["revision"].as_str().unwrap_or_default();
                }
                for (i, s) in steps.iter().enumerate() {
                    let step = u32::try_from(i + 1)?;
                    let key = (slug.clone(), step);
                    if s["completed"] == true {
                        if !self.progress.marked.contains(&key)
                            && !marks.is_some_and(|ms| {
                                ms.iter().any(|m| {
                                    m["step"] == step
                                        && m["action"].is_null()
                                        && m["completed"] == true
                                })
                            })
                        {
                            self.publish(&Entry {
                                step: Some(step),
                                event: "step".into(),
                                ..base.clone()
                            })
                            .await?;
                        }
                        self.progress.marked.insert(key);
                    } else {
                        self.progress.marked.remove(&key);
                    }
                }
                if steps.iter().all(|s| s["completed"] == true) {
                    self.publish(&Entry {
                        event: "completed".into(),
                        ..base
                    })
                    .await?;
                }
            }
            self.progress.revisions.insert(slug.clone(), rev.into());
        }
        if self
            .progress
            .checked
            .is_some_and(|t| t.elapsed() < Duration::from_secs(30))
        {
            return Ok(());
        }
        let records = self.ask("/api/measurements?kind=diagram", None).await?;
        for m in records.as_array().into_iter().flatten() {
            let Some(id) = m["id"].as_str() else { continue };
            if self.progress.measurements.contains(id) {
                continue;
            }
            let source = &m["source"];
            let contract = &map[source["id"].as_str().unwrap_or_default()]
                [source["revision"].as_str().unwrap_or_default()][m["step"]["index"].to_string()];
            for entry in measurement(m, contract) {
                self.publish(&entry).await?;
            }
            self.progress.measurements.insert(id.into());
        }
        self.progress.checked = Some(Instant::now());
        Ok(())
    }
}
