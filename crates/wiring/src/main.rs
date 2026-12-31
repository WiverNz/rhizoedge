//! Brings drawings, part pictures and part descriptions from Bench Wiring to the Hub.
//!
//! Optional. The Hub never asks Bench Wiring for anything and keeps the last
//! drawing it got, so both can be off at any time. This program only reads Bench
//! Wiring and changes nothing on a Node.
use clap::Parser;
use reqwest::{Client, Method, StatusCode};
use rhizo_wiring::{Example, LANGUAGES, Link, Wiring, details, export, is_id, version, view_box};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::PathBuf;
use std::time::{Duration, Instant};

/// How often the Hub is told that a drawing is still the current one.
const CONFIRM: Duration = Duration::from_secs(60);

#[derive(Parser)]
#[command(version = env!("CARGO_PKG_VERSION"), about = "Brings drawings from Bench Wiring to the Hub")]
struct Args {
    /// Bench Wiring. It answers only under a loopback name.
    #[arg(
        long,
        env = "BENCH_WIRING_URL",
        default_value = "http://localhost:8765"
    )]
    bench: String,
    /// The Hub.
    #[arg(long, env = "RHIZO_HUB_URL", default_value = "http://127.0.0.1:8080")]
    hub: String,
    /// Which drawing belongs to which Node.
    #[arg(
        long,
        env = "RHIZO_WIRING_LINKS",
        default_value = "docs/wiring/links/nodes.json"
    )]
    links: PathBuf,
    /// The hardware catalog, for the pictures and descriptions of its parts.
    #[arg(
        long,
        env = "RHIZO_HARDWARE_CATALOG",
        default_value = "docs/hardware/catalog.json"
    )]
    catalog: PathBuf,
    /// Seconds between two looks for a saved drawing.
    #[arg(long, default_value_t = 3, value_parser = clap::value_parser!(u64).range(1..=3600))]
    interval: u64,
    /// Look once and stop. Fails when something could not be brought over.
    #[arg(long)]
    once: bool,
}

type Failure = Box<dyn std::error::Error + Send + Sync>;

mod progress;
struct Bridge {
    args: Args,
    http: Client,
    /// What the Hub has: the revision and the link it was made with.
    sent: BTreeMap<String, (String, Link, Instant)>,
    /// Part types whose pictures were compared since Bench Wiring came up.
    pictures: BTreeSet<String>,
    /// The same for the descriptions.
    details: BTreeSet<String>,
    /// The last trouble, so that it is written once and not every few seconds.
    trouble: BTreeMap<String, String>,
}

impl Bridge {
    async fn ask(&self, path: &str, body: Option<&Value>) -> Result<Value, Failure> {
        let url = format!("{}{path}", self.args.bench);
        let request = match body {
            None => self.http.get(url),
            Some(body) => self.http.post(url).json(body),
        };
        Ok(request.send().await?.error_for_status()?.json().await?)
    }

    async fn tell(&self, method: Method, path: &str, body: &Value) -> Result<StatusCode, Failure> {
        let url = format!("{}/api/v1/hardware{path}", self.args.hub);
        let answer = self.http.request(method, url).json(body).send().await?;
        let status = answer.status();
        if status.is_success() || status == StatusCode::CONFLICT {
            return Ok(status);
        }
        let text = answer.text().await.unwrap_or_default();
        Err(format!(
            "the Hub answered {status}: {}",
            text.chars().take(200).collect::<String>()
        )
        .into())
    }

    fn report(&mut self, what: &str, result: Result<(), Failure>) -> bool {
        match result {
            Ok(()) => {
                if self.trouble.remove(what).is_some() {
                    tracing::info!(what, "works again");
                }
                true
            }
            Err(error) => {
                let error = error.to_string();
                if self.trouble.get(what) != Some(&error) {
                    tracing::warn!(what, %error, "will try again");
                    self.trouble.insert(what.to_owned(), error);
                }
                false
            }
        }
    }

    async fn draw(&self, link: &Link) -> Result<Wiring, Failure> {
        let stored = self
            .ask(&format!("/api/benches/{}/current", link.bench), None)
            .await?;
        let drawing = &stored["record"]["content"];
        let revision = stored["current"].as_str().ok_or("no current state")?;
        let mut result = self.wiring(link, revision, drawing).await?;
        result.drawn_at = stored["record"]["created"]
            .as_str()
            .unwrap_or_default()
            .into();
        Ok(result)
    }

    async fn wiring(
        &self,
        link: &Link,
        revision: &str,
        drawing: &Value,
    ) -> Result<Wiring, Failure> {
        let body = json!({"diagram": drawing});
        let plan = self.ask("/api/connectivity", Some(&body)).await?;
        let kinds: BTreeSet<&str> = drawing["devices"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|d| d["type"].as_str())
            .filter(|k| is_id(k))
            .collect();
        let mut catalog = HashMap::new();
        for kind in kinds {
            // Without `pins=all` a long list of contacts is cut.
            let path = format!("/api/catalog/components/{kind}?pins=all");
            catalog.insert(kind.to_owned(), self.ask(&path, None).await?);
        }
        Ok(export(link, revision, drawing, &plan, &catalog)?)
    }

    /// Sends a changed drawing, or says that the last one is still current.
    async fn node(&mut self, id: &str, link: &Link, revision: Option<&str>) -> Result<(), Failure> {
        let confirm = format!("/nodes/{id}/wiring/checked");
        let Some(revision) = revision else {
            let body = json!({"problem": "drawing_missing"});
            self.sent.remove(id);
            self.tell(Method::POST, &confirm, &body).await?;
            return Err(format!("no drawing {}", link.bench).into());
        };
        if let Some((sent, with, at)) = self.sent.get_mut(id)
            && sent == revision
            && with == link
        {
            if at.elapsed() < CONFIRM {
                return Ok(());
            }
            *at = Instant::now();
            let body = json!({"revision": revision});
            if self.tell(Method::POST, &confirm, &body).await? == StatusCode::CONFLICT {
                // The Hub lost it, for example with its database.
                self.sent.remove(id);
            }
            return Ok(());
        }
        let wiring = match self.draw(link).await {
            Ok(wiring) => wiring,
            Err(error) => {
                let body = json!({"problem": "drawing_unusable"});
                self.tell(Method::POST, &confirm, &body).await?;
                return Err(error);
            }
        };
        let sent = wiring.revision.clone();
        let types: Vec<_> = wiring.parts.values().map(|p| p.kind.clone()).collect();
        self.tell(
            Method::PUT,
            &format!("/nodes/{id}/wiring"),
            &serde_json::to_value(&wiring)?,
        )
        .await?;
        tracing::info!(node = id, diagram = link.bench, "drawing sent to the Hub");
        self.sent
            .insert(id.to_owned(), (sent, link.clone(), Instant::now()));
        self.pictures(types).await
    }

    async fn pictures(&mut self, types: Vec<String>) -> Result<(), Failure> {
        let new: BTreeSet<_> = types
            .into_iter()
            .filter(|t| is_id(t) && !self.pictures.contains(t))
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let url = format!("{}/api/v1/hardware/pictures", self.args.hub);
        let known: BTreeMap<String, Value> = self
            .http
            .get(url)
            .send()
            .await?
            .error_for_status()?
            .json()
            .await?;
        for kind in new {
            let url = format!("{}/api/catalog/components/{kind}/picture", self.args.bench);
            let answer = self.http.get(url).send().await?;
            // An older Bench Wiring has no pictures. The UI shows names then.
            if answer.status() == StatusCode::NOT_FOUND {
                tracing::warn!(kind, "Bench Wiring has no picture");
                self.pictures.insert(kind);
                continue;
            }
            let svg = answer.error_for_status()?.text().await?;
            if view_box(&svg).is_none() {
                return Err(format!("the picture of {kind} has no size").into());
            }
            if known.get(&kind).map(|k| &k["version"]) != Some(&json!(version(&svg))) {
                self.tell(
                    Method::PUT,
                    &format!("/pictures/{kind}"),
                    &json!({"svg": svg}),
                )
                .await?;
                tracing::info!(kind, "picture sent to the Hub");
            }
            self.pictures.insert(kind);
        }
        Ok(())
    }

    /// Everything about one type of part, and its examples ready to be drawn.
    async fn describe(&self, kind: &str) -> Result<Value, Failure> {
        let mut answers = BTreeMap::new();
        for lang in LANGUAGES {
            let path = format!("/api/catalog/components/{kind}?pins=all&lang={lang}");
            answers.insert(lang.to_owned(), self.ask(&path, None).await?);
        }
        let mut examples = Vec::new();
        for example in answers["en"]["wiring"]["examples"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let drawing = &example["diagram"];
            let devices = drawing["devices"].as_array().map_or(&[][..], Vec::as_slice);
            // A controller in the middle, or the part itself.
            let mut middle = devices.iter().find(|d| d["type"] == kind);
            for device in devices {
                let kind = device["type"].as_str().unwrap_or_default();
                let path = format!("/api/catalog/components/{kind}");
                if is_id(kind) && self.ask(&path, None).await?["category"] == "controller" {
                    middle = Some(device);
                    break;
                }
            }
            let Some(node) = middle.and_then(|d| d["id"].as_str()) else {
                continue;
            };
            let link = Link {
                bench: "example".into(),
                node: node.to_owned(),
                components: BTreeMap::new(),
            };
            // One that cannot be drawn does not hide the rest.
            match self.wiring(&link, "example", drawing).await {
                Ok(drawing) => examples.push(Example {
                    title: serde_json::from_value(example["title"].clone()).unwrap_or_default(),
                    drawing,
                }),
                Err(error) => tracing::warn!(kind, %error, "an example cannot be drawn"),
            }
        }
        Ok(serde_json::to_value(details(&answers, examples))?)
    }

    /// Brings the descriptions of parts whose text changed.
    async fn descriptions(&mut self, types: &[String]) -> Result<(), Failure> {
        let new: Vec<_> = types
            .iter()
            .filter(|t| is_id(t) && !self.details.contains(*t))
            .cloned()
            .collect();
        if new.is_empty() {
            return Ok(());
        }
        let url = format!("{}/api/v1/hardware/parts", self.args.hub);
        let answer = self.http.get(url).send().await?.error_for_status()?;
        let known: BTreeMap<String, String> = answer.json().await?;
        for kind in new {
            let body = self.describe(&kind).await?;
            let details: rhizo_wiring::Details = serde_json::from_value(body.clone())?;
            if known.get(&kind) != Some(&version(&serde_json::to_string(&details)?)) {
                self.tell(Method::PUT, &format!("/parts/{kind}"), &body)
                    .await?;
                tracing::info!(kind, "description sent to the Hub");
            }
            // Its examples may show parts that the catalog does not have.
            let shown = details
                .examples
                .iter()
                .flat_map(|e| e.drawing.parts.values().map(|p| p.kind.clone()))
                .collect();
            self.pictures(shown).await?;
            self.details.insert(kind);
        }
        Ok(())
    }

    /// The hardware that Rhizo Edge knows.
    fn catalog_types(&self) -> Result<Vec<String>, Failure> {
        let catalog: Value = serde_json::from_slice(&std::fs::read(&self.args.catalog)?)?;
        let entries = ["boards", "components", "parts"]
            .iter()
            .flat_map(|k| catalog[*k].as_array());
        Ok(entries
            .flatten()
            .filter_map(|e| e["bench_type"].as_str().map(str::to_owned))
            .collect())
    }

    fn links(&self) -> Result<BTreeMap<String, Link>, Failure> {
        let links: BTreeMap<String, Link> =
            serde_json::from_slice(&std::fs::read(&self.args.links)?)?;
        match links.iter().find(|(id, l)| !is_id(id) || !is_id(&l.bench)) {
            Some((id, _)) => Err(format!("invalid name in the link of {id}").into()),
            None => Ok(links),
        }
    }

    async fn look(&mut self) -> bool {
        let links = match self.links() {
            Ok(links) => links,
            Err(error) => return self.report("links", Err(error)),
        };
        self.report("links", Ok(()));
        // Only assigned state revisions feed the hardware view.
        let saved = match self.ask("/api/benches", None).await {
            Ok(saved) => saved,
            Err(error) => {
                // A new version may come up with other pictures.
                self.pictures.clear();
                self.details.clear();
                return self.report("Bench Wiring", Err(error));
            }
        };
        self.report("Bench Wiring", Ok(()));
        let types = self.catalog_types();
        let result = self.history(&links).await;
        let mut good = self.report("walkthrough history", result);
        for (id, link) in links {
            let result = self
                .node(
                    &id,
                    &link,
                    saved
                        .as_array()
                        .and_then(|list| list.iter().find(|b| b["id"] == link.bench))
                        .and_then(|b| b["current"].as_str()),
                )
                .await;
            good &= self.report(&id, result);
        }
        // After the drawings: this takes longer when it is new.
        match types {
            Ok(types) => {
                let result = self.pictures(types.clone()).await;
                good &= self.report("pictures", result);
                let result = self.descriptions(&types).await;
                good &= self.report("descriptions", result);
            }
            Err(error) => good &= self.report("catalog", Err(error)),
        }
        good
    }
}

#[tokio::main]
async fn main() -> Result<(), Failure> {
    tracing_subscriber::fmt().with_target(false).init();
    let args = Args::parse();
    let http = Client::builder().timeout(Duration::from_secs(10)).build()?;
    let (once, pause) = (args.once, Duration::from_secs(args.interval));
    let mut bridge = Bridge {
        args,
        http,
        sent: BTreeMap::new(),
        pictures: BTreeSet::new(),
        details: BTreeSet::new(),
        trouble: BTreeMap::new(),
    };
    loop {
        let good = bridge.look().await;
        if once {
            return if good {
                Ok(())
            } else {
                Err("not everything was brought over".into())
            };
        }
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            () = stopped() => return Ok(()),
        }
    }
}

/// As the first process of a container a program ignores these by default.
async fn stopped() {
    #[cfg(unix)]
    if let Ok(mut term) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
    {
        tokio::select! {
            _ = term.recv() => {}
            _ = tokio::signal::ctrl_c() => {}
        }
        return;
    }
    let _ = tokio::signal::ctrl_c().await;
}
