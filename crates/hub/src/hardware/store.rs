//! Stored hardware plans (MOD-13): the plan row, its history, and what a
//! Node did with a sent plan. Typed inputs and results only: the API maps
//! them to HTTP, and the configuration that carries a plan is committed by
//! [`crate::control::config`].

use rhizo_storage::BeginWrite as _;
use rhizo_storage::HubDb;
use serde_json::json;

use super::plan::Plan;

/// How long a sent plan may wait for the Node's confirmation.
pub const CONFIRM_MS: i64 = 10 * 60_000;

/// What the Hub knows of a Node when it reconciles a sent plan.
#[derive(Clone, Debug, Default)]
pub struct Observation {
    /// The plan of what the Node reports now.
    pub observed: Plan,
    /// When the Node last reported (ms), if it has.
    pub reported_at: Option<i64>,
}

/// A save that lost to another one: the revision now stored.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Changed {
    /// The revision now stored.
    pub revision: i64,
}

/// A Node's stored plan: desired, sent, applied and the one before.
#[derive(Clone, Debug)]
pub struct Stored {
    /// The plan revision.
    pub revision: i64,
    /// The plan wanted.
    pub desired: Plan,
    /// When it was saved (ms).
    pub desired_at: i64,
    /// The configuration version that carried it, while unconfirmed.
    pub sent_version: Option<i64>,
    /// What the Node can confirm of it.
    pub sent: Option<Plan>,
    /// When it was sent (ms).
    pub sent_at: Option<i64>,
    /// What the Node confirmed last.
    pub applied: Option<Plan>,
    /// When (ms).
    pub applied_at: Option<i64>,
    /// The applied plan before that, to go back to.
    pub previous: Option<Plan>,
    /// Why the sent plan is not applied (`rejected`, `not_confirmed` ...).
    pub problem: Option<String>,
}

/// The stored plan of a Node, if any.
///
/// # Errors
/// Storage failures.
pub async fn stored(db: &HubDb, node: &str) -> Result<Option<Stored>, sqlx::Error> {
    use sqlx::Row as _;
    let row = sqlx::query("SELECT * FROM node_component_plans WHERE node_id=?")
        .bind(node)
        .fetch_optional(db.pool())
        .await?;
    let plan = |r: &sqlx::sqlite::SqliteRow, c: &str| {
        r.get::<Option<String>, _>(c)
            .and_then(|t| serde_json::from_str::<Plan>(&t).ok())
    };
    Ok(row.map(|r| Stored {
        revision: r.get("revision"),
        desired: plan(&r, "desired_json").unwrap_or_default(),
        desired_at: r.get("desired_at"),
        sent_version: r.get("sent_version"),
        sent: plan(&r, "sent_json"),
        sent_at: r.get("sent_at"),
        applied: plan(&r, "applied_json"),
        applied_at: r.get("applied_at"),
        previous: plan(&r, "previous_json"),
        problem: r.get("problem"),
    }))
}

/// Writes one row of the setup history, keeping the newest 200 per Node.
#[allow(clippy::too_many_arguments)] // one column each
///
/// # Errors
/// Storage failures.
pub async fn record(
    db: &HubDb,
    node: &str,
    at: i64,
    event: &str,
    revision: Option<i64>,
    version: Option<i64>,
    plan: Option<&Plan>,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    let mut conn = db.pool().acquire().await?;
    record_on(&mut conn, node, at, event, revision, version, plan, detail).await
}

/// [`record`] on a connection: a transaction's, so the entry is stored with
/// the change it describes or not at all.
///
/// # Errors
/// Storage failures.
#[allow(clippy::too_many_arguments, reason = "one history row")]
pub async fn record_on(
    conn: &mut sqlx::SqliteConnection,
    node: &str,
    at: i64,
    event: &str,
    revision: Option<i64>,
    version: Option<i64>,
    plan: Option<&Plan>,
    detail: Option<&str>,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,?,?,?,?,?)")
        .bind(node)
        .bind(at)
        .bind(event)
        .bind(revision)
        .bind(version)
        .bind(plan.map(Plan::text))
        .bind(detail)
        .execute(&mut *conn)
        .await?;
    sqlx::query("DELETE FROM node_config_history WHERE node_id=?1 AND id NOT IN (SELECT id FROM node_config_history WHERE node_id=?1 ORDER BY id DESC LIMIT 200)")
        .bind(node)
        .execute(&mut *conn)
        .await?;
    Ok(())
}

/// Makes `plan` the desired plan over `expected` and records `event`, on a
/// transaction's connection. Returns whether the plan still stood at
/// `expected` (else nothing is written).
///
/// # Errors
/// Storage failures.
pub async fn write_desired(
    conn: &mut sqlx::SqliteConnection,
    node: &str,
    expected: i64,
    plan: &Plan,
    event: &str,
    at: i64,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query(
        "UPDATE node_component_plans SET revision=revision+1,desired_json=?,desired_at=? WHERE node_id=? AND revision=?",
    )
    .bind(plan.text())
    .bind(at)
    .bind(node)
    .bind(expected)
    .execute(&mut *conn)
    .await?;
    if done.rows_affected() != 1 {
        return Ok(false);
    }
    record_on(
        conn,
        node,
        at,
        event,
        Some(expected + 1),
        None,
        Some(plan),
        None,
    )
    .await?;
    Ok(true)
}

// ---------------------------------------- written with a configuration

/// A discarded hardware plan, written in the transaction that withdraws its
/// change (fourth review P1): the plan wanted becomes `desired_json`, only
/// over the revision the request read, and the sent version, payload, block,
/// time and problem of the withdrawn plan are cleared.
#[derive(Clone, Copy, Debug)]
pub struct PlanDiscard<'a> {
    /// The plan revision the discard read.
    pub revision: i64,
    /// The plan wanted after the discard (what the Node reports).
    pub desired_json: &'a str,
    /// The history event: `discarded`, or `rollback` for a rollback that
    /// needs nothing sent to the Node.
    pub event: &'a str,
    /// Hub-side in-service changes written in the same transaction (a
    /// rollback's; none for a discard).
    pub service: &'a [ServiceMark],
}

/// Whether a hardware block was sent that the Node has not confirmed.
///
/// # Errors
/// Storage failures.
pub async fn hardware_pending(db: &HubDb, node_id: &str) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar::<_, bool>(
        "SELECT coalesce(peripherals_sent_version > coalesce(peripherals_confirmed_version,0),0) FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_optional(db.pool())
    .await
    .map(|p| p.unwrap_or(false))
}

/// Writes a discard into the plan and its history inside `tx`. Returns
/// whether the plan still stood at the discard's revision (else nothing is
/// written).
///
/// # Errors
/// Storage failures.
pub async fn write_discard(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    node_id: &str,
    discard: PlanDiscard<'_>,
    version: Option<i64>,
    at: i64,
) -> Result<bool, sqlx::Error> {
    let done = sqlx::query("UPDATE node_component_plans SET revision=revision+1,desired_json=?,desired_at=?,sent_version=NULL,sent_json=NULL,sent_block_json=NULL,sent_at=NULL,problem=NULL WHERE node_id=? AND revision=?")
        .bind(discard.desired_json)
        .bind(at)
        .bind(node_id)
        .bind(discard.revision)
        .execute(&mut **tx)
        .await?;
    if done.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,?,?,?,?,NULL)")
        .bind(node_id)
        .bind(at)
        .bind(discard.event)
        .bind(discard.revision + 1)
        .bind(version)
        .bind(discard.desired_json)
        .execute(&mut **tx)
        .await?;
    write_service(tx, node_id, discard.service, at).await?;
    Ok(true)
}

/// The hardware plan a configuration carries, recorded with its version in
/// the same transaction (MOD-11): `revision` must still be the plan's.
pub struct PlanSent<'a> {
    /// The plan revision the block was built from.
    pub revision: i64,
    /// What the Node can confirm of the plan, as `sent_json`.
    pub sent_json: &'a str,
    /// The Hub-side in-service changes of the same plan, written in the same
    /// transaction (fourth review P1): either the hardware change and these
    /// marks are both stored, or neither, whatever the broker does after.
    pub service: &'a [ServiceMark],
    /// A rollback's plan (fifth review P1-04): it becomes the desired plan
    /// over `revision` in the same transaction, recorded as `rollback`, and
    /// the block is recorded as sent under the revision after it.
    pub desired: Option<&'a Plan>,
}

impl PlanSent<'_> {
    /// The plan revision the sent block belongs to, on the version and in the
    /// history alike (sixth review P2-01): a rollback's plan is written over
    /// `revision` first, so its block belongs to the revision after it.
    #[must_use]
    pub fn sent_revision(&self) -> i64 {
        self.revision + i64::from(self.desired.is_some())
    }
}

/// One Hub-side in-service change of a plan: a sensor taken out of service
/// or put back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceMark {
    /// The Component.
    pub component_id: String,
    /// In service after the change.
    pub in_service: bool,
}

/// Writes in-service marks on `conn` (a transaction's connection).
///
/// # Errors
/// Storage failures.
pub async fn write_service(
    conn: &mut sqlx::SqliteConnection,
    node_id: &str,
    marks: &[ServiceMark],
    at: i64,
) -> Result<(), sqlx::Error> {
    for mark in marks {
        if mark.in_service {
            sqlx::query("DELETE FROM component_service WHERE node_id=? AND component_id=?")
                .bind(node_id)
                .bind(&mark.component_id)
                .execute(&mut *conn)
                .await?;
        } else {
            sqlx::query("INSERT OR IGNORE INTO component_service(node_id,component_id,since,source) VALUES(?,?,?,'plan')")
                .bind(node_id)
                .bind(&mark.component_id)
                .bind(at)
                .execute(&mut *conn)
                .await?;
        }
    }
    Ok(())
}

/// Records `plan` as sent with `version` (its `block`, what the Node is to
/// confirm) inside `tx`, with its history and service marks; a rollback's
/// plan becomes the desired plan first. Returns whether the plan still stood
/// at its revision (else the caller rolls the transaction back).
///
/// # Errors
/// Storage failures.
pub async fn write_sent(
    tx: &mut sqlx::Transaction<'_, sqlx::Sqlite>,
    node_id: &str,
    plan: &PlanSent<'_>,
    version: i64,
    block: Option<String>,
    at: i64,
) -> Result<bool, sqlx::Error> {
    if let Some(wanted) = plan.desired
        && !write_desired(tx, node_id, plan.revision, wanted, "rollback", at).await?
    {
        return Ok(false);
    }
    let sent_revision = plan.sent_revision();
    let done = sqlx::query("UPDATE node_component_plans SET sent_version=?,sent_json=?,sent_at=?,problem=NULL,sent_block_json=? WHERE node_id=? AND revision=?")
        .bind(version)
        .bind(plan.sent_json)
        .bind(at)
        .bind(block)
        .bind(node_id)
        .bind(sent_revision)
        .execute(&mut **tx)
        .await?;
    if done.rows_affected() != 1 {
        return Ok(false);
    }
    sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,'sent',?,?,?,NULL)")
        .bind(node_id)
        .bind(at)
        .bind(sent_revision)
        .bind(version)
        .bind(plan.sent_json)
        .execute(&mut **tx)
        .await?;
    write_service(tx, node_id, plan.service, at).await?;
    Ok(true)
}

/// Saves `plan` as the desired plan, only over `revision` when given and
/// always over the revision read here (MOD-11), and records `event` in the
/// history. `Ok(Err(Changed))` when another save won.
///
/// # Errors
/// Storage failures.
pub async fn save(
    db: &HubDb,
    node_id: &str,
    plan: &Plan,
    revision: Option<i64>,
    (event, detail): (&str, Option<&str>),
    now: i64,
) -> Result<Result<i64, Changed>, sqlx::Error> {
    // One transaction (fifth review P2-04): the plan and its history entry
    // are stored together or not at all.
    let mut tx = db.pool().begin_write().await?;
    let now_rev: i64 =
        sqlx::query_scalar("SELECT revision FROM node_component_plans WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(&mut *tx)
            .await?
            .unwrap_or(0);
    if revision.is_some_and(|r| r != now_rev) {
        return Ok(Err(Changed { revision: now_rev }));
    }
    // Written only over the revision just read: two saves that read the same
    // revision cannot both win.
    let done = sqlx::query(
        "INSERT INTO node_component_plans(node_id,revision,desired_json,desired_at) VALUES(?,?,?,?)
         ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision, desired_json=excluded.desired_json, desired_at=excluded.desired_at
         WHERE node_component_plans.revision=?",
    )
    .bind(node_id)
    .bind(now_rev + 1)
    .bind(plan.text())
    .bind(now)
    .bind(now_rev)
    .execute(&mut *tx)
    .await?;
    if done.rows_affected() != 1 {
        return Ok(Err(Changed { revision: now_rev }));
    }
    record_on(
        &mut tx,
        node_id,
        now,
        event,
        Some(now_rev + 1),
        None,
        Some(plan),
        detail,
    )
    .await?;
    tx.commit().await?;
    Ok(Ok(now_rev + 1))
}

/// The block of one stored version, if it carried one.
async fn version_block(
    db: &HubDb,
    node_id: &str,
    version: i64,
) -> Result<Option<rhizo_mqtt_contract::payload::PeripheralConfig>, sqlx::Error> {
    let payload: Option<String> = sqlx::query_scalar(
        "SELECT payload_json FROM node_config_versions WHERE node_id=? AND version=? AND peripherals=1",
    )
    .bind(node_id)
    .bind(version)
    .fetch_optional(db.pool())
    .await?;
    Ok(payload
        .and_then(|p| serde_json::from_str::<rhizo_mqtt_contract::payload::NodeConfig>(&p).ok())
        .and_then(|c| c.peripherals))
}

/// Whether `applied` holds every field `sent` sets, with the same value.
pub(crate) fn covers(
    applied: &rhizo_mqtt_contract::payload::PeripheralConfig,
    sent: &rhizo_mqtt_contract::payload::PeripheralConfig,
) -> bool {
    let (a, b) = (json!(applied), json!(sent));
    b.as_object()
        .into_iter()
        .flatten()
        .filter(|(_, v)| !v.is_null())
        .all(|(k, v)| a[k] == *v)
}

/// Brings a sent plan up to date with what the Node did (MOD-11).
///
/// The plan is applied only when the newest version the Node applied with a
/// block holds every field of the block this plan sent (review P1): a block
/// that was cut down to fewer fields for a Node that lists fewer features,
/// or a later version without the field, leaves the plan pending. A refusal
/// is the one kept on a version from this plan's on (`watering` and
/// `too_often` are refusals for now and leave it pending). The plan row is
/// written only over the revision and sent version read here, with its
/// history in the same transaction; a plan changed meanwhile is read again.
///
/// # Errors
/// Storage failures.
pub async fn reconcile(
    db: &HubDb,
    node_id: &str,
    seen: &Observation,
    now: i64,
    s: &mut Stored,
) -> Result<(), sqlx::Error> {
    let (Some(version), Some(sent_at)) = (s.sent_version, s.sent_at) else {
        return Ok(());
    };
    let expected = (s.revision, s.sent_version);
    let confirmed: i64 = sqlx::query_scalar(
        "SELECT coalesce(peripherals_confirmed_version,0) FROM nodes WHERE node_id=?",
    )
    .bind(node_id)
    .fetch_optional(db.pool())
    .await?
    .unwrap_or(0);
    // The block the plan expects: kept with the plan; else, for a plan sent
    // before it was kept, its own version's payload. Without either there is
    // no evidence, and a plan is never taken as applied without it (review P1).
    let kept: Option<String> =
        sqlx::query_scalar("SELECT sent_block_json FROM node_component_plans WHERE node_id=?")
            .bind(node_id)
            .fetch_optional(db.pool())
            .await?
            .flatten();
    let wanted = match kept.and_then(|j| serde_json::from_str(&j).ok()) {
        Some(block) => Some(block),
        None => version_block(db, node_id, version).await?,
    };
    let delivered = confirmed >= version
        && match (wanted, version_block(db, node_id, confirmed).await?) {
            (Some(sent), Some(applied)) => covers(&applied, &sent),
            _ => false,
        };
    let refusal: Option<String> = sqlx::query_scalar(
        "SELECT rejection FROM node_config_versions WHERE node_id=? AND version>=? AND peripherals=1 AND state='rejected' AND rejection NOT IN ('watering','too_often') ORDER BY version DESC LIMIT 1",
    )
    .bind(node_id)
    .bind(version)
    .fetch_optional(db.pool())
    .await?
    .flatten();
    let mut history: Vec<(&str, Option<Plan>, Option<String>)> = Vec::new();
    if delivered {
        // Confirmed: what was sent is applied, and what was applied before is
        // kept to go back to.
        s.previous = s.applied.take().or_else(|| Some(seen.observed.clone()));
        s.applied = s.sent.take();
        s.applied_at = Some(now);
        s.sent_version = None;
        s.sent_at = None;
        s.problem = None;
        history.push(("applied", s.applied.clone(), None));
    } else if let Some(reason) = refusal {
        // The Node said why it kept what it had (mqtt-v1 §5.7).
        if s.problem.as_deref() == Some("rejected") {
            return Ok(());
        }
        s.problem = Some("rejected".into());
        history.push(("rejected", s.sent.clone(), Some(reason)));
    } else {
        let reported = seen.reported_at.unwrap_or(0);
        let problem = if reported > sent_at + 60_000 {
            // A status long after the configuration still names the old
            // version: the Node refused it and kept what it had (§5.7).
            Some("node_kept_previous")
        } else if now > sent_at + CONFIRM_MS {
            Some("not_confirmed")
        } else {
            None
        };
        if problem.map(str::to_owned) == s.problem {
            return Ok(());
        }
        s.problem = problem.map(str::to_owned);
        if let Some(p) = problem {
            history.push(("failed", s.sent.clone(), Some(p.to_owned())));
        }
    }
    let mut tx = db.pool().begin_write().await?;
    let done = sqlx::query("UPDATE node_component_plans SET sent_version=?1,sent_json=?2,sent_at=?3,applied_json=?4,applied_at=?5,previous_json=?6,problem=?7,sent_block_json=CASE WHEN ?1 IS NULL THEN NULL ELSE sent_block_json END WHERE node_id=?8 AND revision=?9 AND sent_version IS ?10")
        .bind(s.sent_version)
        .bind(s.sent.as_ref().map(Plan::text))
        .bind(s.sent_at)
        .bind(s.applied.as_ref().map(Plan::text))
        .bind(s.applied_at)
        .bind(s.previous.as_ref().map(Plan::text))
        .bind(&s.problem)
        .bind(node_id)
        .bind(expected.0)
        .bind(expected.1)
        .execute(&mut *tx)
        .await?;
    if done.rows_affected() != 1 {
        // Another request saved or sent this plan meanwhile: its state wins.
        drop(tx);
        if let Some(fresh) = stored(db, node_id).await? {
            *s = fresh;
        }
        return Ok(());
    }
    for (event, plan, detail) in history {
        sqlx::query("INSERT INTO node_config_history(node_id,at,event,revision,config_version,plan_json,detail) VALUES(?,?,?,?,?,?,?)")
            .bind(node_id)
            .bind(now)
            .bind(event)
            .bind(expected.0)
            .bind(version)
            .bind(plan.as_ref().map(Plan::text))
            .bind(detail)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("DELETE FROM node_config_history WHERE node_id=?1 AND id NOT IN (SELECT id FROM node_config_history WHERE node_id=?1 ORDER BY id DESC LIMIT 200)")
        .bind(node_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::hardware::plan::Wanted;

    fn one(id: &str, model: &str) -> Plan {
        Plan {
            components: vec![Wanted {
                id: id.into(),
                model: model.into(),
                address: None,
                pins: Vec::new(),
                point: None,
                channel: None,
                role: None,
                scale: None,
                gauge: None,
                enabled: true,
            }],
        }
    }

    async fn db() -> HubDb {
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        db
    }

    #[tokio::test]
    async fn saves_are_revision_checked_and_recorded() {
        let db = db().await;
        let first = save(&db, "n", &one("a", "sht45"), None, ("saved", None), 1)
            .await
            .unwrap();
        assert_eq!(first, Ok(1));
        // An edit from revision 0 lost to the save above.
        let stale = save(&db, "n", &one("b", "sht45"), Some(0), ("saved", None), 2)
            .await
            .unwrap();
        assert_eq!(stale, Err(Changed { revision: 1 }));
        let s = stored(&db, "n").await.unwrap().unwrap();
        assert_eq!((s.revision, s.desired.components[0].id.as_str()), (1, "a"));
        let history: i64 =
            sqlx::query_scalar("SELECT count(*) FROM node_config_history WHERE node_id='n'")
                .fetch_one(db.pool())
                .await
                .unwrap();
        assert_eq!(history, 1, "only the winning save is recorded");
    }

    #[tokio::test]
    async fn reconciliation_takes_typed_observations() {
        let db = db().await;
        save(&db, "n", &one("a", "sht45"), None, ("saved", None), 1)
            .await
            .unwrap()
            .unwrap();
        sqlx::query(
            "INSERT INTO nodes(node_id,first_seen_at,last_seen_at,state) VALUES('n',1,1,'online')",
        )
        .execute(db.pool())
        .await
        .ok();
        sqlx::query("UPDATE node_component_plans SET sent_version=8,sent_json=desired_json,sent_at=1 WHERE node_id='n'")
            .execute(db.pool())
            .await
            .unwrap();
        let mut s = stored(&db, "n").await.unwrap().unwrap();
        let seen = Observation {
            observed: one("old", "sht45"),
            reported_at: Some(1 + 120_000),
        };
        // A status long after the sending still names the old version: the
        // Node kept what it had.
        reconcile(&db, "n", &seen, 2 * 60_000, &mut s)
            .await
            .unwrap();
        assert_eq!(s.problem.as_deref(), Some("node_kept_previous"));
        // Nothing reported, not yet confirmed in time: no problem yet.
        let mut fresh = stored(&db, "n").await.unwrap().unwrap();
        sqlx::query("UPDATE node_component_plans SET problem=NULL WHERE node_id='n'")
            .execute(db.pool())
            .await
            .unwrap();
        fresh.problem = None;
        reconcile(&db, "n", &Observation::default(), 1 + 1_000, &mut fresh)
            .await
            .unwrap();
        assert_eq!(fresh.problem, None);
        // Long after: not confirmed.
        reconcile(
            &db,
            "n",
            &Observation::default(),
            1 + CONFIRM_MS + 1,
            &mut fresh,
        )
        .await
        .unwrap();
        assert_eq!(fresh.problem.as_deref(), Some("not_confirmed"));
    }
}
