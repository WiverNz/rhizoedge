//! Photos of plants on their way to the Cloud (PRD 132).
//!
//! One durable row per photo in `photo_sync` says what the Cloud must do next:
//! upload a version, or delete. An upload, a replacement and a deletion on the
//! Hub each rewrite that row in the same transaction as the change, so nothing
//! is lost across a restart, and a deletion replaces an upload that never
//! left. A row already synced with the same checksum is not queued again, and
//! the Cloud stores by photo and checksum, so a repeat is never a second copy.
//!
//! Like the event outbox this runs apart from every control path: a Cloud
//! that is away delays photos and nothing else. In the prototype photos are
//! sent without asking the owner; asking first is M14-017, before any public
//! release.
#![allow(missing_docs)]
use rhizo_cloud_client::{CloudClient, CloudError, PhotoUpload};
use rhizo_storage::HubDb;
use rhizo_telemetry::{Classify, FailureKind};
use sqlx::{Row as _, SqliteConnection};
use std::time::Duration;
use tokio::sync::watch;

/// Only photos of plants are sent.
pub const SUBJECT: &str = "plant";
/// Rows handled in one pass.
const PASS: i64 = 8;
/// The longest wait before trying a row again.
const MAX_DELAY_MS: i64 = 3_600_000;

/// Asks for the upload of the current version of a photo.
///
/// # Errors
/// The database error.
pub async fn queue_upload(
    tx: &mut SqliteConnection,
    photo_id: &str,
    sha256: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    queue(tx, photo_id, "upload", Some(sha256), now).await
}

/// Asks for the deletion of a photo in the Cloud. It replaces an upload that
/// has not happened.
///
/// # Errors
/// The database error.
pub async fn queue_delete(
    tx: &mut SqliteConnection,
    photo_id: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    queue(tx, photo_id, "delete", None, now).await
}

async fn queue(
    tx: &mut SqliteConnection,
    photo_id: &str,
    action: &str,
    sha256: Option<&str>,
    now: i64,
) -> Result<(), sqlx::Error> {
    // The same action for the same version, already done, is not done again.
    sqlx::query(
        "INSERT INTO photo_sync(photo_id,action,sha256,state,attempts,next_attempt_at,queued_at)
         VALUES(?1,?2,?3,'pending',0,?4,?4)
         ON CONFLICT(photo_id) DO UPDATE SET action=excluded.action, sha256=excluded.sha256,
             state='pending', attempts=0, next_attempt_at=excluded.next_attempt_at,
             last_error=NULL, queued_at=excluded.queued_at, synced_at=NULL
         WHERE NOT (photo_sync.state='synced' AND photo_sync.action=excluded.action
             AND photo_sync.sha256 IS excluded.sha256)",
    )
    .bind(photo_id)
    .bind(action)
    .bind(sha256)
    .bind(now)
    .execute(&mut *tx)
    .await?;
    Ok(())
}

/// Queues every photo of a plant that was never queued, such as those taken
/// before the Cloud was switched on.
///
/// # Errors
/// The database error.
pub async fn backfill(db: &HubDb, now: i64) -> Result<u64, sqlx::Error> {
    Ok(sqlx::query(
        "INSERT OR IGNORE INTO photo_sync(photo_id,action,sha256,state,attempts,next_attempt_at,queued_at)
         SELECT photo_id,'upload',sha256,'pending',0,?1,?1 FROM photos WHERE subject_kind='plant'",
    )
    .bind(now)
    .execute(db.pool())
    .await?
    .rows_affected())
}

/// How long to wait after `attempts` failures: 5 s doubling to an hour.
#[must_use]
pub fn delay_ms(attempts: i64) -> i64 {
    let step = u32::try_from(attempts.clamp(0, 20)).unwrap_or(20);
    5_000i64.saturating_mul(1i64 << step).min(MAX_DELAY_MS)
}

/// What one row was, at the moment it was read.
struct Due {
    photo_id: String,
    action: String,
    queued_at: i64,
    attempts: i64,
}

async fn send(db: &HubDb, client: &CloudClient, due: &Due) -> Result<(), CloudError> {
    if due.action == "delete" {
        return client.delete_photo(&due.photo_id).await;
    }
    let row = sqlx::query(
        "SELECT p.subject_id, p.sha256, p.taken_at, p.width, p.height, d.bytes
         FROM photos p JOIN photo_data d ON d.photo_id=p.photo_id AND d.variant='full'
         WHERE p.photo_id=? AND p.subject_kind='plant'",
    )
    .bind(&due.photo_id)
    .fetch_optional(db.pool())
    .await
    .map_err(|e| CloudError::Invalid(e.to_string()))?;
    // Gone since: its deletion is queued in the same transaction, so there is
    // nothing left to upload.
    let Some(row) = row else { return Ok(()) };
    let taken_at = rhizo_cloud_client::millis_to_rfc3339(row.get("taken_at"))
        .map_err(|e| CloudError::Invalid(e.to_string()))?;
    let bytes: Vec<u8> = row.get("bytes");
    client
        .put_photo(&PhotoUpload {
            photo_id: &due.photo_id,
            plant_id: row.get("subject_id"),
            sha256: row.get("sha256"),
            taken_at: &taken_at,
            width: u32::try_from(row.get::<i64, _>("width")).unwrap_or(0),
            height: u32::try_from(row.get::<i64, _>("height")).unwrap_or(0),
            bytes: &bytes,
        })
        .await
}

/// One pass over the rows that are due. Returns how many were handled.
///
/// # Errors
/// A database error; a Cloud error only changes the row.
pub async fn pass(db: &HubDb, client: &CloudClient, now: i64) -> Result<usize, sqlx::Error> {
    let rows = sqlx::query(
        "SELECT photo_id, action, queued_at, attempts FROM photo_sync
         WHERE state='pending' AND next_attempt_at<=? ORDER BY next_attempt_at LIMIT ?",
    )
    .bind(now)
    .bind(PASS)
    .fetch_all(db.pool())
    .await?;
    let due: Vec<Due> = rows
        .iter()
        .map(|r| Due {
            photo_id: r.get("photo_id"),
            action: r.get("action"),
            queued_at: r.get("queued_at"),
            attempts: r.get("attempts"),
        })
        .collect();
    for item in &due {
        let result = send(db, client, item).await;
        // `queued_at` guards against a change queued while this one was sent:
        // that newer wish stays pending.
        let (state, next, error) = match &result {
            Ok(()) => ("synced", now, None),
            Err(e) if e.classify() == FailureKind::Permanent => {
                ("rejected", now, Some(e.to_string()))
            }
            Err(e) => (
                "pending",
                now.saturating_add(delay_ms(item.attempts)),
                Some(e.to_string()),
            ),
        };
        match &result {
            Ok(()) => {
                tracing::info!(photo_id = %item.photo_id, action = %item.action, "photo synced with the Cloud")
            }
            Err(e) => {
                tracing::warn!(photo_id = %item.photo_id, action = %item.action, error = %e, state, "photo not synced")
            }
        }
        sqlx::query(
            "UPDATE photo_sync SET state=?, attempts=attempts+1, next_attempt_at=?, last_error=?,
                 synced_at=CASE WHEN ?='synced' THEN ? ELSE NULL END
             WHERE photo_id=? AND queued_at=?",
        )
        .bind(state)
        .bind(next)
        .bind(error)
        .bind(state)
        .bind(now)
        .bind(&item.photo_id)
        .bind(item.queued_at)
        .execute(db.pool())
        .await?;
    }
    Ok(due.len())
}

/// The supervised task.
///
/// # Errors
/// A database error, after which the supervisor restarts it.
pub async fn run(
    db: HubDb,
    client: CloudClient,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    mut shutdown: watch::Receiver<bool>,
) -> Result<(), String> {
    let queued = backfill(&db, clock.now().timestamp_millis())
        .await
        .map_err(|e| e.to_string())?;
    if queued > 0 {
        tracing::info!(queued, "queued earlier plant photos for the Cloud");
    }
    loop {
        if *shutdown.borrow() {
            return Ok(());
        }
        let handled = pass(&db, &client, clock.now().timestamp_millis())
            .await
            .map_err(|e| e.to_string())?;
        let wait = if handled > 0 {
            Duration::from_millis(50)
        } else {
            Duration::from_secs(2)
        };
        tokio::select! {
            r = shutdown.changed() => if r.is_err() || *shutdown.borrow() { return Ok(()) },
            () = tokio::time::sleep(wait) => {}
        }
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;
    use axum::{
        Router,
        body::Body,
        extract::{Path, State},
        http::{Request, StatusCode},
        routing::put,
    };
    use std::sync::{Arc, Mutex};

    #[test]
    fn retries_slow_down_to_an_hour() {
        assert_eq!(delay_ms(0), 5_000);
        assert_eq!(delay_ms(1), 10_000);
        assert_eq!(delay_ms(30), MAX_DELAY_MS);
    }

    /// A Cloud that answers 503 the first `fail` times, then 200, and records
    /// every request as "METHOD photo-id sha".
    #[derive(Clone, Default)]
    struct Fake {
        seen: Arc<Mutex<Vec<String>>>,
        fail: Arc<Mutex<u32>>,
        status: Arc<Mutex<u16>>,
    }

    async fn fake_cloud(fake: Fake) -> String {
        async fn any(
            State(f): State<Fake>,
            Path((_, id)): Path<(String, String)>,
            request: Request<Body>,
        ) -> StatusCode {
            let sha = request
                .headers()
                .get("x-rhizo-sha256")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-")
                .to_owned();
            f.seen
                .lock()
                .unwrap()
                .push(format!("{} {id} {sha}", request.method()));
            let mut fail = f.fail.lock().unwrap();
            if *fail > 0 {
                *fail -= 1;
                return StatusCode::SERVICE_UNAVAILABLE;
            }
            StatusCode::from_u16(*f.status.lock().unwrap()).unwrap()
        }
        let app = Router::new()
            .route("/api/v1/hubs/{hub}/photos/{id}", put(any).delete(any))
            .with_state(fake);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        format!("http://{address}/")
    }

    fn jpeg() -> Vec<u8> {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            8,
            8,
            image::Rgb([9, 99, 9]),
        ));
        let mut out = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut out),
                image::ImageFormat::Jpeg,
            )
            .unwrap();
        out
    }

    async fn upload(api: &TestApi, plant: &str) -> String {
        let (status, photo) = api
            .send(
                Request::post(format!(
                    "/api/v1/photos?subject_kind=plant&subject_id={plant}"
                ))
                .header("content-type", "image/jpeg")
                .body(Body::from(jpeg()))
                .unwrap(),
            )
            .await;
        assert_eq!(status, StatusCode::CREATED, "{photo}");
        photo["photo_id"].as_str().unwrap().to_owned()
    }

    async fn state(api: &TestApi, id: &str) -> (String, String, i64) {
        sqlx::query_as("SELECT action, state, attempts FROM photo_sync WHERE photo_id=?")
            .bind(id)
            .fetch_one(api.db.pool())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn photos_reach_the_cloud_once_and_deletions_follow() {
        let api = TestApi::start().await;
        api.plant("basil-01").await;
        let fake = Fake::default();
        *fake.status.lock().unwrap() = 200;
        *fake.fail.lock().unwrap() = 1;
        let client = CloudClient::new(
            &fake_cloud(fake.clone()).await,
            "test-hub",
            Duration::from_secs(5),
        )
        .unwrap();
        let t0 = api.clock.now().timestamp_millis();

        let first = upload(&api, "basil-01").await;
        // The Cloud is away: the photo waits, and is not tried again too soon.
        assert_eq!(pass(&api.db, &client, t0).await.unwrap(), 1);
        assert_eq!(
            state(&api, &first).await,
            ("upload".into(), "pending".into(), 1)
        );
        assert_eq!(pass(&api.db, &client, t0 + 1_000).await.unwrap(), 0);
        assert_eq!(pass(&api.db, &client, t0 + 6_000).await.unwrap(), 1);
        assert_eq!(state(&api, &first).await.1, "synced");
        // Synced: nothing is sent again, also not after a backfill.
        backfill(&api.db, t0).await.unwrap();
        assert_eq!(pass(&api.db, &client, t0 + 60_000).await.unwrap(), 0);
        let (_, photo) = api
            .get("/api/v1/photos?subject_kind=plant&subject_id=basil-01")
            .await;
        assert_eq!(photo["photos"][0]["cloud"], "synced");

        // Deleted on the Hub: deleted in the Cloud.
        api.delete(&format!("/api/v1/photos/{first}")).await;
        assert_eq!(pass(&api.db, &client, t0 + 70_000).await.unwrap(), 1);
        assert_eq!(
            state(&api, &first).await,
            ("delete".into(), "synced".into(), 1)
        );

        // Uploaded and deleted while the Cloud was not asked: only a deletion goes.
        let second = upload(&api, "basil-01").await;
        api.delete(&format!("/api/v1/photos/{second}")).await;
        assert_eq!(pass(&api.db, &client, t0 + 80_000).await.unwrap(), 1);
        let seen = fake.seen.lock().unwrap().clone();
        let methods: Vec<&str> = seen.iter().map(|s| s.split(' ').next().unwrap()).collect();
        assert_eq!(methods, ["PUT", "PUT", "DELETE", "DELETE"]);
        assert!(seen[3].contains(&second));
        // A photo of hardware is never sent.
        assert!(!seen.iter().any(|s| s.contains("equipment")));
    }

    #[tokio::test]
    async fn the_status_says_whether_the_cloud_is_off_away_or_in_step() {
        let api = TestApi::start().await;
        let state = |v: &serde_json::Value| v["state"].as_str().unwrap().to_owned();
        let (_, status) = api.get("/api/v1/sync/status").await;
        assert_eq!(state(&status), "off");
        sqlx::query("UPDATE cloud_sync_settings SET enabled=1")
            .execute(api.db.pool())
            .await
            .unwrap();
        api.plant("basil-01").await;
        let id = upload(&api, "basil-01").await;
        let (_, status) = api.get("/api/v1/sync/status").await;
        assert_eq!(state(&status), "syncing");
        assert_eq!(status["photos"]["pending"], 1);
        // The Cloud is away: the error is shown, and nothing else stops.
        let away =
            CloudClient::new("http://127.0.0.1:9/", "test-hub", Duration::from_secs(2)).unwrap();
        let now = api.clock.now().timestamp_millis();
        pass(&api.db, &away, now).await.unwrap();
        let (_, status) = api.get("/api/v1/sync/status").await;
        assert_eq!(state(&status), "unreachable");
        assert!(status["last_error"].is_string());
        let (code, _) = api.get("/api/v1/plants/basil-01").await;
        assert_eq!(code, StatusCode::OK);
        let fake = Fake::default();
        *fake.status.lock().unwrap() = 200;
        let client =
            CloudClient::new(&fake_cloud(fake).await, "test-hub", Duration::from_secs(5)).unwrap();
        pass(&api.db, &client, now + 10_000).await.unwrap();
        // The event of the new plant, as the event drain would deliver it.
        sqlx::query("UPDATE pending_cloud_events SET status='synced', synced_at=1")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (_, status) = api.get("/api/v1/sync/status").await;
        assert_eq!(state(&status), "ok");
        assert_eq!(status["photos"]["synced"], 1);
        assert!(status["last_contact_at"].is_string());
        let _ = id;
    }

    #[tokio::test]
    async fn a_refusal_is_kept_and_the_internet_never_sees_plain_http() {
        let api = TestApi::start().await;
        api.plant("basil-01").await;
        let fake = Fake::default();
        *fake.status.lock().unwrap() = 422;
        let client = CloudClient::new(
            &fake_cloud(fake.clone()).await,
            "test-hub",
            Duration::from_secs(5),
        )
        .unwrap();
        let id = upload(&api, "basil-01").await;
        let now = api.clock.now().timestamp_millis();
        pass(&api.db, &client, now).await.unwrap();
        assert_eq!(state(&api, &id).await.1, "rejected");
        assert_eq!(pass(&api.db, &client, now + 10_000_000).await.unwrap(), 0);

        let other = upload(&api, "basil-01").await;
        let public = CloudClient::new(
            "http://cloud.example.org/",
            "test-hub",
            Duration::from_secs(5),
        )
        .unwrap();
        pass(&api.db, &public, now).await.unwrap();
        assert_eq!(state(&api, &other).await.1, "rejected");
        assert_eq!(
            fake.seen.lock().unwrap().len(),
            1,
            "nothing went to the public address"
        );
    }
}
