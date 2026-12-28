//! Plant cameras (ADR-029, PRD 180): providers, capture and retention.
//!
//! A camera is a row in `cameras` with a **provider**, the way a still picture
//! is taken. The architecture does not depend on a model:
//!
//! - `simulated`: a drawn plant that grows with time, for tests and the UI.
//! - `http_snapshot`: a local network camera that answers a GET with a JPEG
//!   (most IP cameras have a snapshot URL).
//! - `esp32_s3`: an ESP32-S3 camera board running a snapshot firmware, which
//!   is the same request to its local address.
//! - `usb`: a camera on the Hub. Not built into this Hub yet; refused clearly.
//! - `camera_node`: a dedicated Node that sends pictures over MQTT. Designed in
//!   ADR-029, not built.
//!
//! Every picture passes [`crate::api::photos::process`] (decode, upright,
//! scale, re-encode, no EXIF or GPS), is cut to each plant's region and stored
//! on the Hub only. **No camera picture is queued for the Cloud or any other
//! service.** No video, no sound. A network camera must be on the local network.

#![allow(missing_docs)]
use crate::api::photos::{Processed, process};
use crate::error::HubError;
use image::{DynamicImage, Rgb, RgbImage};
use sqlx::Row as _;

/// Most pictures kept per plant from cameras: ten years of one a day.
pub const MAX_CAMERA_PHOTOS: i64 = 3650;
/// Longest a network camera may take to answer.
const FETCH_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Providers this Hub knows.
pub const PROVIDERS: [&str; 5] = [
    "simulated",
    "http_snapshot",
    "esp32_s3",
    "usb",
    "camera_node",
];

fn storage(e: sqlx::Error) -> HubError {
    HubError::Storage(rhizo_storage::StorageError::Database(e.to_string()))
}

/// Why a picture could not be taken.
#[derive(Debug, thiserror::Error)]
pub enum CameraError {
    /// This provider is not built into this Hub.
    #[error("the {0} provider is not available on this Hub yet")]
    Unsupported(&'static str),
    /// The address is not a local camera.
    #[error("a camera address must be http or https on the local network")]
    NotLocal,
    /// The camera did not answer or answered with an error.
    #[error("the camera did not answer: {0}")]
    Unreachable(String),
    /// The answer was not a usable picture.
    #[error("the camera sent no usable picture")]
    NotAPicture,
    /// A named secret is not set in the environment.
    #[error("the camera's secret {0} is not set")]
    SecretMissing(String),
}

/// One camera.
#[derive(Clone, Debug, PartialEq)]
pub struct Camera {
    pub camera_id: String,
    pub name: String,
    pub provider: String,
    pub endpoint: Option<String>,
    pub secret_ref: Option<String>,
    pub enabled: bool,
    pub capture_minute: Option<u16>,
    pub utc_offset_minutes: i16,
    pub last_capture_at: Option<i64>,
}

impl Camera {
    /// From a `cameras` row.
    #[must_use]
    pub fn from_row(r: &sqlx::sqlite::SqliteRow) -> Self {
        Self {
            camera_id: r.get("camera_id"),
            name: r.get("name"),
            provider: r.get("provider"),
            endpoint: r.get("endpoint"),
            secret_ref: r.get("secret_ref"),
            enabled: r.get::<i64, _>("enabled") != 0,
            capture_minute: r
                .get::<Option<i64>, _>("capture_minute")
                .map(|m| m.clamp(0, 1439) as u16),
            utc_offset_minutes: r.get::<i64, _>("utc_offset_minutes").clamp(-720, 840) as i16,
            last_capture_at: r.get("last_capture_at"),
        }
    }
}

/// Checks a camera address: http or https, a local host, no user info.
///
/// # Errors
/// [`CameraError::NotLocal`].
pub fn check_endpoint(text: &str) -> Result<reqwest::Url, CameraError> {
    let url = reqwest::Url::parse(text).map_err(|_| CameraError::NotLocal)?;
    if !matches!(url.scheme(), "http" | "https")
        || !url.username().is_empty()
        || url.password().is_some()
        || !rhizo_cloud_client::local_host(&url)
    {
        return Err(CameraError::NotLocal);
    }
    Ok(url)
}

/// A drawn plant for `simulated`: a pot and leaves that grow with `at_ms`.
#[must_use]
pub fn simulated_picture(at_ms: i64, seed: u32) -> RgbImage {
    let (w, h) = (640u32, 480u32);
    let days = (at_ms / 86_400_000).rem_euclid(3650) as f64;
    let growth = 0.55 + 0.45 * (days / 60.0).min(1.0);
    let mut img = RgbImage::from_pixel(w, h, Rgb([236, 232, 222]));
    // Pot.
    for y in 360..470 {
        let inset = (y - 360) / 6;
        for x in (250 + inset)..(390 - inset) {
            img.put_pixel(x, y, Rgb([168, 92, 60]));
        }
    }
    // Leaves: ellipses fanning out from the pot.
    let leaves = 7 + (seed % 3);
    for i in 0..leaves {
        let angle = -2.6 + 2.2 * f64::from(i) / f64::from(leaves - 1);
        let len = 150.0 * growth * (0.8 + 0.2 * ((f64::from(i) * 1.7).sin().abs()));
        let (cx, cy) = (
            320.0 + angle.cos() * len * 0.55,
            360.0 + angle.sin() * len * 0.9,
        );
        let (a, b) = (len * 0.42, len * 0.2);
        let green = Rgb([
            (46.0 + 20.0 * (f64::from(i) * 0.9).sin().abs()) as u8,
            (120.0 + 40.0 * growth) as u8,
            60,
        ]);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (f64::from(x) - cx, f64::from(y) - cy);
                let (rx, ry) = (
                    dx * angle.cos() + dy * angle.sin(),
                    -dx * angle.sin() + dy * angle.cos(),
                );
                if (rx / a).powi(2) + (ry / b).powi(2) <= 1.0 {
                    img.put_pixel(x, y, green);
                }
            }
        }
    }
    img
}

fn png(img: &RgbImage) -> Vec<u8> {
    let mut out = Vec::new();
    let _ = DynamicImage::ImageRgb8(img.clone())
        .write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png);
    out
}

/// Takes one picture, as the camera sends it.
///
/// # Errors
/// Why no picture came.
pub async fn capture(camera: &Camera, now_ms: i64) -> Result<Vec<u8>, CameraError> {
    match camera.provider.as_str() {
        "simulated" => {
            let seed = camera.camera_id.bytes().map(u32::from).sum();
            Ok(png(&simulated_picture(now_ms, seed)))
        }
        "http_snapshot" | "esp32_s3" => {
            let url = check_endpoint(camera.endpoint.as_deref().unwrap_or_default())?;
            let client = reqwest::Client::builder()
                .timeout(FETCH_TIMEOUT)
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .map_err(|e| CameraError::Unreachable(e.to_string()))?;
            let mut request = client.get(url);
            if let Some(name) = &camera.secret_ref {
                // "user:password" in an environment variable; never stored.
                let value = std::env::var(format!("RHIZO_CAMERA_{}", name.to_uppercase()))
                    .map_err(|_| CameraError::SecretMissing(name.clone()))?;
                let (user, password) = value.split_once(':').unwrap_or((value.as_str(), ""));
                request = request.basic_auth(user, Some(password));
            }
            let response = request
                .send()
                .await
                .map_err(|e| CameraError::Unreachable(e.without_url().to_string()))?;
            if !response.status().is_success() {
                return Err(CameraError::Unreachable(response.status().to_string()));
            }
            let bytes = response
                .bytes()
                .await
                .map_err(|e| CameraError::Unreachable(e.without_url().to_string()))?;
            if bytes.len() > crate::api::photos::MAX_UPLOAD {
                return Err(CameraError::NotAPicture);
            }
            Ok(bytes.to_vec())
        }
        "usb" => Err(CameraError::Unsupported("usb")),
        "camera_node" => Err(CameraError::Unsupported("camera_node")),
        _ => Err(CameraError::Unsupported("unknown")),
    }
}

/// A plant's region of a picture, as fractions of width and height.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Region {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

/// Cuts a region out of a picture and processes it like an upload.
///
/// # Errors
/// When the picture cannot be decoded.
pub fn cut(bytes: &[u8], region: Region) -> Result<Processed, CameraError> {
    let image = image::load_from_memory(bytes).map_err(|_| CameraError::NotAPicture)?;
    cut_image(&image, region)
}

/// Cuts a region out of a decoded picture and processes it like an upload.
///
/// # Errors
/// When the region cannot be encoded.
pub fn cut_image(image: &image::DynamicImage, region: Region) -> Result<Processed, CameraError> {
    let (iw, ih) = (f64::from(image.width()), f64::from(image.height()));
    let x = (region.x.clamp(0.0, 1.0) * iw) as u32;
    let y = (region.y.clamp(0.0, 1.0) * ih) as u32;
    let w =
        ((region.w.clamp(0.0, 1.0) * iw) as u32).clamp(1, image.width() - x.min(image.width() - 1));
    let h = ((region.h.clamp(0.0, 1.0) * ih) as u32)
        .clamp(1, image.height() - y.min(image.height() - 1));
    let part = image.crop_imm(x, y, w, h);
    let mut out = Vec::new();
    part.write_to(&mut std::io::Cursor::new(&mut out), image::ImageFormat::Png)
        .map_err(|_| CameraError::NotAPicture)?;
    process(&out).map_err(|_| CameraError::NotAPicture)
}

/// The plants a camera sees and their regions.
///
/// # Errors
/// On a storage failure.
pub async fn plants(
    db: &rhizo_storage::HubDb,
    camera: &str,
) -> Result<Vec<(String, Region)>, HubError> {
    let rows = sqlx::query(
        "SELECT plant_id,x,y,w,h FROM camera_plants WHERE camera_id=? ORDER BY plant_id",
    )
    .bind(camera)
    .fetch_all(db.pool())
    .await
    .map_err(storage)?;
    Ok(rows
        .iter()
        .map(|r| {
            (
                r.get("plant_id"),
                Region {
                    x: r.get("x"),
                    y: r.get("y"),
                    w: r.get("w"),
                    h: r.get("h"),
                },
            )
        })
        .collect())
}

/// Takes a picture and stores one photo per plant. Returns the photo ids, or
/// records the failure on the camera and returns it.
///
/// # Errors
/// [`CameraError`] inside `Ok(Err)`; a storage failure as `Err`.
pub async fn capture_and_store(
    db: &rhizo_storage::HubDb,
    camera: &Camera,
    now_ms: i64,
) -> Result<Result<Vec<String>, CameraError>, HubError> {
    let regions = plants(db, &camera.camera_id).await?;
    let picture = match capture(camera, now_ms).await {
        Ok(p) => p,
        Err(e) => {
            record_check(db, &camera.camera_id, now_ms, Some(&e.to_string())).await?;
            return Ok(Err(e));
        }
    };
    let mut ids = Vec::new();
    for (plant, region) in regions {
        let bytes = picture.clone();
        let processed = tokio::task::spawn_blocking(move || cut(&bytes, region))
            .await
            .map_err(|e| HubError::Decode(e.to_string()))?;
        let processed = match processed {
            Ok(p) => p,
            Err(e) => {
                record_check(db, &camera.camera_id, now_ms, Some(&e.to_string())).await?;
                return Ok(Err(e));
            }
        };
        let id = format!("photo-{}", uuid::Uuid::now_v7().simple());
        let mut tx = db
            .pool()
            .begin_with("BEGIN IMMEDIATE")
            .await
            .map_err(storage)?;
        sqlx::query("INSERT INTO photos(photo_id,subject_kind,subject_id,taken_at,created_at,mime,width,height,size_bytes,sha256,caption,source,camera_id) VALUES(?,'plant',?,?,?,'image/jpeg',?,?,?,?,?,'camera',?)")
            .bind(&id)
            .bind(&plant)
            .bind(now_ms)
            .bind(now_ms)
            .bind(i64::from(processed.width))
            .bind(i64::from(processed.height))
            .bind(processed.full.len() as i64)
            .bind(&processed.sha256)
            .bind(&camera.name)
            .bind(&camera.camera_id)
            .execute(&mut *tx)
            .await
            .map_err(storage)?;
        for (variant, bytes) in [("full", &processed.full), ("thumb", &processed.thumb)] {
            sqlx::query("INSERT INTO photo_data(photo_id,variant,bytes) VALUES(?,?,?)")
                .bind(&id)
                .bind(variant)
                .bind(bytes.as_slice())
                .execute(&mut *tx)
                .await
                .map_err(storage)?;
        }
        tx.commit().await.map_err(storage)?;
        ids.push(id);
    }
    sqlx::query("UPDATE cameras SET last_capture_at=?, last_check_at=?, last_check_ok=1, last_error=NULL WHERE camera_id=?")
        .bind(now_ms)
        .bind(now_ms)
        .bind(&camera.camera_id)
        .execute(db.pool())
        .await
        .map_err(storage)?;
    enforce_retention(db, now_ms).await?;
    Ok(Ok(ids))
}

/// Stores the outcome of a check or capture.
///
/// # Errors
/// On a storage failure.
pub async fn record_check(
    db: &rhizo_storage::HubDb,
    camera: &str,
    now_ms: i64,
    error: Option<&str>,
) -> Result<(), HubError> {
    sqlx::query(
        "UPDATE cameras SET last_check_at=?, last_check_ok=?, last_error=? WHERE camera_id=?",
    )
    .bind(now_ms)
    .bind(i64::from(error.is_none()))
    .bind(error)
    .bind(camera)
    .execute(db.pool())
    .await
    .map_err(storage)?;
    Ok(())
}

/// The photo settings, with defaults when none were saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub camera_retention_days: i64,
    pub retain_manual: bool,
    pub max_storage_mb: i64,
    pub in_backup: bool,
    pub external_ai_allowed: bool,
}

/// Reads the photo settings.
///
/// # Errors
/// On a storage failure.
pub async fn settings(db: &rhizo_storage::HubDb) -> Result<Settings, HubError> {
    let row = sqlx::query("SELECT * FROM photo_settings WHERE singleton=1")
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
    Ok(row.map_or(
        Settings {
            camera_retention_days: 365,
            retain_manual: true,
            max_storage_mb: 2048,
            in_backup: true,
            external_ai_allowed: false,
        },
        |r| Settings {
            camera_retention_days: r.get("camera_retention_days"),
            retain_manual: r.get::<i64, _>("retain_manual") != 0,
            max_storage_mb: r.get("max_storage_mb"),
            in_backup: r.get::<i64, _>("in_backup") != 0,
            external_ai_allowed: r.get::<i64, _>("external_ai_allowed") != 0,
        },
    ))
}

/// Deletes camera pictures past their retention, then the oldest camera
/// pictures while all pictures together exceed the storage limit. Manual
/// pictures go only when the owner turned `retain_manual` off, and then only
/// by age. Returns how many were deleted.
///
/// # Errors
/// On a storage failure.
pub async fn enforce_retention(db: &rhizo_storage::HubDb, now_ms: i64) -> Result<u64, HubError> {
    let s = settings(db).await?;
    let cutoff = now_ms - s.camera_retention_days * 86_400_000;
    let mut deleted = sqlx::query(
        "DELETE FROM photos WHERE taken_at<? AND (source='camera' OR ?=0)
         AND photo_id NOT IN (SELECT cover_photo_id FROM plant_details WHERE cover_photo_id IS NOT NULL)",
    )
    .bind(cutoff)
    .bind(i64::from(s.retain_manual))
    .execute(db.pool())
    .await
    .map_err(storage)?
    .rows_affected();
    // Per plant, at most MAX_CAMERA_PHOTOS from cameras.
    deleted += sqlx::query(
        "DELETE FROM photos WHERE source='camera' AND photo_id IN (
           SELECT photo_id FROM (SELECT photo_id, row_number() OVER (PARTITION BY subject_id ORDER BY taken_at DESC) AS n
             FROM photos WHERE source='camera') WHERE n>?)",
    )
    .bind(MAX_CAMERA_PHOTOS)
    .execute(db.pool())
    .await
    .map_err(storage)?
    .rows_affected();
    let limit = s.max_storage_mb * 1024 * 1024;
    loop {
        let used: i64 = sqlx::query_scalar("SELECT coalesce(sum(length(bytes)),0) FROM photo_data")
            .fetch_one(db.pool())
            .await
            .map_err(storage)?;
        if used <= limit {
            break;
        }
        let oldest: Option<String> = sqlx::query_scalar(
            "SELECT photo_id FROM photos WHERE source='camera' ORDER BY taken_at LIMIT 1",
        )
        .fetch_optional(db.pool())
        .await
        .map_err(storage)?;
        let Some(oldest) = oldest else { break };
        deleted += sqlx::query("DELETE FROM photos WHERE photo_id=?")
            .bind(oldest)
            .execute(db.pool())
            .await
            .map_err(storage)?
            .rows_affected();
    }
    Ok(deleted)
}

/// Whether a camera's daily picture is due: today's capture minute has passed
/// within the last six hours, and no picture was taken since.
#[must_use]
pub fn due(camera: &Camera, now_ms: i64) -> bool {
    let Some(minute) = camera.capture_minute.filter(|_| camera.enabled) else {
        return false;
    };
    let offset = i64::from(camera.utc_offset_minutes) * 60_000;
    let midnight = (now_ms + offset).div_euclid(86_400_000) * 86_400_000 - offset;
    let mut at = midnight + i64::from(minute) * 60_000;
    if at > now_ms {
        at -= 86_400_000;
    }
    now_ms - at <= 6 * 3_600_000 && camera.last_capture_at.is_none_or(|last| last < at)
}

/// Takes each due daily picture, once a minute, until shutdown.
pub async fn run(
    db: rhizo_storage::HubDb,
    clock: std::sync::Arc<dyn rhizo_domain::Clock>,
    transport: Option<std::sync::Arc<dyn crate::control::transport::Transport>>,
    mut shutdown: tokio::sync::watch::Receiver<bool>,
) -> Result<(), String> {
    let mut ticker = tokio::time::interval(std::time::Duration::from_secs(60));
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            changed = shutdown.changed() => if changed.is_err() || *shutdown.borrow() { return Ok(()); },
            _ = ticker.tick() => {
                let now = clock.now().timestamp_millis();
                // Node cameras take their own pictures; the Hub keeps their
                // settings current (a daylight-saving change moves the UTC
                // times) and notices a missed picture.
                if let Some(t) = &transport
                    && let Err(error) = crate::ingest::sync_all(&db, t.as_ref(), clock.now()).await
                {
                    tracing::warn!(%error, "camera settings not synced");
                }
                if let Err(error) = crate::ingest::missed(&db, clock.now()).await {
                    tracing::warn!(%error, "missed pictures not checked");
                }
                let cameras = match sqlx::query("SELECT * FROM cameras WHERE enabled=1 AND provider<>'camera_node'").fetch_all(db.pool()).await {
                    Ok(rows) => rows.iter().map(Camera::from_row).collect::<Vec<_>>(),
                    Err(error) => { tracing::warn!(%error, "could not read cameras"); continue; }
                };
                for camera in cameras.into_iter().filter(|c| due(c, now)) {
                    match capture_and_store(&db, &camera, now).await {
                        Ok(Ok(ids)) => tracing::info!(camera = camera.camera_id, photos = ids.len(), "daily picture taken"),
                        Ok(Err(error)) => tracing::warn!(camera = camera.camera_id, %error, "daily picture failed"),
                        Err(error) => tracing::warn!(camera = camera.camera_id, %error, "daily picture not stored"),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_local_cameras_without_credentials_in_the_address() {
        assert!(check_endpoint("http://192.168.1.40/capture").is_ok());
        assert!(check_endpoint("http://esp32-cam/capture").is_ok());
        assert!(check_endpoint("https://[fd00::4]/snap.jpg").is_ok());
        for bad in [
            "http://example.com/cam.jpg",
            "http://admin:secret@192.168.1.40/",
            "rtsp://192.168.1.40/stream",
            "file:///etc/passwd",
            "http://8.8.8.8/x",
        ] {
            assert!(check_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_simulated_plant_grows_and_a_region_is_cut_and_cleaned() {
        let young = simulated_picture(0, 1);
        let old = simulated_picture(60 * 86_400_000, 1);
        let green = |i: &RgbImage| i.pixels().filter(|p| p.0[1] > 130 && p.0[0] < 100).count();
        assert!(green(&old) > green(&young));
        let p = cut(
            &png(&old),
            Region {
                x: 0.25,
                y: 0.25,
                w: 0.5,
                h: 0.75,
            },
        )
        .unwrap();
        assert_eq!((p.width, p.height), (320, 360));
        assert!(p.full.starts_with(&[0xFF, 0xD8]), "re-encoded as JPEG");
    }

    #[test]
    fn the_daily_picture_is_due_once_after_its_minute() {
        let mut c = Camera {
            camera_id: "c".into(),
            name: "c".into(),
            provider: "simulated".into(),
            endpoint: None,
            secret_ref: None,
            enabled: true,
            capture_minute: Some(10 * 60),
            utc_offset_minutes: 60,
            last_capture_at: None,
        };
        let h = 3_600_000;
        assert!(!due(&c, 8 * h), "09:00 local");
        assert!(due(&c, 9 * h + 1), "10:00 local");
        c.last_capture_at = Some(9 * h + 1);
        assert!(!due(&c, 12 * h));
        c.last_capture_at = Some(9 * h - 24 * h);
        assert!(
            !due(&c, 9 * h + 7 * h),
            "more than six hours late: wait for tomorrow"
        );
        c.enabled = false;
        assert!(!due(&c, 9 * h + 1));
    }
}
