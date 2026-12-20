//! Timeline annotations, and read-only access to the pump history they sit next to.
//!
//! Nothing here writes to the watering ledger, the command tables or the device
//! event log. An annotation says what a person or the detector believes. Those
//! tables say what the hardware reported.
#![allow(missing_docs)]
use crate::{EdgeDb, StorageError};
use sqlx::{Row as _, Sqlite, Transaction, sqlite::SqliteRow};

/// The longest span plus uncertainty a stored row can have, so a window query
/// can use the index and still find an event that began before the window.
pub const MAX_REACH_MS: i64 = 14 * 86_400_000;

/// The part of an annotation that can change.
#[derive(Clone, Debug, PartialEq)]
pub struct Content {
    pub event_type: String,
    pub verification: String,
    pub plant_id: Option<String>,
    /// Sensor and measurement point, both or neither.
    pub sensor: Option<(String, String)>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub uncertainty_ms: Option<i64>,
    pub volume_ml: Option<f64>,
    pub note: Option<String>,
    /// A JSON object the caller has checked against the type.
    pub details_json: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Annotation {
    pub annotation_id: String,
    pub device_id: String,
    pub origin: String,
    pub evidence_json: Option<String>,
    pub content: Content,
    pub created_at: i64,
    pub updated_at: i64,
    pub revision: i64,
    pub deleted_at: Option<i64>,
}

#[derive(Debug, PartialEq)]
pub enum Change {
    Saved(Annotation),
    NotFound,
    /// Someone changed it first. Holds the current row.
    Conflict(Annotation),
}

#[derive(Clone, Debug)]
pub struct Revision {
    pub revision: i64,
    pub action: String,
    pub at: i64,
    pub snapshot_json: String,
}

fn from_row(row: &SqliteRow) -> Annotation {
    Annotation {
        annotation_id: row.get("annotation_id"),
        device_id: row.get("device_id"),
        origin: row.get("origin"),
        evidence_json: row.get("evidence_json"),
        content: Content {
            event_type: row.get("event_type"),
            verification: row.get("verification"),
            plant_id: row.get("plant_id"),
            sensor: row
                .get::<Option<String>, _>("sensor_id")
                .zip(row.get("point")),
            started_at: row.get("started_at"),
            ended_at: row.get("ended_at"),
            uncertainty_ms: row.get("uncertainty_ms"),
            volume_ml: row.get("volume_ml"),
            note: row.get("note"),
            details_json: row.get("details_json"),
        },
        created_at: row.get("created_at"),
        updated_at: row.get("updated_at"),
        revision: row.get("revision"),
        deleted_at: row.get("deleted_at"),
    }
}

async fn record(
    tx: &mut Transaction<'_, Sqlite>,
    row: &Annotation,
    action: &str,
) -> Result<(), StorageError> {
    let c = &row.content;
    let snapshot = serde_json::json!({
        "event_type":c.event_type, "verification":c.verification, "plant_id":c.plant_id,
        "sensor_id":c.sensor.as_ref().map(|s| &s.0), "point":c.sensor.as_ref().map(|s| &s.1),
        "started_at":c.started_at, "ended_at":c.ended_at, "uncertainty_ms":c.uncertainty_ms,
        "volume_ml":c.volume_ml, "note":c.note, "details":c.details_json,
    });
    sqlx::query("INSERT INTO annotation_revisions(annotation_id,revision,action,at,snapshot_json) VALUES(?,?,?,?,?)")
        .bind(&row.annotation_id)
        .bind(row.revision)
        .bind(action)
        .bind(row.updated_at)
        .bind(snapshot.to_string())
        .execute(&mut **tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    Ok(())
}

/// Stores a new annotation. `false` when the id already exists, so a repeated
/// request cannot create a second event.
pub async fn create(
    db: &EdgeDb,
    id: &str,
    device: &str,
    content: &Content,
    evidence_json: Option<&str>,
    now: i64,
) -> Result<bool, StorageError> {
    let mut tx = db.begin().await?;
    let (sensor, point) = content.sensor.clone().unzip();
    let row = sqlx::query(
        "INSERT INTO annotations(annotation_id,device_id,plant_id,sensor_id,point,event_type,origin,verification,started_at,ended_at,uncertainty_ms,volume_ml,note,evidence_json,created_at,updated_at,details_json)
         VALUES(?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?15,?16) ON CONFLICT(annotation_id) DO NOTHING RETURNING *",
    )
    .bind(id)
    .bind(device)
    .bind(&content.plant_id)
    .bind(sensor)
    .bind(point)
    .bind(&content.event_type)
    .bind(if evidence_json.is_some() { "detector" } else { "user" })
    .bind(&content.verification)
    .bind(content.started_at)
    .bind(content.ended_at)
    .bind(content.uncertainty_ms)
    .bind(content.volume_ml)
    .bind(&content.note)
    .bind(evidence_json)
    .bind(now)
    .bind(&content.details_json)
    .fetch_optional(&mut *tx)
    .await
    .map_err(StorageError::from_sqlx)?;
    let Some(row) = row else { return Ok(false) };
    record(&mut tx, &from_row(&row), "created").await?;
    tx.commit().await.map_err(StorageError::from_sqlx)?;
    Ok(true)
}

/// Replaces the content if `revision` is still current. `content` of `None`
/// marks the row deleted and keeps what it said.
pub async fn change(
    db: &EdgeDb,
    device: &str,
    id: &str,
    revision: i64,
    content: Option<&Content>,
    action: &str,
    now: i64,
) -> Result<Change, StorageError> {
    let mut tx = db.begin().await?;
    let query = if let Some(c) = content {
        let (sensor, point) = c.sensor.clone().unzip();
        sqlx::query(
            "UPDATE annotations SET event_type=?,verification=?,plant_id=?,sensor_id=?,point=?,started_at=?,ended_at=?,uncertainty_ms=?,volume_ml=?,note=?,details_json=?,updated_at=?,revision=revision+1
             WHERE annotation_id=? AND device_id=? AND revision=? AND deleted_at IS NULL RETURNING *",
        )
        .bind(&c.event_type)
        .bind(&c.verification)
        .bind(&c.plant_id)
        .bind(sensor)
        .bind(point)
        .bind(c.started_at)
        .bind(c.ended_at)
        .bind(c.uncertainty_ms)
        .bind(c.volume_ml)
        .bind(&c.note)
        .bind(&c.details_json)
        .bind(now)
    } else {
        sqlx::query(
            "UPDATE annotations SET deleted_at=?,updated_at=?,revision=revision+1
             WHERE annotation_id=? AND device_id=? AND revision=? AND deleted_at IS NULL RETURNING *",
        )
        .bind(now)
        .bind(now)
    };
    let row = query
        .bind(id)
        .bind(device)
        .bind(revision)
        .fetch_optional(&mut *tx)
        .await
        .map_err(StorageError::from_sqlx)?;
    if let Some(row) = row {
        let row = from_row(&row);
        record(&mut tx, &row, action).await?;
        tx.commit().await.map_err(StorageError::from_sqlx)?;
        return Ok(Change::Saved(row));
    }
    tx.rollback().await.map_err(StorageError::from_sqlx)?;
    Ok(match get(db, device, id).await? {
        Some(row) => Change::Conflict(row),
        None => Change::NotFound,
    })
}

/// One annotation that has not been deleted.
pub async fn get(db: &EdgeDb, device: &str, id: &str) -> Result<Option<Annotation>, StorageError> {
    let row = sqlx::query(
        "SELECT * FROM annotations WHERE annotation_id=? AND device_id=? AND deleted_at IS NULL",
    )
    .bind(id)
    .bind(device)
    .fetch_optional(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(row.as_ref().map(from_row))
}

pub async fn revisions(db: &EdgeDb, id: &str) -> Result<Vec<Revision>, StorageError> {
    let rows = sqlx::query(
        "SELECT revision,action,at,snapshot_json FROM annotation_revisions WHERE annotation_id=? ORDER BY revision DESC LIMIT 100",
    )
    .bind(id)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(rows
        .iter()
        .map(|r| Revision {
            revision: r.get("revision"),
            action: r.get("action"),
            at: r.get("at"),
            snapshot_json: r.get("snapshot_json"),
        })
        .collect())
}

/// Annotations that touch a window, newest first. Dismissed ones are included.
pub async fn in_window(
    db: &EdgeDb,
    device: &str,
    (start, end): (i64, i64),
    limit: i64,
) -> Result<Vec<Annotation>, StorageError> {
    let rows = sqlx::query(
        "SELECT * FROM annotations WHERE device_id=?1 AND deleted_at IS NULL
         AND started_at BETWEEN ?2-?5 AND ?3+?5
         AND started_at-coalesce(uncertainty_ms,0)<=?3
         AND coalesce(ended_at,started_at)+coalesce(uncertainty_ms,0)>=?2
         ORDER BY started_at DESC,annotation_id LIMIT ?4",
    )
    .bind(device)
    .bind(start)
    .bind(end)
    .bind(limit)
    .bind(MAX_REACH_MS)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(rows.iter().map(from_row).collect())
}

/// Whether a device has ever declared or used this sensor and point.
pub async fn sensor_known(
    db: &EdgeDb,
    device: &str,
    sensor: &str,
    point: &str,
) -> Result<bool, StorageError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM device_capabilities WHERE device_id=?1 AND capability_id=?2 AND point=?3)
             OR EXISTS(SELECT 1 FROM measurements WHERE device_id=?1 AND point=?3 AND sensor_id=?2)",
    )
    .bind(device)
    .bind(sensor)
    .bind(point)
    .fetch_one(db.pool())
    .await
    .map_err(StorageError::from_sqlx)
}

/// The one live plant bound to a device, or to one of its sensors. `None` when
/// there is no plant or more than one, because guessing would misattribute.
pub async fn bound_plant(
    db: &EdgeDb,
    device: &str,
    sensor: Option<&str>,
) -> Result<Option<String>, StorageError> {
    let mut plants: Vec<String> = sqlx::query_scalar(
        "SELECT DISTINCT b.plant_id FROM sensor_bindings b JOIN plants p ON p.plant_id=b.plant_id
         WHERE b.device_id=?1 AND p.deleted_at IS NULL AND (?2 IS NULL OR b.sensor_id=?2) LIMIT 2",
    )
    .bind(device)
    .bind(sensor)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(if plants.len() == 1 {
        plants.pop()
    } else {
        None
    })
}

/// A pump run the hardware reported, as the ledgers hold it.
#[derive(Clone, Debug)]
pub struct PumpRun {
    pub id: String,
    /// `commands.kind`. `None` for a dose the device gave on its own.
    pub command_kind: Option<String>,
    pub command_id: Option<String>,
    pub mode: String,
    pub offline: bool,
    pub plant_id: Option<String>,
    pub requested_ml: Option<f64>,
    pub delivered_ml: Option<f64>,
    /// When the command went to the broker, and when it stopped being valid.
    pub sent_at: Option<i64>,
    pub expires_at: Option<i64>,
    /// When Edge received the result, or the device's own time for an offline dose.
    pub reported_at: i64,
    /// For an offline dose, when Edge received it.
    pub replayed_at: Option<i64>,
    /// The device's `command.result`, or the detail of its offline event.
    pub report_json: Option<String>,
}

/// Pump runs in a window, newest first: every ledger row, plus results of runs
/// that never became a watering because they were cut short or calibrated.
///
/// Refused and expired commands are left out. They moved no water.
pub async fn pump_runs(
    db: &EdgeDb,
    device: &str,
    (start, end): (i64, i64),
    limit: i64,
) -> Result<Vec<PumpRun>, StorageError> {
    let rows = sqlx::query(
        "SELECT w.watering_event_id AS id,c.kind AS command_kind,w.command_id,w.mode,
           w.origin='offline_autonomous' AS offline,w.plant_id,w.requested_ml,w.delivered_ml,
           c.published_at AS sent_at,c.expires_at,
           CASE WHEN w.command_id IS NULL THEN w.completed_at ELSE coalesce(r.received_at,w.completed_at) END AS reported_at,
           e.received_at AS replayed_at,coalesce(r.result_json,e.detail_json) AS report_json
         FROM watering_events w
         LEFT JOIN commands c ON c.command_id=w.command_id
         LEFT JOIN command_results r ON r.command_id=w.command_id
         LEFT JOIN device_events e ON e.event_id=w.watering_event_id
         WHERE w.device_id=?1 AND w.completed_at BETWEEN ?2 AND ?3
           -- A replayed dose without a plant is copied once per bound plant.
           -- The original row is the one physical run.
           AND NOT EXISTS(SELECT 1 FROM watering_events s WHERE s.device_id=w.device_id AND s.status='attributed'
             AND w.watering_event_id=s.watering_event_id||':'||w.plant_id)
         UNION ALL
         SELECT r.command_id,c.kind,r.command_id,c.mode,0,c.plant_id,c.requested_ml,NULL,
           c.published_at,c.expires_at,r.received_at,NULL,r.result_json
         FROM command_results r JOIN commands c ON c.command_id=r.command_id
         WHERE r.device_id=?1 AND r.received_at BETWEEN ?2 AND ?3 AND c.kind!='tare'
           AND json_extract(r.result_json,'$.status') IN ('completed','interrupted','failed')
           AND NOT EXISTS(SELECT 1 FROM watering_events w WHERE w.command_id=r.command_id)
         ORDER BY reported_at DESC LIMIT ?4",
    )
    .bind(device)
    .bind(start)
    .bind(end)
    .bind(limit)
    .fetch_all(db.pool())
    .await
    .map_err(StorageError::from_sqlx)?;
    Ok(rows
        .iter()
        .map(|r| PumpRun {
            id: r.get("id"),
            command_kind: r.get("command_kind"),
            command_id: r.get("command_id"),
            mode: r.get("mode"),
            offline: r.get::<Option<i64>, _>("offline") == Some(1),
            plant_id: r.get("plant_id"),
            requested_ml: r.get("requested_ml"),
            delivered_ml: r.get("delivered_ml"),
            sent_at: r.get("sent_at"),
            expires_at: r.get("expires_at"),
            reported_at: r.get("reported_at"),
            replayed_at: r.get("replayed_at"),
            report_json: r.get("report_json"),
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db() -> EdgeDb {
        let db = EdgeDb::in_memory().await.unwrap();
        db.migrate().await.unwrap();
        sqlx::query("INSERT INTO devices(device_id,created_at) VALUES('d',0),('other',0)")
            .execute(db.pool())
            .await
            .unwrap();
        db
    }

    fn watering(at: i64) -> Content {
        Content {
            event_type: "external_watering".into(),
            verification: "user_reported".into(),
            plant_id: None,
            sensor: None,
            started_at: at,
            ended_at: None,
            uncertainty_ms: None,
            volume_ml: Some(250.),
            note: None,
            details_json: None,
        }
    }

    #[tokio::test]
    async fn every_change_is_versioned_and_a_stale_one_is_refused() {
        let db = db().await;
        assert!(
            create(&db, "a", "d", &watering(1000), None, 5)
                .await
                .unwrap()
        );
        assert!(
            !create(&db, "a", "d", &watering(2000), None, 6)
                .await
                .unwrap()
        );
        let mut edited = watering(1500);
        edited.note = Some("after repotting".into());
        let first = change(&db, "d", "a", 1, Some(&edited), "updated", 7)
            .await
            .unwrap();
        let Change::Saved(saved) = first else {
            panic!("{first:?}")
        };
        assert_eq!((saved.revision, saved.created_at), (2, 5));
        assert_eq!(saved.content, edited);
        let stale = change(&db, "d", "a", 1, Some(&watering(9)), "updated", 8).await;
        assert!(matches!(stale, Ok(Change::Conflict(row)) if row.content == edited));
        let elsewhere = change(&db, "other", "a", 2, None, "deleted", 8).await;
        assert_eq!(elsewhere.unwrap(), Change::NotFound);
        let deleted = change(&db, "d", "a", 2, None, "deleted", 9).await;
        assert!(matches!(deleted, Ok(Change::Saved(_))));
        assert!(get(&db, "d", "a").await.unwrap().is_none());
        let left = in_window(&db, "d", (0, 9999), 10).await.unwrap();
        assert!(left.is_empty());
        let history = revisions(&db, "a").await.unwrap();
        let actions: Vec<_> = history.iter().map(|r| r.action.as_str()).collect();
        assert_eq!(actions, ["deleted", "updated", "created"]);
    }

    #[tokio::test]
    async fn the_schema_itself_protects_provenance() {
        let db = db().await;
        create(&db, "u", "d", &watering(1), None, 1).await.unwrap();
        let suspected = Content {
            event_type: "suspected_watering".into(),
            verification: "suspected".into(),
            volume_ml: None,
            ..watering(2)
        };
        create(&db, "s", "d", &suspected, Some("{}"), 1)
            .await
            .unwrap();
        for sql in [
            "UPDATE annotations SET origin='detector' WHERE annotation_id='u'",
            "UPDATE annotations SET evidence_json='{\"rise\":9}' WHERE annotation_id='s'",
            "UPDATE annotations SET verification='user_confirmed' WHERE annotation_id='s'",
            "UPDATE annotations SET event_type='external_watering' WHERE annotation_id='s'",
            "UPDATE annotations SET verification='user_reported' WHERE annotation_id='s'",
            "UPDATE annotations SET deleted_at=1 WHERE annotation_id='s'",
            "DELETE FROM annotations",
            "UPDATE annotation_revisions SET at=0",
            "DELETE FROM annotation_revisions",
        ] {
            let result = sqlx::query(sql).execute(db.pool()).await;
            assert!(result.is_err(), "allowed: {sql}");
        }
        // New types need no schema change, with or without details.
        let storm = Content {
            event_type: "a_type_from_the_future".into(),
            details_json: Some("{\"wind_kmh\":80}".into()),
            volume_ml: None,
            ..watering(5)
        };
        create(&db, "f", "d", &storm, None, 1).await.unwrap();
        let stored = get(&db, "d", "f").await.unwrap().unwrap();
        assert_eq!(stored.content, storm);
        // But a new kind of guess is still a guess, and details are an object.
        for (event_type, details) in [
            ("suspected_frost", None),
            ("storm", Some("[1]")),
            ("storm", Some("wind")),
        ] {
            let claimed = Content {
                event_type: event_type.into(),
                details_json: details.map(Into::into),
                ..storm.clone()
            };
            let result = create(&db, "g", "d", &claimed, None, 1).await;
            assert!(result.is_err(), "allowed: {event_type} {details:?}");
        }
        // A detector cannot claim a confirmed event either.
        let claimed = create(&db, "x", "d", &watering(3), Some("{}"), 1).await;
        assert!(claimed.is_err());
    }

    #[tokio::test]
    async fn a_window_finds_events_that_only_overlap_it() {
        let db = db().await;
        let mut long = watering(1000);
        long.ended_at = Some(5000);
        let mut vague = watering(9000);
        vague.uncertainty_ms = Some(3000);
        for (id, device, content) in [
            ("long", "d", &long),
            ("vague", "d", &vague),
            ("far", "d", &watering(50_000)),
            ("theirs", "other", &watering(4000)),
        ] {
            create(&db, id, device, content, None, 1).await.unwrap();
        }
        let found = in_window(&db, "d", (4500, 6500), 10).await.unwrap();
        let ids: Vec<_> = found.iter().map(|a| a.annotation_id.as_str()).collect();
        assert_eq!(ids, ["vague", "long"]);
    }
}
