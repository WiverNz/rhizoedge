//! The connected control loop: evaluate, persist, act (M6-006, M6-014).
//!
//! One pass per plant per tick:
//!
//! ```text
//! load state from SQLite -> gather inputs -> evaluate() -> persist -> maybe publish
//! ```
//!
//! State is read from storage **every** tick and never from memory alone
//! (F-060-13), and every transition is persisted with its side effect
//! (F-060-14). Persisting each transition is what makes "what did the system
//! think, and when" reconstructable months later - the question actually asked
//! when a plant dies.
//!
//! # Nothing here decides anything
//!
//! Every decision comes from `rhizo_domain::irrigation::evaluate`, which runs
//! the safety gate as its first statement. This module reads, writes, publishes,
//! and counts. If a rule appears here that is not in the domain, the property
//! tests stop proving anything about the running system.

use chrono::{DateTime, Duration, Utc};
use rhizo_domain::irrigation::types::{
    EvaluationMode, IrrigationDecision, LockoutClass, lockout_class, state_name,
};
use rhizo_domain::irrigation::{evaluate, next_state};
use rhizo_domain::state::{IrrigationState, LockoutReason};
use rhizo_storage::HubDb;
use rhizo_storage::repo::{command as command_repo, lockout as lockout_repo};

use crate::error::HubError;
use crate::plant::{self, Loaded};

use super::command::{Commander, DoseRequest, Issued};
use super::inputs::{self, Gathered};

/// What one pass concluded, for logs and tests.
#[derive(Clone, Debug, PartialEq)]
pub struct Pass {
    /// The decision the pure machine reached.
    pub decision: IrrigationDecision,
    /// Where the plant is now.
    pub state: IrrigationState,
    /// The command that was published, if one was.
    pub command_id: Option<String>,
    /// The lockout now in force.
    pub lockout: Option<LockoutReason>,
}

/// Writes the pass's conclusion, unless another writer moved the plant first.
///
/// See [`put_irrigation_state_if_unchanged`](command_repo::put_irrigation_state_if_unchanged)
/// for what the race is and why losing it is not an error.
async fn persist(
    commander: &Commander,
    loaded: &Loaded,
    gathered: &Gathered,
    row: &command_repo::IrrigationStateRow,
    now_ms: i64,
) -> Result<bool, HubError> {
    let applied = command_repo::put_irrigation_state_if_unchanged(
        commander.db(),
        loaded.plant.plant_id.as_str(),
        state_name(gathered.state),
        row,
        now_ms,
    )
    .await?;
    if !applied {
        tracing::debug!(
            plant_id = %loaded.plant.plant_id,
            observed = state_name(gathered.state),
            "a command result moved the plant during this pass; leaving it to the next tick"
        );
    }
    Ok(applied)
}

/// The pass's report when another writer won the race: what the machine
/// decided, and the state the *other* writer left behind rather than the one
/// this pass would have written.
fn lost_race(gathered: &Gathered, decision: IrrigationDecision) -> Pass {
    Pass {
        decision,
        state: gathered.state,
        command_id: None,
        lockout: gathered
            .summary
            .as_deref()
            .and_then(plant::lockout_from_str),
    }
}

/// Evaluates one plant and applies the result.
///
/// `mode` is [`EvaluationMode::Automatic`] from the control loop; the REST
/// watering endpoint calls the same function with an operator mode, so **every**
/// actuation path runs the same gate through the same entry point (F-060-01).
pub async fn run_pass(
    commander: &Commander,
    loaded: &Loaded,
    dry_duration: Duration,
    mode: EvaluationMode,
    now: DateTime<Utc>,
) -> Result<Pass, HubError> {
    let gathered = inputs::gather(commander.db(), loaded, dry_duration, now).await?;
    let decision = evaluate(gathered.inputs(now, mode));
    apply(commander, loaded, &gathered, decision, mode, now).await
}

/// Evaluates without acting, for the read-only paths and for tests.
pub async fn preview(
    db: &HubDb,
    loaded: &Loaded,
    dry_duration: Duration,
    mode: EvaluationMode,
    now: DateTime<Utc>,
) -> Result<(Gathered, IrrigationDecision), HubError> {
    let gathered = inputs::gather(db, loaded, dry_duration, now).await?;
    let decision = evaluate(gathered.inputs(now, mode));
    Ok((gathered, decision))
}

/// Persists a decision and, for [`IrrigationDecision::IssueDose`], publishes it.
pub async fn apply(
    commander: &Commander,
    loaded: &Loaded,
    gathered: &Gathered,
    decision: IrrigationDecision,
    mode: EvaluationMode,
    now: DateTime<Utc>,
) -> Result<Pass, HubError> {
    let db = commander.db();
    let now_ms = now.timestamp_millis();
    let plant_id = loaded.plant.plant_id.as_str();
    let inputs = gathered.inputs(now, mode);
    let target = next_state(&inputs, &decision);
    let mut command_id = None;
    let mut lockout = None;

    let mut row = gathered.state_row(now_ms);
    row.state = state_name(target).to_owned();
    // A plant back in `Normal` without a completed cycle is no longer inside
    // one: its doses must count for the next cooldown (M11-018).
    if target == IrrigationState::Normal {
        row.cycle_started_at = None;
    }
    row.state_since = if gathered.state == target {
        // A tick that changes nothing is not a transition, and re-stamping it
        // would make "how long has this plant been locked out?" unanswerable.
        command_repo::irrigation_state(db, plant_id)
            .await?
            .map_or(now_ms, |stored| stored.state_since)
    } else {
        now_ms
    };

    match &decision {
        // Not released on this Hub. The plant keeps its state and gets no dose.
        IrrigationDecision::IssueDose { .. }
            if gathered
                .actuator_node
                .as_deref()
                .is_some_and(|node| !commander.pump_released(node)) =>
        {
            tracing::debug!(%plant_id, "a dose is due, but the pump is not released");
            return Ok(Pass {
                decision,
                state: gathered.state,
                command_id: None,
                lockout: None,
            });
        }
        IrrigationDecision::IssueDose { ml, .. } => {
            let Some(node) = gathered.actuator_node.clone() else {
                // Unreachable: the gate refuses a plant with no actuator. Kept
                // as a refusal rather than an `unwrap`, because a panic in the
                // control loop stops every other plant too.
                return Err(HubError::Decode(
                    "the machine asked for a dose on a plant with no actuator".to_owned(),
                ));
            };
            // The baseline recovery and no-delivery detection compare against is
            // taken at the *start* of a cycle, not before every dose: two doses
            // that each fail to move the probe must look like two, not like two
            // fresh starts (F-060-33).
            if gathered.doses_this_cycle == 0 {
                row.pre_dose_vwc = gathered.soil.and_then(|s| s.moisture_vwc);
                row.pre_dose_grams = gathered.weight.and_then(|s| s.grams);
                row.cycle_started_at = Some(now_ms);
            }
            let request = DoseRequest {
                plant_id: plant_id.to_owned(),
                node_id: node,
                requested_ml: *ml,
                mode,
                ttl: gathered.automation.command_ttl,
                next_state: row.clone(),
            };
            match commander.issue_water(&request).await? {
                Issued::Published { command_id: id, .. } => command_id = Some(id),
                Issued::PublishFailed { command_id: id } => {
                    // The command row is already `failed` and the plant already
                    // back in `Recheck`, both committed by `issue_water`.
                    command_id = Some(id);
                }
                // A lockout recorded after this pass's gate: nothing was
                // published, and the pass reports the refusal it became. The
                // next pass reads the record and locks the plant.
                Issued::Blocked {
                    command_id: persisted,
                    reasons,
                } => {
                    let reason = plant::best_lockout(&reasons);
                    return Ok(Pass {
                        decision: IrrigationDecision::Lock { reason },
                        state: if persisted.is_some() {
                            IrrigationState::Recheck
                        } else {
                            gathered.state
                        },
                        command_id: None,
                        lockout: Some(reason),
                    });
                }
            }
        }
        IrrigationDecision::Lock { reason } => {
            lockout = Some(*reason);
            let name = plant::lockout_name(*reason);
            // A latch derived on this pass - a detected leak, no delivery, max
            // doses - is recorded *beside* whatever is already recorded, never
            // in place of it (F-060-41). An answer that came from a record is
            // not recorded again, and nothing but a latch-class reason is ever
            // latched: holds are written by their own writers, and derived
            // conditions are re-derived on every pass.
            if lockout_class(*reason) == LockoutClass::Latch && !gathered.latched.contains(reason) {
                lockout_repo::latch(db, plant_id, &name, now_ms).await?;
            }
            if gathered.summary.as_deref() != Some(name.as_str()) {
                command_repo::set_summary(db, plant_id, Some(&name), None, now_ms).await?;
                commander
                    .metrics_ref()
                    .lockouts
                    .with_label_values(&[&name])
                    .inc();
                tracing::info!(
                    plant_id = %plant_id,
                    reason = %name,
                    clearable = rhizo_domain::irrigation::is_auto_clearable(*reason),
                    "watering locked out"
                );
            }
            if !persist(commander, loaded, gathered, &row, now_ms).await? {
                return Ok(lost_race(gathered, decision));
            }
        }
        IrrigationDecision::CycleComplete => {
            row.last_cycle_completed_at = Some(now_ms);
            row.doses_this_cycle = 0;
            row.cycle_started_at = None;
            row.wait_until = None;
            row.pre_dose_vwc = None;
            row.pre_dose_grams = None;
            row.active_command_id = None;
            if !persist(commander, loaded, gathered, &row, now_ms).await? {
                return Ok(lost_race(gathered, decision));
            }
            tracing::info!(plant_id = %plant_id, "watering cycle complete");
        }
        IrrigationDecision::Wait { until } => {
            if gathered.state == IrrigationState::WaitForAbsorption {
                row.wait_until = Some(until.timestamp_millis());
            }
            if !persist(commander, loaded, gathered, &row, now_ms).await? {
                return Ok(lost_race(gathered, decision));
            }
        }
        IrrigationDecision::Idle | IrrigationDecision::Recommend { .. } => {
            if target != IrrigationState::WaitForAbsorption {
                row.wait_until = None;
            }
            if !persist(commander, loaded, gathered, &row, now_ms).await? {
                return Ok(lost_race(gathered, decision));
            }
        }
    }

    // The summary follows the decision: nothing to show once nothing blocks.
    // Clearing it lifts nothing - every latch and hold lives in
    // `plant_lockouts`, and the gate has just found none active. There is no
    // automatic clear any more, so there is nothing for a stale read to wipe.
    if !matches!(decision, IrrigationDecision::Lock { .. })
        && let Some(previous) = gathered.summary.as_deref()
    {
        command_repo::set_summary(db, plant_id, None, Some("auto"), now_ms).await?;
        tracing::info!(
            plant_id = %plant_id,
            reason = %previous,
            "watering no longer locked out"
        );
    }

    if gathered.state != target {
        commander
            .metrics_ref()
            .irrigation_transitions
            .with_label_values(&[state_name(gathered.state), state_name(target)])
            .inc();
        plant::record_irrigation_transition(db, plant_id, gathered.state, target, now_ms).await?;
        tracing::info!(
            plant_id = %plant_id,
            from = state_name(gathered.state),
            to = state_name(target),
            decision = decision.as_str(),
            "irrigation state changed"
        );
    }

    Ok(Pass {
        decision,
        state: target,
        command_id,
        lockout,
    })
}

/// M11-018: one pause for each plant, whoever watered it.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod cooldown {
    use crate::api::testsupport::TestApi;
    use chrono::Duration;
    use rhizo_mqtt_contract::ids::CommandId;
    use rhizo_mqtt_contract::payload::{CommandOrigin, CommandResult, CommandStatus};

    const PLANT: &str = "monstera-01";

    /// A dry, automated plant whose Node is online: left alone, it is dosed.
    async fn automated() -> TestApi {
        let api = TestApi::start().await;
        api.waterable(PLANT).await;
        api.node_connected().await;
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/plants/monstera-01/auto-watering/enable",
                serde_json::json!({}),
            )
            .await;
        assert_eq!(status, axum::http::StatusCode::OK);
        api
    }

    async fn policy(api: &TestApi) -> rhizo_domain::plant::AutomationPolicy {
        let loaded = crate::plant::load(&api.db, PLANT).await.unwrap().unwrap();
        super::inputs::gather(&api.db, &loaded, Duration::zero(), api.clock.now())
            .await
            .unwrap()
            .automation
    }

    /// Enough passes to go from `Normal` to a published dose.
    async fn passes(api: &TestApi) -> usize {
        for _ in 0..4 {
            api.irrigate(PLANT).await;
        }
        api.transport.commands().len()
    }

    async fn event(
        api: &TestApi,
        id: &str,
        command: Option<&str>,
        mode: &str,
        origin: &str,
        at: i64,
    ) {
        sqlx::query(
            "INSERT INTO watering_events(watering_event_id,plant_id,node_id,command_id,mode,origin,started_at,completed_at,delivered_ml,status) \
             VALUES(?,?,'node-01',?,?,?,?,?,30,'completed')",
        )
        .bind(id)
        .bind(PLANT)
        .bind(command)
        .bind(mode)
        .bind(origin)
        .bind(at - 5_000)
        .bind(at)
        .execute(api.db.pool())
        .await
        .unwrap();
    }

    async fn command(api: &TestApi, id: &str, mode: &str, status: &str, settled_at: i64) {
        sqlx::query(
            "INSERT INTO commands(command_id,node_id,plant_id,kind,requested_ml,mode,issued_at,expires_at,status,settled_at) \
             VALUES(?,'node-01',?,'water',30,?,?,?,?,?)",
        )
        .bind(id)
        .bind(PLANT)
        .bind(mode)
        .bind(settled_at - 10_000)
        .bind(settled_at + 600_000)
        .bind(status)
        .bind(settled_at)
        .execute(api.db.pool())
        .await
        .unwrap();
    }

    /// Inside the pause by one minute, and outside it by one minute.
    async fn inside_and_outside(api: &TestApi) -> (i64, i64) {
        let cooldown = policy(api).await.cooldown;
        let now = api.clock.now();
        (
            (now - cooldown + Duration::minutes(1)).timestamp_millis(),
            (now - cooldown - Duration::minutes(1)).timestamp_millis(),
        )
    }

    /// The original defect: a Node back from working alone replays its dose,
    /// and the Hub doses again at once. It must wait, also across a restart.
    #[tokio::test]
    async fn no_automatic_dose_follows_a_replayed_offline_dose_within_the_pause() {
        let api = automated().await;
        let (inside, _) = inside_and_outside(&api).await;
        event(
            &api,
            "offline:1",
            None,
            "automatic",
            "offline_autonomous",
            inside,
        )
        .await;
        assert_eq!(passes(&api).await, 0, "the offline dose restarts the pause");
        let pass = api.irrigate(PLANT).await;
        assert!(
            matches!(
                pass.decision,
                rhizo_domain::irrigation::types::IrrigationDecision::Wait { .. }
            ),
            "{:?}",
            pass.decision
        );

        // A restarted Hub reads the same rows and waits the same way.
        let restarted = TestApi::start_on(api.db.clone()).await;
        restarted.clock.set(api.clock.now());
        for _ in 0..4 {
            restarted.irrigate(PLANT).await;
        }
        assert!(restarted.transport.commands().is_empty());
    }

    #[tokio::test]
    async fn an_offline_dose_older_than_the_pause_does_not_hold_the_dose() {
        let api = automated().await;
        let (_, outside) = inside_and_outside(&api).await;
        event(
            &api,
            "offline:1",
            None,
            "automatic",
            "offline_autonomous",
            outside,
        )
        .await;
        assert_eq!(passes(&api).await, 1, "watering is available again");
    }

    #[tokio::test]
    async fn a_manual_watering_restarts_the_pause() {
        let api = automated().await;
        let (inside, outside) = inside_and_outside(&api).await;
        command(
            &api,
            "11111111-1111-7111-8111-111111111111",
            "manual",
            "completed",
            inside,
        )
        .await;
        event(
            &api,
            "w-manual",
            Some("11111111-1111-7111-8111-111111111111"),
            "manual",
            "hub_command",
            inside,
        )
        .await;
        assert_eq!(passes(&api).await, 0);

        let api = automated().await;
        command(
            &api,
            "11111111-1111-7111-8111-111111111111",
            "manual",
            "completed",
            outside,
        )
        .await;
        event(
            &api,
            "w-manual",
            Some("11111111-1111-7111-8111-111111111111"),
            "manual",
            "hub_command",
            outside,
        )
        .await;
        assert_eq!(passes(&api).await, 1);
    }

    #[tokio::test]
    async fn a_detected_watering_restarts_the_pause() {
        let api = automated().await;
        let (inside, _) = inside_and_outside(&api).await;
        rhizo_storage::repo::plant::insert_detected_watering(
            &api.db,
            PLANT,
            Some("node-01"),
            inside,
            Some(100.0),
            &serde_json::json!({}),
        )
        .await
        .unwrap();
        assert_eq!(passes(&api).await, 0);
    }

    /// An interrupted dose may have run the pump; a rejected one did not.
    #[tokio::test]
    async fn an_interrupted_command_counts_and_a_rejected_one_does_not() {
        let api = automated().await;
        let (inside, _) = inside_and_outside(&api).await;
        command(
            &api,
            "22222222-2222-7222-8222-222222222222",
            "manual",
            "interrupted",
            inside,
        )
        .await;
        assert_eq!(passes(&api).await, 0);

        let api = automated().await;
        command(
            &api,
            "22222222-2222-7222-8222-222222222222",
            "manual",
            "rejected",
            inside,
        )
        .await;
        assert_eq!(passes(&api).await, 1);
    }

    /// The doses of one cycle still follow each other after the absorption
    /// wait: a cycle's own first dose does not start a pause for its second.
    #[tokio::test]
    async fn a_cycle_of_several_doses_works_as_before() {
        let api = automated().await;
        assert_eq!(passes(&api).await, 1);
        let first: serde_json::Value =
            serde_json::from_slice(&api.transport.commands()[0].payload).unwrap();
        let id = first["data"]["command_id"].as_str().unwrap();
        api.commander
            .apply_result(&CommandResult {
                command_id: CommandId::from_uuid(id.parse().unwrap()),
                status: CommandStatus::Completed,
                requested_ml: 40.0,
                delivered_ml: Some(40.0),
                duration_ms: Some(4_000),
                clamped: false,
                reason: None,
                delivered_today_ml: 40.0,
                origin: CommandOrigin::HubCommand,
                detail: None,
            })
            .await
            .unwrap();
        let absorption = policy(&api).await.absorption;
        // Telemetry keeps arriving every five minutes; the soil has not
        // responded, so the cycle doses again after the absorption wait.
        let mut waited = Duration::zero();
        while waited <= absorption {
            api.clock.advance(Duration::minutes(5));
            waited += Duration::minutes(5);
            let now = api.clock.now();
            api.sample(now, 22.0).await;
            api.sample_bool(now, "leak-0", "tray", "leak_state", false)
                .await;
            api.sample_from(now, "tank-0", "reservoir", "tank_level", "percent", 70.0)
                .await;
            api.irrigate(PLANT).await;
        }
        for _ in 0..4 {
            api.irrigate(PLANT).await;
        }
        assert_eq!(
            api.transport.commands().len(),
            2,
            "the second dose of the cycle"
        );
    }
}
