//! The hardware plan operations (MOD-13): apply, rollback and discard, each
//! one whole operation over the plan revision the request was made against,
//! with its concurrency rules here and nowhere else. The HTTP handlers
//! (`api/components`) load the Node and translate [`Refusal`] into the error
//! envelope; nothing here knows HTTP.
//!
//! - **apply** sends what can be sent: Hub-side service marks, and the
//!   monitoring or hardware block as a retained `node.config`, with the plan's
//!   sent state, history and marks in the configuration's transaction.
//! - **rollback** wants the last confirmed setup again. When that is what the
//!   Node reports, it is a withdrawal like discard; otherwise the confirmed
//!   setup is sent as a new version, with the plan in the same transaction.
//! - **discard** forgets pending wishes and withdraws an unapplied change.

use chrono::{DateTime, Utc};
use rhizo_storage::BeginWrite as _;
use rhizo_storage::HubDb;
use serde_json::Value;

use crate::control::command::Commander;
use crate::control::config::{self, ConfigRejection, PlanDiscard, PlanSent, ServiceMark};
use crate::error::HubError;
use crate::hardware::checks::{blocks, check_with};
use crate::hardware::configuration::peripherals;
use crate::hardware::diff::{PlanChange, changes_with, pair, reachable};
use crate::hardware::models::Models;
use crate::hardware::observed::{observed_plan, remote};
use crate::hardware::plan::Plan;
use crate::hardware::store::{self, stored};

/// What an operation needs: storage, the configuration lifecycle, the time.
pub(crate) struct Ctx<'a> {
    /// The Hub database.
    pub db: &'a HubDb,
    /// The configuration lifecycle's commander.
    pub commander: &'a Commander,
    /// Now.
    pub now: DateTime<Utc>,
}

/// Why an operation changed nothing (or, for `Broker`, committed but could
/// not hand the version to the client yet).
#[derive(Debug)]
pub(crate) enum Refusal {
    /// The plan was saved since the revision the request was made against;
    /// the current revision.
    Changed(i64),
    /// The plan has errors; the issues.
    Invalid(Vec<crate::hardware::checks::PlanIssue>),
    /// A dose of this Node is open.
    Watering,
    /// A soil probe needs its Modbus address; the Component.
    SoilAddress(String),
    /// The contract refused the configuration.
    Contract(ConfigRejection),
    /// The pump of this Node is held stopped.
    PumpNotReleased(String),
    /// Committed; only the broker is away.
    Broker,
    /// Storage failed.
    Storage,
}

impl From<sqlx::Error> for Refusal {
    fn from(_: sqlx::Error) -> Self {
        Self::Storage
    }
}

async fn revision_now(db: &HubDb, node_id: &str) -> Result<i64, Refusal> {
    Ok(stored(db, node_id).await?.map_or(0, |s| s.revision))
}

/// Whether a reported Component is a sensor (only sensors go out of
/// service).
pub(crate) fn is_sensor(node: &Value, id: &str) -> bool {
    node["components"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|c| c["id"] == id && c["class"] == "sensor")
}

/// The out-of-service changes the plan wants, for sensors only.
fn service_marks(resolved: &Models, node: &Value, plan: &Plan, there: &Plan) -> Vec<ServiceMark> {
    let keys = resolved.keys(plan);
    pair(plan, there, &keys)
        .into_iter()
        .filter_map(|(w, o)| {
            let (w, o) = (w?, o?);
            (w.enabled != o.enabled && is_sensor(node, &o.id)).then(|| ServiceMark {
                component_id: o.id.clone(),
                in_service: w.enabled,
            })
        })
        .collect()
}

/// Apply: sends the stored plan (or, with no plan stored, what is there).
///
/// # Errors
/// See [`Refusal`].
pub(crate) async fn apply(
    ctx: &Ctx<'_>,
    node_id: &str,
    node: &Value,
    expected: i64,
) -> Result<(), Refusal> {
    send(ctx, node_id, node, expected, None).await
}

/// Sends what can be sent, over `expected`; a rollback passes its plan,
/// which becomes the desired plan in the same transaction.
async fn send(
    ctx: &Ctx<'_>,
    node_id: &str,
    node: &Value,
    expected: i64,
    rollback: Option<&Plan>,
) -> Result<(), Refusal> {
    let s = stored(ctx.db, node_id).await?;
    let revision = s.as_ref().map_or(0, |s| s.revision);
    if revision != expected {
        return Err(Refusal::Changed(revision));
    }
    let there = observed_plan(node);
    let desired = rollback.cloned().unwrap_or_else(|| {
        s.as_ref()
            .map_or_else(|| there.clone(), |s| s.desired.clone())
    });
    let applied = s
        .as_ref()
        .and_then(|s| s.applied.clone())
        .unwrap_or_else(|| there.clone());
    // Every model of this operation, resolved once (MOD-13).
    let resolved = Models::resolve(ctx.db, &[&desired, &there, &applied]).await?;
    let issues = check_with(ctx.db, &resolved, &desired, node).await?;
    if blocks(&issues) {
        return Err(Refusal::Invalid(issues));
    }
    // Nothing is changed while a dose of this Node is open: a configuration
    // switches the pump off and may restart the Node (M13-057).
    if crate::firmware::watering_open(ctx.db, node_id).await? {
        return Err(Refusal::Watering);
    }
    let at = ctx.now.timestamp_millis();
    if s.is_none() {
        // The first plan of this Node: what is there, over revision 0.
        if let Err(changed) =
            store::save(ctx.db, node_id, &desired, Some(0), ("saved", None), at).await?
        {
            return Err(Refusal::Changed(changed.revision));
        }
    }
    let revision = if s.is_none() { 1 } else { revision };
    let pending = changes_with(&resolved, &desired, &there, &applied, remote(node));
    let reached = reachable(&desired, &there, &pending);
    let marks = service_marks(&resolved, node, &desired, &there);
    if pending.iter().any(PlanChange::by_config) {
        let keys = resolved.keys(&desired);
        let block = peripherals(&desired, &keys, &pending, remote(node).hardware)
            .map_err(Refusal::SoilAddress)?;
        // The plan's sent revision and history are written with the version,
        // before it is published (MOD-11): refused when the plan changed.
        let sent = reached.text();
        let plan = PlanSent {
            revision,
            sent_json: &sent,
            service: &marks,
            desired: rollback,
        };
        // The plan is the whole wanted setup (seventh review P1-02): its block
        // replaces a pending one instead of merging with it, so nothing the
        // plan no longer wants rides along. Apply and rollback alike.
        let committed =
            config::replace_peripherals(ctx.commander, node_id, block, Some(plan), ctx.now).await;
        return match committed {
            Ok(Ok(_)) => Ok(()),
            Ok(Err(rejection)) => Err(Refusal::Contract(rejection)),
            Err(HubError::PumpNotReleased(n)) => Err(Refusal::PumpNotReleased(n)),
            Err(HubError::Conflict(_)) => {
                Err(Refusal::Changed(revision_now(ctx.db, node_id).await?))
            }
            // Committed with its service marks; only the broker is away.
            Err(HubError::Mqtt(_)) => Err(Refusal::Broker),
            Err(_) => Err(Refusal::Storage),
        };
    }
    if let Some(target) = rollback {
        // Nothing for the Node to do to hold the target: the plan becomes
        // the target and any hardware change it has not applied is withdrawn
        // (a new version without it, the versions that carried it
        // superseded), with the service marks, in one transaction.
        return withdraw(ctx, node_id, revision, target, "rollback", &marks).await;
    }
    if store::hardware_pending(ctx.db, node_id).await? {
        // The Node needs no change for this plan, but one it has not applied
        // is still waiting (a part added and taken out again before the Node
        // came back): it is withdrawn, with the marks, in one transaction.
        return withdraw(ctx, node_id, revision, &desired, "sent", &marks).await;
    }
    if marks.is_empty() {
        return Ok(());
    }
    // Hub-side changes alone: one transaction, over the revision read.
    let mut tx = ctx.db.pool().begin_write().await?;
    let current: i64 =
        sqlx::query_scalar("SELECT revision FROM node_component_plans WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0);
    if current != revision {
        return Err(Refusal::Changed(current));
    }
    config::write_service(&mut tx, node_id, &marks, at).await?;
    tx.commit().await?;
    Ok(())
}

/// Rollback: the last confirmed setup again, as a replacement (sixth review
/// P1-03). What the Node must change to hold it is worked out against what
/// it reports, as for any send; when that is nothing (also when the
/// confirmed plan holds details the Node's report cannot show, such as scale
/// settings), an unapplied hardware change is withdrawn; otherwise the block
/// sent replaces the pending one. Plan, version and history are one
/// transaction either way.
///
/// # Errors
/// See [`Refusal`].
pub(crate) async fn rollback(
    ctx: &Ctx<'_>,
    node_id: &str,
    node: &Value,
    expected: i64,
) -> Result<(), Refusal> {
    let Some(s) = stored(ctx.db, node_id).await? else {
        // No plan stored: nothing to go back from.
        return if expected == 0 {
            Ok(())
        } else {
            Err(Refusal::Changed(0))
        };
    };
    if s.revision != expected {
        return Err(Refusal::Changed(s.revision));
    }
    let there = observed_plan(node);
    let target = s
        .applied
        .clone()
        .or_else(|| s.previous.clone())
        .unwrap_or_else(|| there.clone());
    send(ctx, node_id, node, s.revision, Some(&target)).await
}

/// Discard: what the Node reports becomes the plan, and an unapplied
/// hardware change is withdrawn ([`config::discard_plan`]).
///
/// # Errors
/// See [`Refusal`].
pub(crate) async fn discard(
    ctx: &Ctx<'_>,
    node_id: &str,
    node: &Value,
    expected: i64,
) -> Result<(), Refusal> {
    if stored(ctx.db, node_id).await?.is_none() {
        // No plan stored: nothing to discard.
        return if expected == 0 {
            Ok(())
        } else {
            Err(Refusal::Changed(0))
        };
    }
    withdraw(
        ctx,
        node_id,
        expected,
        &observed_plan(node),
        "discarded",
        &[],
    )
    .await
}

/// The plan becomes `desired` over `revision`, and an unapplied hardware
/// change is withdrawn, in one operation.
async fn withdraw(
    ctx: &Ctx<'_>,
    node_id: &str,
    revision: i64,
    desired: &Plan,
    event: &str,
    service: &[ServiceMark],
) -> Result<(), Refusal> {
    let desired = desired.text();
    let discard = PlanDiscard {
        revision,
        desired_json: &desired,
        event,
        service,
    };
    match config::discard_plan(ctx.commander, node_id, discard, ctx.now).await {
        Ok(_) => Ok(()),
        Err(HubError::Conflict(_)) => Err(Refusal::Changed(revision_now(ctx.db, node_id).await?)),
        Err(_) => Err(Refusal::Storage),
    }
}
