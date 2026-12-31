//! Consume the durable Bench Wiring event stream. Acknowledge a page only
//! after every eligible summary has been accepted by the Hub.
use super::*;
use rhizo_wiring::history::{Entry, measurement};

impl Bridge {
    async fn publish(&self, item: &Entry) -> Result<(), Failure> {
        self.tell(Method::POST, "/bench-history", &json!(item))
            .await?;
        Ok(())
    }

    pub(super) async fn history(&self, links: &BTreeMap<String, Link>) -> Result<(), Failure> {
        let url = format!("{}/api/v1/hardware/bench-history", self.args.hub);
        let cursors: Value = self
            .http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        let info = self.ask("/api/info", None).await?;
        let installation = info["installation"]
            .as_str()
            .filter(|v| is_id(v))
            .ok_or("missing installation")?;
        let mut after = cursors[installation].as_u64().unwrap_or_default();
        let limit = info["cursor"].as_u64().ok_or("missing cursor")?;
        if after > limit {
            return Err("library restored behind Hub cursor".into());
        }
        while after < limit {
            let page = self
                .ask(&format!("/api/events?after={after}"), None)
                .await?;
            if page["installation"] != installation {
                return Err("library changed".into());
            }
            let next = page["cursor"]
                .as_u64()
                .filter(|n| *n > after)
                .ok_or("invalid cursor")?;
            for event in page["items"].as_array().ok_or("missing items")? {
                self.forward(installation, event, links).await?;
            }
            self.tell(
                Method::POST,
                "/bench-cursor",
                &json!({"installation":installation,"cursor":next}),
            )
            .await?;
            after = next;
        }
        Ok(())
    }

    async fn forward(
        &self,
        installation: &str,
        e: &Value,
        links: &BTreeMap<String, Link>,
    ) -> Result<(), Failure> {
        let kind = e["type"].as_str().unwrap_or_default();
        if !matches!(
            kind,
            "run.start" | "run.mark" | "measurement.create" | "bench.assign"
        ) {
            return Ok(());
        }
        let key = |v: &Value| {
            v.as_str()
                .filter(|s| is_id(s))
                .map(str::to_owned)
                .ok_or("invalid event key")
        };
        let entity = key(&e["entity"])?;
        let p = &e["payload"];
        let revision = key(&p["revision"])?;
        let rev = self
            .ask(&format!("/api/revisions/{revision}"), None)
            .await?;
        let document = key(&rev["document"])?;
        let doc = self
            .ask(&format!("/api/documents/{document}"), None)
            .await?;
        if doc["status"] != "published" {
            return Ok(());
        }
        let selected = |b: &str| links.values().any(|l| l.bench == b);
        if doc["bench"].as_str().is_some_and(|b| !selected(b)) {
            return Ok(());
        }
        let mut base = Entry {
            installation: installation.into(),
            event_id: key(&e["id"])?,
            walkthrough: document.clone(),
            revision: revision.clone(),
            at: e["at"].as_str().unwrap_or_default().into(),
            ..Entry::default()
        };
        if kind == "bench.assign" {
            if !selected(&entity) {
                return Ok(());
            }
            for wire in rev["content"]["wires"].as_array().into_iter().flatten() {
                for (event, ok) in [
                    ("verified", wire["evidence"] == "verified"),
                    ("connected", wire["placementConfirmed"] == true),
                ] {
                    if ok {
                        self.publish(&Entry {
                            event: event.into(),
                            component: Some(key(&wire["id"])?),
                            owner_confirmed: event == "connected",
                            ..base.clone()
                        })
                        .await?;
                    }
                }
            }
            return Ok(());
        }
        let run_id = if kind == "measurement.create" {
            p["run"].as_str()
        } else {
            Some(entity.as_str())
        };
        if let Some(run) = run_id {
            if !is_id(run) {
                return Err("invalid run".into());
            }
            let execution = self.ask(&format!("/api/runs/{run}"), None).await?;
            if execution["bench"].as_str().is_some_and(|b| !selected(b)) {
                return Ok(());
            }
            base.run = Some(run.into());
        }
        if kind == "measurement.create" {
            let mut record = self
                .ask(&format!("/api/measurements/{entity}"), None)
                .await?;
            record["source"]["document"] = json!(document);
            let mapping = match std::fs::read(self.args.links.with_file_name("evidence.json")) {
                Ok(bytes) => serde_json::from_slice(&bytes)?,
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => Value::Null,
                Err(err) => return Err(err.into()),
            };
            let step = record["source"]["step"].as_str().unwrap_or_default();
            for fact in measurement(&record, &mapping[&document][&revision][step], &base) {
                self.publish(&fact).await?;
            }
            return Ok(());
        }
        if kind == "run.start" {
            base.event = "started".into();
        } else {
            let steps = rev["content"]["steps"].as_array().ok_or("missing steps")?;
            let i = steps
                .iter()
                .position(|s| s["id"] == p["step"])
                .ok_or("missing step")?;
            base.step = Some(u32::try_from(i + 1)?);
            base.step_id = Some(key(&p["step"])?);
            if !p["action"].is_null() {
                let j = steps[i]["actions"]
                    .as_array()
                    .and_then(|actions| actions.iter().position(|a| a["id"] == p["action"]))
                    .ok_or("missing action")?;
                base.action = Some(u32::try_from(j + 1)?);
                base.action_id = Some(key(&p["action"])?);
            }
            base.owner_confirmed = e["actor"] == "person" && p["completed"] == true;
            base.event = if p["completed"] == true {
                "step"
            } else {
                "unmarked"
            }
            .into();
        }
        self.publish(&base).await?;
        if p["status"] == "completed" {
            self.publish(&Entry {
                event: "completed".into(),
                ..base
            })
            .await?;
        }
        Ok(())
    }
}
