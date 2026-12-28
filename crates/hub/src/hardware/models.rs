//! Model resolution (MOD-13): what a model id stands for, from the built-in
//! catalog or the owner's models, resolved once per plan to the driver-level
//! key every check and block uses.

use crate::hardware::catalog;
use crate::hardware::plan::{Plan, Wanted};
use rhizo_board_resources::models;
use rhizo_storage::HubDb;
use serde_json::Value;

/// The most Components one plan may have.
pub(crate) const MAX_COMPONENTS: usize = 32;
/// How long a Node may take to confirm before the plan says so.
/// What `node.config` may change of a driver-level model, from the shared
/// model table (MOD-07): `Local` for a model the table does not list.
pub(crate) fn remote_class(key: &str) -> models::Remote {
    models::spec(key).map_or(models::Remote::Local, |s| s.remote)
}

/// Whether a driver-level model is a battery fuel gauge, sent to a Node that
/// also lists `config.gauge` (ADR-036). The list is the shared gauge table, so
/// a new family needs no edit here and a new module on a known chip none at all.
pub(crate) fn is_gauge(key: &str) -> bool {
    rhizo_board_resources::gauges::gauge(key).is_some()
}

/// The module facts of a catalog model (its `gauge` block).
pub(crate) fn module_facts(model: &str) -> Option<rhizo_domain::battery::ModuleFacts> {
    let (_, e) = catalog::known(model)?;
    serde_json::from_value(e.get("gauge")?.clone()).ok()
}

/// A battery profile of the catalog.
pub(crate) fn battery_profile(id: &str) -> Option<rhizo_domain::battery::BatteryProfile> {
    let (_, e) = catalog::known(id)?;
    let mut p: rhizo_domain::battery::BatteryProfile =
        serde_json::from_value(e.get("battery")?.clone()).ok()?;
    p.id = id.to_owned();
    p.name = e["name"].as_str().unwrap_or(id).to_owned();
    Some(p)
}

/// What is known of a model, from the built-in catalog or the owner's models.
#[derive(Clone, Debug, Default)]
pub(crate) struct Model {
    pub(crate) known: bool,
    pub(crate) class: String,
    pub(crate) bus: Option<String>,
    pub(crate) driver: bool,
    pub(crate) bench_type: Option<String>,
    /// The built-in model it stands for.
    pub(crate) key: String,
}

pub(crate) async fn model(db: &HubDb, id: &str) -> Result<Model, sqlx::Error> {
    // A commercial module on a known chip (DFR0563 on the MAX17043) stands
    // for that chip's driver: `driver_model` in its catalog entry.
    let from = |key: &str, e: &Value| Model {
        key: e["driver_model"].as_str().unwrap_or(key).to_owned(),
        known: true,
        class: e["class"].as_str().unwrap_or("part").to_owned(),
        bus: e["bus"].as_str().map(str::to_owned),
        driver: e["driver"].is_string()
            && e["support"]
                .as_array()
                .is_some_and(|s| s.iter().any(|v| v == "implemented")),
        bench_type: e["bench_type"].as_str().map(str::to_owned),
    };
    if let Some((_, e)) = catalog::known(id) {
        return Ok(from(id, e));
    }
    let row: Option<(Option<String>, String)> = sqlx::query_as(
        "SELECT driver_model, interfaces_json FROM hardware_models WHERE model_id=? AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_optional(db.pool())
    .await?;
    Ok(match row {
        None => Model::default(),
        Some((Some(driver), _)) if catalog::known(&driver).is_some() => {
            let (_, e) = catalog::known(&driver).unwrap_or(("", &Value::Null));
            from(&driver, e)
        }
        Some((_, interfaces)) => Model {
            known: true,
            class: "part".into(),
            bus: serde_json::from_str::<Vec<String>>(&interfaces)
                .ok()
                .and_then(|i| i.into_iter().next()),
            key: id.to_owned(),
            ..Model::default()
        },
    })
}

/// Every model one operation's plans name, each resolved once (MOD-13):
/// the plan view and the hardware service resolve the wanted, observed and
/// confirmed plans together, and the checks, the diff, the placements and
/// the service marks read from this instead of resolving per stage.
#[derive(Debug, Default)]
pub(crate) struct Models(std::collections::HashMap<String, Model>);

impl Models {
    /// Resolves every distinct model of `plans`.
    ///
    /// # Errors
    /// Storage failures (an owner's model is read from storage).
    pub(crate) async fn resolve(db: &HubDb, plans: &[&Plan]) -> Result<Self, sqlx::Error> {
        let mut map = std::collections::HashMap::new();
        for w in plans.iter().flat_map(|p| &p.components) {
            if !map.contains_key(&w.model) {
                map.insert(w.model.clone(), model(db, &w.model).await?);
            }
        }
        Ok(Self(map))
    }

    /// What a model stands for: unknown when not resolved here.
    pub(crate) fn get(&self, id: &str) -> Model {
        self.0.get(id).cloned().unwrap_or_default()
    }

    /// The resolved driver-level key of every Component of `plan`, by id,
    /// for [`key`].
    pub(crate) fn keys(&self, plan: &Plan) -> Vec<(String, String)> {
        plan.components
            .iter()
            .map(|w| (w.id.clone(), self.get(&w.model).key))
            .collect()
    }
}

/// The built-in model a model stands for: itself, or the driver an own model
/// links to.
pub(crate) async fn model_key(db: &HubDb, id: &str) -> Result<String, sqlx::Error> {
    Ok(model(db, id).await?.key)
}

/// The driver-level model a wanted Component stands for, from the keys
/// [`model`] resolved per Component id: an owner's model linked to a built-in
/// driver gets every check that driver needs (MOD-02). Without a resolved key
/// the model id itself.
pub(crate) fn key<'a>(keys: &'a [(String, String)], w: &'a Wanted) -> &'a str {
    keys.iter()
        .find(|(id, _)| *id == w.id)
        .map_or(w.model.as_str(), |(_, k)| k.as_str())
}
