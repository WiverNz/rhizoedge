//! The lifecycle of a Node configuration version (MOD-11): its states, who
//! moves it between them, and the rules that decide on a version. One place,
//! so recovery, retry, plan confirmation and the stop do not each grow their
//! own conditions.
//!
//! ```text
//!   commit ──► pending ──enqueue──► enqueued ──Node applies──► applied
//!                 │  ▲                 │
//!                 │  └─retry (bounded)─┤ Node refuses ──► rejected
//!                 │                    │                     │ for now: retried (bounded)
//!                 └────── discard ─────┴──► superseded       │ for good: never again
//! ```
//!
//! - `pending`: committed in the same transaction as the desired version, the
//!   intent and a plan's sent revision; not yet handed to the MQTT client.
//! - `enqueued`: the client queue took it. rumqttc 0.25 reports no broker
//!   acknowledgement for a publish, so this is not "delivered".
//! - `applied` and `rejected`: what the Node reported (SQL triggers on
//!   `nodes`, `migrations/hub/0001_initial.sql`). `applied` overrides an earlier
//!   refusal for now.
//! - `superseded`: withdrawn by the Hub before the Node applied it; it is
//!   never published again, and a newer safe version replaces it on the broker.
//!
//! Who moves a version: [`Transition`] lists every move with the states it
//! may start from. The Hub's moves are made only by [`super::versions`]
//! (commit, enqueue, claim, withdraw, take back); the Node's two are the SQL
//! triggers; `versions`' tests hold all of them to the table, from every
//! state. The hardware plan a version carries is written with it by
//! [`crate::hardware::store`] (`write_sent`, `write_discard`), in the same
//! transaction.
//!
//! Decisions on a version that is not yet applied:
//!
//! - restoration at a broker connection puts back only the newest version,
//!   word for word, and only by [`restorable`];
//! - a bounded retry ([`retry_delay`]) re-sends a version that could not be
//!   enqueued or that the Node refused for now; never a pump permission. The
//!   first retry is one delay after the commit, then 2, 4 ... 60 minutes;
//! - every send of a version the Node has not applied is a try, counted
//!   against [`MAX_ATTEMPTS`], whether the retry or a connection sends it
//!   ([`is_attempt`]); it first claims the version (from the state and count
//!   it read, to `pending`), and `enqueued` is set only from `pending`, so a
//!   refusal the Node reports meanwhile is never overwritten;
//! - the Node's own report is the only confirmation; a pump permission counts
//!   as confirmed only when the Node reported exactly that version.

/// A configuration version's state, as stored in `node_config_versions.state`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Committed, not yet in the MQTT client queue.
    Pending,
    /// In the MQTT client queue.
    Enqueued,
    /// The Node reported it applied this version.
    Applied,
    /// The Node refused it.
    Rejected,
    /// Withdrawn by the Hub before the Node applied it.
    Superseded,
}

impl State {
    /// The stored name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Enqueued => "enqueued",
            Self::Applied => "applied",
            Self::Rejected => "rejected",
            Self::Superseded => "superseded",
        }
    }

    /// The state a stored name names; an unknown one is treated as
    /// superseded, which publishes nothing.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "pending" => Self::Pending,
            "enqueued" => Self::Enqueued,
            "applied" => Self::Applied,
            "rejected" => Self::Rejected,
            _ => Self::Superseded,
        }
    }
}

/// Every move between states, with its one owner and the states it may
/// start from (MOD-11). The Hub's moves are made only by
/// [`super::versions`], each over exactly [`Transition::from`]; the Node's
/// two (`Refuse`, `Apply`) are the SQL triggers on `nodes`, which a test
/// holds to the same table. A move from any other state changes nothing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Transition {
    /// A new version, written with the intent it carries (`versions::commit`).
    Commit,
    /// The MQTT client queue took it (`versions::enqueue`).
    Enqueue,
    /// Claimed for one more try, counted (`versions::claim`); from
    /// `applied` when the Node reports another version (it lost this one),
    /// as the first try of putting it back.
    Claim,
    /// A hardware change withdrawn before the Node applied it
    /// (`versions::withdraw`).
    Withdraw,
    /// A pump permission the client queue refused, taken back so it is
    /// never delivered later (`versions::take_back`): the row is deleted.
    TakeBack,
    /// The Node refused it (trigger `nodes_config_rejected`; from `rejected`
    /// only with a different reason).
    Refuse,
    /// The Node applied it (trigger `nodes_config_applied`), also one the Hub
    /// had withdrawn or the Node had refused for now: the Node's report wins.
    Apply,
}

impl Transition {
    /// All of them.
    pub const ALL: [Self; 7] = [
        Self::Commit,
        Self::Enqueue,
        Self::Claim,
        Self::Withdraw,
        Self::TakeBack,
        Self::Refuse,
        Self::Apply,
    ];

    /// The states it may start from (none for `Commit`: the row is new).
    /// Of `applied` only a claim moves on (the Node lost that version: its
    /// `ever_applied` stays as evidence), and `superseded` only the Node's
    /// own report of applying it.
    #[must_use]
    pub const fn from(self) -> &'static [State] {
        use State::{Applied, Enqueued, Pending, Rejected, Superseded};
        match self {
            Self::Commit => &[],
            Self::Enqueue | Self::TakeBack => &[Pending],
            Self::Claim => &[Pending, Enqueued, Rejected, Applied],
            Self::Withdraw | Self::Refuse => &[Pending, Enqueued, Rejected],
            Self::Apply => &[Pending, Enqueued, Rejected, Superseded],
        }
    }

    /// The state it ends in; `None` for `TakeBack`, which deletes the row.
    #[must_use]
    pub const fn to(self) -> Option<State> {
        match self {
            Self::Commit | Self::Claim => Some(State::Pending),
            Self::Enqueue => Some(State::Enqueued),
            Self::Withdraw => Some(State::Superseded),
            Self::TakeBack => None,
            Self::Refuse => Some(State::Rejected),
            Self::Apply => Some(State::Applied),
        }
    }

    /// `state IN (...)` over [`Self::from`], for the owner's SQL.
    #[must_use]
    pub fn from_sql(self) -> String {
        let names: Vec<String> = self
            .from()
            .iter()
            .map(|s| format!("'{}'", s.as_str()))
            .collect();
        format!("state IN ({})", names.join(","))
    }
}

/// Whether a Node's refusal is for now: `watering` (a dose was open) and
/// `too_often` (its settings budget) pass; the others repeat on every try.
#[must_use]
pub fn transient(reason: Option<&str>) -> bool {
    matches!(reason, Some("watering" | "too_often"))
}

/// Tries of one version before the retry gives up and leaves it visible.
pub const MAX_ATTEMPTS: i64 = 8;

/// The wait before try `attempts + 1`: one minute, doubling, at most an hour.
#[must_use]
pub fn retry_delay(attempts: i64) -> i64 {
    let minutes = 1_i64 << attempts.clamp(0, 6);
    minutes.min(60) * 60_000
}

/// What [`restorable`] needs to know of the Node's newest version.
#[derive(Clone, Copy, Debug)]
pub struct Newest<'a> {
    /// The version.
    pub version: i64,
    /// Its state.
    pub state: State,
    /// The Node's reason, for a refused version.
    pub rejection: Option<&'a str>,
    /// Whether it enables the pump.
    pub pump_enabled: bool,
    /// Whether the Node can take its peripherals block now (or it has none).
    pub block_fits: bool,
}

/// Why the newest version is not put back on the broker at a connection, if
/// it is not:
///
/// - superseded: withdrawn by the Hub;
/// - the Node reports a newer version (another Hub database configured it):
///   an older payload would only replace the broker's retained message with
///   an obsolete one;
/// - it enables the pump and the Node has not reported exactly this version:
///   a permission that may never have left the Hub is not delivered later;
/// - the pump is no longer released on this Hub;
/// - the Node refused it for good;
/// - its peripherals block is more than the Node lists now;
/// - the Node has not applied it and its tries are spent: a connection is a
///   try too, so reconnecting does not get around [`MAX_ATTEMPTS`] (review
///   P1). Putting back a version the Node applied is no try.
///
/// # Errors
/// The reason it is not put back.
pub fn restorable(
    newest: Newest<'_>,
    applied: i64,
    released: bool,
    attempts: i64,
) -> Result<(), &'static str> {
    if newest.state == State::Superseded {
        return Err("superseded");
    }
    if applied > newest.version {
        return Err("node_ahead");
    }
    if newest.pump_enabled && applied != newest.version {
        return Err("unconfirmed_pump_permission");
    }
    if newest.pump_enabled && !released {
        return Err("pump_not_released");
    }
    if newest.state == State::Rejected && !transient(newest.rejection) {
        return Err("rejected");
    }
    if !newest.block_fits {
        return Err("unsupported_peripherals");
    }
    // Putting back a version the Node lost starts its tries again.
    if is_attempt(newest, applied) && newest.state != State::Applied && attempts >= MAX_ATTEMPTS {
        return Err("retries_spent");
    }
    Ok(())
}

/// Whether sending `newest` again is a try (claimed first, counted against
/// [`MAX_ATTEMPTS`]) rather than putting back on the broker what the Node
/// holds. A version the Node applied and then lost (it reports an older one
/// or none) is a try too, the first of a new count (seventh review P1-01): it
/// goes back to `pending`, so the Node's refusal is kept, a refusal for now is
/// retried and a failed hand-over is tried again without a new connection,
/// while `ever_applied` keeps that the Node held it once. Whether a pump
/// permission is put back still goes by what the Node reports now
/// ([`restorable`]).
#[must_use]
pub const fn is_attempt(newest: Newest<'_>, applied: i64) -> bool {
    applied != newest.version
}

/// Whether the retry may re-send the newest version now: it is pending or
/// refused for now, has tries left, its time has come, and it carries no pump
/// permission (a person sends that again).
#[must_use]
pub fn retryable(newest: Newest<'_>, attempts: i64, due: Option<i64>, now: i64) -> bool {
    let waiting = match newest.state {
        State::Pending => true,
        State::Rejected => transient(newest.rejection),
        _ => false,
    };
    waiting
        && !newest.pump_enabled
        && newest.block_fits
        && attempts < MAX_ATTEMPTS
        && due.is_none_or(|t| t <= now)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn newest(state: State) -> Newest<'static> {
        Newest {
            version: 8,
            state,
            rejection: None,
            pump_enabled: false,
            block_fits: true,
        }
    }

    #[test]
    fn states_round_trip() {
        for s in [
            State::Pending,
            State::Enqueued,
            State::Applied,
            State::Rejected,
            State::Superseded,
        ] {
            assert_eq!(State::parse(s.as_str()), s);
        }
        assert_eq!(State::parse("bogus"), State::Superseded);
    }

    #[test]
    fn restoration_rules() {
        assert_eq!(restorable(newest(State::Enqueued), 7, true, 0), Ok(()));
        assert_eq!(
            restorable(newest(State::Superseded), 7, true, 0),
            Err("superseded")
        );
        assert_eq!(
            restorable(newest(State::Applied), 40, true, 0),
            Err("node_ahead")
        );
        let pump = Newest {
            pump_enabled: true,
            ..newest(State::Enqueued)
        };
        assert_eq!(
            restorable(pump, 7, true, 0),
            Err("unconfirmed_pump_permission")
        );
        assert_eq!(restorable(pump, 40, true, 0), Err("node_ahead"));
        assert_eq!(
            restorable(
                Newest {
                    state: State::Applied,
                    ..pump
                },
                8,
                true,
                0
            ),
            Ok(())
        );
        assert_eq!(
            restorable(
                Newest {
                    state: State::Applied,
                    ..pump
                },
                8,
                false,
                0
            ),
            Err("pump_not_released")
        );
        let refused = |r| Newest {
            rejection: Some(r),
            ..newest(State::Rejected)
        };
        assert_eq!(
            restorable(refused("resources"), 7, true, 0),
            Err("rejected")
        );
        assert_eq!(restorable(refused("watering"), 7, true, 0), Ok(()));
        let unfit = Newest {
            block_fits: false,
            ..newest(State::Enqueued)
        };
        assert_eq!(
            restorable(unfit, 7, true, 0),
            Err("unsupported_peripherals")
        );
        // A connection is a try of an unconfirmed version: spent tries stay
        // spent; a version the Node applied is put back regardless.
        assert_eq!(
            restorable(refused("watering"), 7, true, MAX_ATTEMPTS),
            Err("retries_spent")
        );
        assert_eq!(
            restorable(newest(State::Applied), 8, true, MAX_ATTEMPTS),
            Ok(())
        );
        assert!(is_attempt(newest(State::Enqueued), 7));
        assert!(!is_attempt(newest(State::Applied), 8));
        // Applied once, lost since (the Node reports an older version or
        // none): a try again, the first of a new count, also past the budget.
        for reported in [0, 7] {
            assert!(is_attempt(newest(State::Applied), reported));
            assert_eq!(
                restorable(newest(State::Applied), reported, true, MAX_ATTEMPTS),
                Ok(())
            );
        }
        // A pump permission is put back only where the Node reports it.
        let applied_pump = Newest {
            pump_enabled: true,
            ..newest(State::Applied)
        };
        assert_eq!(
            restorable(applied_pump, 0, true, 0),
            Err("unconfirmed_pump_permission")
        );
    }

    #[test]
    fn retry_rules() {
        assert!(retryable(newest(State::Pending), 0, None, 0));
        assert!(!retryable(newest(State::Enqueued), 0, None, 0));
        assert!(!retryable(newest(State::Applied), 0, None, 0));
        let watering = Newest {
            rejection: Some("watering"),
            ..newest(State::Rejected)
        };
        assert!(retryable(watering, 2, Some(5), 10));
        assert!(!retryable(watering, 2, Some(50), 10), "not yet due");
        assert!(!retryable(watering, MAX_ATTEMPTS, None, 10), "given up");
        let pump = Newest {
            pump_enabled: true,
            ..newest(State::Pending)
        };
        assert!(
            !retryable(pump, 0, None, 0),
            "a pump permission is never retried"
        );
        assert_eq!(retry_delay(0), 60_000);
        assert_eq!(retry_delay(3), 480_000);
        assert_eq!(retry_delay(20), 3_600_000);
    }
}
