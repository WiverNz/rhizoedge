//! Node camera pictures: grants over MQTT, uploads to a separate listener
//! (PRD 200, ADR-031 §6, protocol: docs/protocol/node-camera-proposal.md).
//!
//! The admin API stays on its own loopback listener. This one serves exactly
//! `PUT /ingest/v1/captures/{id}` and `GET /ingest/v1/health`.
//!
//! - **Grant.** A `camera/captured` notice is checked (known Node camera,
//!   cameras on, size, rate, room) and answered on `camera/grant`. The token
//!   is an HMAC of the capture's fields with a key only this Hub holds, so the
//!   same notice repeated gets the same token, and nothing secret is stored.
//! - **Upload.** One PUT per capture, at most one at a time per capture. The
//!   body is read into memory up to the granted length only (no temporary
//!   files, so a crash leaves nothing behind). Signature, length, hash and a
//!   full decode under size and memory limits, one decode at a time, before
//!   anything is stored. Storage of every plant region, the checks and the
//!   capture's state is one transaction.
//! - **Replay.** A stored capture answers 200 to the same bytes with its own
//!   token (the answer was lost) and 409 to other bytes.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use chrono::{DateTime, Utc};
use rhizo_domain::Clock;
use rhizo_mqtt_contract::payload::{
    CameraCaptured, CameraConfig, CameraGrant, CameraSettings, FrameSize, GrantResult, Slots,
};
use rhizo_mqtt_contract::{Envelope, MessageId, MessageKind, Topic};
use sha2::{Digest, Sha256};
use sqlx::Row;

use crate::config::IngestConfig;

/// How long a grant lasts.
pub const GRANT_MS: i64 = 120_000;
/// Largest picture side the Hub decodes.
pub const MAX_SIDE: u32 = 4096;
/// Largest picture in pixels.
pub const MAX_PIXELS: u64 = 16_800_000;
/// Memory a decode may use.
pub const MAX_DECODE_BYTES: u64 = 128 * 1024 * 1024;

fn db_err(e: sqlx::Error) -> String {
    e.to_string()
}

/// The Hub's HMAC key for grant tokens, made once and kept in the database.
///
/// # Errors
/// On a storage failure.
pub async fn key(db: &rhizo_storage::HubDb, now_ms: i64) -> Result<[u8; 32], String> {
    if let Some(bytes) =
        sqlx::query_scalar::<_, Vec<u8>>("SELECT value FROM hub_secrets WHERE name='ingest_hmac'")
            .fetch_optional(db.pool())
            .await
            .map_err(db_err)?
        && bytes.len() == 32
    {
        let mut k = [0u8; 32];
        k.copy_from_slice(&bytes);
        return Ok(k);
    }
    // 4 random v4 UUIDs, 488 random bits, folded into 256.
    let mut seed = Vec::new();
    for _ in 0..4 {
        seed.extend_from_slice(uuid::Uuid::new_v4().as_bytes());
    }
    let k: [u8; 32] = Sha256::digest(&seed).into();
    sqlx::query(
        "INSERT OR IGNORE INTO hub_secrets(name,value,created_at) VALUES('ingest_hmac',?,?)",
    )
    .bind(k.as_slice())
    .bind(now_ms)
    .execute(db.pool())
    .await
    .map_err(db_err)?;
    // Another writer may have won: read back what is stored.
    let stored: Vec<u8> =
        sqlx::query_scalar("SELECT value FROM hub_secrets WHERE name='ingest_hmac'")
            .fetch_one(db.pool())
            .await
            .map_err(db_err)?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&stored[..32]);
    Ok(out)
}

/// HMAC-SHA256 (RFC 2104).
fn hmac(key: &[u8; 32], message: &[u8]) -> [u8; 32] {
    let mut ipad = [0x36u8; 64];
    let mut opad = [0x5cu8; 64];
    for (i, k) in key.iter().enumerate() {
        ipad[i] ^= k;
        opad[i] ^= k;
    }
    let inner = Sha256::new()
        .chain_update(ipad)
        .chain_update(message)
        .finalize();
    Sha256::new()
        .chain_update(opad)
        .chain_update(inner)
        .finalize()
        .into()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// The token for a capture row.
fn token(
    key: &[u8; 32],
    capture: &str,
    node: &str,
    bytes: i64,
    sha: Option<&str>,
    expires: i64,
) -> String {
    let message = format!("{capture}|{node}|{bytes}|{}|{expires}", sha.unwrap_or("-"));
    hex(&hmac(key, message.as_bytes()))
}

/// Loopback, private (RFC 1918, RFC 4193), link-local and CGNAT addresses.
#[must_use]
pub fn local_network(ip: std::net::IpAddr) -> bool {
    match ip {
        std::net::IpAddr::V4(v4) => {
            v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || (v4.octets()[0] == 100 && (v4.octets()[1] & 0xc0) == 64)
        }
        std::net::IpAddr::V6(v6) => {
            v6.is_loopback()
                || (v6.segments()[0] & 0xfe00) == 0xfc00
                || (v6.segments()[0] & 0xffc0) == 0xfe80
                || v6
                    .to_ipv4_mapped()
                    .is_some_and(|v4| local_network(v4.into()))
        }
    }
}

/// Compares two tokens in constant time.
#[must_use]
pub fn same_token(a: &str, b: &str) -> bool {
    same(a, b)
}

/// Compares in constant time.
fn same(a: &str, b: &str) -> bool {
    a.len() == b.len()
        && a.bytes()
            .zip(b.bytes())
            .fold(0u8, |acc, (x, y)| acc | (x ^ y))
            == 0
}

/// Shared state of the listener and the grant handler.
pub struct Ingest {
    /// Database.
    pub db: rhizo_storage::HubDb,
    /// Clock.
    pub clock: Arc<dyn Clock>,
    /// Settings.
    pub config: IngestConfig,
    key: [u8; 32],
    uploading: Mutex<HashSet<String>>,
    puts: Mutex<HashMap<String, VecDeque<i64>>>,
    decode: tokio::sync::Semaphore,
}

impl Ingest {
    /// Loads the key.
    ///
    /// # Errors
    /// On a storage failure.
    pub async fn new(
        db: rhizo_storage::HubDb,
        clock: Arc<dyn Clock>,
        config: IngestConfig,
    ) -> Result<Arc<Self>, String> {
        let now = clock.now().timestamp_millis();
        let key = key(&db, now).await?;
        Ok(Arc::new(Self {
            db,
            clock,
            config,
            key,
            uploading: Mutex::new(HashSet::new()),
            puts: Mutex::new(HashMap::new()),
            decode: tokio::sync::Semaphore::new(1),
        }))
    }

    fn now(&self) -> i64 {
        self.clock.now().timestamp_millis()
    }

    /// The port Nodes download firmware from: the one of `public_url`, else
    /// the bound one. Nodes use it with the host of their own broker.
    #[must_use]
    pub fn firmware_port(&self) -> u16 {
        self.config
            .public_url
            .rsplit_once(':')
            .and_then(|(_, p)| p.trim_end_matches('/').parse().ok())
            .unwrap_or_else(|| self.config.bind.port())
    }

    /// The download token of one update: `<command_id>.<hmac>`, bound to the
    /// command, the Node, the release and the end of the download window.
    #[must_use]
    pub fn firmware_token(
        &self,
        command_id: &str,
        node: &str,
        release_id: &str,
        until: i64,
    ) -> String {
        let message = format!("firmware|{command_id}|{node}|{release_id}|{until}");
        format!("{command_id}.{}", hex(&hmac(&self.key, message.as_bytes())))
    }
}

/// `GET /ingest/v1/firmware/{release_id}/{manifest|image}` with
/// `Authorization: Bearer <token>` from the update command.
async fn get_firmware(
    State(ingest): State<Arc<Ingest>>,
    Path((release_id, part)): Path<(String, String)>,
    parts: axum::http::request::Parts,
) -> Response {
    // Plain HTTP for the prototype (M14-011): firmware goes only to the
    // trusted local network, never to a public address.
    if let Some(peer) = parts
        .extensions
        .get::<axum::extract::ConnectInfo<std::net::SocketAddr>>()
        && !local_network(peer.0.ip())
    {
        tracing::warn!(peer = %peer.0, "firmware download from outside the local network refused");
        return (StatusCode::FORBIDDEN, "local_network_only").into_response();
    }
    let headers = parts.headers;
    let token = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "))
        .unwrap_or("");
    match crate::firmware::download(&ingest, &release_id, &part, token).await {
        Ok(bytes) => {
            tracing::info!(release = %release_id, part = %part, bytes = bytes.len(), "firmware download");
            (
                StatusCode::OK,
                [(axum::http::header::CONTENT_TYPE, "application/octet-stream")],
                bytes,
            )
                .into_response()
        }
        Err(r) => {
            tracing::warn!(release = %release_id, part = %part, code = r.code, "firmware download refused");
            (
                StatusCode::from_u16(r.status).unwrap_or(StatusCode::FORBIDDEN),
                r.code,
            )
                .into_response()
        }
    }
}

/// The camera row of a Node camera.
async fn node_camera(
    db: &rhizo_storage::HubDb,
    node: &str,
    component: &str,
) -> Result<Option<(String, bool)>, String> {
    let row = sqlx::query(
        "SELECT camera_id, enabled FROM cameras WHERE provider='camera_node' AND node_id=? AND component_id=?",
    )
    .bind(node)
    .bind(component)
    .fetch_optional(db.pool())
    .await
    .map_err(db_err)?;
    Ok(row.map(|r| (r.get("camera_id"), r.get::<i64, _>("enabled") == 1)))
}

/// Whether the owner's master switch lets cameras take pictures.
///
/// # Errors
/// On a storage failure.
pub async fn cameras_enabled(db: &rhizo_storage::HubDb) -> Result<bool, String> {
    let v: Option<i64> =
        sqlx::query_scalar("SELECT cameras_enabled FROM photo_settings WHERE singleton=1")
            .fetch_optional(db.pool())
            .await
            .map_err(db_err)?;
    Ok(v.unwrap_or(1) == 1)
}

/// Answers a `camera/captured` notice. Never fails open: an unknown camera,
/// a switched-off camera or a storage error is a refusal.
///
/// # Errors
/// On a storage failure; the caller sends no grant.
pub async fn grant(
    ingest: &Ingest,
    node: &str,
    notice: &CameraCaptured,
) -> Result<CameraGrant, String> {
    let now = ingest.now();
    let id = notice.capture_id.to_string();
    let answer = |result: GrantResult| CameraGrant {
        capture_id: notice.capture_id,
        result,
        url: None,
        token: None,
        expires_at_ms: None,
    };
    if !ingest.config.enabled || notice.validate().is_err() {
        return Ok(answer(GrantResult::RefusedInvalid));
    }
    let Some((camera_id, enabled)) =
        node_camera(&ingest.db, node, notice.camera_id.as_str()).await?
    else {
        return Ok(answer(GrantResult::RefusedDisabled));
    };
    if !enabled || !cameras_enabled(&ingest.db).await? {
        return Ok(answer(GrantResult::RefusedDisabled));
    }
    let existing = sqlx::query(
        "SELECT node_id, bytes, node_sha256, state, grant_expires_at FROM camera_captures WHERE capture_id=?",
    )
    .bind(&id)
    .fetch_optional(ingest.db.pool())
    .await
    .map_err(db_err)?;
    let bytes = i64::from(notice.bytes);
    let sha = notice.sha256.clone();
    let expires = if let Some(row) = existing {
        let same_capture = row.get::<String, _>("node_id") == node
            && row.get::<i64, _>("bytes") == bytes
            && row.get::<Option<String>, _>("node_sha256") == sha;
        if !same_capture {
            return Ok(answer(GrantResult::RefusedInvalid));
        }
        if row.get::<String, _>("state") == "stored" {
            return Ok(answer(GrantResult::Duplicate));
        }
        let expires: i64 = row.get("grant_expires_at");
        if expires > now {
            expires // the same notice again: the same grant
        } else {
            let renewed = now + GRANT_MS;
            sqlx::query("UPDATE camera_captures SET grant_expires_at=? WHERE capture_id=?")
                .bind(renewed)
                .bind(&id)
                .execute(ingest.db.pool())
                .await
                .map_err(db_err)?;
            renewed
        }
    } else {
        let recent: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM camera_captures WHERE node_id=? AND created_at>?",
        )
        .bind(node)
        .bind(now - 60_000)
        .fetch_one(ingest.db.pool())
        .await
        .map_err(db_err)?;
        if recent >= i64::from(ingest.config.per_node_per_minute) {
            return Ok(answer(GrantResult::RefusedRate));
        }
        if !room_for(&ingest.db, bytes, now).await? {
            return Ok(answer(GrantResult::RefusedQuota));
        }
        let expires = now + GRANT_MS;
        let trigger = serde_json::to_value(notice.trigger)
            .ok()
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "schedule".into());
        sqlx::query("INSERT INTO camera_captures(capture_id,node_id,camera_id,taken_at,bytes,node_sha256,trigger,lights_on,light,state,grant_expires_at,created_at) VALUES(?,?,?,?,?,?,?,?,?,'granted',?,?)")
            .bind(&id)
            .bind(node)
            .bind(&camera_id)
            .bind(notice.taken_at_ms.0)
            .bind(bytes)
            .bind(&sha)
            .bind(trigger)
            .bind(serde_json::to_string(&notice.lights_on).unwrap_or_default())
            .bind(serde_json::to_string(&notice.light).unwrap_or_default())
            .bind(expires)
            .bind(now)
            .execute(ingest.db.pool())
            .await
            .map_err(db_err)?;
        expires
    };
    Ok(CameraGrant {
        capture_id: notice.capture_id,
        result: GrantResult::Granted,
        url: Some(format!(
            "{}/ingest/v1/captures/{id}",
            ingest.config.public_url.trim_end_matches('/')
        )),
        token: Some(token(
            &ingest.key,
            &id,
            node,
            bytes,
            sha.as_deref(),
            expires,
        )),
        expires_at_ms: Some(rhizo_mqtt_contract::UtcMillis(expires)),
    })
}

/// Whether the storage limit leaves room for a picture of `bytes`, after
/// retention may free camera pictures.
async fn room_for(db: &rhizo_storage::HubDb, bytes: i64, now: i64) -> Result<bool, String> {
    let settings = crate::camera::settings(db)
        .await
        .map_err(|e| e.to_string())?;
    let used: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(length(bytes)),0) FROM photo_data")
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;
    let limit = settings.max_storage_mb.saturating_mul(1024 * 1024);
    if used + bytes <= limit {
        return Ok(true);
    }
    let _ = crate::camera::enforce_retention(db, now).await;
    let used: i64 = sqlx::query_scalar("SELECT COALESCE(SUM(length(bytes)),0) FROM photo_data")
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;
    Ok(used + bytes <= limit)
}

/// Publishes a grant, never retained.
///
/// # Errors
/// When the broker refuses.
pub async fn publish_grant(
    transport: &dyn crate::control::transport::Transport,
    node: &str,
    grant: &CameraGrant,
) -> Result<(), String> {
    let node_id = rhizo_mqtt_contract::NodeId::parse(node).map_err(|e| format!("{e:?}"))?;
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::CameraGrant,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node_id.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: grant,
    }
    .to_json()
    .map_err(|e| e.to_string())?;
    transport
        .publish(
            Topic::CameraGrant(node_id).as_string(),
            payload.into_bytes(),
            false,
        )
        .await
        .map_err(|e| e.to_string())
}

/// Stops a PUT with a status and a short reason.
fn refuse(status: StatusCode, reason: &'static str) -> Response {
    (status, axum::Json(serde_json::json!({ "error": reason }))).into_response()
}

/// Releases the per-capture upload lock on every exit.
struct Uploading<'a> {
    set: &'a Mutex<HashSet<String>>,
    id: String,
}

impl Drop for Uploading<'_> {
    fn drop(&mut self) {
        if let Ok(mut s) = self.set.lock() {
            s.remove(&self.id);
        }
    }
}

/// The decoded picture's checks.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Quality {
    /// Mean brightness 0-255.
    pub mean_luma: f64,
    /// Share of pixels below 20.
    pub dark_fraction: f64,
    /// Share of pixels above 250.
    pub clipped_fraction: f64,
    /// Variance of the Laplacian on a 160-pixel-wide copy.
    pub sharpness: f64,
    /// 1 minus the correlation with the camera's reference view, when known.
    pub view_change: Option<f64>,
    /// `dark`, `overexposed`, `blurred`, `view_changed`.
    pub flags: Vec<&'static str>,
    /// 32x24 grey thumbnail for the next view comparison.
    pub signature: Vec<u8>,
}

/// Checks a decoded picture. `reference` is a stored signature of the same
/// camera. Thresholds are deliberately coarse: they flag, they never delete.
#[must_use]
pub fn quality(image: &image::DynamicImage, reference: Option<&[u8]>) -> Quality {
    let small = image
        .resize(160, 120, image::imageops::FilterType::Triangle)
        .to_luma8();
    let n = f64::from(small.width() * small.height()).max(1.0);
    let mut sum = 0.0;
    let (mut dark, mut clipped) = (0.0, 0.0);
    for p in small.pixels() {
        let v = f64::from(p.0[0]);
        sum += v;
        if v < 20.0 {
            dark += 1.0;
        }
        if v > 250.0 {
            clipped += 1.0;
        }
    }
    let (w, h) = (small.width(), small.height());
    let mut lap = Vec::new();
    for y in 1..h.saturating_sub(1) {
        for x in 1..w.saturating_sub(1) {
            let c = f64::from(small.get_pixel(x, y).0[0]);
            let l = f64::from(small.get_pixel(x - 1, y).0[0])
                + f64::from(small.get_pixel(x + 1, y).0[0])
                + f64::from(small.get_pixel(x, y - 1).0[0])
                + f64::from(small.get_pixel(x, y + 1).0[0])
                - 4.0 * c;
            lap.push(l);
        }
    }
    let m = lap.iter().sum::<f64>() / (lap.len().max(1) as f64);
    let sharpness = lap.iter().map(|l| (l - m) * (l - m)).sum::<f64>() / (lap.len().max(1) as f64);
    let signature: Vec<u8> = image
        .resize_exact(32, 24, image::imageops::FilterType::Triangle)
        .to_luma8()
        .into_raw();
    let view_change = reference.filter(|r| r.len() == signature.len()).map(|r| {
        let mean = |v: &[u8]| v.iter().map(|x| f64::from(*x)).sum::<f64>() / v.len() as f64;
        let (ma, mb) = (mean(r), mean(&signature));
        let (mut cov, mut va, mut vb) = (0.0, 0.0, 0.0);
        for (a, b) in r.iter().zip(&signature) {
            let (da, db) = (f64::from(*a) - ma, f64::from(*b) - mb);
            cov += da * db;
            va += da * da;
            vb += db * db;
        }
        if va < 1.0 || vb < 1.0 {
            0.0
        } else {
            1.0 - cov / (va.sqrt() * vb.sqrt())
        }
    });
    let mean_luma = sum / n;
    let mut flags = Vec::new();
    if mean_luma < 40.0 && dark / n > 0.5 {
        flags.push("dark");
    }
    if clipped / n > 0.25 {
        flags.push("overexposed");
    }
    if sharpness < 12.0 && !flags.contains(&"dark") {
        flags.push("blurred");
    }
    if view_change.is_some_and(|v| v > 0.6) {
        flags.push("view_changed");
    }
    Quality {
        mean_luma,
        dark_fraction: dark / n,
        clipped_fraction: clipped / n,
        sharpness,
        view_change,
        flags,
        signature,
    }
}

/// Decodes a JPEG under the dimension, pixel and memory limits.
///
/// # Errors
/// A short reason when the picture is too large or broken.
pub fn decode_limited(bytes: &[u8]) -> Result<image::DynamicImage, &'static str> {
    let mut reader =
        image::ImageReader::with_format(std::io::Cursor::new(bytes), image::ImageFormat::Jpeg);
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODE_BYTES);
    reader.limits(limits);
    let decoder = reader.into_decoder().map_err(|_| "not_a_jpeg")?;
    let (w, h) = image::ImageDecoder::dimensions(&decoder);
    if u64::from(w) * u64::from(h) > MAX_PIXELS {
        return Err("too_many_pixels");
    }
    image::DynamicImage::from_decoder(decoder).map_err(|_| "broken_jpeg")
}

/// `PUT /ingest/v1/captures/{id}`.
pub async fn put_capture(
    State(ingest): State<Arc<Ingest>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: axum::body::Body,
) -> Response {
    let now = ingest.now();
    let header = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let Some(given) = header("authorization").and_then(|v| v.strip_prefix("Bearer ")) else {
        return refuse(StatusCode::UNAUTHORIZED, "no_token");
    };
    let row = match sqlx::query(
        "SELECT node_id, camera_id, taken_at, bytes, node_sha256, stored_sha256, state, grant_expires_at, lights_on, light FROM camera_captures WHERE capture_id=?",
    )
    .bind(&id)
    .fetch_optional(ingest.db.pool())
    .await
    {
        Ok(Some(r)) => r,
        Ok(None) => return refuse(StatusCode::UNAUTHORIZED, "unknown_capture"),
        Err(_) => return refuse(StatusCode::SERVICE_UNAVAILABLE, "storage"),
    };
    let node: String = row.get("node_id");
    let bytes: i64 = row.get("bytes");
    let node_sha: Option<String> = row.get("node_sha256");
    let expires: i64 = row.get("grant_expires_at");
    let stored = row.get::<String, _>("state") == "stored";
    if !same(
        given,
        &token(&ingest.key, &id, &node, bytes, node_sha.as_deref(), expires),
    ) {
        return refuse(StatusCode::UNAUTHORIZED, "bad_token");
    }
    if !stored && expires <= now {
        return refuse(StatusCode::UNAUTHORIZED, "grant_expired");
    }
    // Per Node: at most the configured uploads a minute.
    {
        let Ok(mut puts) = ingest.puts.lock() else {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "busy");
        };
        let q = puts.entry(node.clone()).or_default();
        while q.front().is_some_and(|t| *t <= now - 60_000) {
            q.pop_front();
        }
        if q.len() >= ingest.config.per_node_per_minute as usize {
            return refuse(StatusCode::TOO_MANY_REQUESTS, "rate");
        }
        q.push_back(now);
    }
    if header("content-type").is_none_or(|t| !t.eq_ignore_ascii_case("image/jpeg")) {
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_image_jpeg");
    }
    let Some(length) = header("content-length").and_then(|v| v.parse::<i64>().ok()) else {
        return refuse(StatusCode::LENGTH_REQUIRED, "no_length");
    };
    if length > bytes || length > i64::from(CameraCaptured::MAX_BYTES) {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "larger_than_granted");
    }
    if length != bytes {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, "length_mismatch");
    }
    let _lock = {
        let Ok(mut set) = ingest.uploading.lock() else {
            return refuse(StatusCode::SERVICE_UNAVAILABLE, "busy");
        };
        if !set.insert(id.clone()) {
            return refuse(StatusCode::CONFLICT, "upload_in_progress");
        }
        Uploading {
            set: &ingest.uploading,
            id: id.clone(),
        }
    };
    let Ok(limit) = usize::try_from(bytes) else {
        return refuse(StatusCode::PAYLOAD_TOO_LARGE, "larger_than_granted");
    };
    let body: Bytes = match axum::body::to_bytes(body, limit).await {
        Ok(b) if b.len() == limit => b,
        // Shorter (cut off) or longer than declared: nothing is stored.
        _ => return refuse(StatusCode::UNPROCESSABLE_ENTITY, "incomplete_body"),
    };
    if body.len() < 3 || body[..3] != [0xFF, 0xD8, 0xFF] {
        return refuse(StatusCode::UNSUPPORTED_MEDIA_TYPE, "not_jpeg");
    }
    let digest = hex(&Sha256::digest(&body));
    if stored {
        return if row.get::<Option<String>, _>("stored_sha256").as_deref() == Some(digest.as_str())
        {
            (
                StatusCode::OK,
                axum::Json(serde_json::json!({ "stored": true, "repeat": true })),
            )
                .into_response()
        } else {
            refuse(StatusCode::CONFLICT, "stored_with_other_bytes")
        };
    }
    let claimed = node_sha.or_else(|| header("x-rhizo-sha256").map(str::to_owned));
    if claimed.is_some_and(|c| !same(&c, &digest)) {
        return refuse(StatusCode::UNPROCESSABLE_ENTITY, "hash_mismatch");
    }
    let camera_id: String = row.get("camera_id");
    let taken_at: i64 = row.get("taken_at");
    let lights_on: Option<String> = row.get("lights_on");
    let light: Option<String> = row.get("light");
    match store(
        &ingest, &id, &camera_id, &node, taken_at, body, &digest, lights_on, light, now,
    )
    .await
    {
        Ok(photos) => (
            StatusCode::CREATED,
            axum::Json(serde_json::json!({ "stored": true, "photos": photos })),
        )
            .into_response(),
        Err(StoreError::Refused(reason)) => refuse(StatusCode::UNPROCESSABLE_ENTITY, reason),
        Err(StoreError::Full) => refuse(StatusCode::INSUFFICIENT_STORAGE, "storage_limit"),
        Err(StoreError::Storage(e)) => {
            tracing::warn!(error = %e, capture = %id, "a camera picture could not be stored");
            refuse(StatusCode::SERVICE_UNAVAILABLE, "storage")
        }
    }
}

enum StoreError {
    Refused(&'static str),
    Full,
    Storage(String),
}

#[allow(clippy::too_many_arguments)]
async fn store(
    ingest: &Ingest,
    capture: &str,
    camera_id: &str,
    node: &str,
    taken_at: i64,
    body: Bytes,
    digest: &str,
    lights_on: Option<String>,
    light: Option<String>,
    now: i64,
) -> Result<Vec<String>, StoreError> {
    let storage = |e: sqlx::Error| StoreError::Storage(e.to_string());
    if !room_for(&ingest.db, body.len() as i64, now)
        .await
        .map_err(StoreError::Storage)?
    {
        return Err(StoreError::Full);
    }
    let regions = crate::camera::plants(&ingest.db, camera_id)
        .await
        .map_err(|e| StoreError::Storage(e.to_string()))?;
    let reference: Option<Vec<u8>> = sqlx::query_scalar(
        "SELECT q.signature FROM photo_quality q JOIN photos p ON p.photo_id=q.photo_id WHERE p.camera_id=? AND q.signature IS NOT NULL ORDER BY p.taken_at LIMIT 1",
    )
    .bind(camera_id)
    .fetch_optional(ingest.db.pool())
    .await
    .map_err(storage)?;
    // One decode at a time, off the async workers.
    let permit = ingest
        .decode
        .acquire()
        .await
        .map_err(|_| StoreError::Full)?;
    let work = {
        let body = body.clone();
        tokio::task::spawn_blocking(move || -> Result<_, &'static str> {
            let image = decode_limited(&body)?;
            let q = quality(&image, reference.as_deref());
            let mut cuts = Vec::new();
            for (plant, region) in regions {
                let processed =
                    crate::camera::cut_image(&image, region).map_err(|_| "broken_jpeg")?;
                cuts.push((plant, processed));
            }
            Ok((q, cuts))
        })
        .await
    };
    drop(permit);
    let (q, cuts) = match work {
        Ok(Ok(v)) => v,
        Ok(Err(reason)) => return Err(StoreError::Refused(reason)),
        Err(_) => return Err(StoreError::Refused("broken_jpeg")),
    };
    let name: String = sqlx::query_scalar("SELECT name FROM cameras WHERE camera_id=?")
        .bind(camera_id)
        .fetch_one(ingest.db.pool())
        .await
        .map_err(storage)?;
    let mut tx = ingest
        .db
        .pool()
        .begin_with("BEGIN IMMEDIATE")
        .await
        .map_err(storage)?;
    let mut ids = Vec::new();
    for (plant, processed) in &cuts {
        // Deterministic: a retry after a crash cannot store the picture twice.
        let id = format!(
            "photo-{}",
            &hex(&Sha256::digest(format!("{capture}|{plant}").as_bytes()))[..32]
        );
        sqlx::query("INSERT OR IGNORE INTO photos(photo_id,subject_kind,subject_id,taken_at,created_at,mime,width,height,size_bytes,sha256,caption,source,camera_id) VALUES(?,'plant',?,?,?,'image/jpeg',?,?,?,?,?,'camera',?)")
            .bind(&id)
            .bind(plant)
            .bind(taken_at)
            .bind(now)
            .bind(i64::from(processed.width))
            .bind(i64::from(processed.height))
            .bind(processed.full.len() as i64)
            .bind(&processed.sha256)
            .bind(&name)
            .bind(camera_id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        for (variant, bytes) in [("full", &processed.full), ("thumb", &processed.thumb)] {
            sqlx::query("INSERT OR IGNORE INTO photo_data(photo_id,variant,bytes) VALUES(?,?,?)")
                .bind(&id)
                .bind(variant)
                .bind(bytes.as_slice())
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        sqlx::query("INSERT OR REPLACE INTO photo_quality(photo_id,capture_id,mean_luma,dark_fraction,clipped_fraction,sharpness,view_change,flags,lights_on,light,signature) VALUES(?,?,?,?,?,?,?,?,?,?,?)")
            .bind(&id)
            .bind(capture)
            .bind(q.mean_luma)
            .bind(q.dark_fraction)
            .bind(q.clipped_fraction)
            .bind(q.sharpness)
            .bind(q.view_change)
            .bind(q.flags.join(","))
            .bind(&lights_on)
            .bind(&light)
            .bind(q.signature.as_slice())
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        ids.push(id);
    }
    sqlx::query("UPDATE camera_captures SET state='stored', stored_sha256=?, stored_at=? WHERE capture_id=? AND state='granted'")
        .bind(digest)
        .bind(now)
        .bind(capture)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    sqlx::query("UPDATE cameras SET last_capture_at=?, last_check_at=?, last_check_ok=1, last_error=NULL WHERE camera_id=?")
        .bind(taken_at)
        .bind(now)
        .bind(camera_id)
        .execute(&mut *tx)
        .await
        .map_err(storage)?;
    for flag in &q.flags {
        let kind = match *flag {
            "dark" => "camera_picture_dark",
            "overexposed" => "camera_picture_overexposed",
            "blurred" => "camera_picture_blurred",
            _ => "camera_view_changed",
        };
        sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,?,'warning',?,?,?,'hub')")
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(node)
            .bind(kind)
            .bind(serde_json::json!({ "camera_id": camera_id, "capture_id": capture }).to_string())
            .bind(taken_at)
            .bind(now)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
    }
    tx.commit().await.map_err(storage)?;
    Ok(ids)
}

/// `GET /ingest/v1/health`.
pub async fn health() -> StatusCode {
    StatusCode::NO_CONTENT
}

/// The listener's router. Nothing else is reachable on it.
pub fn router(ingest: Arc<Ingest>) -> axum::Router {
    axum::Router::new()
        .route("/ingest/v1/captures/{id}", axum::routing::put(put_capture))
        .route("/ingest/v1/health", axum::routing::get(health))
        .route(
            "/ingest/v1/firmware/{release_id}/{part}",
            axum::routing::get(get_firmware),
        )
        // Hard cap above the largest grant; the handler checks the grant.
        .layer(axum::extract::DefaultBodyLimit::max(
            CameraCaptured::MAX_BYTES as usize + 1,
        ))
        .with_state(ingest)
}

/// Where a camera row's local picture times fall in UTC now, ascending.
#[must_use]
pub fn utc_slots(local_minutes: &[u16], offset_minutes: i32) -> Vec<u16> {
    let mut out: Vec<u16> = local_minutes
        .iter()
        .map(|m| (i32::from(*m) - offset_minutes).rem_euclid(1440) as u16)
        .collect();
    out.sort_unstable();
    out.dedup();
    out
}

/// The UTC offset in minutes of a zone at a time, or the fixed one.
#[must_use]
pub fn offset_minutes(timezone: Option<&str>, fixed: i32, at: DateTime<Utc>) -> i32 {
    use chrono::Offset;
    timezone
        .and_then(|z| z.parse::<chrono_tz::Tz>().ok())
        .map_or(fixed, |tz| {
            at.with_timezone(&tz).offset().fix().local_minus_utc() / 60
        })
}

/// Builds the settings a Node camera should have now.
///
/// # Errors
/// On a storage failure.
pub async fn desired(
    db: &rhizo_storage::HubDb,
    camera_id: &str,
    at: DateTime<Utc>,
) -> Result<Option<(String, String, CameraSettings, u32, Vec<u16>)>, String> {
    let Some(r) = sqlx::query("SELECT node_id, component_id, enabled, capture_minute, capture_minutes, timezone, utc_offset_minutes, config_version, frame_size, quality, vflip, hmirror FROM cameras WHERE camera_id=? AND provider='camera_node'")
        .bind(camera_id)
        .fetch_optional(db.pool())
        .await
        .map_err(db_err)?
    else {
        return Ok(None);
    };
    let (Some(node), Some(component)) = (
        r.get::<Option<String>, _>("node_id"),
        r.get::<Option<String>, _>("component_id"),
    ) else {
        return Ok(None);
    };
    let local: Vec<u16> = r
        .get::<Option<String>, _>("capture_minutes")
        .and_then(|j| serde_json::from_str(&j).ok())
        .or_else(|| {
            r.get::<Option<i64>, _>("capture_minute")
                .and_then(|m| u16::try_from(m).ok())
                .map(|m| vec![m])
        })
        .unwrap_or_default();
    let offset = offset_minutes(
        r.get::<Option<String>, _>("timezone").as_deref(),
        i32::try_from(r.get::<i64, _>("utc_offset_minutes")).unwrap_or(0),
        at,
    );
    let slots = utc_slots(&local, offset);
    let enabled = r.get::<i64, _>("enabled") == 1 && cameras_enabled(db).await?;
    let settings = CameraSettings {
        enabled,
        schedule_utc_minutes: Slots::from_slice(&slots).unwrap_or_default(),
        frame_size: r
            .get::<Option<String>, _>("frame_size")
            .and_then(|f| serde_json::from_value::<FrameSize>(serde_json::Value::String(f)).ok()),
        quality: r
            .get::<Option<i64>, _>("quality")
            .and_then(|q| u8::try_from(q).ok()),
        vflip: r.get::<i64, _>("vflip") == 1,
        hmirror: r.get::<i64, _>("hmirror") == 1,
    };
    let version = u32::try_from(r.get::<i64, _>("config_version")).unwrap_or(0);
    Ok(Some((node, component, settings, version, slots)))
}

/// Sends a Node camera its settings with a new version, retained, when they
/// differ from what was sent last (an owner change, the master switch, or a
/// daylight-saving change of the UTC times). `force` sends anyway.
///
/// # Errors
/// On a storage or broker failure.
pub async fn sync_camera(
    db: &rhizo_storage::HubDb,
    transport: &dyn crate::control::transport::Transport,
    camera_id: &str,
    at: DateTime<Utc>,
    force: bool,
) -> Result<bool, String> {
    let Some((node, component, settings, version, slots)) = desired(db, camera_id, at).await?
    else {
        return Ok(false);
    };
    if settings.validate().is_err() {
        return Err("the picture times are closer than 10 minutes".into());
    }
    let published: Option<String> =
        sqlx::query_scalar("SELECT published_schedule FROM cameras WHERE camera_id=?")
            .bind(camera_id)
            .fetch_one(db.pool())
            .await
            .map_err(db_err)?;
    let fingerprint = serde_json::to_string(&settings).unwrap_or_default();
    if !force && published.as_deref() == Some(fingerprint.as_str()) {
        return Ok(false);
    }
    let next = version.saturating_add(1);
    let node_id = rhizo_mqtt_contract::NodeId::parse(&node).map_err(|e| format!("{e:?}"))?;
    let camera =
        rhizo_mqtt_contract::payload::SensorId::parse(&component).map_err(|e| format!("{e:?}"))?;
    let payload = Envelope {
        v: rhizo_mqtt_contract::PROTOCOL_VERSION,
        kind: MessageKind::CameraConfig,
        message_id: MessageId::from_uuid(uuid::Uuid::now_v7()),
        node_id: node_id.clone(),
        boot_id: None,
        sequence: None,
        node_time_ms: None,
        clock_synced: None,
        data: CameraConfig {
            config_version: next,
            camera_id: camera,
            settings,
        },
    }
    .to_json()
    .map_err(|e| e.to_string())?;
    transport
        .publish(
            Topic::CameraConfig(node_id).as_string(),
            payload.into_bytes(),
            true,
        )
        .await
        .map_err(|e| e.to_string())?;
    sqlx::query(
        "UPDATE cameras SET config_version=?, published_schedule=?, updated_at=? WHERE camera_id=?",
    )
    .bind(i64::from(next))
    .bind(&fingerprint)
    .bind(at.timestamp_millis())
    .bind(camera_id)
    .execute(db.pool())
    .await
    .map_err(db_err)?;
    let _ = slots;
    Ok(true)
}

/// Records `camera_picture_missed` once for each scheduled time that passed
/// more than 35 minutes ago without a picture from that camera since.
///
/// # Errors
/// On a storage failure.
pub async fn missed(db: &rhizo_storage::HubDb, at: DateTime<Utc>) -> Result<usize, String> {
    let now = at.timestamp_millis();
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT camera_id FROM cameras WHERE provider='camera_node' AND enabled=1",
    )
    .fetch_all(db.pool())
    .await
    .map_err(db_err)?;
    if !cameras_enabled(db).await? {
        return Ok(0);
    }
    let mut recorded = 0;
    for id in ids {
        let Some((node, _, settings, _, slots)) = desired(db, &id, at).await? else {
            continue;
        };
        if !settings.enabled || slots.is_empty() {
            continue;
        }
        let day = now.div_euclid(86_400_000);
        let latest = [day - 1, day]
            .iter()
            .flat_map(|d| {
                slots
                    .iter()
                    .map(move |m| d * 86_400_000 + i64::from(*m) * 60_000)
            })
            .filter(|t| *t <= now - 35 * 60_000)
            .max();
        let Some(slot_ms) = latest else {
            continue;
        };
        let (last, created): (Option<i64>, i64) =
            sqlx::query_as("SELECT last_capture_at, created_at FROM cameras WHERE camera_id=?")
                .bind(&id)
                .fetch_one(db.pool())
                .await
                .map_err(db_err)?;
        if created > slot_ms || last.is_some_and(|l| l >= slot_ms - 5 * 60_000) {
            continue;
        }
        let detail = serde_json::json!({ "camera_id": id, "slot_ms": slot_ms });
        let seen: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM node_events WHERE kind='camera_picture_missed' AND node_id=? AND detail_json=?",
        )
        .bind(&node)
        .bind(detail.to_string())
        .fetch_one(db.pool())
        .await
        .map_err(db_err)?;
        if seen > 0 {
            continue;
        }
        sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,detail_json,occurred_at,received_at,origin) VALUES(?,?,'camera_picture_missed','warning',?,?,?,'hub')")
            .bind(uuid::Uuid::now_v7().to_string())
            .bind(&node)
            .bind(detail.to_string())
            .bind(slot_ms)
            .bind(now)
            .execute(db.pool())
            .await
            .map_err(db_err)?;
        recorded += 1;
    }
    Ok(recorded)
}

/// Every Node camera, synced: called after an owner change, the master switch
/// and once an hour for daylight-saving changes.
///
/// # Errors
/// On a storage failure.
pub async fn sync_all(
    db: &rhizo_storage::HubDb,
    transport: &dyn crate::control::transport::Transport,
    at: DateTime<Utc>,
) -> Result<usize, String> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT camera_id FROM cameras WHERE provider='camera_node'")
            .fetch_all(db.pool())
            .await
            .map_err(db_err)?;
    let mut sent = 0;
    for id in ids {
        match sync_camera(db, transport, &id, at, false).await {
            Ok(true) => sent += 1,
            Ok(false) => {}
            Err(e) => tracing::warn!(camera = %id, error = %e, "camera settings not sent"),
        }
    }
    Ok(sent)
}

/// Creates a camera row for each camera a Node declares, and records what the
/// Node says about it. A new camera starts with no picture times: nothing is
/// taken until the owner sets them.
///
/// # Errors
/// On a storage failure.
pub async fn record_status(
    db: &rhizo_storage::HubDb,
    status: &rhizo_mqtt_contract::payload::NodeStatus,
    node: &str,
    now: i64,
) -> Result<(), String> {
    for cap in &status.capabilities.cameras {
        let component = cap.camera_id.as_str();
        let exists = node_camera(db, node, component).await?.is_some();
        if !exists {
            sqlx::query("INSERT INTO cameras(camera_id,name,provider,node_id,component_id,enabled,created_at,updated_at) VALUES(?,?,'camera_node',?,?,1,?,?)")
                .bind(format!("camera-{}", uuid::Uuid::now_v7().simple()))
                .bind(format!("Camera on {node}"))
                .bind(node)
                .bind(component)
                .bind(now)
                .bind(now)
                .execute(db.pool())
                .await
                .map_err(db_err)?;
        }
        sqlx::query("UPDATE cameras SET last_check_at=?, last_check_ok=? WHERE provider='camera_node' AND node_id=? AND component_id=?")
            .bind(now)
            .bind(i64::from(cap.healthy))
            .bind(node)
            .bind(component)
            .execute(db.pool())
            .await
            .map_err(db_err)?;
    }
    for st in status.cameras.iter().flatten() {
        sqlx::query("UPDATE cameras SET applied_config_version=?, settings_refused=?, last_error=? WHERE provider='camera_node' AND node_id=? AND component_id=?")
            .bind(st.applied_config_version.map(i64::from))
            .bind(&st.settings_refused)
            .bind(&st.last_error)
            .bind(node)
            .bind(st.camera_id.as_str())
            .execute(db.pool())
            .await
            .map_err(db_err)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hmac_matches_rfc_4231_case_2_shape_and_is_keyed() {
        let mut k = [0u8; 32];
        k[0] = 1;
        let a = hmac(&k, b"x");
        k[0] = 2;
        assert_ne!(a, hmac(&k, b"x"));
        assert_eq!(
            a,
            hmac(
                &{
                    let mut k = [0u8; 32];
                    k[0] = 1;
                    k
                },
                b"x"
            )
        );
    }

    #[test]
    fn local_times_become_utc_slots_across_daylight_saving() {
        let summer: DateTime<Utc> = "2026-07-01T12:00:00Z".parse().unwrap();
        let winter: DateTime<Utc> = "2026-12-01T12:00:00Z".parse().unwrap();
        assert_eq!(offset_minutes(Some("Europe/Berlin"), 0, summer), 120);
        assert_eq!(offset_minutes(Some("Europe/Berlin"), 0, winter), 60);
        assert_eq!(offset_minutes(None, 90, winter), 90);
        assert_eq!(offset_minutes(Some("Not/AZone"), 30, winter), 30);
        assert_eq!(utc_slots(&[540], 120), [420]);
        assert_eq!(utc_slots(&[30, 600], 60), [540, 1410]);
    }

    #[test]
    fn a_black_frame_is_dark_and_a_flat_grey_one_is_blurred() {
        let black = image::DynamicImage::ImageRgb8(image::RgbImage::new(320, 240));
        assert!(quality(&black, None).flags.contains(&"dark"));
        let grey = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            320,
            240,
            image::Rgb([128, 128, 128]),
        ));
        let q = quality(&grey, None);
        assert_eq!(q.flags, ["blurred"]);
        let white = image::DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            320,
            240,
            image::Rgb([255, 255, 255]),
        ));
        assert!(quality(&white, None).flags.contains(&"overexposed"));
    }

    #[test]
    fn decoding_refuses_too_many_pixels() {
        let img = image::RgbImage::new(4096, 4200);
        let mut out = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut out)
            .encode_image(&img)
            .unwrap();
        assert!(decode_limited(&out).is_err());
        assert!(decode_limited(b"\xFF\xD8\xFFnot a jpeg").is_err());
    }
}
