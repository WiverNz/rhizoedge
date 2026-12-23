//! The ingest path end to end inside one process: notice, grant, upload,
//! storage, and every refusal the protocol names (PRD 200 F-200-13).
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]
use std::sync::Arc;

use axum::body::Body;
use axum::http::{Request, StatusCode};
use rhizo_mqtt_contract::payload::{
    CameraCaptured, CaptureTrigger, FrameSize, GrantResult, SensorId,
};
use rhizo_mqtt_contract::{CommandId, UtcMillis};
use sha2::Digest;
use tower::ServiceExt as _;

use crate::api::testsupport::TestApi;
use crate::config::IngestConfig;
use crate::ingest::{self, Ingest};

fn config() -> IngestConfig {
    IngestConfig {
        enabled: true,
        bind: "127.0.0.1:0".parse().unwrap(),
        public_url: "http://127.0.0.1:8091".into(),
        trusted_lan: false,
        per_node_per_minute: 6,
    }
}

fn jpeg(seed: u8) -> Vec<u8> {
    let img = image::RgbImage::from_fn(320, 240, |x, y| {
        image::Rgb([
            (x as u8).wrapping_mul(seed),
            (y as u8).wrapping_add(seed),
            90,
        ])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 85)
        .encode_image(&img)
        .unwrap();
    out
}

fn sha(bytes: &[u8]) -> String {
    sha2::Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn notice(n: u128, body: &[u8], with_hash: bool) -> CameraCaptured {
    CameraCaptured {
        capture_id: CommandId::from_uuid(uuid::Uuid::from_u128(n)),
        camera_id: SensorId::parse("camera-0").unwrap(),
        taken_at_ms: UtcMillis(crate::api::testsupport::base().timestamp_millis()),
        trigger: CaptureTrigger::Schedule,
        command_id: None,
        bytes: body.len() as u32,
        sha256: with_hash.then(|| sha(body)),
        frame_size: FrameSize::Qvga,
        lights_on: Vec::new(),
        light: Vec::new(),
    }
}

async fn setup() -> (TestApi, Arc<Ingest>) {
    let t = TestApi::start().await;
    t.plant("plant-1").await;
    sqlx::query("INSERT INTO cameras(camera_id,name,provider,node_id,component_id,enabled,created_at,updated_at) VALUES('cam-n','Node camera','camera_node','node-01','camera-0',1,0,0)")
        .execute(t.db.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO camera_plants(camera_id,plant_id,x,y,w,h) VALUES('cam-n','plant-1',0,0,1,1)",
    )
    .execute(t.db.pool())
    .await
    .unwrap();
    let ingest = Ingest::new(t.db.clone(), t.clock.clone(), config())
        .await
        .unwrap();
    (t, ingest)
}

async fn put(
    ingest: &Arc<Ingest>,
    id: &str,
    token: &str,
    body: Vec<u8>,
    length: Option<usize>,
    content_type: &str,
) -> StatusCode {
    let mut req = Request::put(format!("/ingest/v1/captures/{id}"))
        .header("authorization", format!("Bearer {token}"))
        .header("content-type", content_type);
    if let Some(l) = length {
        req = req.header("content-length", l.to_string());
    }
    ingest::router(ingest.clone())
        .oneshot(req.body(Body::from(body)).unwrap())
        .await
        .unwrap()
        .status()
}

#[tokio::test]
async fn a_picture_is_granted_once_stored_once_and_replays_are_recognised() {
    let (t, ingest) = setup().await;
    let body = jpeg(3);
    let n = notice(1, &body, true);
    let g1 = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    let g2 = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    assert_eq!(g1.result, GrantResult::Granted);
    assert_eq!(g1, g2, "a repeated notice gets the same grant and token");
    let id = n.capture_id.to_string();
    let token = g1.token.clone().unwrap();
    assert!(
        g1.url
            .unwrap()
            .ends_with(&format!("/ingest/v1/captures/{id}"))
    );

    let status = put(
        &ingest,
        &id,
        &token,
        body.clone(),
        Some(body.len()),
        "image/jpeg",
    )
    .await;
    assert_eq!(status, StatusCode::CREATED);
    let stored: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM photos WHERE camera_id='cam-n' AND subject_id='plant-1'",
    )
    .fetch_one(t.db.pool())
    .await
    .unwrap();
    assert_eq!(stored, 1);
    let checked: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM photo_quality")
        .fetch_one(t.db.pool())
        .await
        .unwrap();
    assert_eq!(checked, 1);

    // The answer was lost: the same bytes again are fine and change nothing.
    let status = put(
        &ingest,
        &id,
        &token,
        body.clone(),
        Some(body.len()),
        "image/jpeg",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let again: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM photos WHERE camera_id='cam-n'")
        .fetch_one(t.db.pool())
        .await
        .unwrap();
    assert_eq!(again, 1);
    // Other bytes under a stored ID are refused.
    let mut other = jpeg(9);
    other.resize(body.len(), 0);
    let status = put(&ingest, &id, &token, other, Some(body.len()), "image/jpeg").await;
    assert_eq!(status, StatusCode::CONFLICT);
    // A notice for a stored picture: drop the copy.
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    assert_eq!(g.result, GrantResult::Duplicate);
    // The same ID from another Node is not the same capture.
    let g = ingest::grant(&ingest, "node-02", &n).await.unwrap();
    assert_ne!(g.result, GrantResult::Granted);

    // A restarted Hub keeps its key: an old grant's token still checks.
    let restarted = Ingest::new(t.db.clone(), t.clock.clone(), config())
        .await
        .unwrap();
    let status = put(
        &restarted,
        &id,
        &token,
        body.clone(),
        Some(body.len()),
        "image/jpeg",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn every_bad_upload_is_refused_and_stores_nothing() {
    let (t, ingest) = setup().await;
    let body = jpeg(5);
    let n = notice(2, &body, true);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    let id = n.capture_id.to_string();
    let token = g.token.unwrap();
    let len = body.len();
    assert_eq!(
        put(&ingest, &id, "wrong", body.clone(), Some(len), "image/jpeg").await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        put(
            &ingest,
            "unknown",
            &token,
            body.clone(),
            Some(len),
            "image/jpeg"
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    assert_eq!(
        put(&ingest, &id, &token, body.clone(), None, "image/jpeg").await,
        StatusCode::LENGTH_REQUIRED
    );
    assert_eq!(
        put(&ingest, &id, &token, body.clone(), Some(len), "image/png").await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    assert_eq!(
        put(
            &ingest,
            &id,
            &token,
            body.clone(),
            Some(len + 1),
            "image/jpeg"
        )
        .await,
        StatusCode::PAYLOAD_TOO_LARGE
    );
    assert_eq!(
        put(
            &ingest,
            &id,
            &token,
            body.clone(),
            Some(len - 1),
            "image/jpeg"
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Cut off half way: nothing is stored.
    let half = body[..len / 2].to_vec();
    assert_eq!(
        put(&ingest, &id, &token, half, Some(len), "image/jpeg").await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let none: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM photos")
        .fetch_one(t.db.pool())
        .await
        .unwrap();
    assert_eq!(none, 0, "a refused upload leaves nothing");
    // Too many attempts within a minute.
    let mut last = StatusCode::OK;
    for _ in 0..3 {
        last = put(&ingest, &id, &token, body.clone(), Some(len), "image/png").await;
    }
    assert_eq!(last, StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn the_hash_and_the_jpeg_itself_are_checked() {
    let (t, ingest) = setup().await;
    let body = jpeg(7);
    // A notice whose hash belongs to other bytes.
    let mut n = notice(3, &body, true);
    n.sha256 = Some(sha(b"something else"));
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    let id = n.capture_id.to_string();
    assert_eq!(
        put(
            &ingest,
            &id,
            &g.token.unwrap(),
            body.clone(),
            Some(body.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Not a JPEG at all.
    let fake = vec![0u8; 500];
    let n = notice(4, &fake, false);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    assert_eq!(
        put(
            &ingest,
            &n.capture_id.to_string(),
            &g.token.unwrap(),
            fake,
            Some(500),
            "image/jpeg"
        )
        .await,
        StatusCode::UNSUPPORTED_MEDIA_TYPE
    );
    // A JPEG signature with garbage behind it does not decode.
    let mut broken = vec![0xFF, 0xD8, 0xFF, 0xE0];
    broken.extend(std::iter::repeat_n(7u8, 400));
    let n = notice(5, &broken, false);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    assert_eq!(
        put(
            &ingest,
            &n.capture_id.to_string(),
            &g.token.unwrap(),
            broken.clone(),
            Some(broken.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Without a Node hash the Hub's own is kept, and a retry is compared to it.
    let n = notice(6, &body, false);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    let token = g.token.unwrap();
    let id = n.capture_id.to_string();
    assert_eq!(
        put(
            &ingest,
            &id,
            &token,
            body.clone(),
            Some(body.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::CREATED
    );
    let kept: Option<String> =
        sqlx::query_scalar("SELECT stored_sha256 FROM camera_captures WHERE capture_id=?")
            .bind(&id)
            .fetch_one(t.db.pool())
            .await
            .unwrap();
    assert_eq!(kept.as_deref(), Some(sha(&body).as_str()));
}

#[tokio::test]
async fn an_expired_grant_is_refused_and_a_new_notice_renews_it() {
    let (t, ingest) = setup().await;
    let body = jpeg(11);
    let n = notice(7, &body, true);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    t.clock
        .advance(chrono::Duration::milliseconds(ingest::GRANT_MS + 1));
    let id = n.capture_id.to_string();
    assert_eq!(
        put(
            &ingest,
            &id,
            &g.token.unwrap(),
            body.clone(),
            Some(body.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::UNAUTHORIZED
    );
    let renewed = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    assert_eq!(renewed.result, GrantResult::Granted);
    assert_eq!(
        put(
            &ingest,
            &id,
            &renewed.token.unwrap(),
            body.clone(),
            Some(body.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::CREATED
    );
}

#[tokio::test]
async fn two_uploads_of_one_capture_cannot_run_together() {
    let (_t, ingest) = setup().await;
    let body = jpeg(13);
    let n = notice(8, &body, true);
    let g = ingest::grant(&ingest, "node-01", &n).await.unwrap();
    let id = n.capture_id.to_string();
    let token = g.token.unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel::<()>();
    let held = body.clone();
    let slow = Body::from_stream(futures_util::stream::once(async move {
        let _ = rx.await;
        Ok::<_, std::convert::Infallible>(axum::body::Bytes::from(held))
    }));
    let first = {
        let ingest = ingest.clone();
        let req = Request::put(format!("/ingest/v1/captures/{id}"))
            .header("authorization", format!("Bearer {token}"))
            .header("content-type", "image/jpeg")
            .header("content-length", body.len().to_string())
            .body(slow)
            .unwrap();
        tokio::spawn(async move { ingest::router(ingest).oneshot(req).await.unwrap().status() })
    };
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    assert_eq!(
        put(
            &ingest,
            &id,
            &token,
            body.clone(),
            Some(body.len()),
            "image/jpeg"
        )
        .await,
        StatusCode::CONFLICT
    );
    tx.send(()).unwrap();
    assert_eq!(first.await.unwrap(), StatusCode::CREATED);
}

#[tokio::test]
async fn refusals_cover_switched_off_unknown_rate_and_full_storage() {
    let (t, ingest) = setup().await;
    let body = jpeg(17);
    // Unknown camera on this Node.
    let mut n = notice(20, &body, true);
    n.camera_id = SensorId::parse("camera-9").unwrap();
    assert_eq!(
        ingest::grant(&ingest, "node-01", &n).await.unwrap().result,
        GrantResult::RefusedDisabled
    );
    // Rate: six new captures a minute, the seventh waits.
    for i in 0..6 {
        let g = ingest::grant(&ingest, "node-01", &notice(30 + i, &body, true))
            .await
            .unwrap();
        assert_eq!(g.result, GrantResult::Granted);
    }
    assert_eq!(
        ingest::grant(&ingest, "node-01", &notice(40, &body, true))
            .await
            .unwrap()
            .result,
        GrantResult::RefusedRate
    );
    t.clock.advance(chrono::Duration::seconds(61));
    // The master switch.
    sqlx::query("INSERT INTO photo_settings(singleton,camera_retention_days,retain_manual,max_storage_mb,in_backup,external_ai_allowed,updated_at,cameras_enabled) VALUES(1,365,1,16,1,0,0,0)")
        .execute(t.db.pool())
        .await
        .unwrap();
    assert_eq!(
        ingest::grant(&ingest, "node-01", &notice(41, &body, true))
            .await
            .unwrap()
            .result,
        GrantResult::RefusedDisabled
    );
    // Full: a kept manual photo fills the 16 MB limit.
    sqlx::query("UPDATE photo_settings SET cameras_enabled=1")
        .execute(t.db.pool())
        .await
        .unwrap();
    sqlx::query("INSERT INTO photos(photo_id,subject_kind,subject_id,taken_at,created_at,mime,width,height,size_bytes,sha256,source) VALUES('big','plant','plant-1',0,0,'image/jpeg',1,1,1,'x','manual')")
        .execute(t.db.pool())
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO photo_data(photo_id,variant,bytes) VALUES('big','full',zeroblob(17000000))",
    )
    .execute(t.db.pool())
    .await
    .unwrap();
    assert_eq!(
        ingest::grant(&ingest, "node-01", &notice(42, &body, true))
            .await
            .unwrap()
            .result,
        GrantResult::RefusedQuota
    );
}

#[tokio::test]
async fn camera_settings_are_sent_retained_and_again_at_a_daylight_saving_change() {
    let (t, _ingest) = setup().await;
    sqlx::query("UPDATE cameras SET capture_minutes='[540]', timezone='Europe/Berlin' WHERE camera_id='cam-n'")
        .execute(t.db.pool())
        .await
        .unwrap();
    let summer: chrono::DateTime<chrono::Utc> = "2026-07-01T00:00:00Z".parse().unwrap();
    assert!(
        ingest::sync_camera(&t.db, &t.transport, "cam-n", summer, false)
            .await
            .unwrap()
    );
    let sent = t.transport.published();
    let last = sent.last().unwrap();
    assert!(last.topic.ends_with("/camera/config") && last.retain);
    let v: serde_json::Value = serde_json::from_slice(&last.payload).unwrap();
    assert_eq!(v["data"]["schedule_utc_minutes"], serde_json::json!([420]));
    assert_eq!(v["data"]["config_version"], 1);
    // Nothing changed: nothing is sent.
    assert!(
        !ingest::sync_camera(&t.db, &t.transport, "cam-n", summer, false)
            .await
            .unwrap()
    );
    // Winter time moves the UTC slot by an hour: sent again.
    let winter: chrono::DateTime<chrono::Utc> = "2026-11-01T00:00:00Z".parse().unwrap();
    assert!(
        ingest::sync_camera(&t.db, &t.transport, "cam-n", winter, false)
            .await
            .unwrap()
    );
    let v: serde_json::Value =
        serde_json::from_slice(&t.transport.published().last().unwrap().payload).unwrap();
    assert_eq!(v["data"]["schedule_utc_minutes"], serde_json::json!([480]));
    assert_eq!(v["data"]["config_version"], 2);
    // The master switch goes to the Node as enabled=false.
    sqlx::query("INSERT INTO photo_settings(singleton,camera_retention_days,retain_manual,max_storage_mb,in_backup,external_ai_allowed,updated_at,cameras_enabled) VALUES(1,365,1,2048,1,0,0,0)")
        .execute(t.db.pool())
        .await
        .unwrap();
    assert_eq!(
        ingest::sync_all(&t.db, &t.transport, winter).await.unwrap(),
        1
    );
    let v: serde_json::Value =
        serde_json::from_slice(&t.transport.published().last().unwrap().payload).unwrap();
    assert_eq!(v["data"]["enabled"], false);
}

#[tokio::test]
async fn a_scheduled_picture_that_never_came_is_reported_once() {
    let (t, _ingest) = setup().await;
    sqlx::query(
        "UPDATE cameras SET capture_minutes='[600]', utc_offset_minutes=0 WHERE camera_id='cam-n'",
    )
    .execute(t.db.pool())
    .await
    .unwrap();
    let at: chrono::DateTime<chrono::Utc> = "2026-08-30T11:00:00Z".parse().unwrap();
    assert_eq!(ingest::missed(&t.db, at).await.unwrap(), 1);
    assert_eq!(ingest::missed(&t.db, at).await.unwrap(), 0, "once per slot");
}

/// A Node from before cameras: its status names none, so the Hub creates no
/// camera and sends it no camera settings (PRD 200, compatibility).
#[tokio::test]
async fn an_older_node_gets_no_camera_and_no_camera_settings() {
    let t = TestApi::start().await;
    let envelope: rhizo_mqtt_contract::Envelope<rhizo_mqtt_contract::payload::NodeStatus> =
        rhizo_mqtt_contract::Envelope::from_json(include_bytes!(
            "../../../test/fixtures/protocol/valid/status-with-manifest.json"
        ))
        .unwrap();
    assert!(envelope.data.capabilities.cameras.is_empty() && envelope.data.cameras.is_none());
    ingest::record_status(&t.db, &envelope.data, "node-01", 0)
        .await
        .unwrap();
    let cameras: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM cameras")
        .fetch_one(t.db.pool())
        .await
        .unwrap();
    assert_eq!(cameras, 0);
    let at = crate::api::testsupport::base();
    assert_eq!(ingest::sync_all(&t.db, &t.transport, at).await.unwrap(), 0);
    assert!(
        t.transport
            .published()
            .iter()
            .all(|p| !p.topic.contains("/camera/"))
    );
}
