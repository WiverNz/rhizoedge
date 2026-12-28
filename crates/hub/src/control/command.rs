//! The command lifecycle: persist, publish, retry, settle, reconcile
//! (M6-008 … M6-012).
//!
//! # The order is the safety property
//!
//! ```text
//! [TX: commands row 'issued' + irrigation transition + outbox] COMMIT
//!      -> publish QoS 1, retain = false
//!      -> record published_at
//! ```
//!
//! The commit happens **before** the publish, always. The reverse order permits
//! a pump to run with no record it was asked to (F-060-20, SAFETY-010). A crash
//! in between leaves an `issued` row with no result, which is exactly the state
//! [`reconcile`] reads on the next boot - and which it never re-publishes.
//!
//! # A retry reuses the `command_id`, and this is the paragraph that matters
//!
//! The Hub cannot distinguish "the publish failed" from "it succeeded and the
//! acknowledgement was lost". Issuing a *fresh* command after a failure would
//! make the Node see two distinct ids and water twice, which
//! [ADR-014](../../../../docs/adr/014-failure-and-retry-policy.md) calls the
//! single most important paragraph in that document. QoS 1 redelivery of the
//! identical payload is safe precisely because the Node deduplicates on
//! `command_id` (SAFETY-001); a new id defeats that entirely.
//!
//! A failed publish is a missed dose, which is recoverable. A double dose is
//! not.

use std::sync::Arc;
use std::time::Duration as StdDuration;

use chrono::{DateTime, Duration, Utc};
use rhizo_domain::Clock;
use rhizo_domain::irrigation::budget;
use rhizo_domain::irrigation::types::EvaluationMode;
use rhizo_mqtt_contract::payload::{
    CalibrateCommand, CommandResult, CommandStatus, TareCommand, WaterCommand,
};
use rhizo_mqtt_contract::{CommandId, Envelope, MessageId, MessageKind, Topic, UtcMillis};
use rhizo_storage::HubDb;
use rhizo_storage::repo::command as command_repo;

use crate::error::HubError;
use crate::metrics::Metrics;

use super::transport::{Transport, TransportError};

/// How many times a command publication is attempted before it is failed.
///
/// Three, per ADR-014 §Backoff. Not "until it works": an unbounded retry would
/// hold the plant in `DoseIssued` for ever, and a missed dose is recoverable.
pub const MAX_PUBLISH_ATTEMPTS: usize = 3;
/// The publish backoff base.
pub const PUBLISH_BACKOFF_BASE: StdDuration = StdDuration::from_millis(200);
/// The publish backoff cap.
pub const PUBLISH_BACKOFF_CAP: StdDuration = StdDuration::from_secs(2);

/// What the caller asked to be delivered.
#[derive(Clone, Debug)]
pub struct DoseRequest {
    /// The plant the dose is for.
    pub plant_id: String,
    /// The Node carrying its actuator.
    pub node_id: String,
    /// The volume the machine chose. Never larger than the profile dose.
    pub requested_ml: f32,
    /// Who asked.
    pub mode: EvaluationMode,
    /// The wire TTL, from the plant's profile.
    pub ttl: Duration,
    /// The irrigation state to commit alongside the command row.
    pub next_state: command_repo::IrrigationStateRow,
}

/// How an issue attempt ended.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Issued {
    /// Persisted and published. The `command_id` is on the wire.
    Published {
        /// The id the Node deduplicates on.
        command_id: String,
        /// When it expires, in Hub milliseconds.
        expires_at: i64,
    },
    /// Persisted, then every publish attempt failed. The command is `failed`,
    /// **no watering event exists**, and the plant is back in `Recheck`.
    PublishFailed {
        /// The id that was allocated, and never reused for a different command.
        command_id: String,
    },
    /// A lockout was recorded after the gate passed, and **nothing was
    /// published** (path F). At issue, no command exists; at publish, the
    /// command is `failed` with reason `blocked_by_lockout` and the plant is
    /// back in `Recheck`.
    Blocked {
        /// The command, when it was persisted before the lockout appeared.
        command_id: Option<String>,
        /// The stored names of every lockout in force.
        reasons: Vec<String>,
    },
}

/// What the last check before each publish attempt needs.
struct PublishGuard<'a> {
    /// The persisted command.
    command_id: &'a str,
    /// Where its plant goes if a lockout now blocks it.
    blocked_state: Option<(&'a str, &'a command_repo::IrrigationStateRow)>,
}

/// Why a guarded publish did not happen.
enum PublishStop {
    /// Every transport attempt failed.
    Transport(TransportError),
    /// A recorded lockout refused it; the command is already settled.
    Blocked(Vec<String>),
    /// The command is no longer `issued`.
    NotIssued,
    /// The check itself could not run.
    Storage(rhizo_storage::StorageError),
}

/// Owns the one path from a decision to the wire.
#[derive(Clone)]
pub struct Commander {
    db: HubDb,
    clock: Arc<dyn Clock>,
    transport: Arc<dyn Transport>,
    metrics: Metrics,
    pump_nodes: Arc<[String]>,
    ingest: Option<Arc<crate::ingest::Ingest>>,
    /// One lock per Node around reserving a configuration version and
    /// publishing it (MOD-11), so two changes never share a version and a
    /// later one is never overtaken by an earlier one on the broker.
    config_locks: ConfigLocks,
    /// The Hub-wide stop sequence: raised by every stop request. A request
    /// reads it when it arrives ([`Self::arrival`]).
    stop_sequence: Arc<std::sync::atomic::AtomicU64>,
}

/// Where the stop sequence stood when a request reached the Hub, stamped by
/// the outermost layer before any other work (review P1): a stop requested
/// after this point is newer than the request, whatever the request waited
/// for in between.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Arrival(pub u64);

/// Per Node: its configuration lock, how many stops wait for it, and the
/// stop sequence value of its last stop request.
type ConfigEntry = (
    Arc<tokio::sync::Mutex<()>>,
    Arc<std::sync::atomic::AtomicUsize>,
    Arc<std::sync::atomic::AtomicU64>,
);
type ConfigLocks = Arc<std::sync::Mutex<std::collections::HashMap<String, ConfigEntry>>>;

/// Counts a stop as waiting for as long as it lives, so a stop whose future
/// is dropped (a request timeout, a cancelled task) stops counting too.
struct Waiting(Arc<std::sync::atomic::AtomicUsize>);

impl Waiting {
    fn new(count: Arc<std::sync::atomic::AtomicUsize>) -> Self {
        count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self(count)
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl Commander {
    /// Builds a commander.
    #[must_use]
    pub fn new(
        db: HubDb,
        clock: Arc<dyn Clock>,
        transport: Arc<dyn Transport>,
        metrics: Metrics,
    ) -> Self {
        Self {
            db,
            clock,
            transport,
            metrics,
            pump_nodes: Arc::new([]),
            ingest: None,
            config_locks: ConfigLocks::default(),
            stop_sequence: Arc::default(),
        }
    }

    fn config_entry(&self, node_id: &str) -> ConfigEntry {
        let mut locks = self
            .config_locks
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        locks.entry(node_id.to_owned()).or_default().clone()
    }

    /// Holds this Node's configuration lock until the guard is dropped. Held
    /// from reserving a version to handing it to the MQTT client (bounded by
    /// the publish timeout). A stop goes first (review P1): an ordinary
    /// holder that finds a stop waiting gives the lock back and queues again,
    /// so a stop waits for at most the change already holding it.
    pub async fn config_lock(&self, node_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let (lock, stops, _) = self.config_entry(node_id);
        loop {
            let held = lock.clone().lock_owned().await;
            if stops.load(std::sync::atomic::Ordering::SeqCst) == 0 {
                return held;
            }
            drop(held);
            tokio::task::yield_now().await;
        }
    }

    /// The configuration lock for a stop: ahead of every ordinary change
    /// that has not taken the lock yet. Records the stop first, so a pump
    /// permission whose request arrived before this stop is refused
    /// ([`Self::stopped_since`]). Safe to cancel: a dropped wait no longer
    /// counts as a waiting stop.
    pub async fn stop_lock(&self, node_id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let (lock, stops, last) = self.config_entry(node_id);
        let now = self
            .stop_sequence
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst)
            + 1;
        last.fetch_max(now, std::sync::atomic::Ordering::SeqCst);
        let _waiting = Waiting::new(stops);
        lock.lock_owned().await
    }

    /// Where the stop sequence stands now: what a request carries from its
    /// arrival.
    #[must_use]
    pub fn arrival(&self) -> Arrival {
        Arrival(self.stop_sequence.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// Whether a stop for this Node was requested after `arrival`. A pump
    /// permission asks under the lock; if so it is refused (review P0, P1):
    /// the person's latest action wins, however long the permission's
    /// request waited before.
    #[must_use]
    pub fn stopped_since(&self, node_id: &str, arrival: Arrival) -> bool {
        self.config_entry(node_id)
            .2
            .load(std::sync::atomic::Ordering::SeqCst)
            > arrival.0
    }

    /// Lets Node cameras upload pictures (PRD 200). Without it every capture
    /// notice is ignored.
    #[must_use]
    pub fn with_ingest(mut self, ingest: Arc<crate::ingest::Ingest>) -> Self {
        self.ingest = Some(ingest);
        self
    }

    /// The photo ingest state, when cameras can upload.
    #[must_use]
    pub fn ingest(&self) -> Option<&Arc<crate::ingest::Ingest>> {
        self.ingest.as_ref()
    }

    /// Releases the pumps of these Nodes (`control.pump_nodes`). Without this
    /// call every pump stays blocked.
    #[must_use]
    pub fn with_pump_nodes(mut self, nodes: Vec<String>) -> Self {
        self.pump_nodes = nodes.into();
        self
    }

    /// Whether a person has released this Node's pump in the Hub's own
    /// configuration. Checked by every path that could make a pump run: a dose,
    /// a calibration, a configuration that enables the pump, and an offline
    /// policy. Stopping never asks.
    #[must_use]
    pub fn pump_released(&self, node: &str) -> bool {
        self.pump_nodes
            .iter()
            .any(|entry| match entry.strip_suffix('*') {
                Some(prefix) => node.starts_with(prefix),
                None => entry == node,
            })
    }

    /// The database this commander writes to.
    #[must_use]
    pub const fn db(&self) -> &HubDb {
        &self.db
    }

    /// The transport, for the tare/calibrate and config paths.
    #[must_use]
    pub fn transport(&self) -> &Arc<dyn Transport> {
        &self.transport
    }

    /// The Hub clock.
    #[must_use]
    pub fn now(&self) -> DateTime<Utc> {
        self.clock.now()
    }

    /// The process metric set.
    #[must_use]
    pub const fn metrics_ref(&self) -> &Metrics {
        &self.metrics
    }

    /// Persists a water command and publishes it.
    ///
    /// # Errors
    ///
    /// A storage failure. A publish failure is **not** an error: it is a
    /// documented outcome that leaves the command `failed` and the plant in
    /// `Recheck` with no watering event (F-060-24).
    pub async fn issue_water(&self, request: &DoseRequest) -> Result<Issued, HubError> {
        if !self.pump_released(&request.node_id) {
            return Err(HubError::PumpNotReleased(request.node_id.clone()));
        }
        let now = self.clock.now();
        let issued_at = now.timestamp_millis();
        let expires_at = issued_at + request.ttl.num_milliseconds().max(1);
        // UUIDv7 so the ledger sorts by issue time without a second column.
        let command_id = uuid::Uuid::now_v7().to_string();

        let mut state = request.next_state.clone();
        state.active_command_id = Some(command_id.clone());

        // The gate passed on inputs read a moment ago. A latch or hold
        // recorded since then refuses the command inside the issuing
        // transaction, and nothing is persisted (path F, at issue).
        if let command_repo::IssueOutcome::Blocked { reasons } = command_repo::issue(
            &self.db,
            &command_repo::NewCommand {
                command_id: command_id.clone(),
                node_id: request.node_id.clone(),
                plant_id: Some(request.plant_id.clone()),
                kind: "water".to_owned(),
                requested_ml: Some(f64::from(request.requested_ml)),
                mode: request.mode.as_str().to_owned(),
                issued_at,
                expires_at,
            },
            &state,
            issued_at,
        )
        .await?
        {
            tracing::warn!(
                plant_id = %request.plant_id,
                reasons = ?reasons,
                "a lockout was recorded after the gate passed; no command was issued"
            );
            self.metrics
                .watering_commands
                .with_label_values(&[request.mode.as_str(), "blocked_by_lockout"])
                .inc();
            return Ok(Issued::Blocked {
                command_id: None,
                reasons,
            });
        }

        tracing::info!(
            plant_id = %request.plant_id,
            node_id = %request.node_id,
            command_id = %command_id,
            requested_ml = request.requested_ml,
            mode = request.mode.as_str(),
            "dose issued"
        );

        // Built from the **persisted row**, not from the in-memory decision, so
        // what reaches the Node is exactly what was recorded.
        let Some(row) = command_repo::get(&self.db, &command_id).await? else {
            return Err(HubError::Storage(rhizo_storage::StorageError::Database(
                "the command vanished between commit and publish".to_owned(),
            )));
        };
        let payload = water_payload(&row)?;
        let topic = Topic::CommandWater(node_id(&row.node_id)?).as_string();
        let mut recheck = request.next_state.clone();
        recheck.state = "recheck".to_owned();
        recheck.active_command_id = None;
        let guard = PublishGuard {
            command_id: &command_id,
            blocked_state: Some((&request.plant_id, &recheck)),
        };

        match self.publish_with_retry(&topic, payload, &guard).await {
            Ok(()) => {
                // M8's process-boundary crash hook (SCEN-051). Compiled out
                // entirely without the `e2e-faults` feature; inert even then
                // until the runner plants its one-shot marker.
                if crate::faults::armed(crate::faults::EXIT_AFTER_COMMAND_PUBLISH) {
                    // The publish future confirms enqueueing to rumqttc's event
                    // loop, not broker receipt. Give that loop one scheduling
                    // quantum to put the QoS packet on the socket, then crash
                    // before the result is consumed.
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    std::process::exit(crate::faults::FAULT_EXIT_CODE);
                }
                command_repo::mark_published(
                    &self.db,
                    &command_id,
                    self.clock.now().timestamp_millis(),
                )
                .await?;
                Ok(Issued::Published {
                    command_id,
                    expires_at,
                })
            }
            Err(PublishStop::Blocked(reasons)) => {
                // Settled `failed` by the check itself, in its transaction.
                tracing::warn!(
                    plant_id = %request.plant_id,
                    command_id = %command_id,
                    reasons = ?reasons,
                    "a lockout was recorded before publication; the command is failed and nothing was published"
                );
                self.metrics
                    .watering_commands
                    .with_label_values(&[request.mode.as_str(), "blocked_by_lockout"])
                    .inc();
                Ok(Issued::Blocked {
                    command_id: Some(command_id),
                    reasons,
                })
            }
            Err(PublishStop::Storage(error)) => Err(HubError::Storage(error)),
            Err(stop @ (PublishStop::Transport(_) | PublishStop::NotIssued)) => {
                let error = match stop {
                    PublishStop::Transport(error) => error.to_string(),
                    _ => "the command was no longer issued".to_owned(),
                };
                tracing::error!(
                    plant_id = %request.plant_id,
                    command_id = %command_id,
                    %error,
                    "publication failed after every attempt; the command is failed and no watering event exists"
                );
                self.metrics
                    .watering_commands
                    .with_label_values(&[request.mode.as_str(), "publish_failed"])
                    .inc();
                self.metrics
                    .watering_failures
                    .with_label_values(&["publish_failed"])
                    .inc();
                command_repo::settle(
                    &self.db,
                    &command_id,
                    "failed",
                    Some("publish_failed"),
                    // No watering event. A failed publish delivered nothing.
                    None,
                    Some((&request.plant_id, &recheck)),
                    &command_repo::SettleExtras::default(),
                    self.clock.now().timestamp_millis(),
                )
                .await?;
                Ok(Issued::PublishFailed { command_id })
            }
        }
    }

    /// Publishes a `tare` or `calibrate` command through the same path.
    ///
    /// Same persist-before-publish order, same retry, same `retain = false`.
    /// Calibration is a real dose into a real pot and goes through the Node's
    /// full §5.8 gate on arrival; nothing here shortcuts that.
    pub async fn issue_node_command(
        &self,
        node: &str,
        kind: NodeCommandKind,
        ttl: Duration,
    ) -> Result<Issued, HubError> {
        if matches!(kind, NodeCommandKind::Calibrate { .. }) && !self.pump_released(node) {
            return Err(HubError::PumpNotReleased(node.to_owned()));
        }
        let now = self.clock.now();
        let issued_at = now.timestamp_millis();
        let expires_at = issued_at + ttl.num_milliseconds().max(1);
        let command_id = uuid::Uuid::now_v7().to_string();
        // No plant, so no plant lockout can refuse it; matched anyway, so a
        // future plant-scoped Node command cannot silently skip the check.
        if let command_repo::IssueOutcome::Blocked { reasons } = command_repo::issue(
            &self.db,
            &command_repo::NewCommand {
                command_id: command_id.clone(),
                node_id: node.to_owned(),
                plant_id: None,
                kind: kind.name().to_owned(),
                requested_ml: None,
                mode: "manual".to_owned(),
                issued_at,
                expires_at,
            },
            &command_repo::IrrigationStateRow::default(),
            issued_at,
        )
        .await?
        {
            return Ok(Issued::Blocked {
                command_id: None,
                reasons,
            });
        }
        let Some(row) = command_repo::get(&self.db, &command_id).await? else {
            return Err(HubError::Storage(rhizo_storage::StorageError::Database(
                "the command vanished between commit and publish".to_owned(),
            )));
        };
        let id = node_id(node)?;
        let (topic, payload) = match kind {
            NodeCommandKind::Tare => (Topic::CommandTare(id).as_string(), tare_payload(&row)?),
            NodeCommandKind::Calibrate { run_seconds } => (
                Topic::CommandCalibrate(id).as_string(),
                calibrate_payload(&row, run_seconds)?,
            ),
        };
        let guard = PublishGuard {
            command_id: &command_id,
            blocked_state: None,
        };
        match self.publish_with_retry(&topic, payload, &guard).await {
            Ok(()) => {
                command_repo::mark_published(
                    &self.db,
                    &command_id,
                    self.clock.now().timestamp_millis(),
                )
                .await?;
                Ok(Issued::Published {
                    command_id,
                    expires_at,
                })
            }
            Err(PublishStop::Blocked(reasons)) => Ok(Issued::Blocked {
                command_id: Some(command_id),
                reasons,
            }),
            Err(PublishStop::Storage(error)) => Err(HubError::Storage(error)),
            Err(PublishStop::Transport(_) | PublishStop::NotIssued) => {
                command_repo::settle(
                    &self.db,
                    &command_id,
                    "failed",
                    Some("publish_failed"),
                    None,
                    None,
                    &command_repo::SettleExtras::default(),
                    self.clock.now().timestamp_millis(),
                )
                .await?;
                Ok(Issued::PublishFailed { command_id })
            }
        }
    }

    /// Publishes with ADR-014's bounded backoff, **reusing the same payload**.
    ///
    /// The payload is built once, before the first attempt, and every retry
    /// sends those exact bytes. There is no code path here that could allocate a
    /// second `command_id`, which is the property M6-011 is about.
    ///
    /// **Before every attempt**, retries included,
    /// [`command_repo::authorize_publish`] re-checks - atomically, under the
    /// write lock - that the command is still `issued` and its plant has no
    /// recorded lockout; a backoff sleep is exactly where one could appear.
    /// What remains is the interval between that commit and the broker taking
    /// the message, and nothing recalls a published command (path F is
    /// narrowed, not closed).
    async fn publish_with_retry(
        &self,
        topic: &str,
        payload: Vec<u8>,
        guard: &PublishGuard<'_>,
    ) -> Result<(), PublishStop> {
        let mut backoff = rhizo_telemetry::Backoff::new(PUBLISH_BACKOFF_BASE, PUBLISH_BACKOFF_CAP);
        let mut last = TransportError("no attempt was made".to_owned());
        for attempt in 1..=MAX_PUBLISH_ATTEMPTS {
            match command_repo::authorize_publish(
                &self.db,
                guard.command_id,
                guard.blocked_state,
                self.clock.now().timestamp_millis(),
            )
            .await
            {
                Ok(command_repo::PublishAuthorization::Authorized) => {}
                Ok(command_repo::PublishAuthorization::Blocked { reasons }) => {
                    return Err(PublishStop::Blocked(reasons));
                }
                Ok(command_repo::PublishAuthorization::NotIssued) => {
                    return Err(PublishStop::NotIssued);
                }
                Err(error) => return Err(PublishStop::Storage(error)),
            }
            // `retain = false`. ADR-002 calls retaining a command topic the
            // single most damaging mistake available in this protocol: the
            // broker would redeliver it on every reconnect, indefinitely.
            match self
                .transport
                .publish(topic.to_owned(), payload.clone(), false)
                .await
            {
                Ok(()) => return Ok(()),
                Err(error) => {
                    tracing::warn!(
                        attempt,
                        max = MAX_PUBLISH_ATTEMPTS,
                        %error,
                        topic,
                        "command publication failed; retrying with the same command_id"
                    );
                    last = error;
                    if attempt < MAX_PUBLISH_ATTEMPTS {
                        tokio::time::sleep(backoff.next_delay()).await;
                    }
                }
            }
        }
        Err(PublishStop::Transport(last))
    }

    /// Applies a `command.result`, settling the command and its consequences.
    ///
    /// One transaction covers the status change, the optional `watering_event`,
    /// and the irrigation transition. A Node safety refusal is then mirrored
    /// into the plant's audited lockout fields before this method returns.
    pub async fn apply_result(&self, result: &CommandResult) -> Result<Settled, HubError> {
        let now = self.clock.now();
        let now_ms = now.timestamp_millis();
        let command_id = result.command_id.to_string();
        let Some(row) = command_repo::get(&self.db, &command_id).await? else {
            // The Hub does not create a command row to match a result it never
            // issued. Logged, counted, and otherwise ignored.
            tracing::warn!(%command_id, "a result arrived for a command this Hub never issued");
            return Ok(Settled::UnknownCommand);
        };
        let late = command_repo::is_unanswered(&row.status, row.reason.as_deref());
        if command_repo::is_terminal(&row.status) && !late {
            return Ok(Settled::AlreadyTerminal);
        }

        let status = status_name(result.status);
        let mode = row.mode.clone();
        let requested = row.requested_ml.unwrap_or(0.0);
        let credited = budget::credited_ml(
            result.status,
            requested as f32,
            result.delivered_ml.filter(|v| v.is_finite()),
        );

        // Only `completed` asserts that water reached the plant. A rejected or
        // failed command must never create a watering event: the event is the
        // ledger, and one recorded for a refused command corrupts the daily
        // total and the cooldown in the *permissive* direction.
        let watering = (budget::creates_watering_event(result.status) && row.plant_id.is_some())
            .then(|| command_repo::NewWateringEvent {
                watering_event_id: uuid::Uuid::now_v7().to_string(),
                plant_id: row.plant_id.clone().unwrap_or_default(),
                node_id: row.node_id.clone(),
                mode: mode.clone(),
                started_at: row.published_at.unwrap_or(row.issued_at),
                completed_at: now_ms,
                requested_ml: row.requested_ml,
                delivered_ml: result.delivered_ml.filter(|v| v.is_finite()).map(f64::from),
                reason_json: None,
            });

        let next = next_state_for(&self.db, row.plant_id.as_deref(), result, now_ms)
            .await?
            // A person confirmed the unanswered dose and a newer one is on its
            // way: this result is recorded, and the newer one keeps the plant.
            .filter(|(.., current)| !(late && *current));
        let next = next.map(|(plant, previous, state, _)| (plant, previous, state));
        let reason = result
            .reason
            .and_then(|r| serde_json::to_value(r).ok())
            .and_then(|v| v.as_str().map(ToOwned::to_owned));

        // A Node that refused because its clock is unsynchronised has told the
        // Hub something about the *plant*, not only about the command: nothing
        // it commands there can execute until the Node resynchronises
        // (SAFETY-002, whose enforcement point stays the Node).
        //
        // The lockout is **held** for one command TTL rather than left to clear
        // on the next pass. `clock_unsynced` is auto-clearing, and the gate has
        // no clock-sync input to re-derive it from - so without a hold it lifts
        // within one tick and the operator is shown the specific remedy for a
        // fraction of a second. SCEN-025 asks for a lockout that "names the
        // specific remedy rather than a generic error", and a lockout nobody can
        // observe names nothing.
        //
        // One TTL, because that is how long it takes to learn the answer by
        // trying again: when the hold lapses the plant is eligible, the next
        // command goes out, and a Node that is still unsynchronised refuses it
        // and re-arms the hold. The Hub never has to guess at the condition.
        //
        // The hold and the transition go into the settling transaction rather
        // than after it - a crash in between would leave `state='locked'` with
        // no recorded reason, and a transition nothing records is the one entry
        // missing from the history someone reads after a plant dies.
        let clock_unsynced = result.status == CommandStatus::Rejected
            && result.reason == Some(rhizo_mqtt_contract::payload::RejectReason::ClockUnsynced);
        // The refused command's own TTL, so the hold matches the window the
        // operator already understands and needs no separate setting.
        let ttl_ms = row.expires_at.saturating_sub(row.issued_at).max(0);
        let hold_until = now_ms.saturating_add(ttl_ms);
        let extras = command_repo::SettleExtras {
            // A hold record of its own: it cannot replace a latch the plant
            // already has, and expiring cannot take one with it.
            hold: clock_unsynced
                .then_some(row.plant_id.as_deref())
                .flatten()
                .map(|plant_id| command_repo::SettleHold {
                    plant_id,
                    reason: "clock_unsynced",
                    until: hold_until,
                }),
            transition: next
                .as_ref()
                .filter(|(_, previous, state)| previous != &state.state)
                .map(
                    |(plant_id, previous, state)| command_repo::SettleTransition {
                        plant_id,
                        from: previous,
                        to: &state.state,
                    },
                ),
        };
        let applied = command_repo::settle(
            &self.db,
            &command_id,
            status,
            reason.as_deref(),
            watering.as_ref(),
            next.as_ref().map(|(id, _, state)| (id.as_str(), state)),
            &extras,
            now_ms,
        )
        .await?;
        if !applied {
            return Ok(Settled::AlreadyTerminal);
        }

        self.metrics
            .watering_commands
            .with_label_values(&[&mode, status])
            .inc();
        if let Some(event) = &watering {
            let delivered = event.delivered_ml.unwrap_or(0.0);
            self.metrics
                .watering_delivered_ml
                .with_label_values(&[&mode])
                .inc_by(delivered.max(0.0));
        }
        if !matches!(result.status, CommandStatus::Completed) {
            self.metrics
                .watering_failures
                .with_label_values(&[status])
                .inc();
        }
        tracing::info!(
            %command_id,
            plant_id = ?row.plant_id,
            status,
            delivered_ml = ?result.delivered_ml,
            credited_ml = credited,
            "command settled"
        );
        Ok(Settled::Applied {
            status: status.to_owned(),
            credited_ml: credited,
            created_watering_event: watering.is_some(),
        })
    }

    /// Reconciles in-flight commands on boot (M6-012, SAFETY-010).
    ///
    /// Expired commands become `expired`, their plant moves to `Recheck` and is
    /// locked with `unconfirmed_dose`; live ones are awaited. **Nothing is
    /// re-published.**
    /// The original may well have been delivered, and republishing under a new
    /// id would double-water.
    pub async fn reconcile(&self) -> Result<Recovery, HubError> {
        let now_ms = self.clock.now().timestamp_millis();
        let mut recovery = Recovery::default();
        for row in command_repo::open_commands(&self.db).await? {
            if row.expires_at < now_ms {
                self.expire(&row, now_ms).await?;
                recovery.expired += 1;
            } else {
                // Still live: mark it in flight and wait. The Node may already
                // have it.
                command_repo::mark_published(&self.db, &row.command_id, now_ms).await?;
                recovery.awaiting += 1;
            }
        }
        recovery.republished = 0;
        tracing::info!(
            expired = recovery.expired,
            awaiting = recovery.awaiting,
            republished = recovery.republished,
            "reconciled in-flight commands; nothing was re-published"
        );
        Ok(recovery)
    }

    /// Closes commands that a running Hub waited for in vain, with the same
    /// consequences as at boot, once [`answer_deadline`] has passed.
    ///
    /// # Errors
    ///
    /// A storage failure.
    pub async fn expire_unanswered(&self, now: DateTime<Utc>) -> Result<usize, HubError> {
        let now_ms = now.timestamp_millis();
        let mut expired = 0;
        for row in command_repo::open_commands(&self.db).await? {
            if answer_deadline(row.issued_at, row.expires_at) < now_ms {
                self.expire(&row, now_ms).await?;
                expired += 1;
            }
        }
        Ok(expired)
    }

    /// Closes one command without a result and locks its plant.
    async fn expire(&self, row: &command_repo::CommandRow, now_ms: i64) -> Result<(), HubError> {
        let next = match row.plant_id.as_deref() {
            None => None,
            Some(plant_id) => {
                let mut state = command_repo::irrigation_state(&self.db, plant_id)
                    .await?
                    .unwrap_or_default();
                state.state = "recheck".to_owned();
                state.state_since = now_ms;
                state.active_command_id = None;
                Some(state)
            }
        };
        if command_repo::expire(&self.db, row, next.as_ref(), now_ms).await? {
            tracing::warn!(
                command_id = %row.command_id,
                plant_id = ?row.plant_id,
                kind = %row.kind,
                "no result came for a command; its outcome is unknown and it is not sent again"
            );
            self.metrics
                .watering_commands
                .with_label_values(&[&row.mode, "expired"])
                .inc();
        }
        Ok(())
    }
}

/// Until when a result is waited for. A dose may start just before the command
/// expires, run for 20 s, and lose its connection before it can report, so the
/// Hub waits as long again as the command was valid, and at least 30 s.
#[must_use]
pub const fn answer_deadline(issued_at: i64, expires_at: i64) -> i64 {
    let ttl = expires_at.saturating_sub(issued_at);
    expires_at.saturating_add(if ttl > 30_000 { ttl } else { 30_000 })
}

/// A `tare` or a `calibrate`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum NodeCommandKind {
    /// Zero the scale.
    Tare,
    /// Run the pump for a fixed duration so an operator can measure it.
    Calibrate {
        /// How long to run.
        run_seconds: f32,
    },
}

impl NodeCommandKind {
    /// The stored kind name.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Self::Tare => "tare",
            Self::Calibrate { .. } => "calibrate",
        }
    }
}

/// What settling a result did.
#[derive(Clone, Debug, PartialEq)]
pub enum Settled {
    /// The command settled.
    Applied {
        /// The terminal status.
        status: String,
        /// The volume charged to the rolling window.
        credited_ml: f32,
        /// Whether a `watering_event` was created.
        created_watering_event: bool,
    },
    /// The command was already terminal. Nothing was written.
    AlreadyTerminal,
    /// No such command. Nothing was written.
    UnknownCommand,
}

/// What boot reconciliation found.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Recovery {
    /// Commands whose TTL had passed.
    pub expired: usize,
    /// Commands still inside their TTL, now awaited.
    pub awaiting: usize,
    /// Always zero, and asserted to be (SAFETY-010).
    pub republished: usize,
}

/// The irrigation state a settled result leaves behind, and whether the plant
/// waits for another command by now.
async fn next_state_for(
    db: &HubDb,
    plant_id: Option<&str>,
    result: &CommandResult,
    now_ms: i64,
) -> Result<Option<(String, String, command_repo::IrrigationStateRow, bool)>, HubError> {
    let Some(plant_id) = plant_id else {
        return Ok(None);
    };
    let mut state = command_repo::irrigation_state(db, plant_id)
        .await?
        .unwrap_or_default();
    let previous = state.state.clone();
    state.state_since = now_ms;
    let newer = state
        .active_command_id
        .take()
        .is_some_and(|active| active != result.command_id.to_string());
    match result.status {
        CommandStatus::Completed => {
            state.state = "wait_for_absorption".to_owned();
            state.doses_this_cycle += 1;
            if state.cycle_started_at.is_none() {
                state.cycle_started_at = Some(now_ms);
            }
            // The absorption window comes from the plant's own profile, read
            // here rather than defaulted: a plant configured for a ten-minute
            // absorption must not silently wait thirty.
            state.wait_until = Some(now_ms + absorption_ms(db, plant_id).await?);
        }
        // `rejected`, `interrupted`, and `failed` all return the plant to
        // `Recheck`. The first delivered nothing and the other two delivered an
        // unknown amount, which the budget has already been charged for.
        CommandStatus::Rejected
            if result.reason == Some(rhizo_mqtt_contract::payload::RejectReason::ClockUnsynced) =>
        {
            state.state = "locked".to_owned();
        }
        CommandStatus::Rejected
        | CommandStatus::Interrupted
        | CommandStatus::Failed
        | CommandStatus::Unknown => {
            state.state = "recheck".to_owned();
        }
    }
    Ok(Some((plant_id.to_owned(), previous, state, newer)))
}

/// The plant's configured absorption window, in milliseconds.
///
/// Falls back to the built-in template when the plant names no profile, which is
/// the same fallback every other read of a plant's configuration uses.
async fn absorption_ms(db: &HubDb, plant_id: &str) -> Result<i64, HubError> {
    let minutes = crate::plant::load(db, plant_id).await?.map_or_else(
        || crate::plant::default_profile().absorption_minutes,
        |loaded| loaded.profile.absorption_minutes,
    );
    Ok(i64::from(minutes) * 60_000)
}

/// The stored status name for a wire status.
#[must_use]
pub const fn status_name(status: CommandStatus) -> &'static str {
    match status {
        CommandStatus::Completed => "completed",
        CommandStatus::Rejected => "rejected",
        CommandStatus::Interrupted => "interrupted",
        // A status this contract version does not recognise settles the command
        // as `failed` rather than leaving it open: an unreadable outcome is an
        // outcome, and the budget has already been charged conservatively.
        CommandStatus::Failed | CommandStatus::Unknown => "failed",
    }
}

fn node_id(value: &str) -> Result<rhizo_mqtt_contract::NodeId, HubError> {
    rhizo_mqtt_contract::NodeId::parse(value)
        .map_err(|_| HubError::Decode(format!("`{value}` is not a valid Node id")))
}

fn command_uuid(value: &str) -> Result<CommandId, HubError> {
    value
        .parse::<uuid::Uuid>()
        .map(CommandId::from_uuid)
        .map_err(|_| HubError::Decode(format!("`{value}` is not a valid command id")))
}

fn envelope<T: serde::Serialize>(
    kind: MessageKind,
    node: rhizo_mqtt_contract::NodeId,
    data: T,
) -> Result<Vec<u8>, HubError> {
    Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node,
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data,
    }
    .to_json()
    .map(String::into_bytes)
    .map_err(|e| HubError::Decode(e.to_string()))
}

/// Builds the `command.water` envelope **from the persisted row**.
pub fn water_payload(row: &command_repo::CommandRow) -> Result<Vec<u8>, HubError> {
    let command = WaterCommand {
        command_id: command_uuid(&row.command_id)?,
        requested_ml: row.requested_ml.unwrap_or(0.0) as f32,
        issued_at_ms: UtcMillis(row.issued_at),
        expires_at_ms: UtcMillis(row.expires_at),
    };
    command
        .validate()
        .map_err(|e| HubError::Decode(format!("refusing to publish an invalid command: {e:?}")))?;
    envelope(MessageKind::CommandWater, node_id(&row.node_id)?, command)
}

/// Builds the `command.tare` envelope from the persisted row.
pub fn tare_payload(row: &command_repo::CommandRow) -> Result<Vec<u8>, HubError> {
    let command = TareCommand {
        command_id: command_uuid(&row.command_id)?,
        issued_at_ms: UtcMillis(row.issued_at),
        expires_at_ms: UtcMillis(row.expires_at),
    };
    command
        .validate()
        .map_err(|e| HubError::Decode(format!("refusing to publish an invalid command: {e:?}")))?;
    envelope(MessageKind::CommandTare, node_id(&row.node_id)?, command)
}

/// Builds the `command.calibrate` envelope from the persisted row.
pub fn calibrate_payload(
    row: &command_repo::CommandRow,
    run_seconds: f32,
) -> Result<Vec<u8>, HubError> {
    let command = CalibrateCommand {
        command_id: command_uuid(&row.command_id)?,
        run_seconds,
        issued_at_ms: UtcMillis(row.issued_at),
        expires_at_ms: UtcMillis(row.expires_at),
    };
    command
        .validate()
        .map_err(|e| HubError::Decode(format!("refusing to publish an invalid command: {e:?}")))?;
    envelope(
        MessageKind::CommandCalibrate,
        node_id(&row.node_id)?,
        command,
    )
}

/// The command lifecycle's own tests.
///
/// The module names are the API: the M6 issues quote `command::persist`,
/// `command::publish`, `command::retry`, `command::result`, and
/// `startup::reconcile` literally, and each path below spells one of them out.
#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
#[allow(
    clippy::module_inception,
    reason = "the module name is the verification filter the issue quotes literally"
)]
mod command {
    use super::*;
    use crate::api::testsupport::TestApi;
    use rhizo_mqtt_contract::payload::{CommandOrigin, RejectReason};

    fn water_result(
        command_id: &str,
        status: CommandStatus,
        delivered_ml: Option<f32>,
    ) -> CommandResult {
        CommandResult {
            command_id: CommandId::from_uuid(command_id.parse().unwrap()),
            status,
            requested_ml: 40.0,
            delivered_ml,
            duration_ms: Some(4_878),
            clamped: false,
            reason: (status == CommandStatus::Rejected).then_some(RejectReason::LeakDetected),
            delivered_today_ml: 40.0,
            origin: CommandOrigin::HubCommand,
            detail: None,
        }
    }

    async fn issue(api: &TestApi) -> String {
        api.waterable("monstera-01").await;
        api.node_connected().await;
        let (status, _) = api
            .json(
                "POST",
                "/api/v1/plants/monstera-01/water",
                serde_json::json!({ "ml": 40.0, "mode": "manual" }),
            )
            .await;
        assert_eq!(status, axum::http::StatusCode::ACCEPTED);
        let published = api.transport.commands();
        assert_eq!(published.len(), 1);
        let body: serde_json::Value = serde_json::from_slice(&published[0].payload).unwrap();
        body["data"]["command_id"].as_str().unwrap().to_owned()
    }

    // ------------------------------------------------------------- persistence

    mod persist {
        use super::*;

        /// F-060-20: the row is committed, with status `issued`, **before** the
        /// publish - so the state a crash in between leaves is a recorded
        /// command with no result, never a pump that ran unrecorded.
        #[tokio::test]
        async fn the_row_is_committed_before_the_publish() {
            let api = TestApi::start().await;
            api.waterable("monstera-01").await;
            api.node_connected().await;
            // A transport that always fails: the publish never happens, and the
            // row must exist anyway.
            api.transport.fail_next(usize::MAX);
            let pass = api.irrigate("monstera-01").await;
            assert!(pass.command_id.is_none(), "automation is off by default");

            api.transport.clear();
            api.transport.fail_next(usize::MAX);
            let (status, body) = api
                .json(
                    "POST",
                    "/api/v1/plants/monstera-01/water",
                    serde_json::json!({ "ml": 40.0 }),
                )
                .await;
            assert_eq!(
                status,
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "{body}"
            );
            let command_id = body["error"]["details"]["command_id"].as_str().unwrap();
            let row = command_repo::get(&api.db, command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "failed", "every publish attempt failed");
            assert_eq!(row.published_at, None);
            // F-060-24: no watering event exists for a command that never
            // reached the Node.
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 0);
        }

        /// The insert, the irrigation transition, and the outbox row share one
        /// transaction (F-060-14).
        #[tokio::test]
        async fn the_transition_and_the_outbox_row_share_the_transaction() {
            let api = TestApi::start().await;
            rhizo_storage::repo::outbox::configure(&api.db, true, 500_000)
                .await
                .unwrap();
            let command_id = issue(&api).await;
            let state = command_repo::irrigation_state(&api.db, "monstera-01")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(state.state, "dose_issued");
            assert_eq!(
                state.active_command_id.as_deref(),
                Some(command_id.as_str())
            );
            let outbox: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pending_cloud_events WHERE kind='command.issued'",
            )
            .fetch_one(api.db.pool())
            .await
            .unwrap();
            assert_eq!(outbox, 1);
        }

        /// F-060-22: the TTL comes from the profile, not from the request.
        #[tokio::test]
        async fn the_ttl_comes_from_the_profile() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                row.expires_at - row.issued_at,
                120_000,
                "the documented 120-second default"
            );
        }

        /// F-060-21: a duplicate `command_id` is refused by the primary key, so
        /// the guarantee holds even against a check-then-insert race.
        #[tokio::test]
        async fn a_duplicate_command_id_is_refused_at_the_storage_layer() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            let error = command_repo::issue(
                &api.db,
                &command_repo::NewCommand {
                    command_id: row.command_id.clone(),
                    node_id: row.node_id.clone(),
                    plant_id: row.plant_id.clone(),
                    kind: row.kind.clone(),
                    requested_ml: row.requested_ml,
                    mode: row.mode.clone(),
                    issued_at: row.issued_at,
                    expires_at: row.expires_at,
                },
                &command_repo::IrrigationStateRow::default(),
                row.issued_at,
            )
            .await
            .unwrap_err();
            assert!(matches!(error, rhizo_storage::StorageError::Constraint(_)));
        }
    }

    // ------------------------------------------------------------------ path F

    /// A lockout recorded after the gate passed (M9 report §15, stage 4).
    /// Every refusal asserts that nothing reached the transport.
    mod path_f {
        use super::*;
        use crate::control::transport::Published;
        use std::sync::Mutex;

        fn request() -> DoseRequest {
            DoseRequest {
                plant_id: "monstera-01".to_owned(),
                node_id: "node-01".to_owned(),
                requested_ml: 30.0,
                mode: EvaluationMode::ManualRequest { ml: 30.0 },
                ttl: Duration::seconds(120),
                next_state: command_repo::IrrigationStateRow {
                    state: "dose_issued".to_owned(),
                    ..command_repo::IrrigationStateRow::default()
                },
            }
        }

        async fn ready(api: &TestApi) {
            api.waterable("monstera-01").await;
            api.node_connected().await;
        }

        async fn latch(api: &TestApi, reason: &str) {
            rhizo_storage::repo::lockout::latch(
                &api.db,
                "monstera-01",
                reason,
                api.clock.now().timestamp_millis(),
            )
            .await
            .unwrap();
        }

        async fn command_rows(api: &TestApi) -> i64 {
            sqlx::query_scalar("SELECT count(*) FROM commands")
                .fetch_one(api.db.pool())
                .await
                .unwrap()
        }

        /// A transport that records a latch *inside* its first publish call -
        /// a lockout landing while a publish is underway - and then fails that
        /// attempt or lets it through.
        #[derive(Clone)]
        struct LatchingTransport {
            db: HubDb,
            now_ms: i64,
            fail_first: bool,
            calls: Arc<Mutex<Vec<Published>>>,
        }

        impl crate::control::transport::Transport for LatchingTransport {
            fn publish(
                &self,
                topic: String,
                payload: Vec<u8>,
                retain: bool,
            ) -> crate::control::transport::PublishFuture<'_> {
                Box::pin(async move {
                    let first = self.calls.lock().unwrap().is_empty();
                    self.calls.lock().unwrap().push(Published {
                        topic,
                        payload,
                        retain,
                    });
                    if first {
                        rhizo_storage::repo::lockout::latch(
                            &self.db,
                            "monstera-01",
                            "leak",
                            self.now_ms,
                        )
                        .await
                        .unwrap();
                        if self.fail_first {
                            return Err(TransportError("injected".to_owned()));
                        }
                    }
                    Ok(())
                })
            }
        }

        fn commander_with(api: &TestApi, fail_first: bool) -> (Commander, LatchingTransport) {
            let transport = LatchingTransport {
                db: api.db.clone(),
                now_ms: api.clock.now().timestamp_millis(),
                fail_first,
                calls: Arc::new(Mutex::new(Vec::new())),
            };
            let commander = Commander::new(
                api.db.clone(),
                api.clock.clone(),
                Arc::new(transport.clone()),
                crate::metrics::Metrics::new().unwrap(),
            )
            .with_pump_nodes(vec!["*".to_owned()]);
            (commander, transport)
        }

        /// The gate passed (the request is built from it), then a latch was
        /// recorded, then the dose is issued: refused inside the issuing
        /// transaction, with nothing persisted and nothing published.
        #[tokio::test]
        async fn a_latch_after_the_gate_refuses_the_issue() {
            let api = TestApi::start().await;
            ready(&api).await;
            latch(&api, "leak").await;
            let issued = api.commander.issue_water(&request()).await.unwrap();
            assert_eq!(
                issued,
                Issued::Blocked {
                    command_id: None,
                    reasons: vec!["leak".to_owned()]
                }
            );
            assert_eq!(command_rows(&api).await, 0);
            assert_eq!(api.transport.attempts(), 0);
            assert!(
                command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .is_none_or(|state| state.state != "dose_issued"),
                "no state was committed either"
            );
        }

        /// Several latches, an unrecognised name among them, are all named, and
        /// the reason shown is the best-ranked one.
        #[tokio::test]
        async fn several_latches_including_an_unknown_one_refuse_the_issue() {
            let api = TestApi::start().await;
            ready(&api).await;
            latch(&api, "flood_v9").await;
            latch(&api, "no_delivery_detected").await;
            let Issued::Blocked { reasons, .. } =
                api.commander.issue_water(&request()).await.unwrap()
            else {
                panic!("expected a refusal");
            };
            assert_eq!(reasons, ["flood_v9", "no_delivery_detected"]);
            assert_eq!(
                crate::plant::best_lockout(&reasons),
                rhizo_domain::LockoutReason::NoDeliveryDetected
            );
            assert_eq!(api.transport.attempts(), 0);
        }

        /// An active hold refuses the issue; the same hold expired does not,
        /// and the dose goes out normally.
        #[tokio::test]
        async fn an_active_hold_refuses_and_an_expired_one_does_not() {
            let api = TestApi::start().await;
            ready(&api).await;
            let now = api.clock.now().timestamp_millis();
            rhizo_storage::repo::lockout::hold(
                &api.db,
                "monstera-01",
                "uncertain",
                now + 60_000,
                now,
            )
            .await
            .unwrap();
            assert!(matches!(
                api.commander.issue_water(&request()).await.unwrap(),
                Issued::Blocked {
                    command_id: None,
                    ..
                }
            ));
            assert_eq!(api.transport.attempts(), 0);

            api.clock.advance(Duration::minutes(1));
            assert!(matches!(
                api.commander.issue_water(&request()).await.unwrap(),
                Issued::Published { .. }
            ));
            assert_eq!(api.transport.commands().len(), 1);
        }

        /// A latch recorded while a publish attempt is failing: the retry's
        /// check refuses the second attempt, the command is failed with
        /// `blocked_by_lockout`, and nothing was ever delivered.
        #[tokio::test]
        async fn a_latch_during_a_publish_retry_refuses_the_retry() {
            let api = TestApi::start().await;
            ready(&api).await;
            let (commander, transport) = commander_with(&api, true);
            let issued = commander.issue_water(&request()).await.unwrap();
            let Issued::Blocked {
                command_id: Some(command_id),
                reasons,
            } = issued
            else {
                panic!("expected a refusal at publish, got {issued:?}");
            };
            assert_eq!(reasons, ["leak"]);
            assert_eq!(
                transport.calls.lock().unwrap().len(),
                1,
                "the failed attempt only; the retry never reached the transport"
            );
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "failed");
            assert_eq!(row.reason.as_deref(), Some("blocked_by_lockout"));
            assert_eq!(
                command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap()
                    .state,
                "recheck"
            );
        }

        /// **The remaining window, stated as a test.** A latch recorded after
        /// the last check, while the message is being handed to MQTT, does not
        /// stop that message: it is published and cannot be recalled. What the
        /// Hub guarantees is the next decision - the plant refuses at once.
        #[tokio::test]
        async fn a_latch_after_authorisation_is_the_window_that_remains() {
            let api = TestApi::start().await;
            ready(&api).await;
            let (commander, transport) = commander_with(&api, false);
            assert!(matches!(
                commander.issue_water(&request()).await.unwrap(),
                Issued::Published { .. }
            ));
            assert_eq!(transport.calls.lock().unwrap().len(), 1);
            assert!(matches!(
                api.commander.issue_water(&request()).await.unwrap(),
                Issued::Blocked {
                    command_id: None,
                    ..
                }
            ));
        }

        /// A restart over an in-flight command and a latch recorded since:
        /// reconciliation publishes nothing, and a new dose is refused.
        #[tokio::test]
        async fn a_restart_with_a_lockout_replays_nothing() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("hub.sqlite");
            {
                let api = TestApi::start_on(HubDb::connect(&path).await.unwrap()).await;
                ready(&api).await;
                assert!(matches!(
                    api.commander.issue_water(&request()).await.unwrap(),
                    Issued::Published { .. }
                ));
                latch(&api, "leak").await;
                api.db.pool().close().await;
            }
            let api = TestApi::start_on(HubDb::connect(&path).await.unwrap()).await;
            let recovery = api.commander.reconcile().await.unwrap();
            assert_eq!(recovery.republished, 0);
            assert_eq!(api.transport.attempts(), 0);
            assert!(matches!(
                api.commander.issue_water(&request()).await.unwrap(),
                Issued::Blocked {
                    command_id: None,
                    ..
                }
            ));
            assert_eq!(api.transport.attempts(), 0);
        }

        /// With nothing recorded the path is unchanged: issued, published once,
        /// in flight.
        #[tokio::test]
        async fn without_lockouts_the_dose_is_issued_and_published() {
            let api = TestApi::start().await;
            ready(&api).await;
            let Issued::Published { command_id, .. } =
                api.commander.issue_water(&request()).await.unwrap()
            else {
                panic!("expected a publish");
            };
            assert_eq!(api.transport.commands().len(), 1);
            assert_eq!(
                command_repo::get(&api.db, &command_id)
                    .await
                    .unwrap()
                    .unwrap()
                    .status,
                "in_flight"
            );
        }
    }

    // ------------------------------------------------------------- publication

    mod publish {
        use super::*;

        /// A valid envelope, QoS 1, on the right topic - and built from the
        /// **persisted row**, so what is published is exactly what was recorded.
        #[tokio::test]
        async fn the_envelope_matches_the_persisted_row() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let published = api.transport.commands();
            assert_eq!(published[0].topic, "rhizo/v1/nodes/node-01/commands/water");
            let envelope: rhizo_mqtt_contract::Envelope<
                rhizo_mqtt_contract::payload::WaterCommand,
            > = rhizo_mqtt_contract::Envelope::from_json(&published[0].payload).unwrap();
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(envelope.data.command_id.to_string(), row.command_id);
            assert_eq!(envelope.data.issued_at_ms.0, row.issued_at);
            assert_eq!(envelope.data.expires_at_ms.0, row.expires_at);
            assert!(
                (f64::from(envelope.data.requested_ml) - row.requested_ml.unwrap()).abs() < 1e-6
            );
            assert!(envelope.data.validate().is_ok());
        }

        /// ADR-002: **`retain` is false on every command publish.** A retained
        /// command would be redelivered on every reconnect, indefinitely.
        #[tokio::test]
        async fn no_retained_commands() {
            let api = TestApi::start().await;
            issue(&api).await;
            for message in api.transport.published() {
                assert!(!message.retain, "{} was published retained", message.topic);
            }
        }

        /// `published_at` is recorded once the broker has the message.
        #[tokio::test]
        async fn publication_is_recorded() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            assert!(row.published_at.is_some());
            assert_eq!(row.status, "in_flight");
        }

        /// Tare and calibrate take the same path, and are equally unretained.
        #[tokio::test]
        async fn tare_and_calibrate_use_the_same_path() {
            let api = TestApi::start().await;
            api.with_node().await;
            for (path, body) in [
                ("tare", serde_json::json!({})),
                ("calibrate", serde_json::json!({ "run_seconds": 10.0 })),
            ] {
                let (status, response) = api
                    .json(
                        "POST",
                        &format!("/api/v1/nodes/node-01/commands/{path}"),
                        body,
                    )
                    .await;
                assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{response}");
                assert!(response["command_id"].is_string());
            }
            let topics: Vec<String> = api
                .transport
                .commands()
                .into_iter()
                .map(|m| m.topic)
                .collect();
            assert!(topics.iter().any(|t| t.ends_with("/commands/tare")));
            assert!(topics.iter().any(|t| t.ends_with("/commands/calibrate")));
            assert!(api.transport.published().iter().all(|m| !m.retain));
        }
    }

    // ------------------------------------------------------------------- retry

    mod retry {
        use super::*;

        /// **The assertion ADR-014 calls the most important in the document.**
        /// Two failures then a success: the Node sees **one** `command_id`.
        #[tokio::test]
        async fn a_transient_failure_is_retried_with_the_same_command_id() {
            let api = TestApi::start().await;
            api.waterable("monstera-01").await;
            api.node_connected().await;
            api.transport.fail_next(2);

            let (status, body) = api
                .json(
                    "POST",
                    "/api/v1/plants/monstera-01/water",
                    serde_json::json!({ "ml": 40.0 }),
                )
                .await;
            assert_eq!(status, axum::http::StatusCode::ACCEPTED, "{body}");
            assert_eq!(api.transport.attempts(), 3, "one attempt plus two retries");

            let published = api.transport.commands();
            assert_eq!(published.len(), 1, "one message reached the broker");
            let envelope: rhizo_mqtt_contract::Envelope<
                rhizo_mqtt_contract::payload::WaterCommand,
            > = rhizo_mqtt_contract::Envelope::from_json(&published[0].payload).unwrap();
            assert_eq!(
                envelope.data.command_id.to_string(),
                body["command_id"].as_str().unwrap(),
                "the retry reused the id, and did not mint a new one"
            );
            let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM commands")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(rows, 1, "and no second command row exists");
        }

        /// F-060-24: after three failures the command is `failed`, the plant is
        /// back in `Recheck`, and **no watering event is created**.
        #[tokio::test]
        async fn exhausting_the_retries_fails_the_command_and_creates_no_event() {
            let api = TestApi::start().await;
            api.waterable("monstera-01").await;
            api.node_connected().await;
            api.transport.fail_next(usize::MAX);

            let (status, body) = api
                .json(
                    "POST",
                    "/api/v1/plants/monstera-01/water",
                    serde_json::json!({ "ml": 40.0 }),
                )
                .await;
            assert_eq!(status, axum::http::StatusCode::SERVICE_UNAVAILABLE);
            assert_eq!(api.transport.attempts(), MAX_PUBLISH_ATTEMPTS);
            let command_id = body["error"]["details"]["command_id"].as_str().unwrap();
            let row = command_repo::get(&api.db, command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "failed");
            assert_eq!(row.reason.as_deref(), Some("publish_failed"));
            let state = command_repo::irrigation_state(&api.db, "monstera-01")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(state.state, "recheck");
            assert_eq!(state.active_command_id, None);
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 0);
        }

        /// The backoff bounds ADR-014 fixes for this site.
        #[test]
        fn the_backoff_bounds_are_the_documented_ones() {
            assert_eq!(MAX_PUBLISH_ATTEMPTS, 3);
            assert_eq!(PUBLISH_BACKOFF_BASE, StdDuration::from_millis(200));
            assert_eq!(PUBLISH_BACKOFF_CAP, StdDuration::from_secs(2));
            let mut backoff =
                rhizo_telemetry::Backoff::new(PUBLISH_BACKOFF_BASE, PUBLISH_BACKOFF_CAP);
            for _ in 0..10 {
                assert!(backoff.next_delay() <= PUBLISH_BACKOFF_CAP);
            }
        }

        /// **No code path mints a second `command_id` for one dose.** Checked
        /// structurally as well as behaviourally: a retry that allocated a fresh
        /// id is the most plausible route to duplicate watering in the design.
        #[test]
        fn no_code_path_generates_a_new_command_id_on_retry() {
            // Only the production half: the tests below legitimately mint ids
            // of their own, and scanning them would make this assertion about
            // the wrong code.
            let source = include_str!("command.rs");
            let production = source
                .split(
                    "
#[cfg(test)]",
                )
                .next()
                .expect("the file has a production half");
            let allocations = production
                .lines()
                .filter(|line| {
                    let trimmed = line.trim_start();
                    !trimmed.starts_with("//")
                        && line.contains("let command_id = uuid::Uuid::now_v7()")
                })
                .count();
            assert_eq!(
                allocations, 2,
                "one allocation for a water command and one for a Node command; a third would be a retry minting a fresh id"
            );
            let after = production
                .split("async fn publish_with_retry")
                .nth(1)
                .expect("the retry loop exists");
            // Bounded to the function's own body: the next doc comment starts
            // the following method, and scanning past it would prove nothing.
            let retry = after
                .split(
                    "
    ///",
                )
                .next()
                .unwrap_or(after);
            assert!(
                !retry.contains("Uuid::"),
                "the retry loop must not be able to allocate an id at all"
            );
        }
    }

    // ------------------------------------------------------------------ result

    mod result {
        use super::*;

        /// `completed` creates exactly one `watering_event` and moves the plant
        /// into its absorption wait.
        #[tokio::test]
        async fn completed_creates_one_watering_event() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let settled = api
                .commander
                .apply_result(&water_result(
                    &command_id,
                    CommandStatus::Completed,
                    Some(38.5),
                ))
                .await
                .unwrap();
            assert!(matches!(
                settled,
                Settled::Applied {
                    created_watering_event: true,
                    ..
                }
            ));
            let rows: Vec<(String, f64)> = sqlx::query_as(
                "SELECT plant_id,delivered_ml FROM watering_events WHERE command_id=?",
            )
            .bind(&command_id)
            .fetch_all(api.db.pool())
            .await
            .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].0, "monstera-01");
            assert!((rows[0].1 - 38.5).abs() < 1e-6);
            let state = command_repo::irrigation_state(&api.db, "monstera-01")
                .await
                .unwrap()
                .unwrap();
            assert_eq!(state.state, "wait_for_absorption");
            assert_eq!(state.doses_this_cycle, 1);
            assert!(state.wait_until.is_some());
        }

        /// `rejected` creates **none** and records the reason. A watering event
        /// asserts that water reached the plant.
        #[tokio::test]
        async fn rejected_creates_no_event_and_records_the_reason() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            api.commander
                .apply_result(&water_result(&command_id, CommandStatus::Rejected, None))
                .await
                .unwrap();
            let row = command_repo::get(&api.db, &command_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(row.status, "rejected");
            assert_eq!(row.reason.as_deref(), Some("leak_detected"));
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 0);
            assert_eq!(
                command_repo::delivered_in_window(&api.db, "monstera-01", 0)
                    .await
                    .unwrap(),
                0.0
            );
        }

        #[tokio::test]
        async fn clock_unsynced_refusal_sets_the_specific_plant_lockout() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let mut result = water_result(&command_id, CommandStatus::Rejected, None);
            result.reason = Some(RejectReason::ClockUnsynced);

            api.commander.apply_result(&result).await.unwrap();

            let records = rhizo_storage::repo::lockout::active(
                &api.db,
                "monstera-01",
                api.clock.now().timestamp_millis(),
            )
            .await
            .unwrap();
            assert_eq!(records.len(), 1);
            assert_eq!(records[0].reason, "clock_unsynced");
            assert_eq!(
                records[0].kind,
                rhizo_storage::repo::lockout::LockoutKind::Hold
            );
            // Shown by the settle itself, not at the next pass: the hold lasts
            // one TTL and SCEN-025 needs the specific remedy visible during it.
            assert_eq!(
                command_repo::lockout(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .map(|row| row.0),
                Some("clock_unsynced".to_owned())
            );
            assert_eq!(
                command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap()
                    .state,
                "locked"
            );
        }

        /// SAFETY-003 against the settle path: a Node's `clock_unsynced`
        /// refusal arriving while a leak is latched records a hold *beside* the
        /// leak, and when the hold lapses the leak is still there and still
        /// refuses - it used to overwrite the single column and then clear.
        #[tokio::test]
        async fn safety_003_a_clock_unsynced_refusal_cannot_displace_a_leak() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            api.sample_bool(api.clock.now(), "leak-0", "tray", "leak_state", true)
                .await;
            api.irrigate("monstera-01").await;

            let mut result = water_result(&command_id, CommandStatus::Rejected, None);
            result.reason = Some(RejectReason::ClockUnsynced);
            api.commander.apply_result(&result).await.unwrap();
            let names = |at: i64| {
                let db = api.db.clone();
                async move {
                    let mut names: Vec<String> =
                        rhizo_storage::repo::lockout::active(&db, "monstera-01", at)
                            .await
                            .unwrap()
                            .into_iter()
                            .map(|record| record.reason)
                            .collect();
                    names.sort();
                    names
                }
            };
            assert_eq!(
                names(api.clock.now().timestamp_millis()).await,
                ["clock_unsynced", "leak"]
            );
            assert_eq!(
                command_repo::lockout(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .map(|row| row.0),
                Some("leak".to_owned()),
                "the hold does not take the summary from a latch"
            );

            // Past the hold, every input healthy.
            api.clock.advance(chrono::Duration::hours(2));
            api.sample_bool(api.clock.now(), "leak-0", "tray", "leak_state", false)
                .await;
            api.sample(api.clock.now(), 40.0).await;
            api.sample_from(
                api.clock.now(),
                "tank-0",
                "reservoir",
                "tank_level",
                "percent",
                70.0,
            )
            .await;
            api.irrigate("monstera-01").await;
            assert_eq!(names(api.clock.now().timestamp_millis()).await, ["leak"]);

            let before = api.transport.commands().len();
            let (status, body) = api
                .json(
                    "POST",
                    "/api/v1/plants/monstera-01/water",
                    serde_json::json!({ "ml": 30.0, "mode": "manual" }),
                )
                .await;
            assert_eq!(status, axum::http::StatusCode::CONFLICT, "{body}");
            assert_eq!(body["error"]["details"]["reason"], "leak");
            assert_eq!(api.transport.commands().len(), before, "nothing published");
        }

        /// `interrupted` creates no event but credits the **full** requested
        /// volume: over-counting reduces the next dose, under-counting could
        /// permit an extra one (F-060-26).
        #[tokio::test]
        async fn interrupted_credits_the_full_request_without_an_event() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            let settled = api
                .commander
                .apply_result(&water_result(&command_id, CommandStatus::Interrupted, None))
                .await
                .unwrap();
            assert!(matches!(
                settled,
                Settled::Applied {
                    created_watering_event: false,
                    credited_ml,
                    ..
                } if (credited_ml - 40.0).abs() < f32::EPSILON
            ));
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 0, "no water is known to have reached the plant");
        }

        /// A duplicate result creates no second event, whatever it says.
        #[tokio::test]
        async fn a_duplicate_result_changes_nothing() {
            let api = TestApi::start().await;
            let command_id = issue(&api).await;
            api.commander
                .apply_result(&water_result(
                    &command_id,
                    CommandStatus::Completed,
                    Some(40.0),
                ))
                .await
                .unwrap();
            for status in [
                CommandStatus::Completed,
                CommandStatus::Failed,
                CommandStatus::Rejected,
            ] {
                assert_eq!(
                    api.commander
                        .apply_result(&water_result(&command_id, status, Some(40.0)))
                        .await
                        .unwrap(),
                    Settled::AlreadyTerminal
                );
            }
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 1);
        }

        /// A result for a command this Hub never issued is logged and ignored.
        /// The Hub does not invent a command row to match it.
        #[tokio::test]
        async fn an_unknown_command_id_is_ignored() {
            let api = TestApi::start().await;
            api.waterable("monstera-01").await;
            let stranger = uuid::Uuid::now_v7().to_string();
            assert_eq!(
                api.commander
                    .apply_result(&water_result(
                        &stranger,
                        CommandStatus::Completed,
                        Some(40.0)
                    ))
                    .await
                    .unwrap(),
                Settled::UnknownCommand
            );
            let commands: i64 = sqlx::query_scalar("SELECT count(*) FROM commands")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(commands, 0, "the Hub does not invent a command row");
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                .fetch_one(api.db.pool())
                .await
                .unwrap();
            assert_eq!(events, 0);
        }

        /// **M6-010's carried-forward requirement.** A result is not treated as
        /// delivered until the Hub has committed it: the ingress uses manual
        /// acknowledgement and the pipeline acknowledges only after `process`
        /// returns, so the Node's retry stops on the Hub's durable commit
        /// rather than on the broker's receipt.
        #[test]
        fn the_acknowledgement_follows_the_commit() {
            let ingress = include_str!("../mqtt/ingress.rs");
            assert!(
                ingress.contains("set_manual_acks(true)"),
                "automatic acknowledgement would PUBACK before the transaction commits"
            );
            let pipeline = include_str!("../pipeline/mod.rs");
            let ack_after_ok = pipeline.contains("Ok(()) => acknowledge(&client, &item)");
            assert!(
                ack_after_ok,
                "the acknowledgement must be sent on the success arm of `process`"
            );
            assert!(
                !pipeline.contains("acknowledge(&client, &item);\n                let outcome"),
                "and never before it"
            );
        }
    }

    // ------------------------------------------------------- boot reconciliation

    mod startup {
        use super::*;

        mod reconcile {
            use super::*;

            /// SAFETY-010. A restart expires what has timed out, awaits what has
            /// not, and **re-publishes nothing**.
            #[tokio::test]
            async fn safety_010_restart_mid_command_no_replay() {
                let api = TestApi::start().await;
                let command_id = issue(&api).await;
                api.transport.clear();

                // "Restarting" is running the recovery procedure against the
                // same durable rows. The command is still inside its TTL.
                let recovery = api.commander.reconcile().await.unwrap();
                assert_eq!(recovery.awaiting, 1);
                assert_eq!(recovery.expired, 0);
                assert_eq!(recovery.republished, 0);
                assert!(
                    api.transport.commands().is_empty(),
                    "a restart must publish nothing at all"
                );

                // The Node's result then arrives once, and produces one event.
                api.commander
                    .apply_result(&water_result(
                        &command_id,
                        CommandStatus::Completed,
                        Some(40.0),
                    ))
                    .await
                    .unwrap();
                let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                    .fetch_one(api.db.pool())
                    .await
                    .unwrap();
                assert_eq!(events, 1);
                let commands: i64 = sqlx::query_scalar("SELECT count(*) FROM commands")
                    .fetch_one(api.db.pool())
                    .await
                    .unwrap();
                assert_eq!(commands, 1, "no second command exists");
            }

            /// An expired in-flight command becomes `expired` and the plant
            /// moves to `Recheck`.
            #[tokio::test]
            async fn an_expired_command_is_expired_and_the_plant_rechecks() {
                let api = TestApi::start().await;
                let command_id = issue(&api).await;
                api.clock.advance(chrono::Duration::seconds(121));
                let recovery = api.commander.reconcile().await.unwrap();
                assert_eq!(recovery.expired, 1);
                let row = command_repo::get(&api.db, &command_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(row.status, "expired");
                assert_eq!(row.reason.as_deref(), Some("expired_before_result"));
                let state = command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(state.state, "recheck");
                assert!(
                    api.transport.commands().len() <= 1,
                    "and nothing new is sent"
                );
            }

            /// Nobody knows what became of a dose without a result. That blocks
            /// the plant, also after another restart, in every mode.
            #[tokio::test]
            async fn safety_010_an_unanswered_dose_blocks_until_it_is_explained() {
                let api = TestApi::start().await;
                let command_id = issue(&api).await;
                // Not before the Node could have finished and reported.
                api.clock.advance(chrono::Duration::seconds(121));
                assert_eq!(
                    api.commander
                        .expire_unanswered(api.commander.now())
                        .await
                        .unwrap(),
                    0
                );
                api.clock.advance(chrono::Duration::seconds(120));
                assert_eq!(
                    api.commander
                        .expire_unanswered(api.commander.now())
                        .await
                        .unwrap(),
                    1
                );
                api.transport.clear();
                for _ in 0..2 {
                    api.commander.reconcile().await.unwrap();
                    let active =
                        rhizo_storage::repo::lockout::active(&api.db, "monstera-01", i64::MAX)
                            .await
                            .unwrap();
                    assert_eq!(active.len(), 1);
                    assert_eq!(active[0].reason, "unconfirmed_dose");
                    let (code, body) = api
                        .json(
                            "POST",
                            "/api/v1/plants/monstera-01/water",
                            serde_json::json!({ "ml": 40.0, "mode": "manual" }),
                        )
                        .await;
                    assert_eq!(code, axum::http::StatusCode::CONFLICT);
                    assert_eq!(body["error"]["details"]["reason"], "unconfirmed_dose");
                }
                assert!(api.transport.commands().is_empty(), "nothing is sent again");
                // Its water counts as given.
                sqlx::query("UPDATE commands SET mode='automatic'")
                    .execute(api.db.pool())
                    .await
                    .unwrap();
                assert_eq!(
                    command_repo::delivered_in_window(&api.db, "monstera-01", 0)
                        .await
                        .unwrap(),
                    40.0
                );

                // The Node returns with the result it kept. Delivered twice, it
                // counts once, and the block ends by itself.
                let result = water_result(&command_id, CommandStatus::Completed, Some(35.0));
                assert!(matches!(
                    api.commander.apply_result(&result).await.unwrap(),
                    Settled::Applied { .. }
                ));
                assert_eq!(
                    api.commander.apply_result(&result).await.unwrap(),
                    Settled::AlreadyTerminal
                );
                assert_eq!(
                    command_repo::delivered_in_window(&api.db, "monstera-01", 0)
                        .await
                        .unwrap(),
                    35.0
                );
                assert!(
                    rhizo_storage::repo::lockout::active(&api.db, "monstera-01", 0)
                        .await
                        .unwrap()
                        .is_empty()
                );
                let state = command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(state.state, "wait_for_absorption");
            }

            /// A person confirms, a new dose goes out, and only then does the old
            /// result arrive: it is recorded and does not touch the new dose.
            #[tokio::test]
            async fn a_late_result_does_not_disturb_a_newer_dose() {
                let api = TestApi::start().await;
                let old = issue(&api).await;
                api.clock.advance(chrono::Duration::seconds(200));
                api.commander.reconcile().await.unwrap();
                let now = api.commander.now().timestamp_millis();
                rhizo_storage::repo::lockout::clear_latch(
                    &api.db,
                    "monstera-01",
                    "unconfirmed_dose",
                    "operator",
                    None,
                    now,
                )
                .await
                .unwrap();
                let (code, body) = api
                    .json(
                        "POST",
                        "/api/v1/plants/monstera-01/water",
                        serde_json::json!({ "ml": 40.0, "mode": "manual" }),
                    )
                    .await;
                assert_eq!(code, axum::http::StatusCode::ACCEPTED, "{body}");
                let new = body["command_id"].as_str().unwrap().to_owned();
                api.commander
                    .apply_result(&water_result(&old, CommandStatus::Completed, Some(40.0)))
                    .await
                    .unwrap();
                let state = command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(state.active_command_id.as_deref(), Some(new.as_str()));
                let row = command_repo::get(&api.db, &old).await.unwrap().unwrap();
                assert_eq!(row.status, "completed");
            }

            /// Terminal is terminal: a second, different result settles nothing.
            #[tokio::test]
            async fn safety_010_a_settled_command_stays_settled() {
                let api = TestApi::start().await;
                let command_id = issue(&api).await;
                for (status, expected) in [
                    (CommandStatus::Rejected, "rejected"),
                    (CommandStatus::Completed, "rejected"),
                ] {
                    let result = water_result(&command_id, status, Some(40.0));
                    api.commander.apply_result(&result).await.unwrap();
                    let row = command_repo::get(&api.db, &command_id)
                        .await
                        .unwrap()
                        .unwrap();
                    assert_eq!(row.status, expected);
                }
                let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
                    .fetch_one(api.db.pool())
                    .await
                    .unwrap();
                assert_eq!(events, 0);
            }

            /// SCEN-052: a restart during `WaitForAbsorption` resumes with the
            /// original `wait_until`, never a fresh default.
            #[tokio::test]
            async fn a_restart_during_absorption_preserves_the_original_deadline() {
                let api = TestApi::start().await;
                let command_id = issue(&api).await;
                api.commander
                    .apply_result(&water_result(
                        &command_id,
                        CommandStatus::Completed,
                        Some(40.0),
                    ))
                    .await
                    .unwrap();
                let before = command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(before.state, "wait_for_absorption");

                api.commander.reconcile().await.unwrap();
                let after = command_repo::irrigation_state(&api.db, "monstera-01")
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(after.wait_until, before.wait_until);
                assert_eq!(after.doses_this_cycle, before.doses_this_cycle);
                assert_eq!(after.state, "wait_for_absorption");
            }
        }
    }
}
