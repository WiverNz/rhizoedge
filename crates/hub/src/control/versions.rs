//! The one Hub-side writer of `node_config_versions` states (MOD-11).
//!
//! Each function makes one [`Transition`] and only from the states its
//! [`Transition::from`] lists, so a move is never written in two places and
//! never from a state it does not allow; a version in any other state is left
//! as it is, and the caller learns so. The SQL is built only from the
//! table's own state names (`Transition::from_sql`), never from input, so it
//! is marked safe. The Node's own reports (`Refuse`,
//! `Apply`) are the SQL triggers on `nodes`; the tests below hold both sides
//! to the same table, for every state.

use sqlx::SqliteConnection;

use super::lifecycle::{Newest, State, Transition};

/// [`Transition::Commit`]: the new version, `pending`, its first try one
/// [`super::lifecycle::retry_delay`] after `at`.
///
/// # Errors
/// Storage failures (a version that exists already among them).
#[allow(clippy::too_many_arguments, reason = "one version row")]
pub(crate) async fn commit(
    conn: &mut SqliteConnection,
    node: &str,
    version: i64,
    payload: &str,
    peripherals: bool,
    kind: &str,
    plan_revision: Option<i64>,
    at: i64,
) -> Result<(), sqlx::Error> {
    sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,plan_revision,created_at,next_attempt_at) VALUES(?,?,?,?,?,'pending',?,?,?)")
        .bind(node)
        .bind(version)
        .bind(payload)
        .bind(i64::from(peripherals))
        .bind(kind)
        .bind(plan_revision)
        .bind(at)
        .bind(at + super::lifecycle::retry_delay(0))
        .execute(conn)
        .await?;
    Ok(())
}

/// [`Transition::Enqueue`]. Returns whether it moved (a refusal that
/// arrived meanwhile stands).
///
/// # Errors
/// Storage failures.
pub(crate) async fn enqueue(
    conn: &mut SqliteConnection,
    node: &str,
    version: i64,
) -> Result<bool, sqlx::Error> {
    let t = Transition::Enqueue;
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE node_config_versions SET state='enqueued' WHERE node_id=? AND version=? AND {}",
        t.from_sql()
    )))
    .bind(node)
    .bind(version)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// [`Transition::Claim`]: one more try of `seen`, counted, its next try
/// scheduled, only while it stands as it was read (state, refusal reason and
/// count), so a refusal that changed meanwhile is never tried on the old
/// reading. Returns whether it was claimed.
///
/// # Errors
/// Storage failures.
pub(crate) async fn claim(
    conn: &mut SqliteConnection,
    node: &str,
    seen: Newest<'_>,
    attempts: i64,
    now: i64,
) -> Result<bool, sqlx::Error> {
    let t = Transition::Claim;
    if !t.from().contains(&seen.state) {
        return Ok(false);
    }
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE node_config_versions SET state='pending',attempts=CASE WHEN state='applied' THEN 1 ELSE attempts+1 END,next_attempt_at=? WHERE node_id=? AND version=? AND state=? AND rejection IS ? AND attempts=? AND {}",
        t.from_sql()
    )))
    .bind(now + super::lifecycle::retry_delay(if seen.state == State::Applied { 1 } else { attempts + 1 }))
    .bind(node)
    .bind(seen.version)
    .bind(seen.state.as_str())
    .bind(seen.rejection)
    .bind(attempts)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

/// [`Transition::Withdraw`]: every version that carries a hardware block
/// newer than the one the Node confirmed. Returns how many moved.
///
/// # Errors
/// Storage failures.
pub(crate) async fn withdraw(conn: &mut SqliteConnection, node: &str) -> Result<u64, sqlx::Error> {
    let t = Transition::Withdraw;
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "UPDATE node_config_versions SET state='superseded' WHERE node_id=?1 AND peripherals=1 AND {} AND version>coalesce((SELECT peripherals_confirmed_version FROM nodes WHERE node_id=?1),0)",
        t.from_sql()
    )))
    .bind(node)
    .execute(conn)
    .await?;
    Ok(done.rows_affected())
}

/// [`Transition::TakeBack`]: a version the client queue refused, deleted.
/// Returns whether it was there to take back.
///
/// # Errors
/// Storage failures.
pub(crate) async fn take_back(
    conn: &mut SqliteConnection,
    node: &str,
    version: i64,
) -> Result<bool, sqlx::Error> {
    let t = Transition::TakeBack;
    let done = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM node_config_versions WHERE node_id=? AND version=? AND {}",
        t.from_sql()
    )))
    .bind(node)
    .bind(version)
    .execute(conn)
    .await?;
    Ok(done.rows_affected() == 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;
    use crate::control::lifecycle::State;

    const STATES: [State; 5] = [
        State::Pending,
        State::Enqueued,
        State::Applied,
        State::Rejected,
        State::Superseded,
    ];

    /// One version 7 of node-01 in `state` (a block, beyond what the Node
    /// confirmed), refused for now when `rejected`.
    async fn at(api: &TestApi, state: State) {
        sqlx::query("DELETE FROM node_config_versions WHERE node_id='node-01'")
            .execute(api.db.pool())
            .await
            .unwrap();
        sqlx::query("UPDATE nodes SET status_json=json_remove(coalesce(status_json,'{}'),'$.config_rejected'),applied_config_version=NULL,peripherals_confirmed_version=NULL WHERE node_id='node-01'")
            .execute(api.db.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO node_config_versions(node_id,version,payload_json,peripherals,kind,state,rejection,created_at) VALUES('node-01',7,'{}',1,'change',?,?,1)")
            .bind(state.as_str())
            .bind((state == State::Rejected).then_some("watering"))
            .execute(api.db.pool())
            .await
            .unwrap();
    }

    async fn state(api: &TestApi) -> Option<State> {
        sqlx::query_scalar::<_, String>(
            "SELECT state FROM node_config_versions WHERE node_id='node-01' AND version=7",
        )
        .fetch_optional(api.db.pool())
        .await
        .unwrap()
        .map(|s| State::parse(&s))
    }

    /// Makes `t` on version 7 the way its owner makes it.
    async fn make(api: &TestApi, t: Transition, from: State) {
        let mut conn = api.db.pool().acquire().await.unwrap();
        match t {
            Transition::Commit => unreachable!("no predecessor"),
            Transition::Enqueue => {
                enqueue(&mut conn, "node-01", 7).await.unwrap();
            }
            Transition::Claim => {
                let seen = Newest {
                    version: 7,
                    state: from,
                    rejection: (from == State::Rejected).then_some("watering"),
                    pump_enabled: false,
                    block_fits: true,
                };
                claim(&mut conn, "node-01", seen, 0, 0).await.unwrap();
            }
            Transition::Withdraw => {
                withdraw(&mut conn, "node-01").await.unwrap();
            }
            Transition::TakeBack => {
                take_back(&mut conn, "node-01", 7).await.unwrap();
            }
            Transition::Refuse => {
                // A different reason, so a stored refusal is replaced.
                sqlx::query("UPDATE nodes SET status_json=json_set(coalesce(status_json,'{}'),'$.config_rejected',json('{\"config_version\":7,\"reason\":\"resources\"}')) WHERE node_id='node-01'")
                    .execute(&mut *conn)
                    .await
                    .unwrap();
            }
            Transition::Apply => {
                sqlx::query("UPDATE nodes SET applied_config_version=7 WHERE node_id='node-01'")
                    .execute(&mut *conn)
                    .await
                    .unwrap();
            }
        }
    }

    /// Every transition from every state, through its one owner (the Hub's
    /// functions here, the Node's triggers): it moves exactly from the
    /// states the table lists, to the state it names, and changes nothing
    /// from any other.
    #[tokio::test]
    async fn every_move_starts_only_where_the_table_allows() {
        let api = TestApi::start().await;
        api.with_node().await;
        for t in Transition::ALL {
            if t == Transition::Commit {
                continue;
            }
            for from in STATES {
                at(&api, from).await;
                make(&api, t, from).await;
                let expected = if t.from().contains(&from) {
                    t.to()
                } else {
                    Some(from)
                };
                assert_eq!(state(&api).await, expected, "{t:?} from {from:?}");
            }
        }
    }

    #[tokio::test]
    async fn a_commit_is_pending_with_its_first_try_one_delay_later() {
        let api = TestApi::start().await;
        api.with_node().await;
        let mut conn = api.db.pool().acquire().await.unwrap();
        commit(&mut conn, "node-01", 9, "{}", false, "change", None, 1_000)
            .await
            .unwrap();
        let (state, next): (String, i64) = sqlx::query_as(
            "SELECT state,next_attempt_at FROM node_config_versions WHERE node_id='node-01' AND version=9",
        )
        .fetch_one(&mut *conn)
        .await
        .unwrap();
        assert_eq!(state, "pending");
        assert_eq!(next, 1_000 + crate::control::lifecycle::retry_delay(0));
        assert!(
            commit(&mut conn, "node-01", 9, "{}", false, "change", None, 1_000)
                .await
                .is_err(),
            "a version is committed once"
        );
    }

    /// The refused trigger keeps a refusal whose reason did not change: the
    /// one case the table's `rejected` entry for `Refuse` excludes.
    #[tokio::test]
    async fn the_same_refusal_again_changes_nothing() {
        let api = TestApi::start().await;
        api.with_node().await;
        at(&api, State::Rejected).await;
        sqlx::query("UPDATE node_config_versions SET rejection='resources' WHERE node_id='node-01' AND version=7")
            .execute(api.db.pool())
            .await
            .unwrap();
        make(&api, Transition::Refuse, State::Rejected).await;
        let reason: Option<String> = sqlx::query_scalar(
            "SELECT rejection FROM node_config_versions WHERE node_id='node-01' AND version=7",
        )
        .fetch_one(api.db.pool())
        .await
        .unwrap();
        assert_eq!(reason.as_deref(), Some("resources"));
    }
}
