//! The bounded tiered event buffer and its replay (M9-017, SAFETY-016, SAFETY-020).
//!
//! # `event_id` is generated once
//!
//! At buffering time, stored, and never regenerated at publish time. A Node
//! that re-minted ids would defeat the Hub's deduplication and turn "the plant
//! was watered once" into "the plant was watered three times" in the record the
//! operator trusts. That is SAFETY-016's central failure.
//!
//! # Audit outranks telemetry
//!
//! The two tiers have separate capacities and eviction is always **within** the
//! event's own tier, so a telemetry flood cannot displace the record of an
//! autonomous dose. That is a property of the data structure, not of the order
//! things happened to arrive.
//!
//! # A gap is data, and a sealed gap is immutable
//!
//! Eviction records a marker that accumulates while unsent - range widened,
//! count raised - and is **sealed** immediately before each replay, taking its
//! `node_seq` at that moment. Both halves are load-bearing:
//!
//! * the Hub deduplicates on `event_id`, so a marker that grew after
//!   publication would be discarded as a duplicate of the smaller first
//!   version, silently under-reporting the loss;
//! * acknowledgement is cumulative, so a sequence allocated at the first loss
//!   would sit *below* events buffered afterwards, where an acknowledgement
//!   covering those would bury a marker the Hub had never seen.
//!
//! # This buffer's overflow policy is not the ledger's
//!
//! Evicting the oldest audit event and recording a `history.gap` is correct
//! *here*: the gap tells the Hub it is missing a **record**, which the Hub can
//! see and reason about. [`crate::ledger`] looks structurally similar and is
//! not - evicting an unacknowledged `command.result` removes a **quantity the
//! Hub's rolling budget is derived from**, and the Hub learns nothing at all.
//! The two share no overflow decision, deliberately.
#[allow(unused_imports)]
use crate::prelude::*;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use rhizo_mqtt_contract::{
    BootId, EventId, UtcMillis,
    payload::{BufferedEvent, EventDetail, EventKind, EventTier, NodeEventBatch, ReplayPrefix},
};

/// Audit-tier capacity. Never reduced to make room for telemetry.
pub const AUDIT_CAPACITY: usize = 64;
/// Telemetry-tier capacity.
pub const TELEMETRY_CAPACITY: usize = 256;
/// How many events go in one replay batch.
pub const REPLAY_BATCH: usize = 32;

/// A loss run, accumulating until it is sealed into a replayable event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct GapMetadata {
    /// The stable id the replayed marker will carry.
    pub event_id: EventId,
    /// Monotonic instant the first loss occurred.
    pub monotonic_ms: u64,
    /// Wall time, if the clock was synchronised.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_time_ms: Option<UtcMillis>,
    /// First lost sequence.
    pub from_seq: u64,
    /// Last lost sequence.
    pub to_seq: u64,
    /// How many events were lost.
    pub lost_count: u32,
    /// Which tier lost them.
    pub lost_tier: EventTier,
}

/// The persisted buffer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BufferState {
    /// Buffered events.
    #[serde(default)]
    pub events: Vec<BufferedEvent>,
    /// The next `node_seq` to hand out.
    #[serde(default)]
    pub next_seq: u64,
    /// Everything at or below this sequence has been acknowledged by the Hub.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub acked_through_seq: Option<u64>,
    /// Loss recorded since the last replay.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gap: Option<GapMetadata>,
}

/// What a `push` did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Buffered {
    /// Stored with room to spare.
    Stored {
        /// The sequence it was given.
        node_seq: u64,
    },
    /// Stored, and an older event of the same tier was lost to make room.
    Evicted {
        /// The sequence it was given.
        node_seq: u64,
        /// The sequence that was lost.
        lost_seq: u64,
        /// Which tier lost it.
        lost_tier: EventTier,
    },
}

impl Buffered {
    /// The sequence the new event was given.
    #[must_use]
    pub const fn node_seq(self) -> u64 {
        match self {
            Self::Stored { node_seq } | Self::Evicted { node_seq, .. } => node_seq,
        }
    }
}

/// What an `event.ack` did.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AckOutcome {
    /// Applied; the covered prefix was discarded.
    Applied {
        /// The sequence acknowledged through.
        through_seq: u64,
        /// How many buffered events were discarded.
        removed: usize,
    },
    /// At or below one already applied, so a no-op.
    NotNewer {
        /// The sequence offered.
        through_seq: u64,
    },
    /// Beyond any sequence this Node ever allocated; nothing was deleted.
    BeyondKnown {
        /// The sequence offered.
        through_seq: u64,
        /// The highest sequence this Node has allocated.
        highest: u64,
    },
    /// Named a different boot; ignored entirely.
    WrongBoot,
}

impl BufferState {
    /// How many events of a tier are held.
    #[must_use]
    pub fn count(&self, tier: EventTier) -> usize {
        self.events.iter().filter(|e| e.tier == tier).count()
    }

    /// How many events are held, excluding any pending gap marker.
    #[must_use]
    pub fn len(&self) -> usize {
        self.events.len()
    }

    /// Whether an autonomous dose is buffered that the Hub has not yet
    /// acknowledged (M11-018). Until it has, the Hub's pause and 24-hour total
    /// may not include it, so a Hub water command is refused.
    #[must_use]
    pub fn holds_unacknowledged_offline_dose(&self) -> bool {
        self.events
            .iter()
            .any(|e| e.kind == EventKind::WateringOfflineAutonomous)
    }

    /// Whether nothing is buffered and no gap is pending.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.events.is_empty() && self.gap.is_none()
    }

    /// The capacity of a tier.
    ///
    /// An unrecognised tier takes the cheaper reservation: a future tier this
    /// build does not understand must not be able to claim the audit budget.
    #[must_use]
    pub const fn capacity(tier: EventTier) -> usize {
        match tier {
            EventTier::Audit => AUDIT_CAPACITY,
            EventTier::Telemetry | EventTier::Unknown => TELEMETRY_CAPACITY,
        }
    }

    /// Buffers an event, evicting within its own tier if that tier is full.
    pub fn push(
        &mut self,
        event_id: EventId,
        tier: EventTier,
        kind: EventKind,
        monotonic_ms: u64,
        node_time_ms: Option<UtcMillis>,
        detail: EventDetail,
    ) -> Buffered {
        let node_seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);

        let evicted = if self.count(tier) >= Self::capacity(tier) {
            self.evict_oldest(tier)
        } else {
            None
        };

        self.events.push(BufferedEvent {
            event_id,
            node_seq,
            tier,
            kind,
            monotonic_ms,
            node_time_ms,
            detail,
        });

        match evicted {
            Some(lost_seq) => {
                self.record_gap(lost_seq, tier, monotonic_ms, node_time_ms);
                Buffered::Evicted {
                    node_seq,
                    lost_seq,
                    lost_tier: tier,
                }
            }
            None => Buffered::Stored { node_seq },
        }
    }

    fn evict_oldest(&mut self, tier: EventTier) -> Option<u64> {
        let index = self.events.iter().position(|e| e.tier == tier)?;
        Some(self.events.remove(index).node_seq)
    }

    fn record_gap(
        &mut self,
        lost_seq: u64,
        lost_tier: EventTier,
        monotonic_ms: u64,
        node_time_ms: Option<UtcMillis>,
    ) {
        match self.gap.as_mut() {
            Some(gap) => {
                gap.to_seq = gap.to_seq.max(lost_seq);
                gap.from_seq = gap.from_seq.min(lost_seq);
                gap.lost_count = gap.lost_count.saturating_add(1);
                // The marker reports the worse of the losses it spans: losing
                // the record of a dose matters more than losing a sample.
                if lost_tier == EventTier::Audit {
                    gap.lost_tier = EventTier::Audit;
                }
            }
            None => {
                self.gap = Some(GapMetadata {
                    event_id: EventId::from_uuid(gap_id(lost_seq, monotonic_ms)),
                    monotonic_ms,
                    node_time_ms,
                    from_seq: lost_seq,
                    to_seq: lost_seq,
                    lost_count: 1,
                    lost_tier,
                });
            }
        }
    }

    /// Seals the pending gap into a replayable event.
    ///
    /// Called immediately before a replay is built. The push deliberately
    /// bypasses the tier capacity check: a marker is one small event per
    /// replay, and evicting an audit event to make room for the record of an
    /// eviction would be a loop with nothing to show for it.
    pub fn seal_gap(&mut self) {
        let Some(gap) = self.gap.take() else {
            return;
        };
        let node_seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        self.events.push(BufferedEvent {
            event_id: gap.event_id,
            node_seq,
            tier: EventTier::Audit,
            kind: EventKind::HistoryGap,
            monotonic_ms: gap.monotonic_ms,
            node_time_ms: gap.node_time_ms,
            detail: EventDetail::Gap {
                from_seq: gap.from_seq,
                to_seq: gap.to_seq,
                lost_count: gap.lost_count,
                lost_tier: gap.lost_tier,
            },
        });
        self.events.sort_by_key(|e| e.node_seq);
    }

    /// Whether a gap is still accumulating and has never been sent.
    #[must_use]
    pub const fn has_pending_gap(&self) -> bool {
        self.gap.is_some()
    }

    /// Everything sealed and waiting to be replayed, oldest first.
    ///
    /// A gap still accumulating is **not** included: it has no final range yet.
    #[must_use]
    pub fn replay_events(&self) -> Vec<BufferedEvent> {
        let mut events = self.events.clone();
        events.sort_by_key(|e| e.node_seq);
        events
    }

    /// The highest sequence this Node has ever allocated.
    #[must_use]
    pub const fn highest_allocated_seq(&self) -> Option<u64> {
        self.next_seq.checked_sub(1)
    }

    /// Splits the buffered history into replay batches.
    ///
    /// Always returns at least one batch and the last always sets
    /// `complete: true`. An empty buffer still produces one complete batch,
    /// because the Hub holds every plant on a reconnecting Node until it
    /// sees that flag - a Node with nothing to say still has to say so, or
    /// the plant waits for ever (protocol §5.4, SAFETY-016).
    #[must_use]
    pub fn replay_batches(&self, batch_size: usize) -> Vec<NodeEventBatch> {
        let events = self.replay_events();
        let size = batch_size.max(1);
        let acked = self.acked_through_seq;
        let prefix = |after| {
            Some(ReplayPrefix {
                acked_through_node_seq: acked,
                after_node_seq: after,
            })
        };
        if events.is_empty() {
            return vec![NodeEventBatch {
                replay: true,
                complete: true,
                events: Vec::new(),
                prefix: prefix(acked),
            }];
        }
        let chunks: Vec<_> = events.chunks(size).collect();
        let last = chunks.len().saturating_sub(1);
        let mut after = acked;
        chunks
            .into_iter()
            .enumerate()
            .map(|(index, chunk)| {
                let batch = NodeEventBatch {
                    replay: true,
                    complete: index == last,
                    events: chunk.to_vec(),
                    prefix: prefix(after),
                };
                after = chunk.last().map(|e| e.node_seq).or(after);
                batch
            })
            .collect()
    }

    /// Applies a cumulative `event.ack` for this boot.
    ///
    /// Three refusals, all fail-closed:
    ///
    /// * a **different boot** is ignored entirely - a delayed acknowledgement
    ///   from a previous run says nothing about the history this run holds;
    /// * a sequence **beyond** anything this Node allocated is refused
    ///   **whole, not clamped**, because clamping would turn one corrupt field
    ///   into "delete the entire buffer";
    /// * a sequence **not newer** than one already applied is a no-op.
    pub fn acknowledge(
        &mut self,
        ack_boot: BootId,
        own_boot: BootId,
        through_seq: u64,
    ) -> AckOutcome {
        if ack_boot != own_boot {
            return AckOutcome::WrongBoot;
        }
        match self.highest_allocated_seq() {
            Some(highest) if through_seq > highest => {
                return AckOutcome::BeyondKnown {
                    through_seq,
                    highest,
                };
            }
            None => {
                return AckOutcome::BeyondKnown {
                    through_seq,
                    highest: 0,
                };
            }
            Some(_) => {}
        }
        if self
            .acked_through_seq
            .is_some_and(|previous| through_seq <= previous)
        {
            return AckOutcome::NotNewer { through_seq };
        }
        let before = self.events.len();
        self.events.retain(|e| e.node_seq > through_seq);
        self.acked_through_seq = Some(through_seq);
        AckOutcome::Applied {
            through_seq,
            removed: before - self.events.len(),
        }
    }
}

/// Shortest time between two replays the Hub has not answered.
pub const REPLAY_RETRY_MIN_MS: u64 = 10_000;
/// Longest time between them. A replay is retried for as long as it takes.
pub const REPLAY_RETRY_MAX_MS: u64 = 300_000;

/// When to replay the buffer again.
///
/// A replay goes out on connection, then again only if no acknowledgement
/// emptied the buffer, after 10 seconds and doubling to 5 minutes. Retrying is
/// never given up: the buffer is only emptied by an acknowledgement. It lives in
/// RAM, so a reboot starts again at once.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ReplayPacer {
    next_ms: u64,
    delay_ms: u64,
}

impl ReplayPacer {
    /// Replay at the next opportunity, then back off from the start.
    pub fn kick(&mut self, now_ms: u64) {
        self.next_ms = now_ms;
        self.delay_ms = REPLAY_RETRY_MIN_MS;
    }

    /// Whether a replay is due.
    #[must_use]
    pub const fn due(&self, now_ms: u64) -> bool {
        now_ms >= self.next_ms
    }

    /// Records a replay and schedules the next.
    pub fn sent(&mut self, now_ms: u64) {
        let delay = self.delay_ms.max(REPLAY_RETRY_MIN_MS);
        self.next_ms = now_ms.saturating_add(delay);
        self.delay_ms = delay.saturating_mul(2).min(REPLAY_RETRY_MAX_MS);
    }
}

/// A deterministic identifier for a gap marker.
///
/// Derived from the loss it describes rather than drawn at random, so a marker
/// rebuilt from the same facts regenerates the same id and a test can assert on
/// it. Uniqueness comes from the sequence, which is monotonic within a boot.
fn gap_id(lost_seq: u64, monotonic_ms: u64) -> Uuid {
    let mut bytes = [0u8; 16];
    bytes[0..8].copy_from_slice(&lost_seq.to_be_bytes());
    bytes[8..16].copy_from_slice(&monotonic_ms.to_be_bytes());
    bytes[6] = (bytes[6] & 0x0f) | 0x40;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn boot(n: u128) -> BootId {
        BootId::from_uuid(Uuid::from_u128(n))
    }

    fn event_id(n: u128) -> EventId {
        EventId::from_uuid(Uuid::from_u128(n))
    }

    fn push_telemetry(buffer: &mut BufferState, n: u128) -> Buffered {
        buffer.push(
            event_id(n),
            EventTier::Telemetry,
            EventKind::Unknown("telemetry.sample".into()),
            n as u64,
            None,
            EventDetail::Unknown,
        )
    }

    fn push_audit(buffer: &mut BufferState, n: u128) -> Buffered {
        buffer.push(
            event_id(n),
            EventTier::Audit,
            EventKind::OfflineRefused,
            n as u64,
            None,
            EventDetail::Refused {
                reason: "leak_unknown".into(),
            },
        )
    }

    #[test]
    fn safety_020_audit_events_survive_a_telemetry_flood() {
        let mut buffer = BufferState::default();
        for n in 0..AUDIT_CAPACITY {
            push_audit(&mut buffer, n as u128 + 1);
        }
        for n in 0..(TELEMETRY_CAPACITY * 2) {
            push_telemetry(&mut buffer, 100_000 + n as u128);
        }
        assert_eq!(buffer.count(EventTier::Audit), AUDIT_CAPACITY);
        assert_eq!(buffer.count(EventTier::Telemetry), TELEMETRY_CAPACITY);
    }

    #[test]
    fn safety_016_event_ids_are_stable_across_repeated_replays() {
        let mut buffer = BufferState::default();
        for n in 1..=5u128 {
            push_audit(&mut buffer, n);
        }
        let first: Vec<_> = buffer.replay_events().iter().map(|e| e.event_id).collect();
        let second: Vec<_> = buffer.replay_events().iter().map(|e| e.event_id).collect();
        assert_eq!(first, second);
        assert_eq!(first, (1..=5u128).map(event_id).collect::<Vec<_>>());
    }

    #[test]
    fn eviction_records_a_gap_with_the_correct_range_and_count() {
        let mut buffer = BufferState::default();
        for n in 0..=TELEMETRY_CAPACITY {
            push_telemetry(&mut buffer, n as u128 + 1);
        }
        let gap = buffer.gap.as_ref().expect("a gap was recorded");
        assert_eq!(gap.lost_count, 1);
        assert_eq!(gap.from_seq, 0);
        assert_eq!(gap.to_seq, 0);
        assert_eq!(gap.lost_tier, EventTier::Telemetry);
    }

    /// A marker that grew after publication would be discarded by the Hub as a
    /// duplicate of the smaller first version, so a seal is final and later
    /// losses open a new marker.
    #[test]
    fn a_sealed_gap_is_immutable_and_a_later_loss_opens_a_new_one() {
        let mut buffer = BufferState::default();
        for n in 0..=TELEMETRY_CAPACITY {
            push_telemetry(&mut buffer, n as u128 + 1);
        }
        buffer.seal_gap();
        assert!(!buffer.has_pending_gap());
        let sealed = buffer
            .replay_events()
            .into_iter()
            .find(|e| e.kind == EventKind::HistoryGap)
            .expect("the marker was sealed");
        push_telemetry(&mut buffer, 999_999);
        assert!(buffer.has_pending_gap(), "a later loss opens a new marker");
        let still = buffer
            .replay_events()
            .into_iter()
            .find(|e| e.event_id == sealed.event_id)
            .expect("the sealed marker is unchanged");
        assert_eq!(still.detail, sealed.detail);
    }

    /// The reason the sequence is allocated at seal time: a marker must sit
    /// above everything a cumulative acknowledgement could already have covered.
    #[test]
    fn a_sealed_marker_outranks_every_event_buffered_before_it() {
        let mut buffer = BufferState::default();
        for n in 0..=TELEMETRY_CAPACITY {
            push_telemetry(&mut buffer, n as u128 + 1);
        }
        let highest_before = buffer
            .replay_events()
            .last()
            .map(|e| e.node_seq)
            .expect("events buffered");
        buffer.seal_gap();
        let marker = buffer
            .replay_events()
            .into_iter()
            .find(|e| e.kind == EventKind::HistoryGap)
            .expect("sealed");
        assert!(marker.node_seq > highest_before);
    }

    #[test]
    fn an_unsealed_gap_is_never_replayed() {
        let mut buffer = BufferState::default();
        for n in 0..=TELEMETRY_CAPACITY {
            push_telemetry(&mut buffer, n as u128 + 1);
        }
        assert!(buffer.has_pending_gap());
        assert!(
            buffer
                .replay_events()
                .iter()
                .all(|e| e.kind != EventKind::HistoryGap)
        );
    }

    #[test]
    fn an_empty_buffer_still_replays_one_complete_batch() {
        let buffer = BufferState::default();
        let batches = buffer.replay_batches(REPLAY_BATCH);
        assert_eq!(batches.len(), 1);
        assert!(batches[0].complete);
        assert!(batches[0].events.is_empty());
    }

    #[test]
    fn only_the_last_replay_batch_is_complete() {
        let mut buffer = BufferState::default();
        // Twenty-five audit events, batched ten at a time: three batches, and
        // comfortably inside `AUDIT_CAPACITY` so nothing is evicted and the
        // test is about batching rather than about eviction.
        for n in 1..=25u128 {
            push_audit(&mut buffer, n);
        }
        let batches = buffer.replay_batches(10);
        assert_eq!(batches.len(), 3);
        assert_eq!(
            batches.iter().map(|b| b.complete).collect::<Vec<_>>(),
            [false, false, true]
        );
    }

    /// Refused **whole, not clamped**: clamping would turn one corrupt field
    /// into "delete the entire buffer".
    #[test]
    fn an_acknowledgement_beyond_the_highest_allocated_sequence_is_refused_whole() {
        let mut buffer = BufferState::default();
        for n in 1..=3u128 {
            push_audit(&mut buffer, n);
        }
        let outcome = buffer.acknowledge(boot(1), boot(1), 99);
        assert_eq!(
            outcome,
            AckOutcome::BeyondKnown {
                through_seq: 99,
                highest: 2
            }
        );
        assert_eq!(buffer.len(), 3, "nothing was deleted");
    }

    #[test]
    fn an_acknowledgement_for_another_boot_is_ignored() {
        let mut buffer = BufferState::default();
        push_audit(&mut buffer, 1);
        assert_eq!(
            buffer.acknowledge(boot(2), boot(1), 0),
            AckOutcome::WrongBoot
        );
        assert_eq!(buffer.len(), 1);
    }

    #[test]
    fn acknowledgement_is_idempotent_and_never_regresses() {
        let mut buffer = BufferState::default();
        for n in 1..=4u128 {
            push_audit(&mut buffer, n);
        }
        assert_eq!(
            buffer.acknowledge(boot(1), boot(1), 1),
            AckOutcome::Applied {
                through_seq: 1,
                removed: 2
            }
        );
        assert_eq!(
            buffer.acknowledge(boot(1), boot(1), 1),
            AckOutcome::NotNewer { through_seq: 1 }
        );
        assert_eq!(
            buffer.acknowledge(boot(1), boot(1), 0),
            AckOutcome::NotNewer { through_seq: 0 }
        );
        assert_eq!(buffer.len(), 2);
    }

    #[test]
    fn the_buffer_survives_a_round_trip_through_storage() {
        let mut buffer = BufferState::default();
        for n in 1..=3u128 {
            push_audit(&mut buffer, n);
        }
        for n in 0..=TELEMETRY_CAPACITY {
            push_telemetry(&mut buffer, 5_000 + n as u128);
        }
        let encoded = serde_json::to_vec(&buffer).expect("encodes");
        let restored: BufferState = serde_json::from_slice(&encoded).expect("decodes");
        assert_eq!(restored, buffer);
        assert!(restored.has_pending_gap());
    }

    fn replay_without_an_answer(pacer: &mut ReplayPacer, from_ms: u64, to_ms: u64) -> u32 {
        let mut sent = 0;
        for now in (from_ms..to_ms).step_by(250) {
            if pacer.due(now) {
                pacer.sent(now);
                sent += 1;
            }
        }
        sent
    }

    #[test]
    fn an_unanswered_replay_backs_off_instead_of_looping() {
        // The old loop replayed on every 250 ms tick: 14,400 times an hour.
        let mut pacer = ReplayPacer::default();
        pacer.kick(0);
        // At 0, 10, 30, 70, 150 and 310 s, then every 5 minutes.
        assert_eq!(replay_without_an_answer(&mut pacer, 0, 3_600_000), 16);
        // A reconnection starts again at once.
        pacer.kick(3_600_000);
        assert!(pacer.due(3_600_000));
        assert_eq!(
            replay_without_an_answer(&mut pacer, 3_600_000, 3_640_000),
            3
        );
    }

    #[test]
    fn every_batch_says_where_it_starts() {
        let mut buffer = BufferState::default();
        for n in 0..5 {
            push_audit(&mut buffer, n);
        }
        assert!(matches!(
            buffer.acknowledge(boot(1), boot(1), 1),
            AckOutcome::Applied { .. }
        ));
        let batches = buffer.replay_batches(2);
        let seen: Vec<_> = batches
            .iter()
            .map(|b| {
                let p = b.prefix.unwrap();
                (p.acked_through_node_seq, p.after_node_seq, b.events.len())
            })
            .collect();
        assert_eq!(seen, [(Some(1), Some(1), 2), (Some(1), Some(3), 1)]);
        assert!(
            batches
                .iter()
                .all(|b| b.prefix.unwrap().consistent_with(&b.events))
        );
        let empty = BufferState::default().replay_batches(2);
        assert_eq!(empty[0].prefix, Some(ReplayPrefix::default()));
    }
}
