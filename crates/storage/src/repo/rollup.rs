//! Tiered telemetry storage: 1 and 15 minute summaries of raw measurements.
//!
//! # Each raw row is counted exactly once
//!
//! Progress is the highest raw `id` summarized, stored in the same transaction as
//! the summaries. `id` only grows and SQLite has one writer, so a crash, a
//! restart or a clock that steps backwards can neither skip nor repeat a row.
//!
//! # Nothing is deleted before it is summarized
//!
//! [`prune`] removes a raw row only when its id is at or below that progress, and
//! both tiers are written together. It first records from when a tier is
//! complete, so a reader never mistakes a half deleted day for a gap.
//!
//! Quality, calibration and origin are part of a stream's identity. A fault or a
//! suspect reading therefore stays its own row with its own count, and no mean is
//! ever taken across a calibration change.
#![allow(missing_docs)]
use crate::{HubDb, StorageError};
use sqlx::Row as _;

pub const MINUTE: i64 = 60;
pub const QUARTER_HOUR: i64 = 900;
const DAY_MS: i64 = 86_400_000;

/// Raw rows per transaction. Small enough that ingestion waits for milliseconds.
const ROLL_UP: i64 = 10_000;
const PRUNE: i64 = 5_000;

/// Progress and what each tier still holds, as UTC milliseconds.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct State {
    pub rolled_up_id: i64,
    /// From this instant on, the tier is complete. 0 means nothing was deleted.
    pub raw_from: i64,
    pub minute_from: i64,
    pub quarter_from: i64,
}

/// How long to keep each tier, in days. 0 keeps a summary tier for ever.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Keep {
    pub raw_days: u32,
    pub minute_days: u32,
    pub quarter_hour_days: u32,
}

/// One summary row with the stream it belongs to.
#[derive(Clone, Debug, PartialEq)]
pub struct Cell {
    pub sensor_id: Option<String>,
    pub unit: String,
    pub quality: String,
    pub calibration_ref: Option<String>,
    pub origin: String,
    /// Stored rows, and those of them that carry a value.
    pub rows: i64,
    pub valid: i64,
    pub sum: f64,
    pub min: f64,
    pub max: f64,
    pub first_at: i64,
    pub last_at: i64,
    /// Silences longer than 1.5 telemetry intervals inside the bucket.
    pub breaks: i64,
}

pub async fn state(db: &HubDb) -> Result<State, StorageError> {
    let row = sqlx::query("SELECT * FROM telemetry_storage WHERE singleton=1")
        .fetch_one(db.pool())
        .await
        .map_err(StorageError::from_sqlx)?;
    Ok(State {
        rolled_up_id: row.get("rolled_up_id"),
        raw_from: row.get("raw_from"),
        minute_from: row.get("minute_from"),
        quarter_from: row.get("quarter_from"),
    })
}

/// When the oldest raw row that is not summarized yet was received.
pub async fn pending_from(db: &HubDb, state: &State) -> Result<Option<i64>, StorageError> {
    // By row id. The time index would be read to its end when nothing is pending.
    sqlx::query_scalar("SELECT min(received_at) FROM measurements NOT INDEXED WHERE id>?")
        .bind(state.rolled_up_id)
        .fetch_one(db.pool())
        .await
        .map_err(StorageError::from_sqlx)
}

/// Summarizes the next raw rows. Returns how many, 0 when there are none left.
pub async fn roll_up(db: &HubDb) -> Result<i64, StorageError> {
    let mut tx = db.begin().await?;
    // Taking the write lock first makes the range below final.
    sqlx::query("UPDATE telemetry_storage SET rolled_up_id=rolled_up_id WHERE singleton=1")
        .execute(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    let (from, to, rows): (i64, Option<i64>, i64) = sqlx::query_as(
        "SELECT (SELECT rolled_up_id FROM telemetry_storage),max(id),count(*) FROM (
           SELECT id FROM measurements WHERE id>(SELECT rolled_up_id FROM telemetry_storage) ORDER BY id LIMIT ?)",
    )
    .bind(ROLL_UP)
    .fetch_one(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    let Some(to) = to else { return Ok(0) };
    sqlx::query(
        "INSERT OR IGNORE INTO measurement_streams(node_id,point,kind,sensor_id,unit,quality,calibration_ref,origin)
         SELECT DISTINCT node_id,point,kind,coalesce(sensor_id,''),unit,quality,coalesce(calibration_ref,''),origin
         FROM measurements WHERE id>? AND id<=?",
    )
    .bind(from)
    .bind(to)
    .execute(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    for seconds in [MINUTE, QUARTER_HOUR] {
        sqlx::query(
            "INSERT INTO measurement_rollups(resolution_s,stream_id,bucket_at,n,valid,sum,min,max,first_at,last_at,breaks)
             SELECT ?1,stream_id,bucket,count(*),count(v),coalesce(sum(v),0),min(v),max(v),min(t),max(t),
               sum(coalesce(t-before>silence AND before>=bucket,0))
             FROM (
               SELECT s.stream_id,m.received_at AS t,m.received_at/(?1*1000)*(?1*1000) AS bucket,
                 coalesce(m.value_num,m.value_bool) AS v,
                 coalesce(d.telemetry_interval_seconds,300)*1500 AS silence,
                 lag(m.received_at) OVER (PARTITION BY s.stream_id ORDER BY m.received_at,m.id) AS before
               FROM measurements m
               JOIN measurement_streams s ON s.node_id=m.node_id AND s.point=m.point AND s.kind=m.kind
                 AND s.sensor_id=coalesce(m.sensor_id,'') AND s.unit=m.unit AND s.quality=m.quality
                 AND s.calibration_ref=coalesce(m.calibration_ref,'') AND s.origin=m.origin
               LEFT JOIN nodes d ON d.node_id=m.node_id
               WHERE m.id>?2 AND m.id<=?3)
             GROUP BY stream_id,bucket
             ON CONFLICT(resolution_s,stream_id,bucket_at) DO UPDATE SET
               -- The silence between two passes counts like one inside a pass.
               breaks=breaks+excluded.breaks+(excluded.first_at-last_at>coalesce((
                 SELECT d.telemetry_interval_seconds FROM nodes d JOIN measurement_streams s ON s.node_id=d.node_id
                 WHERE s.stream_id=excluded.stream_id),300)*1500),
               n=n+excluded.n,valid=valid+excluded.valid,sum=sum+excluded.sum,
               min=coalesce(min(min,excluded.min),min,excluded.min),max=coalesce(max(max,excluded.max),max,excluded.max),
               first_at=min(first_at,excluded.first_at),last_at=max(last_at,excluded.last_at)",
        )
        .bind(seconds)
        .bind(from)
        .bind(to)
        .execute(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    }
    sqlx::query("UPDATE telemetry_storage SET rolled_up_id=? WHERE singleton=1")
        .bind(to)
        .execute(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(rows)
}

/// Deletes up to one batch per tier that is past its time. Returns the rows
/// removed as (raw, summaries). Call again while either is above 0.
pub async fn prune(db: &HubDb, keep: Keep, now: i64) -> Result<(u64, u64), StorageError> {
    // On a quarter hour, so no summary bucket straddles the edge of a tier.
    let before = |days: u32| {
        if days == 0 {
            return 0;
        }
        let at = now.saturating_sub(i64::from(days) * DAY_MS).max(0);
        at - at % (QUARTER_HOUR * 1000)
    };
    let (raw, minute, quarter) = (
        before(keep.raw_days),
        before(keep.minute_days),
        before(keep.quarter_hour_days),
    );
    // Say so before deleting. These only ever move forward.
    sqlx::query(
        "UPDATE telemetry_storage SET raw_from=max(raw_from,?),minute_from=max(minute_from,?),quarter_from=max(quarter_from,?) WHERE singleton=1",
    )
    .bind(raw)
    .bind(minute)
    .bind(quarter)
    .execute(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    let state = state(db).await?;
    let deleted_raw = sqlx::query(
        "DELETE FROM measurements WHERE id IN (
           SELECT id FROM measurements INDEXED BY idx_meas_time WHERE received_at<? AND id<=? ORDER BY received_at LIMIT ?)",
    )
    .bind(raw)
    .bind(state.rolled_up_id)
    .bind(PRUNE)
    .execute(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?
    .rows_affected();
    let mut deleted = 0;
    for (seconds, from) in [(MINUTE, minute), (QUARTER_HOUR, quarter)] {
        if from == 0 {
            continue;
        }
        let streams: Vec<i64> = sqlx::query_scalar("SELECT stream_id FROM measurement_streams")
            .fetch_all(db.pool())
            .await
            .map_err(StorageError::from_sqlx)?;
        for stream in streams {
            deleted += sqlx::query(
                "DELETE FROM measurement_rollups WHERE resolution_s=?1 AND stream_id=?2 AND bucket_at IN (
                   SELECT bucket_at FROM measurement_rollups WHERE resolution_s=?1 AND stream_id=?2 AND bucket_at<?3
                   ORDER BY bucket_at LIMIT ?4)",
            )
            .bind(seconds)
            .bind(stream)
            .bind(from)
            .bind(PRUNE)
            .execute(db.pool())
            .await
            .map_err(StorageError::from_sqlx)?
            .rows_affected();
        }
    }
    Ok((deleted_raw, deleted))
}

/// Summaries with a bucket in `from..to`, in time order, of one point and kind.
pub async fn cells(
    db: &HubDb,
    seconds: i64,
    (node, point, kind): (&str, &str, &str),
    (from, to): (i64, i64),
) -> Result<Vec<Cell>, StorageError> {
    let rows = sqlx::query(
        "SELECT s.sensor_id,s.unit,s.quality,s.calibration_ref,s.origin,r.n,r.valid,r.sum,r.min,r.max,r.first_at,r.last_at,r.breaks
         FROM measurement_streams s CROSS JOIN measurement_rollups r
         WHERE s.node_id=? AND s.point=? AND s.kind=?
           AND r.resolution_s=? AND r.stream_id=s.stream_id AND r.bucket_at>=? AND r.bucket_at<?
         ORDER BY r.first_at,s.stream_id",
    )
    .bind(node)
    .bind(point)
    .bind(kind)
    .bind(seconds)
    .bind(from)
    .bind(to)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    let some = |text: String| (!text.is_empty()).then_some(text);
    Ok(rows
        .iter()
        .map(|r| Cell {
            sensor_id: some(r.get("sensor_id")),
            unit: r.get("unit"),
            quality: r.get("quality"),
            calibration_ref: some(r.get("calibration_ref")),
            origin: r.get("origin"),
            rows: r.get("n"),
            valid: r.get("valid"),
            sum: r.get("sum"),
            min: r.get::<Option<f64>, _>("min").unwrap_or_default(),
            max: r.get::<Option<f64>, _>("max").unwrap_or_default(),
            first_at: r.get("first_at"),
            last_at: r.get("last_at"),
            breaks: r.get("breaks"),
        })
        .collect())
}

/// Every (point, kind) with stored telemetry, summarized or not yet.
pub async fn quantities(db: &HubDb, node: &str) -> Result<Vec<(String, String)>, StorageError> {
    sqlx::query_as(
        // Steps from one pair to the next in the index, without reading rows.
        "WITH RECURSIVE p(point) AS (
           SELECT min(point) FROM measurements WHERE node_id=?1
           UNION ALL
           SELECT (SELECT min(m.point) FROM measurements m WHERE m.node_id=?1 AND m.point>p.point)
           FROM p WHERE p.point IS NOT NULL),
         q(point,kind) AS (
           SELECT point,(SELECT min(m.kind) FROM measurements m WHERE m.node_id=?1 AND m.point=p.point)
           FROM p WHERE point IS NOT NULL
           UNION ALL
           SELECT point,(SELECT min(m.kind) FROM measurements m
             WHERE m.node_id=?1 AND m.point=q.point AND m.kind>q.kind)
           FROM q WHERE kind IS NOT NULL)
         SELECT point,kind FROM q WHERE kind IS NOT NULL
         UNION SELECT point,kind FROM measurement_streams WHERE node_id=?1 ORDER BY 1,2",
    )
    .bind(node)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)
}

/// When the oldest stored sample of a point and kind was received.
pub async fn first_sample(
    db: &HubDb,
    (node, point, kind): (&str, &str, &str),
) -> Result<Option<i64>, StorageError> {
    sqlx::query_scalar(
        "SELECT min(at) FROM (
           SELECT min(received_at) AS at FROM measurements WHERE node_id=?1 AND point=?2 AND kind=?3
           UNION ALL
           SELECT (SELECT r.first_at FROM measurement_rollups r
                   WHERE r.resolution_s=900 AND r.stream_id=s.stream_id ORDER BY r.bucket_at LIMIT 1)
           FROM measurement_streams s WHERE s.node_id=?1 AND s.point=?2 AND s.kind=?3)",
    )
    .bind(node)
    .bind(point)
    .bind(kind)
    .fetch_one(db.pool())
    .await
    .map_err(StorageError::from_sqlx)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> HubDb {
        let db = HubDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        sqlx::query(
            "INSERT INTO nodes(node_id,created_at,telemetry_interval_seconds) VALUES('d',0,10)",
        )
        .execute(db.pool())
        .await
        .unwrap();
        db
    }

    async fn insert(db: &HubDb, at: i64, value: Option<f64>, quality: &str) {
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id) VALUES('d','s','p','soil_ec',?,'us_cm',?,?,'b')")
            .bind(value)
            .bind(quality)
            .bind(at)
            .execute(db.pool())
            .await
            .unwrap();
    }

    async fn all(db: &HubDb, seconds: i64) -> Vec<Cell> {
        cells(db, seconds, ("d", "p", "soil_ec"), (0, i64::MAX))
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn passes_add_up_and_keep_quality_spread_and_silence() {
        let db = db().await;
        // One minute, summarized in three passes.
        insert(&db, 0, Some(10.), "ok").await;
        insert(&db, 10_000, Some(90.), "ok").await;
        assert_eq!(roll_up(&db).await.unwrap(), 2);
        insert(&db, 20_000, None, "fault").await;
        insert(&db, 30_000, Some(5.), "suspect").await;
        insert(&db, 50_000, Some(20.), "ok").await; // 40 s after the last ok row.
        assert_eq!(roll_up(&db).await.unwrap(), 3);
        assert_eq!(roll_up(&db).await.unwrap(), 0, "nothing twice");
        // The clock stepped back. The row still counts.
        insert(&db, 5_000, Some(30.), "ok").await;
        assert_eq!(roll_up(&db).await.unwrap(), 1);
        for seconds in [MINUTE, QUARTER_HOUR] {
            let cells = all(&db, seconds).await;
            let seen: Vec<_> = cells
                .iter()
                .map(|c| (c.quality.as_str(), c.rows, c.valid, c.sum, c.min, c.max))
                .collect();
            assert_eq!(
                seen,
                [
                    ("ok", 4, 4, 150., 10., 90.),
                    ("fault", 1, 0, 0., 0., 0.),
                    ("suspect", 1, 1, 5., 5., 5.)
                ]
            );
            assert_eq!((cells[0].first_at, cells[0].last_at), (0, 50_000));
            assert_eq!(cells[0].breaks, 1, "the silence between two passes");
        }
    }

    #[tokio::test]
    async fn raw_rows_go_only_after_both_summaries_have_them() {
        let db = db().await;
        for minute in 0..60 {
            insert(&db, minute * 60_000, Some(minute as f64), "ok").await;
        }
        let keep = Keep {
            raw_days: 1,
            minute_days: 2,
            quarter_hour_days: 0,
        };
        let now = 40 * DAY_MS;
        assert_eq!(prune(&db, keep, now).await.unwrap(), (0, 0), "not yet");
        roll_up(&db).await.unwrap();
        insert(&db, 61 * 60_000, Some(1000.), "ok").await; // Not summarized.
        assert_eq!(prune(&db, keep, now).await.unwrap(), (60, 60));
        let left: Vec<f64> = sqlx::query_scalar("SELECT value_num FROM measurements")
            .fetch_all(db.pool())
            .await
            .unwrap();
        assert_eq!(left, [1000.]);
        assert!(all(&db, MINUTE).await.is_empty());
        let quarters = all(&db, QUARTER_HOUR).await;
        assert_eq!(quarters.len(), 4, "kept for ever");
        assert_eq!(quarters.iter().map(|c| c.rows).sum::<i64>(), 60);
        assert_eq!(quarters.iter().map(|c| c.sum).sum::<f64>(), 1770.);
        let state = state(&db).await.unwrap();
        assert_eq!((state.raw_from, state.quarter_from), (39 * DAY_MS, 0));
        // A longer setting later does not claim data that is gone.
        let longer = Keep {
            raw_days: 30,
            ..keep
        };
        prune(&db, longer, now).await.unwrap();
        assert_eq!(super::state(&db).await.unwrap().raw_from, 39 * DAY_MS);
        assert_eq!(
            first_sample(&db, ("d", "p", "soil_ec")).await.unwrap(),
            Some(0)
        );
        assert_eq!(
            quantities(&db, "d").await.unwrap(),
            [("p".to_owned(), "soil_ec".to_owned())]
        );
    }
}
