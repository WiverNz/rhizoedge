//! Transaction-only ingestion writes.
#![allow(missing_docs)]

use rhizo_mqtt_contract::Envelope;
use rhizo_mqtt_contract::payload::{
    ActuatorState, EventDetail, EventKind, EventTier, MeasurementSample, MeasurementValue,
    NodeEventBatch, NodeStatus, NodeStatusValue,
};
use sqlx::{Sqlite, Transaction};

use crate::{HubDb, StorageError};

/// Durable message deduplication result.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Dedup {
    New,
    Duplicate,
}

fn json_name<T: serde::Serialize>(value: &T) -> Result<String, StorageError> {
    let v = serde_json::to_value(value).map_err(|e| StorageError::Serialization(e.to_string()))?;
    Ok(v.as_str().map_or_else(|| v.to_string(), ToOwned::to_owned))
}

/// Inserts the marker that must share the effects transaction.
pub async fn mark_processed(
    tx: &mut Transaction<'_, Sqlite>,
    message_id: &str,
    node_id: &str,
    kind: &str,
    received_at: i64,
) -> Result<Dedup, StorageError> {
    let n = sqlx::query!(
        "INSERT INTO processed_messages(message_id,node_id,kind,received_at) VALUES(?,?,?,?) ON CONFLICT(message_id) DO NOTHING",
        message_id,
        node_id,
        kind,
        received_at
    )
    .execute(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?
    .rows_affected();
    Ok(if n == 0 { Dedup::Duplicate } else { Dedup::New })
}

async fn touch_node(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    boot: Option<String>,
    seq: Option<u64>,
    received: i64,
) -> Result<(), StorageError> {
    let previous = sqlx::query(
        "SELECT boot_id,last_sequence,last_seen_at,telemetry_interval_seconds FROM nodes WHERE node_id=?",
    ).bind(node)
    .fetch_optional(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    use sqlx::Row as _;
    if let Some(row) = previous.as_ref() {
        let old_boot: Option<String> = row.get("boot_id");
        let old_sequence: Option<i64> = row.get("last_sequence");
        if boot != old_boot {
            let event_id = format!("boot:{node}:{}", boot.as_deref().unwrap_or("unknown"));
            sqlx::query!(
                "INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at,received_at) VALUES(?,?,'boot','info',?,?) ON CONFLICT(event_id) DO NOTHING",
                event_id,
                node,
                received,
                received
            )
            .execute(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
            if old_boot.is_some()
                && row
                    .get::<Option<i64>, _>("last_seen_at")
                    .is_some_and(|last| {
                        received.saturating_sub(last)
                            < row
                                .get::<i64, _>("telemetry_interval_seconds")
                                .saturating_mul(2_000)
                    })
            {
                let conflict_id = format!("boot-thrash:{node}:{received}");
                sqlx::query("INSERT OR IGNORE INTO node_events(event_id,node_id,kind,severity,occurred_at,received_at,origin) VALUES(?,?,'boot_id_thrash','warning',?,?,'hub')")
                .bind(conflict_id).bind(node).bind(received).bind(received)
                .execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
            }
        } else if let (Some(old), Some(new)) = (old_sequence, seq)
            && (new as i64) < old
        {
            let event_id = format!(
                "sequence-regression:{node}:{}:{new}",
                boot.as_deref().unwrap_or("unknown")
            );
            sqlx::query!(
                "INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at,received_at) VALUES(?,?,'sequence_regression','warning',?,?) ON CONFLICT(event_id) DO NOTHING",
                event_id,
                node,
                received,
                received
            )
            .execute(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        }
    }
    let is_new = previous.is_none();
    let sequence = seq.map(|v| v as i64);
    sqlx::query!(
        "INSERT INTO nodes(node_id,boot_id,last_sequence,last_seen_at,created_at) VALUES(?,?,?,?,?) ON CONFLICT(node_id) DO UPDATE SET boot_id=excluded.boot_id,last_sequence=excluded.last_sequence,last_seen_at=excluded.last_seen_at",
        node,
        boot,
        sequence,
        received,
        received
    )
    .execute(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    if is_new {
        insert_hub_event(tx, node, "node_registered", "info", None, received).await?;
    }
    Ok(())
}

/// Persists a live telemetry envelope atomically with its marker and outbox row.
pub async fn persist_telemetry(
    db: &HubDb,
    envelope: &Envelope<rhizo_mqtt_contract::payload::TelemetryBatch>,
    received_at: i64,
) -> Result<(Dedup, usize), StorageError> {
    let mut tx = db.begin().await?;
    let node = envelope.node_id.to_string();
    let message = envelope.message_id.to_string();
    if mark_processed(&mut tx, &message, &node, "telemetry.batch", received_at).await?
        == Dedup::Duplicate
    {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok((Dedup::Duplicate, 0));
    }
    let batch_id = envelope.data.batch_id.to_string();
    if sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM measurements WHERE node_id=? AND batch_id=?) AS "present!: i64""#,
        node,
        batch_id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?
        != 0
    {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok((Dedup::Duplicate, 0));
    }
    touch_node(
        &mut tx,
        &node,
        envelope.boot_id.as_ref().map(ToString::to_string),
        envelope.sequence,
        received_at,
    )
    .await?;
    let (taken_at, basis) = acquisition_time(envelope, received_at);
    let mut accepted = 0;
    for (sample_index, sample) in envelope.data.samples.iter().enumerate() {
        let valid = sample.validate().is_valid();
        insert_sample(
            &mut tx,
            &node,
            &batch_id,
            sample,
            valid,
            (taken_at, basis),
            envelope.node_time_ms.map(|v| v.0),
            envelope.boot_id.as_ref().map(ToString::to_string),
            envelope.sequence,
            "live",
            Some(&message),
            Some(sample_index as i64),
        )
        .await?;
        let mut cloud_payload =
            serde_json::to_value(sample).map_err(|e| StorageError::Serialization(e.to_string()))?;
        if let Some(object) = cloud_payload.as_object_mut() {
            object.insert("node_id".into(), serde_json::Value::String(node.clone()));
            object.insert(
                "batch_id".into(),
                serde_json::Value::String(batch_id.clone()),
            );
            object.insert("origin".into(), serde_json::Value::String("live".into()));
        }
        crate::repo::outbox::emit(
            &mut tx,
            crate::repo::outbox::EventKind::MEASUREMENT_SAMPLE,
            &cloud_payload,
            received_at,
        )
        .await?;
        if valid {
            accepted += 1
        } else {
            record_invalid(&mut tx, &node, &message, sample, received_at).await?;
        }
    }
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok((Dedup::New, accepted))
}

/// When a batch's readings were taken, on the Hub's timeline, and how that is
/// known. Never later than its arrival: a reading cannot come from the future,
/// and a Node clock ahead of the Hub must not place it there.
#[must_use]
pub fn acquisition_time(
    envelope: &Envelope<rhizo_mqtt_contract::payload::TelemetryBatch>,
    received_at: i64,
) -> (i64, &'static str) {
    let Some(age) = envelope.data.age_ms.and_then(|a| i64::try_from(a).ok()) else {
        return (received_at, "arrival");
    };
    match envelope.node_time_ms {
        Some(sent) if envelope.clock_synced == Some(true) => {
            (sent.0.min(received_at).saturating_sub(age), "node_clock")
        }
        _ => (received_at.saturating_sub(age), "arrival_offset"),
    }
}

#[allow(
    clippy::too_many_arguments,
    reason = "one explicit value per narrow measurement column keeps the SQL reviewable"
)]
async fn insert_sample(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    batch: &str,
    s: &MeasurementSample,
    valid: bool,
    (received, basis): (i64, &str),
    node_time: Option<i64>,
    boot: Option<String>,
    sequence: Option<u64>,
    origin: &str,
    source_message_id: Option<&str>,
    sample_index: Option<i64>,
) -> Result<(), StorageError> {
    let (num, bval) = if valid {
        match s.value {
            Some(MeasurementValue::Scalar(v)) => (Some(v), None),
            Some(MeasurementValue::Boolean(v)) => (None, Some(i64::from(v))),
            None => (None, None),
        }
    } else {
        (None, None)
    };
    let sensor_id = s.sensor_id.as_ref().map(|v| v.as_str());
    let point = s.point.as_str();
    let kind = json_name(&s.kind)?;
    let unit = json_name(&s.unit)?;
    let quality = json_name(&s.quality)?;
    let calibration_ref = s.calibration_ref.as_ref().map(|v| v.as_str());
    let sequence = sequence.map(|v| v as i64);
    sqlx::query(
        "INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,value_bool,unit,quality,calibration_ref,received_at,node_time_ms,boot_id,sequence,batch_id,origin,source_message_id,sample_index,time_basis) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)",
    )
    .bind(node)
    .bind(sensor_id)
    .bind(point)
    .bind(kind)
    .bind(num)
    .bind(bval)
    .bind(unit)
    .bind(quality)
    .bind(calibration_ref)
    .bind(received)
    .bind(node_time)
    .bind(boot)
    .bind(sequence)
    .bind(batch)
    .bind(origin)
    .bind(source_message_id)
    .bind(sample_index)
    .bind(basis)
    .execute(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(())
}
async fn record_invalid(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    message: &str,
    s: &MeasurementSample,
    at: i64,
) -> Result<(), StorageError> {
    let id = format!(
        "invalid:{message}:{}:{}",
        s.point.as_str(),
        json_name(&s.kind)?
    );
    let detail =
        serde_json::to_string(s).map_err(|e| StorageError::Serialization(e.to_string()))?;
    sqlx::query!(
        "INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at) VALUES(?,?,'sensor_invalid','warning',?,?,?)",
        id,
        node,
        detail,
        at,
        at
    )
    .execute(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(())
}
/// Persists current actuator state separately from measurements.
pub async fn persist_actuator(
    db: &HubDb,
    e: &Envelope<ActuatorState>,
    at: i64,
) -> Result<Dedup, StorageError> {
    let mut tx = db.begin().await?;
    let id = e.message_id.to_string();
    let dev = e.node_id.to_string();
    if mark_processed(&mut tx, &id, &dev, "actuator.state", at).await? == Dedup::Duplicate {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(Dedup::Duplicate);
    }
    if sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM actuator_states WHERE message_id=?) AS "present!: i64""#,
        id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?
        != 0
    {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(Dedup::Duplicate);
    }
    touch_node(
        &mut tx,
        &dev,
        e.boot_id.as_ref().map(ToString::to_string),
        e.sequence,
        at,
    )
    .await?;
    let actuator_id = e.data.actuator_id.as_str();
    let kind = json_name(&e.data.kind)?;
    let state_json =
        serde_json::to_string(&e.data).map_err(|x| StorageError::Serialization(x.to_string()))?;
    let node_time_ms = e.node_time_ms.map(|v| v.0);
    let boot_id = e.boot_id.as_ref().map(ToString::to_string);
    let sequence = e.sequence.map(|v| v as i64);
    sqlx::query!(
        "INSERT INTO actuator_states(message_id,node_id,actuator_id,kind,state_json,received_at,node_time_ms,boot_id,sequence) VALUES(?,?,?,?,?,?,?,?,?)",
        id,
        dev,
        actuator_id,
        kind,
        state_json,
        at,
        node_time_ms,
        boot_id,
        sequence
    )
    .execute(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(Dedup::New)
}

/// Persists a Node command result as transport history without applying M6 semantics.
pub async fn persist_command_result(
    db: &HubDb,
    e: &Envelope<rhizo_mqtt_contract::payload::CommandResult>,
    at: i64,
) -> Result<Dedup, StorageError> {
    let mut tx = db.begin().await?;
    let id = e.message_id.to_string();
    let dev = e.node_id.to_string();
    if mark_processed(&mut tx, &id, &dev, "command.result", at).await? == Dedup::Duplicate {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(Dedup::Duplicate);
    }
    let command_id = e.data.command_id.to_string();
    if sqlx::query_scalar!(
        r#"SELECT EXISTS(SELECT 1 FROM command_results WHERE command_id=?) AS "present!: i64""#,
        command_id
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?
        != 0
    {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(Dedup::Duplicate);
    }
    touch_node(
        &mut tx,
        &dev,
        e.boot_id.as_ref().map(ToString::to_string),
        e.sequence,
        at,
    )
    .await?;
    let result_json =
        serde_json::to_string(&e.data).map_err(|x| StorageError::Serialization(x.to_string()))?;
    let node_time_ms = e.node_time_ms.map(|v| v.0);
    let boot_id = e.boot_id.as_ref().map(ToString::to_string);
    let sequence = e.sequence.map(|v| v as i64);
    sqlx::query!(
        "INSERT INTO command_results(message_id,command_id,node_id,result_json,received_at,node_time_ms,boot_id,sequence) VALUES(?,?,?,?,?,?,?,?)",
        id,
        command_id,
        dev,
        result_json,
        at,
        node_time_ms,
        boot_id,
        sequence
    )
    .execute(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(Dedup::New)
}

/// When a replayed offline dose is taken to have happened (M11-018).
///
/// The pause before the next automatic dose and the rolling 24-hour total both
/// count from this time, so it may come out late and never early:
///
/// - without a Node time, the Hub's arrival time;
/// - never later than arrival, so a Node clock ahead cannot hold watering back
///   beyond what really happened, nor date a dose in the future;
/// - when the batch's own send time shows the Node clock **behind** the Hub's,
///   the dose moves later by that much. A Node stamps wall time only within
///   `TIME_SYNC_MAX_AGE_SECONDS` of a `hub.time`, so its error grows, if at all,
///   between the dose and the send, and the correction is at least the error
///   at the dose. The extra is the transit time, which only makes it later.
#[must_use]
pub fn offline_dose_time(
    batch: &Envelope<NodeEventBatch>,
    event: &rhizo_mqtt_contract::payload::BufferedEvent,
    received_at: i64,
) -> i64 {
    let Some(stamped) = event.node_time_ms.map(|v| v.0) else {
        return received_at;
    };
    let behind = match (batch.clock_synced, batch.node_time_ms) {
        (Some(true), Some(sent)) => received_at.saturating_sub(sent.0).max(0),
        _ => 0,
    };
    stamped.saturating_add(behind).min(received_at)
}

/// Replay commit result used to publish an acknowledgement only after commit.
pub struct ReplayCommit {
    pub dedup: Dedup,
    /// The highest contiguous committed `node_seq`, or `None` when no
    /// contiguous prefix is committed at all.
    ///
    /// `node_seq` is zero-based, so `Some(0)` and "nothing" are different
    /// facts and cannot share a representation. Protocol section 5.13 makes
    /// `through_node_seq` a prefix, and a Node that receives one discards
    /// everything at or below it; acknowledging 0 to mean "nothing" would tell
    /// the Node to discard the single event the Hub does not hold. `None`
    /// means the Hub publishes no acknowledgement and the Node replays again.
    pub through_node_seq: Option<u64>,
    /// Whether the sender marked this as the final batch of its replay attempt.
    ///
    /// This is sender framing, not proof of a contiguous committed prefix and
    /// not a reconciliation decision. In particular, `true` together with
    /// `through_node_seq: None` remains unacknowledgeable and must not release
    /// a plant from uncertainty.
    pub sender_reports_complete: bool,
}

/// Persists replay events idempotently by stable event id.
pub async fn persist_replay(
    db: &HubDb,
    e: &Envelope<NodeEventBatch>,
    at: i64,
) -> Result<ReplayCommit, StorageError> {
    let mut tx = db.begin().await?;
    let msg = e.message_id.to_string();
    let dev = e.node_id.to_string();
    let boot = e
        .boot_id
        .as_ref()
        .map(ToString::to_string)
        .unwrap_or_default();
    if mark_processed(&mut tx, &msg, &dev, "node.events", at).await? == Dedup::Duplicate {
        // The event rows are the durable proof; replay_progress is a
        // reconstructable projection. A restored database may contain the
        // former without the latter, so rebuild the prefix even on a QoS
        // duplicate instead of returning a permanently missing projection.
        let through = replay_through_in_tx(&mut tx, &dev, &boot, &e.data, at).await?;
        update_replay_progress(&mut tx, &dev, &boot, through, e.data.complete, at).await?;
        tx.commit().await.map_err(StorageError::from_sqlx)?;
        return Ok(ReplayCommit {
            dedup: Dedup::Duplicate,
            through_node_seq: through,
            sender_reports_complete: e.data.complete,
        });
    }
    if !e.data.events.is_empty() {
        let mut all_events_exist = true;
        for event in &e.data.events {
            let event_id = event.event_id.to_string();
            let exists = sqlx::query_scalar!(
                r#"SELECT EXISTS(SELECT 1 FROM node_events WHERE event_id=?) AS "present!: i64""#,
                event_id
            )
            .fetch_one(&mut *tx)
            .await
            .map_err(StorageError::from_sqlx)?;
            if exists == 0 {
                all_events_exist = false;
                break;
            }
        }
        if all_events_exist {
            // A reconnect uses a new transport message id but stable event ids.
            // Recompute the projection so a database with intact event rows
            // and missing replay_progress can recover without guessing.
            let through = replay_through_in_tx(&mut tx, &dev, &boot, &e.data, at).await?;
            update_replay_progress(&mut tx, &dev, &boot, through, e.data.complete, at).await?;
            tx.commit().await.map_err(StorageError::from_sqlx)?;
            return Ok(ReplayCommit {
                dedup: Dedup::Duplicate,
                through_node_seq: through,
                sender_reports_complete: e.data.complete,
            });
        }
    }
    for event in &e.data.events {
        let eid = event.event_id.to_string();
        let kind = json_name(&event.kind)?;
        let detail = serde_json::to_string(&event.detail)
            .map_err(|x| StorageError::Serialization(x.to_string()))?;
        let severity = if event.tier == EventTier::Audit {
            "warning"
        } else {
            "info"
        };
        let occurred_at = event.node_time_ms.map_or(at, |v| v.0);
        let node_seq = event.node_seq as i64;
        // Whether this replayed event is *new* history is the same question as
        // whether it owes the cloud an event. A reconnect resends the same
        // `event_id`s, and the Hub deduplicates on them; emitting for a row
        // that was already there would put the same fact in the outbox twice
        // under two different `event_id`s, which is precisely the duplication
        // ADR-005's idempotency key exists to prevent.
        let is_new_history = sqlx::query!(
            "INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,boot_id,node_seq,origin) VALUES(?,?,?,?,?,?,?,?,?,'offline_replay') ON CONFLICT(event_id) DO NOTHING",
            eid,
            dev,
            kind,
            severity,
            detail,
            occurred_at,
            at,
            boot,
            node_seq
        )
        .execute(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?
        .rows_affected()
            == 1;
        let mut autonomous: Option<(Option<String>, f64, i64)> = None;
        if let EventDetail::Gap {
            from_seq,
            to_seq,
            lost_count,
            lost_tier,
        } = event.detail
        {
            let (from_seq, to_seq, lost_count) =
                (from_seq as i64, to_seq as i64, lost_count as i64);
            let tier = json_name(&lost_tier)?;
            sqlx::query!(
                "INSERT INTO history_gaps(gap_id,node_id,boot_id,from_seq,to_seq,lost_count,tier,reported_at) VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(gap_id) DO NOTHING",
                eid,
                dev,
                boot,
                from_seq,
                to_seq,
                lost_count,
                tier,
                at
            )
            .execute(&mut *tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        }
        if let (
            EventKind::WateringOfflineAutonomous,
            EventDetail::Watering {
                plant_id,
                delivered_ml,
                ..
            },
        ) = (&event.kind, &event.detail)
        {
            let happened_at = offline_dose_time(e, event, at);
            let delivered = f64::from(*delivered_ml);
            // The dose names its own subject, and that name is written in the
            // same transaction as the event. Attribution is therefore fixed at
            // the moment the history is committed and can never be re-decided
            // by whatever the actuator bindings happen to say later.
            //
            // The plant is looked up rather than trusted: `watering_events.
            // plant_id` is a foreign key, so a Node naming a plant this Hub
            // has never provisioned would abort the whole replay transaction
            // and wedge reconciliation for ever. An unknown name falls through
            // to `NULL`, which is exactly the pre-field behaviour and is picked
            // up by the binding-based fallback in `control::reconcile`.
            //
            // Soft-deleted plants are *not* excluded. The row satisfies the
            // foreign key, and charging a deleted plant honestly is better than
            // charging a live one that was never watered.
            let named = match plant_id {
                Some(id) => {
                    let id = id.as_str();
                    let known = sqlx::query_scalar!(
                        r#"SELECT EXISTS(SELECT 1 FROM plants WHERE plant_id=?) AS "present!: i64""#,
                        id
                    )
                    .fetch_one(&mut *tx)
                    .await
                    .map_err(StorageError::from_sqlx)?;
                    // An unknown name falls back silently here; the fallback
                    // path in `control::reconcile` is what reports it, because
                    // that is where the alternative attribution is chosen.
                    (known == 1).then(|| id.to_owned())
                }
                None => None,
            };
            sqlx::query!(
                "INSERT INTO watering_events(watering_event_id,node_id,plant_id,mode,origin,started_at,completed_at,delivered_ml,status) VALUES(?,?,?,'automatic','offline_autonomous',?,?,?,'completed') ON CONFLICT(watering_event_id) DO NOTHING",
                eid,
                dev,
                named,
                happened_at,
                happened_at,
                delivered
            )
            .execute(&mut *tx)
            .await
            .map_err(StorageError::from_sqlx)?;
            autonomous = Some((named, delivered, happened_at));
        }
        if is_new_history {
            emit_replayed_event(
                &mut tx, &dev, &boot, event, &eid, &kind, severity, autonomous, at,
            )
            .await?;
        }
    }
    let through = replay_through_in_tx(&mut tx, &dev, &boot, &e.data, at).await?;
    update_replay_progress(&mut tx, &dev, &boot, through, e.data.complete, at).await?;
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(ReplayCommit {
        dedup: Dedup::New,
        through_node_seq: through,
        sender_reports_complete: e.data.complete,
    })
}

/// Forwards one newly committed replayed Node event to the cloud outbox.
///
/// Replayed offline history is exactly what ADR-005's idempotency key was
/// designed to make safe to forward, and until this existed none of it left the
/// Hub: an isolated Node's gap markers and autonomous doses were durable
/// locally and invisible in cloud history.
///
/// The mapping is deliberately narrow. `history.gap`, `watering.offline_autonomous`
/// and `policy.activated` have canonical catalogue kinds of their own; every
/// other Node event - including a Node-side `lockout.set` - becomes
/// `node.event`. A Node lockout is not the plant lockout ADR-005's
/// `lockout.set` describes, and giving it that kind would put a Node-shaped
/// payload where the cloud expects a plant-shaped one.
#[allow(clippy::too_many_arguments)]
async fn emit_replayed_event(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    boot: &str,
    event: &rhizo_mqtt_contract::payload::BufferedEvent,
    event_id: &str,
    kind: &str,
    severity: &str,
    autonomous: Option<(Option<String>, f64, i64)>,
    at: i64,
) -> Result<(), StorageError> {
    match (&event.kind, autonomous) {
        // A dose the Hub could not attribute is *not* emitted here. The cloud
        // projects a watering event against a plant, and this dose has no plant
        // yet - `control::reconcile` is where the fallback attribution happens,
        // and that is where its event is emitted, from the transaction that
        // decides the answer.
        (EventKind::WateringOfflineAutonomous, Some((None, _, _))) => Ok(()),
        (EventKind::WateringOfflineAutonomous, Some((Some(plant), delivered, happened_at))) => {
            crate::repo::outbox::emit(tx, crate::repo::outbox::EventKind::WATERING_OFFLINE_AUTONOMOUS, &serde_json::json!({"watering_event_id":event_id,"node_id":node,"plant_id":plant,"mode":"automatic","origin":"offline_autonomous","delivered_ml":delivered,"status":"completed","occurred_at":happened_at,"boot_id":boot}), at)
                .await
                .map(|_| ())
        }
        (EventKind::HistoryGap, _) => {
            crate::repo::outbox::emit(tx, crate::repo::outbox::EventKind::HISTORY_GAP, &serde_json::json!({"node_id":node,"boot_id":boot,"event_id":event_id,"severity":severity,"detail":event.detail}), at)
                .await
                .map(|_| ())
        }
        (EventKind::PolicyActivated, _) => {
            crate::repo::outbox::emit(tx, crate::repo::outbox::EventKind::NODE_POLICY_APPLIED, &serde_json::json!({"node_id":node,"boot_id":boot,"event_id":event_id,"severity":severity,"detail":event.detail}), at)
                .await
                .map(|_| ())
        }
        _ => {
            crate::repo::outbox::emit(tx, crate::repo::outbox::EventKind::NODE_EVENT, &serde_json::json!({"node_id":node,"boot_id":boot,"event_id":event_id,"kind":kind,"severity":severity,"origin":"offline_replay","detail":event.detail}), at)
                .await
                .map(|_| ())
        }
    }
}

async fn update_replay_progress(
    tx: &mut Transaction<'_, Sqlite>,
    dev: &str,
    boot: &str,
    through: Option<u64>,
    complete: bool,
    at: i64,
) -> Result<(), StorageError> {
    // SQLite's `max(a,b)` returns NULL if either argument is NULL, so the
    // no-progress case has to be spelled out rather than folded into it.
    let progress = through.map(|value| value as i64);
    let complete = i64::from(complete);
    sqlx::query!(
        "INSERT INTO replay_progress(node_id,boot_id,through_node_seq,complete,updated_at) VALUES(?,?,?,?,?) ON CONFLICT(node_id,boot_id) DO UPDATE SET through_node_seq=CASE WHEN excluded.through_node_seq IS NULL THEN through_node_seq WHEN through_node_seq IS NULL THEN excluded.through_node_seq ELSE max(through_node_seq,excluded.through_node_seq) END,complete=max(complete,excluded.complete),updated_at=excluded.updated_at",
        dev,
        boot,
        progress,
        complete,
        at
    )
    .execute(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(())
}
/// What a replay batch lets the Hub acknowledge, after its events are written
/// in this transaction.
///
/// A batch with a [`ReplayPrefix`] says where it starts in the Node's buffer,
/// so the prefix is counted from there: from the Node's acknowledged floor for
/// the first batch, and from the Hub's own progress after that. A batch that
/// starts above what the Hub can vouch for adds nothing, as before. A batch
/// without a prefix, from older firmware, keeps the rule of counting from 0.
async fn replay_through_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    dev: &str,
    boot: &str,
    batch: &rhizo_mqtt_contract::payload::NodeEventBatch,
    at: i64,
) -> Result<Option<u64>, StorageError> {
    let Some(prefix) = batch.prefix.filter(|p| p.consistent_with(&batch.events)) else {
        return contiguous_in_tx(tx, dev, boot).await;
    };
    let progress = progress_in_tx(tx, dev, boot).await?;
    let base = progress.max(prefix.acked_through_node_seq);
    let joins = match prefix.after_node_seq {
        None => true,
        Some(after) => base.is_some_and(|base| base >= after),
    };
    if let Some(floor) = prefix.acked_through_node_seq {
        note_unseen_floor(tx, dev, floor, at).await?;
    }
    // A batch that does not join adds nothing, and the hold stays (SAFETY-016).
    let last = batch.events.iter().map(|e| e.node_seq).max();
    Ok(if joins { base.max(last) } else { progress })
}

/// Records, once, that a Node deleted history this Hub never acknowledged:
/// a Hub whose database this one does not have acknowledged it.
async fn note_unseen_floor(
    tx: &mut Transaction<'_, Sqlite>,
    dev: &str,
    floor: u64,
    at: i64,
) -> Result<(), StorageError> {
    let highest: Option<i64> =
        sqlx::query_scalar("SELECT max(through_node_seq) FROM replay_progress WHERE node_id=?")
            .bind(dev)
            .fetch_one(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
    if highest.is_some_and(|h| h >= floor as i64) {
        return Ok(());
    }
    let detail =
        serde_json::json!({"acked_through_node_seq":floor,"highest_node_seq_held":highest});
    sqlx::query("INSERT OR IGNORE INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,'history_unavailable','warning',?,?,?,'hub')")
        .bind(format!("hub:{dev}:history_unavailable:{floor}"))
        .bind(dev)
        .bind(detail.to_string())
        .bind(at)
        .bind(at)
        .execute(&mut **tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    Ok(())
}

/// The highest `node_seq` such that every sequence at or below it is committed.
///
/// Returns `None` when the committed events form no prefix at all - a
/// suffix-only replay, where the Node's buffer starts above anything the Hub
/// holds. Protocol section 5.13 is explicit that a prefix which skips a hole is
/// a lie about what the Hub holds, so the honest answer there is "nothing",
/// not zero.
async fn contiguous_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    dev: &str,
    boot: &str,
) -> Result<Option<u64>, StorageError> {
    let seqs = sqlx::query_scalar!(
        r#"SELECT node_seq AS "node_seq!: i64" FROM node_events WHERE node_id=? AND boot_id=? AND node_seq IS NOT NULL ORDER BY node_seq"#,
        dev,
        boot
    )
    .fetch_all(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    let mut through = progress_in_tx(tx, dev, boot).await?;
    let mut expected = through.map_or(0, |v| v + 1);
    for s in seqs {
        let s = s as u64;
        if s == expected {
            through = Some(s);
            expected += 1;
        } else if s > expected {
            // A hole. Everything past it stays unacknowledged and the Node
            // replays it, which is the whole point of a cumulative prefix.
            break;
        }
        // s < expected: already covered by an earlier batch, so skip it.
    }
    Ok(through)
}
async fn progress_in_tx(
    tx: &mut Transaction<'_, Sqlite>,
    dev: &str,
    boot: &str,
) -> Result<Option<u64>, StorageError> {
    Ok(sqlx::query_scalar!(
        "SELECT through_node_seq FROM replay_progress WHERE node_id=? AND boot_id=?",
        dev,
        boot
    )
    .fetch_optional(&mut **tx)
    .await
    .map_err(StorageError::from_sqlx)?
    .flatten()
    .map(|v| v as u64))
}
/// Persists status as raw prerequisite state without M4 health behaviour.
///
/// Transport ids are only a short-lived QoS optimisation. The durable effect
/// is ordered by the Node's persisted boot generation and per-boot sequence;
/// an LWT is a single terminal logical status within its boot and is remembered
/// by its fixed id. This leaves one bounded high-water row per Node.
pub async fn persist_status(
    db: &HubDb,
    e: &Envelope<NodeStatus>,
    at: i64,
) -> Result<Dedup, StorageError> {
    Ok(persist_status_with_transitions(db, e, at).await?.dedup)
}

#[derive(Debug, Eq, PartialEq)]
pub struct StatusTransition {
    pub kind: String,
    pub severity: String,
    pub detail: Option<String>,
}

#[derive(Debug, Eq, PartialEq)]
pub struct StatusPersistResult {
    pub dedup: Dedup,
    pub transitions: Vec<StatusTransition>,
}

/// Persists status and returns exactly the Hub transitions committed by this
/// transaction. Callers can therefore report effects without rediscovering
/// unrelated events written concurrently.
pub async fn persist_status_with_transitions(
    db: &HubDb,
    e: &Envelope<NodeStatus>,
    at: i64,
) -> Result<StatusPersistResult, StorageError> {
    let mut tx = db.begin().await?;
    let mut transitions = Vec::new();
    let id = e.message_id.to_string();
    let dev = e.node_id.to_string();
    let sequence = i64::try_from(e.sequence.unwrap_or(0))
        .map_err(|_| StorageError::Constraint("status sequence exceeds SQLite INTEGER".into()))?;
    let is_lwt = sequence == 0
        && e.data.status == NodeStatusValue::Offline
        && e.data.reason.as_deref() == Some("connection_lost");
    let seen = mark_processed(&mut tx, &id, &dev, "node.status", at).await? == Dedup::Duplicate;
    // A Last Will keeps one id for as long as the Node's MQTT client lives, so a
    // second loss in one boot repeats it (protocol §5.6). It is judged below by
    // what the Hub knows of the Node, not by its id.
    if seen && !is_lwt {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(StatusPersistResult {
            dedup: Dedup::Duplicate,
            transitions,
        });
    }
    let generation = i64::try_from(e.data.boot_generation).map_err(|_| {
        StorageError::Constraint("status boot_generation exceeds SQLite INTEGER".into())
    })?;
    if generation == 0 {
        return Err(StorageError::Constraint(
            "status boot_generation must be positive".into(),
        ));
    }
    let previous = sqlx::query!(
        "SELECT status_boot_generation,status_sequence,status_lwt_message_id FROM nodes WHERE node_id=?",
        dev
    )
    .fetch_optional(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?
    .map(|row| {
        (
            row.status_boot_generation,
            row.status_sequence,
            row.status_lwt_message_id,
        )
    });
    let stored_online = sqlx::query_scalar::<_, String>("SELECT status FROM nodes WHERE node_id=?")
        .bind(&dev)
        .fetch_optional(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?
        .is_some_and(|status| status == "online");
    let apply = match previous.as_ref() {
        None | Some((None, _, _)) => true,
        Some((Some(old_generation), old_sequence, old_lwt)) => {
            generation > *old_generation
                || (generation == *old_generation
                    && if is_lwt {
                        // Known already, but the Node came back since: lost again.
                        stored_online || (!seen && old_lwt.as_deref() != Some(id.as_str()))
                    } else {
                        old_sequence.is_none_or(|old| sequence > old)
                    })
        }
    };
    if !apply {
        tx.rollback().await.map_err(StorageError::from_sqlx)?;
        return Ok(StatusPersistResult {
            dedup: Dedup::Duplicate,
            transitions,
        });
    }
    let prior = sqlx::query("SELECT status,boot_id,connectivity_mode,expected_wake_at,power_mode FROM nodes WHERE node_id=?")
            .bind(&dev)
            .fetch_optional(&mut *tx)
            .await
            .map_err(StorageError::from_sqlx)?;
    use sqlx::Row as _;
    let prior_status = prior.as_ref().map(|r| r.get::<String, _>("status"));
    let prior_boot = prior
        .as_ref()
        .and_then(|r| r.try_get::<Option<String>, _>("boot_id").ok().flatten());
    let prior_connectivity = prior
        .as_ref()
        .map(|r| r.get::<String, _>("connectivity_mode"));
    let prior_expected_wake = prior
        .as_ref()
        .and_then(|r| r.get::<Option<i64>, _>("expected_wake_at"));
    if prior.is_none() {
        sqlx::query("INSERT INTO nodes(node_id,created_at) VALUES(?,?)")
            .bind(&dev)
            .bind(at)
            .execute(&mut *tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        record_status_transition(
            &mut transitions,
            insert_hub_event(&mut tx, &dev, "node_registered", "info", None, at).await?,
            "node_registered",
            "info",
            None,
        );
    }
    let prior_sequence = previous.as_ref().and_then(|(old_generation, sequence, _)| {
        (*old_generation == Some(generation))
            .then_some(*sequence)
            .flatten()
    });
    let old_lwt = previous.and_then(|(old_generation, _, lwt)| {
        (old_generation == Some(generation))
            .then_some(lwt)
            .flatten()
    });
    let lwt_id = if is_lwt {
        Some(id.as_str())
    } else if old_lwt.is_some() {
        old_lwt.as_deref()
    } else {
        None
    };
    let status_json =
        serde_json::to_string(&e.data).map_err(|x| StorageError::Serialization(x.to_string()))?;
    let sensors_json = serde_json::to_string(&e.data.capabilities.sensors)
        .map_err(|x| StorageError::Serialization(x.to_string()))?;
    let status = json_name(&e.data.status)?;
    // A Last Will is composed once, at connect, and delivered by the broker at
    // an arbitrary later moment. It is evidence that the session dropped and
    // nothing else, so it may not restate the Node's power configuration --
    // otherwise a will written before a mode change would silently reinstate the
    // old mode long after the Node stopped using it.
    let declared_mode = if is_lwt {
        None
    } else {
        e.data.declared_power_mode()
    };
    let declared_battery = declared_mode == Some(rhizo_mqtt_contract::payload::PowerMode::Battery);
    // One rule, one place: the contract decides what a sleep announcement is.
    let wake_interval = if is_lwt {
        None
    } else {
        e.data.announced_sleep_interval_seconds()
    };
    let announced_sleep = wake_interval.is_some();
    // An explicit always-on declaration retires any battery state the Node
    // used to have. Uncertainty resolves the same way: an unrecognised mode is
    // an explicit declaration and `declared_power_mode` has already resolved it
    // to always-on (SAFETY-012). Only an *absent* `power` block changes nothing,
    // because a pre-ADR-018 payload declares nothing at all.
    let retired_battery_state =
        declared_mode == Some(rhizo_mqtt_contract::payload::PowerMode::AlwaysOn);
    let preserve_expected_sleep = is_lwt
        && prior_connectivity.as_deref() == Some("sleeping")
        && prior_expected_wake.is_some();
    let connectivity = if announced_sleep || preserve_expected_sleep {
        "sleeping"
    } else if e.data.status == NodeStatusValue::Offline {
        match e.data.reason.as_deref() {
            Some("shutdown") => "reconciling",
            _ => "isolated",
        }
    } else {
        match e.data.connectivity.map(|c| c.mode) {
            Some(rhizo_mqtt_contract::payload::ConnectivityMode::Isolated) => "isolated",
            _ => "connected",
        }
    };
    let boot = e.boot_id.as_ref().map(ToString::to_string);
    let seq = e.sequence.map(|v| v as i64);
    let last_seen = (e.data.status == NodeStatusValue::Online).then_some(at);
    let firmware = e.data.firmware_version.as_deref();
    let protocol = e.data.protocol_version.map(i64::from);
    let applied = e.data.applied_config_version.map(i64::from);
    let uptime = e.data.uptime_ms.and_then(|v| i64::try_from(v).ok());
    let heap = e.data.free_heap_bytes.map(i64::from);
    let rssi = e.data.rssi_dbm.map(i64::from);
    let stored_sequence = if is_lwt {
        prior_sequence
    } else {
        Some(sequence)
    };
    let interval_ms = wake_interval.map(|seconds| i64::from(seconds).saturating_mul(1_000));
    let expected_wake_at = interval_ms.map(|duration| at.saturating_add(duration));
    let overdue_at = wake_interval.map(|seconds| {
        expected_wake_at
            .unwrap_or(at)
            .saturating_add(i64::from(seconds.max(300)).saturating_mul(1_000))
    });
    let power_mode = if declared_battery {
        "battery"
    } else {
        "always_on"
    };
    let waking = e.data.status == NodeStatusValue::Online && prior_expected_wake.is_some();
    // The wake window is cleared both by a genuine wake and by a Node that has
    // stopped being a battery Node. A window left behind by a retired mode
    // would keep answering "asleep" for a Node that no longer sleeps.
    let close_window = waking || retired_battery_state;
    sqlx::query("UPDATE nodes SET status_json=CASE WHEN ? THEN status_json ELSE ? END,status_received_at=CASE WHEN ? THEN status_received_at ELSE ? END,status_boot_generation=?,status_sequence=?,status_lwt_message_id=?,status=?,firmware_version=COALESCE(?,firmware_version),protocol_version=COALESCE(?,protocol_version),boot_id=?,last_sequence=?,clock_synced=?,last_seen_at=COALESCE(?,last_seen_at),applied_config_version=CASE WHEN ? THEN applied_config_version ELSE ? END,uptime_ms=COALESCE(?,uptime_ms),free_heap_bytes=COALESCE(?,free_heap_bytes),rssi_dbm=COALESCE(?,rssi_dbm),sensors_json=CASE WHEN ? THEN sensors_json ELSE ? END,connectivity_mode=?,power_mode=CASE WHEN ? THEN ? ELSE power_mode END,wake_interval_seconds=CASE WHEN ? THEN ? WHEN ? THEN NULL ELSE wake_interval_seconds END,sleep_received_at=CASE WHEN ? THEN ? WHEN ? THEN NULL ELSE sleep_received_at END,expected_wake_at=CASE WHEN ? THEN ? WHEN ? THEN NULL ELSE expected_wake_at END,overdue_at=CASE WHEN ? THEN ? WHEN ? THEN NULL ELSE overdue_at END,missed_wake_count=CASE WHEN ? THEN 0 ELSE missed_wake_count END WHERE node_id=?")
    // A will is written before anything it could describe, so it takes nothing
    // away from what the Node said about itself.
    .bind(is_lwt).bind(status_json).bind(is_lwt).bind(at).bind(generation).bind(stored_sequence).bind(lwt_id)
    .bind(&status).bind(firmware).bind(protocol).bind(&boot).bind(seq)
    // A will says nothing about configuration: keep what the Node last reported.
    .bind(e.clock_synced.unwrap_or(false)).bind(last_seen).bind(is_lwt).bind(applied).bind(uptime)
    .bind(heap).bind(rssi).bind(is_lwt).bind(sensors_json).bind(connectivity)
    .bind(declared_mode.is_some()).bind(power_mode)
    .bind(announced_sleep).bind(wake_interval.map(i64::from)).bind(retired_battery_state)
    .bind(announced_sleep).bind(at).bind(close_window)
    .bind(announced_sleep).bind(expected_wake_at).bind(close_window)
    .bind(announced_sleep).bind(overdue_at).bind(close_window)
    .bind(close_window).bind(&dev)
    .execute(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    if prior_status.as_deref() != Some(status.as_str())
        && !preserve_expected_sleep
        && !announced_sleep
        && !waking
    {
        let severity = if e.data.reason.as_deref() == Some("connection_lost") {
            "warning"
        } else {
            "info"
        };
        let detail = e.data.reason.as_deref();
        let inserted = insert_hub_event(&mut tx, &dev, &status, severity, detail, at).await?;
        record_status_transition(&mut transitions, inserted, &status, severity, detail);
    }
    // Only the Node's own word counts, not the configuration sent to it.
    if let Some(prior) = &prior
        && declared_mode.is_some()
        && prior.get::<String, _>("power_mode") != power_mode
    {
        let kind = if declared_battery {
            "power_save_on"
        } else {
            "power_save_off"
        };
        let inserted = insert_hub_event(&mut tx, &dev, kind, "info", None, at).await?;
        record_status_transition(&mut transitions, inserted, kind, "info", None);
    }
    if announced_sleep && prior_connectivity.as_deref() != Some("sleeping") || waking {
        let kind = if announced_sleep {
            "node_slept"
        } else {
            "node_woke"
        };
        // The Node's own account of the cycle, kept with the event so that
        // the event history is the wake-up reliability record.
        let detail = e.data.power.as_ref().map(|power| {
            serde_json::json!({
                "boot_generation": e.data.boot_generation,
                "rssi_dbm": e.data.rssi_dbm,
                "power": power,
            })
            .to_string()
        });
        let inserted =
            insert_event_detail(&mut tx, &dev, kind, "info", detail.as_deref(), at).await?;
        if inserted {
            transitions.push(StatusTransition {
                kind: kind.to_owned(),
                severity: "info".to_owned(),
                detail,
            });
        }
    }
    // A timer wake is a new boot by construction and `node_woke` records it.
    // Every other cause, a power loss during sleep included, is a restart.
    let timer_wake = e.data.power.as_ref().and_then(|p| p.wake_reason)
        == Some(rhizo_mqtt_contract::payload::WakeReason::Timer);
    if prior_boot.is_some() && prior_boot != boot && !timer_wake {
        // Why the new boot started, when the Node says: its own wake reason,
        // such as a cold boot (power-on or reset) or a watchdog reset.
        let reason = e
            .data
            .power
            .as_ref()
            .and_then(|p| p.wake_reason)
            .filter(|r| *r != rhizo_mqtt_contract::payload::WakeReason::Unknown)
            .and_then(|r| serde_json::to_value(r).ok())
            .and_then(|v| v.as_str().map(ToOwned::to_owned));
        let detail = reason.as_deref();
        let inserted = insert_hub_event(&mut tx, &dev, "node_restart", "info", detail, at).await?;
        record_status_transition(&mut transitions, inserted, "node_restart", "info", detail);
    }
    if !is_lwt
        && replace_capabilities(&mut tx, &dev, &e.data.capabilities, at, prior_boot != boot).await?
    {
        record_status_transition(
            &mut transitions,
            true,
            "capabilities_changed",
            "warning",
            None,
        );
    }
    if prior_connectivity.as_deref() != Some(connectivity)
        && (connectivity == "isolated" || prior_connectivity.as_deref() == Some("isolated"))
        && connectivity != "sleeping"
        && prior_connectivity.as_deref() != Some("sleeping")
    {
        let reported_isolated_ms = e.data.connectivity.map_or(0, |value| value.isolated_ms);
        if let Some(transition) =
            apply_connectivity_transition(&mut tx, &dev, connectivity, at, reported_isolated_ms)
                .await?
        {
            transitions.push(transition);
        }
    }
    crate::repo::outbox::emit(&mut tx, crate::repo::outbox::EventKind::NODE_STATUS, &serde_json::json!({"node_id":dev,"status":status,"firmware_version":firmware,"protocol_version":protocol,"boot_id":boot,"sequence":seq,"last_seen_at":last_seen,"connectivity_mode":connectivity,"power_mode":power_mode}), at).await?;
    if applied.is_some() {
        crate::repo::outbox::emit(
            &mut tx,
            crate::repo::outbox::EventKind::NODE_CONFIG_APPLIED,
            &serde_json::json!({"node_id":dev,"applied_config_version":applied}),
            at,
        )
        .await?;
    }
    if transitions
        .iter()
        .any(|transition| transition.kind == "capabilities_changed")
    {
        // ADR-005 names this kind `node.capabilities`. The Hub briefly
        // emitted `node.capabilities_changed`, which the cloud does not
        // recognise: every capability change would have been preserved in the
        // ledger and rejected for projection. The *Hub* Node-event kind is
        // still `capabilities_changed` - that is a different vocabulary, local
        // to `node_events`, and it is deliberately unchanged.
        crate::repo::outbox::emit(
            &mut tx,
            crate::repo::outbox::EventKind::NODE_CAPABILITIES,
            &serde_json::json!({"node_id":dev,"capabilities":e.data.capabilities}),
            at,
        )
        .await?;
    }
    for transition in &transitions {
        let cloud_kind = match transition.kind.as_str() {
            "node_isolated" => crate::repo::outbox::EventKind::NODE_ISOLATED,
            "node_reconciled" => crate::repo::outbox::EventKind::NODE_RECONCILED,
            _ => crate::repo::outbox::EventKind::NODE_EVENT,
        };
        crate::repo::outbox::emit(&mut tx, cloud_kind, &serde_json::json!({"node_id":dev,"kind":transition.kind,"severity":transition.severity,"detail":transition.detail}), at).await?;
    }
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(StatusPersistResult {
        dedup: Dedup::New,
        transitions,
    })
}

fn record_status_transition(
    transitions: &mut Vec<StatusTransition>,
    inserted: bool,
    kind: &str,
    severity: &str,
    detail: Option<&str>,
) {
    if inserted {
        transitions.push(StatusTransition {
            kind: kind.to_owned(),
            severity: severity.to_owned(),
            detail: detail.map(|value| serde_json::json!({"reason": value}).to_string()),
        });
    }
}

async fn insert_hub_event(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    kind: &str,
    severity: &str,
    detail: Option<&str>,
    at: i64,
) -> Result<bool, StorageError> {
    let detail_json = detail.map(|value| serde_json::json!({"reason": value}).to_string());
    insert_event_detail(tx, node, kind, severity, detail_json.as_deref(), at).await
}

async fn insert_event_detail(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    kind: &str,
    severity: &str,
    detail_json: Option<&str>,
    at: i64,
) -> Result<bool, StorageError> {
    let event_id = format!("hub:{node}:{kind}:{at}");
    let result = sqlx::query("INSERT OR IGNORE INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,?,?,?,?,?,'hub')")
        .bind(event_id).bind(node).bind(kind).bind(severity).bind(detail_json).bind(at).bind(at)
        .execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    Ok(result.rows_affected() == 1)
}

async fn replace_capabilities(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    capabilities: &rhizo_mqtt_contract::payload::NodeCapabilities,
    at: i64,
    reboot: bool,
) -> Result<bool, StorageError> {
    let old: Vec<String> = sqlx::query_scalar("SELECT capability_id || ':' || class || ':' || kinds_json || ':' || COALESCE(point,'') FROM node_capabilities WHERE node_id=? ORDER BY capability_id,class")
        .bind(node).fetch_all(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    sqlx::query("DELETE FROM node_capabilities WHERE node_id=?")
        .bind(node)
        .execute(&mut **tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    for sensor in &capabilities.sensors {
        let kinds = serde_json::to_string(&sensor.kinds)
            .map_err(|e| StorageError::Serialization(e.to_string()))?;
        sqlx::query("INSERT INTO node_capabilities(node_id,capability_id,class,kinds_json,point,limits_json,declared_at) VALUES(?,?,'sensor',?,?,NULL,?)")
            .bind(node).bind(sensor.sensor_id.as_str()).bind(kinds).bind(sensor.point.as_str()).bind(at)
            .execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    }
    for actuator in &capabilities.actuators {
        let kind = json_name(&actuator.kind)?;
        sqlx::query("INSERT INTO node_capabilities(node_id,capability_id,class,kinds_json,point,limits_json,declared_at) VALUES(?,?,'actuator',?,NULL,NULL,?)")
            .bind(node).bind(actuator.actuator_id.as_str()).bind(serde_json::json!([kind]).to_string()).bind(at)
            .execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    }
    for display in &capabilities.displays {
        sqlx::query("INSERT INTO node_capabilities(node_id,capability_id,class,kinds_json,point,limits_json,declared_at) VALUES(?,?,'display','[]',NULL,NULL,?)")
            .bind(node).bind(display.display_id.as_str()).bind(at)
            .execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    }
    let new: Vec<String> = sqlx::query_scalar("SELECT capability_id || ':' || class || ':' || kinds_json || ':' || COALESCE(point,'') FROM node_capabilities WHERE node_id=? ORDER BY capability_id,class")
        .bind(node).fetch_all(&mut **tx).await.map_err(StorageError::from_sqlx)?;
    if reboot && !old.is_empty() && old != new {
        return insert_hub_event(tx, node, "capabilities_changed", "warning", None, at).await;
    }
    Ok(false)
}

async fn apply_connectivity_transition(
    tx: &mut Transaction<'_, Sqlite>,
    node: &str,
    mode: &str,
    at: i64,
    reported_isolated_ms: u64,
) -> Result<Option<StatusTransition>, StorageError> {
    if mode == "isolated" {
        let reported = i64::try_from(reported_isolated_ms).unwrap_or(i64::MAX);
        let started_at = at.saturating_sub(reported);
        sqlx::query("INSERT INTO node_isolation_periods(node_id,started_at) VALUES(?,?)")
            .bind(node)
            .bind(started_at)
            .execute(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        sqlx::query("UPDATE nodes SET isolation_started_at=? WHERE node_id=?")
            .bind(started_at)
            .bind(node)
            .execute(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        let inserted = insert_hub_event(tx, node, "node.isolated", "warning", None, at).await?;
        Ok(inserted.then(|| StatusTransition {
            kind: "node.isolated".to_owned(),
            severity: "warning".to_owned(),
            detail: None,
        }))
    } else {
        sqlx::query("UPDATE node_isolation_periods SET ended_at=?,duration_ms=?-started_at WHERE node_id=? AND ended_at IS NULL")
            .bind(at).bind(at).bind(node).execute(&mut **tx).await.map_err(StorageError::from_sqlx)?;
        sqlx::query("UPDATE nodes SET isolation_started_at=NULL WHERE node_id=?")
            .bind(node)
            .execute(&mut **tx)
            .await
            .map_err(StorageError::from_sqlx)?;
        let inserted = insert_hub_event(tx, node, "node.reconciled", "info", None, at).await?;
        Ok(inserted.then(|| StatusTransition {
            kind: "node.reconciled".to_owned(),
            severity: "info".to_owned(),
            detail: None,
        }))
    }
}
#[cfg(test)]
mod dedup {
    use super::*;
    #[tokio::test]
    async fn marker_is_durable_only_on_commit() {
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let mut tx = db.begin().await.unwrap();
        assert_eq!(
            mark_processed(&mut tx, "id", "node-01", "x", 1)
                .await
                .unwrap(),
            Dedup::New
        );
        tx.rollback().await.unwrap();
        let mut retry = db.begin().await.unwrap();
        assert_eq!(
            mark_processed(&mut retry, "id", "node-01", "x", 1)
                .await
                .unwrap(),
            Dedup::New
        );
    }
}

/// M11-018: a replayed offline dose is never dated earlier than the evidence
/// allows, nor later than its arrival.
#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod offline_dose_time {
    use super::*;

    fn batch(sent: Option<i64>, synced: bool, stamped: Option<i64>) -> Envelope<NodeEventBatch> {
        let sent = sent.map_or("null".to_owned(), |v| v.to_string());
        let stamped = stamped.map_or("null".to_owned(), |v| v.to_string());
        let raw = format!(
            r#"{{"v":1,"kind":"node.events","message_id":"018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6b11","node_id":"node-01","boot_id":"018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6b12","node_time_ms":{sent},"clock_synced":{synced},"data":{{"replay":true,"complete":true,"events":[{{"event_id":"018fd6c4-7b4a-7c31-9e2a-3f5b1d8c6b13","node_seq":0,"tier":"audit","kind":"watering.offline_autonomous","monotonic_ms":1000,"node_time_ms":{stamped},"detail":{{"detail_type":"watering","plant_id":null,"policy_version":1,"delivered_ml":30.0,"trigger_value":20.0,"duration_ms":3000}}}}]}}}}"#
        );
        Envelope::<NodeEventBatch>::from_json(raw.as_bytes()).unwrap()
    }

    fn time(sent: Option<i64>, synced: bool, stamped: Option<i64>, at: i64) -> i64 {
        let b = batch(sent, synced, stamped);
        offline_dose_time(&b, &b.data.events[0], at)
    }

    const HOUR: i64 = 3_600_000;
    const AT: i64 = 100 * HOUR;

    #[test]
    fn without_a_node_time_the_arrival_counts() {
        assert_eq!(time(Some(AT), true, None, AT), AT);
    }

    #[test]
    fn an_agreeing_clock_keeps_the_node_time() {
        assert_eq!(time(Some(AT), true, Some(AT - 5 * HOUR), AT), AT - 5 * HOUR);
    }

    #[test]
    fn a_clock_behind_moves_the_dose_later_by_the_measured_offset() {
        // The Node's clock is 3 h behind: the dose 5 h ago reads as 8 h ago.
        let behind = 3 * HOUR;
        assert_eq!(
            time(Some(AT - behind), true, Some(AT - 8 * HOUR), AT),
            AT - 5 * HOUR
        );
    }

    #[test]
    fn nothing_is_dated_after_its_arrival() {
        // A clock ahead, or nonsense, cannot hold watering back for ever.
        assert_eq!(time(Some(AT + HOUR), true, Some(AT + 10 * HOUR), AT), AT);
        // A huge offset cannot push it past arrival either.
        assert_eq!(time(Some(0), true, Some(AT - HOUR), AT), AT);
    }

    #[test]
    fn an_unsynchronised_send_measures_nothing() {
        assert_eq!(time(None, false, Some(AT - 2 * HOUR), AT), AT - 2 * HOUR);
    }

    /// The stored row, which the pause and the 24-hour total read, carries the
    /// corrected time.
    #[tokio::test]
    async fn the_stored_dose_carries_the_corrected_time() {
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        let b = batch(Some(AT - 3 * HOUR), true, Some(AT - 8 * HOUR));
        persist_replay(&db, &b, AT).await.unwrap();
        let stored: i64 = sqlx::query_scalar(
            "SELECT completed_at FROM watering_events WHERE origin='offline_autonomous'",
        )
        .fetch_one(db.pool())
        .await
        .unwrap();
        assert_eq!(stored, AT - 5 * HOUR);
    }
}
