//! Pictures the owner takes of plants and hardware (PRD 132).
//!
//! Every upload is decoded and encoded again as a JPEG. That checks that it is
//! a picture at all, bounds its size, turns it upright, and leaves out
//! everything that is not pixels: EXIF, GPS position, camera serial numbers,
//! comments. The bytes stay in the Hub database, so they work without the
//! internet and a copy of the database is a copy of the pictures. Nothing
//! sends a picture anywhere: `cloud_allowed` stays false until the owner agrees.
#![allow(missing_docs)]
use super::{
    ApiState,
    support::{error, parse_timestamp, storage_error, timestamp},
};
use axum::{
    Json,
    body::Bytes,
    extract::{Path, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, codecs::jpeg};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::io::Cursor;

/// The largest file accepted.
pub const MAX_UPLOAD: usize = 15 * 1024 * 1024;
/// The longest side of a stored picture and of its thumbnail.
const FULL_SIDE: u32 = 2048;
const THUMB_SIDE: u32 = 400;
/// The largest picture decoded, so a small file cannot claim a huge canvas.
const MAX_SIDE: u32 = 12_000;
const MAX_DECODED: u64 = 400 * 1024 * 1024;
/// Pictures of one plant or piece of hardware.
const MAX_PER_SUBJECT: i64 = 200;
const MAX_CAPTION: usize = 200;

/// What can own a picture, with the table that says it exists.
const SUBJECTS: [(&str, &str); 4] = [
    (
        "plant",
        "SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL",
    ),
    (
        "species",
        "SELECT 1 FROM user_species WHERE species_id=? AND deleted_at IS NULL",
    ),
    (
        "hardware_model",
        "SELECT 1 FROM hardware_models WHERE model_id=? AND deleted_at IS NULL",
    ),
    ("equipment", "SELECT 1 FROM equipment WHERE equipment_id=?"),
];

/// Why a file is not stored.
#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    Empty,
    TooLarge,
    NotAPicture,
    TooManyPixels,
    Broken,
}

impl Refusal {
    fn answer(&self) -> Response {
        let (status, code, message) = match self {
            Self::Empty => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "photo_empty",
                "the file is empty",
            ),
            Self::TooLarge => (
                StatusCode::PAYLOAD_TOO_LARGE,
                "photo_too_large",
                "a picture may have at most 15 MB",
            ),
            Self::NotAPicture => (
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "photo_format",
                "only JPEG, PNG and WebP pictures are accepted",
            ),
            Self::TooManyPixels => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "photo_dimensions",
                "the picture is larger than 12000 pixels on a side",
            ),
            Self::Broken => (
                StatusCode::UNPROCESSABLE_ENTITY,
                "photo_broken",
                "the picture could not be read",
            ),
        };
        error(status, code, message)
    }
}

/// A picture ready to store.
#[derive(Debug)]
pub struct Processed {
    pub full: Vec<u8>,
    pub thumb: Vec<u8>,
    pub width: u32,
    pub height: u32,
    pub sha256: String,
}

/// Lays a picture with transparency on white, as JPEG has none.
fn flattened(image: &DynamicImage) -> image::RgbImage {
    if !image.color().has_alpha() {
        return image.to_rgb8();
    }
    let rgba = image.to_rgba8();
    image::RgbImage::from_fn(rgba.width(), rgba.height(), |x, y| {
        let [r, g, b, a] = rgba.get_pixel(x, y).0;
        let mix = |c: u8| ((u16::from(c) * u16::from(a) + 255 * (255 - u16::from(a))) / 255) as u8;
        image::Rgb([mix(r), mix(g), mix(b)])
    })
}

fn encode(image: &DynamicImage, quality: u8) -> Result<Vec<u8>, Refusal> {
    let mut out = Vec::new();
    jpeg::JpegEncoder::new_with_quality(&mut out, quality)
        .encode_image(&flattened(image))
        .map_err(|_| Refusal::Broken)?;
    Ok(out)
}

/// Checks, turns upright, scales and encodes a picture without its metadata.
///
/// # Errors
/// The reason the file is not a usable picture.
pub fn process(bytes: &[u8]) -> Result<Processed, Refusal> {
    if bytes.is_empty() {
        return Err(Refusal::Empty);
    }
    if bytes.len() > MAX_UPLOAD {
        return Err(Refusal::TooLarge);
    }
    let format = image::guess_format(bytes).map_err(|_| Refusal::NotAPicture)?;
    if !matches!(
        format,
        ImageFormat::Jpeg | ImageFormat::Png | ImageFormat::WebP
    ) {
        return Err(Refusal::NotAPicture);
    }
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_DECODED);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| match e {
        image::ImageError::Limits(_) => Refusal::TooManyPixels,
        _ => Refusal::Broken,
    })?;
    let orientation = decoder.orientation().map_err(|_| Refusal::Broken)?;
    let mut image = DynamicImage::from_decoder(decoder).map_err(|e| match e {
        image::ImageError::Limits(_) => Refusal::TooManyPixels,
        _ => Refusal::Broken,
    })?;
    image.apply_orientation(orientation);
    if image.width() > FULL_SIDE || image.height() > FULL_SIDE {
        image = image.resize(FULL_SIDE, FULL_SIDE, image::imageops::FilterType::Triangle);
    }
    let thumb = image.thumbnail(THUMB_SIDE, THUMB_SIDE);
    let full = encode(&image, 85)?;
    let sha256 = Sha256::digest(&full)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    Ok(Processed {
        thumb: encode(&thumb, 80)?,
        width: image.width(),
        height: image.height(),
        sha256,
        full,
    })
}

async fn processed(body: Bytes) -> Result<Processed, Box<Response>> {
    tokio::task::spawn_blocking(move || process(&body))
        .await
        .map_err(|_| Box::new(storage_error()))?
        .map_err(|r| Box::new(r.answer()))
}

fn subject_query(kind: &str) -> Option<&'static str> {
    SUBJECTS.iter().find(|(k, _)| *k == kind).map(|(_, q)| *q)
}

pub(super) fn photo_json(row: &sqlx::sqlite::SqliteRow) -> Value {
    use sqlx::Row as _;
    let id: String = row.get("photo_id");
    json!({
        "photo_id": id,
        "subject_kind": row.get::<String, _>("subject_kind"),
        "subject_id": row.get::<String, _>("subject_id"),
        "taken_at": timestamp(row.get("taken_at")),
        "created_at": timestamp(row.get("created_at")),
        "width": row.get::<i64, _>("width"),
        "height": row.get::<i64, _>("height"),
        "size_bytes": row.get::<i64, _>("size_bytes"),
        "sha256": row.get::<String, _>("sha256"),
        "caption": row.get::<Option<String>, _>("caption"),
        "cloud_allowed": row.get::<i64, _>("cloud_allowed") != 0,
        // 'manual' upload or 'camera' capture; camera pictures stay on the Hub.
        "source": row.get::<String, _>("source"),
        "camera_id": row.get::<Option<String>, _>("camera_id"),
        // pending, synced or rejected; null where nothing is sent (not a plant).
        "cloud": row.get::<Option<String>, _>("cloud_state"),
        // Automatic checks of a Node camera picture (PRD 200): flags, lamps on,
        // and the light readings with their own times.
        "quality": row.try_get::<Option<String>, _>("quality_flags").ok().flatten().map(|f| json!({
            "flags": f.split(',').filter(|s| !s.is_empty()).collect::<Vec<_>>(),
            "lights_on": row.try_get::<Option<String>, _>("quality_lights").ok().flatten().and_then(|j| serde_json::from_str::<Value>(&j).ok()),
            "light": row.try_get::<Option<String>, _>("quality_light").ok().flatten().and_then(|j| serde_json::from_str::<Value>(&j).ok()),
        })),
        "full": format!("/api/v1/photos/{id}/full"),
        "thumb": format!("/api/v1/photos/{id}/thumb"),
    })
}

macro_rules! columns {
    () => {
        "photo_id,subject_kind,subject_id,taken_at,created_at,width,height,size_bytes,sha256,caption,cloud_allowed,source,camera_id,(SELECT state FROM photo_sync s WHERE s.photo_id=photos.photo_id) AS cloud_state,(SELECT flags FROM photo_quality q WHERE q.photo_id=photos.photo_id) AS quality_flags,(SELECT lights_on FROM photo_quality q WHERE q.photo_id=photos.photo_id) AS quality_lights,(SELECT light FROM photo_quality q WHERE q.photo_id=photos.photo_id) AS quality_light"
    };
}

/// The columns `photo_json` reads, for other modules' queries.
pub(super) use columns;

async fn one(state: &ApiState, id: &str) -> Result<Option<Value>, sqlx::Error> {
    let row = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM photos WHERE photo_id=?"
    ))
    .bind(id)
    .fetch_optional(state.db.pool())
    .await?;
    Ok(row.as_ref().map(photo_json))
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, "photo_not_found", "unknown picture")
}

fn caption(text: Option<String>) -> Result<Option<String>, Box<Response>> {
    let text = text.map(|t| t.trim().to_owned()).filter(|t| !t.is_empty());
    if text
        .as_ref()
        .is_some_and(|t| t.chars().count() > MAX_CAPTION || t.chars().any(char::is_control))
    {
        return Err(Box::new(error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_caption",
            "a caption has at most 200 characters and no control characters",
        )));
    }
    Ok(text)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Subject {
    subject_kind: String,
    subject_id: String,
    #[serde(default)]
    taken_at: Option<String>,
    #[serde(default)]
    caption: Option<String>,
}

/// `POST /photos?subject_kind=plant&subject_id=...`: the file is the body.
pub async fn upload(
    State(state): State<ApiState>,
    Query(q): Query<Subject>,
    body: Bytes,
) -> Response {
    let Some(exists) = subject_query(&q.subject_kind) else {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_subject",
            "subject_kind is plant, species, hardware_model or equipment",
        );
    };
    let found: Result<Option<i64>, _> = sqlx::query_scalar(exists)
        .bind(&q.subject_id)
        .fetch_optional(state.db.pool())
        .await;
    match found {
        Ok(Some(_)) => {}
        Ok(None) => {
            return error(
                StatusCode::NOT_FOUND,
                "subject_not_found",
                "nothing to attach the picture to",
            );
        }
        Err(_) => return storage_error(),
    }
    let now = state.clock.now().timestamp_millis();
    let taken_at = match q.taken_at.as_deref() {
        None => now,
        Some(text) => match parse_timestamp(text) {
            Some(at) if at <= now + 86_400_000 => at,
            _ => {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "invalid_taken_at",
                    "taken_at is an RFC 3339 time, not in the future",
                );
            }
        },
    };
    let caption = match caption(q.caption) {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let count: Result<i64, _> =
        sqlx::query_scalar("SELECT count(*) FROM photos WHERE subject_kind=? AND subject_id=?")
            .bind(&q.subject_kind)
            .bind(&q.subject_id)
            .fetch_one(state.db.pool())
            .await;
    match count {
        Ok(n) if n >= MAX_PER_SUBJECT => {
            return error(
                StatusCode::CONFLICT,
                "too_many_photos",
                "at most 200 pictures each",
            );
        }
        Ok(_) => {}
        Err(_) => return storage_error(),
    }
    let picture = match processed(body).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let id = format!("photo-{}", uuid::Uuid::now_v7().simple());
    let stored = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("INSERT INTO photos(photo_id,subject_kind,subject_id,taken_at,created_at,mime,width,height,size_bytes,sha256,caption) VALUES(?,?,?,?,?,'image/jpeg',?,?,?,?,?)")
            .bind(&id)
            .bind(&q.subject_kind)
            .bind(&q.subject_id)
            .bind(taken_at)
            .bind(now)
            .bind(i64::from(picture.width))
            .bind(i64::from(picture.height))
            .bind(picture.full.len() as i64)
            .bind(&picture.sha256)
            .bind(&caption)
            .execute(&mut *tx)
            .await?;
        for (variant, bytes) in [("full", &picture.full), ("thumb", &picture.thumb)] {
            sqlx::query("INSERT INTO photo_data(photo_id,variant,bytes) VALUES(?,?,?)")
                .bind(&id)
                .bind(variant)
                .bind(bytes.as_slice())
                .execute(&mut *tx)
                .await?;
        }
        if q.subject_kind == crate::cloud::photos::SUBJECT {
            crate::cloud::photos::queue_upload(&mut tx, &id, &picture.sha256, now).await?;
        }
        tx.commit().await
    };
    if stored.await.is_err() {
        return storage_error();
    }
    match one(&state, &id).await {
        Ok(Some(photo)) => (StatusCode::CREATED, Json(photo)).into_response(),
        _ => storage_error(),
    }
}

/// `PUT /photos/{id}/image`: the same picture place with a new file.
pub async fn replace(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    match one(&state, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(_) => return storage_error(),
    }
    let picture = match processed(body).await {
        Ok(p) => p,
        Err(r) => return *r,
    };
    let now = state.clock.now().timestamp_millis();
    let stored = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("UPDATE photos SET width=?,height=?,size_bytes=?,sha256=? WHERE photo_id=?")
            .bind(i64::from(picture.width))
            .bind(i64::from(picture.height))
            .bind(picture.full.len() as i64)
            .bind(&picture.sha256)
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        for (variant, bytes) in [("full", &picture.full), ("thumb", &picture.thumb)] {
            sqlx::query("UPDATE photo_data SET bytes=? WHERE photo_id=? AND variant=?")
                .bind(bytes.as_slice())
                .bind(&id)
                .bind(variant)
                .execute(&mut *tx)
                .await?;
        }
        let kind: String = sqlx::query_scalar("SELECT subject_kind FROM photos WHERE photo_id=?")
            .bind(&id)
            .fetch_one(&mut *tx)
            .await?;
        if kind == crate::cloud::photos::SUBJECT {
            crate::cloud::photos::queue_upload(&mut tx, &id, &picture.sha256, now).await?;
        }
        tx.commit().await
    };
    if stored.await.is_err() {
        return storage_error();
    }
    match one(&state, &id).await {
        Ok(Some(photo)) => Json(photo).into_response(),
        _ => storage_error(),
    }
}

#[derive(Deserialize)]
pub struct ListQuery {
    subject_kind: String,
    subject_id: String,
}

/// `GET /photos?subject_kind=..&subject_id=..`: newest first.
pub async fn list(State(state): State<ApiState>, Query(q): Query<ListQuery>) -> Response {
    let rows = sqlx::query(concat!(
        "SELECT ",
        columns!(),
        " FROM photos WHERE subject_kind=? AND subject_id=? ORDER BY taken_at DESC, created_at DESC"
    ))
    .bind(&q.subject_kind)
    .bind(&q.subject_id)
    .fetch_all(state.db.pool())
    .await;
    match rows {
        Ok(rows) => {
            Json(json!({"photos": rows.iter().map(photo_json).collect::<Vec<_>>()})).into_response()
        }
        Err(_) => storage_error(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchPhoto {
    #[serde(default)]
    taken_at: Option<String>,
    #[serde(default, deserialize_with = "present")]
    caption: Option<Option<String>>,
}

fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

/// `PATCH /photos/{id}`: when it was taken, and its caption.
pub async fn patch(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<PatchPhoto>,
) -> Response {
    let now = state.clock.now().timestamp_millis();
    let taken_at = match body.taken_at.as_deref().map(parse_timestamp) {
        None => None,
        Some(Some(at)) if at <= now + 86_400_000 => Some(at),
        Some(_) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_taken_at",
                "taken_at is an RFC 3339 time, not in the future",
            );
        }
    };
    let caption = match body.caption.map(caption).transpose() {
        Ok(c) => c,
        Err(r) => return *r,
    };
    let done = sqlx::query("UPDATE photos SET taken_at=coalesce(?,taken_at), caption=CASE WHEN ? THEN ? ELSE caption END WHERE photo_id=?")
        .bind(taken_at)
        .bind(caption.is_some())
        .bind(caption.flatten())
        .bind(&id)
        .execute(state.db.pool())
        .await;
    match done {
        Ok(d) if d.rows_affected() == 0 => not_found(),
        Ok(_) => match one(&state, &id).await {
            Ok(Some(photo)) => Json(photo).into_response(),
            _ => storage_error(),
        },
        Err(_) => storage_error(),
    }
}

/// Removes every use of a picture that is going away.
pub(super) async fn forget(
    tx: &mut sqlx::SqliteConnection,
    id: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    let kind: Option<String> =
        sqlx::query_scalar("SELECT subject_kind FROM photos WHERE photo_id=?")
            .bind(id)
            .fetch_optional(&mut *tx)
            .await?;
    if kind.as_deref() == Some(crate::cloud::photos::SUBJECT) {
        crate::cloud::photos::queue_delete(tx, id, now).await?;
    }
    for sql in [
        "UPDATE plant_details SET cover_photo_id=NULL WHERE cover_photo_id=?",
        "UPDATE user_species SET photo_id=NULL WHERE photo_id=?",
        "UPDATE hardware_models SET photo_id=NULL WHERE photo_id=?",
        "UPDATE equipment SET photo_id=NULL WHERE photo_id=?",
        "DELETE FROM photo_data WHERE photo_id=?",
        "DELETE FROM photos WHERE photo_id=?",
    ] {
        sqlx::query(sql).bind(id).execute(&mut *tx).await?;
    }
    Ok(())
}

/// Removes every picture of a subject that is deleted.
pub(super) async fn forget_subject(
    tx: &mut sqlx::SqliteConnection,
    kind: &str,
    subject: &str,
    now: i64,
) -> Result<(), sqlx::Error> {
    let ids: Vec<String> =
        sqlx::query_scalar("SELECT photo_id FROM photos WHERE subject_kind=? AND subject_id=?")
            .bind(kind)
            .bind(subject)
            .fetch_all(&mut *tx)
            .await?;
    for id in ids {
        forget(tx, &id, now).await?;
    }
    Ok(())
}

/// `DELETE /photos/{id}`.
pub async fn delete(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    match one(&state, &id).await {
        Ok(Some(_)) => {}
        Ok(None) => return not_found(),
        Err(_) => return storage_error(),
    }
    let now = state.clock.now().timestamp_millis();
    let done = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        forget(&mut tx, &id, now).await?;
        tx.commit().await
    };
    match done.await {
        Ok(()) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

/// `GET /photos/{id}/full` and `/thumb`: the JPEG.
pub async fn file(
    State(state): State<ApiState>,
    Path((id, variant)): Path<(String, String)>,
    headers: HeaderMap,
) -> Response {
    if variant != "full" && variant != "thumb" {
        return not_found();
    }
    let row: Result<Option<(Vec<u8>, String)>, _> = sqlx::query_as(
        "SELECT d.bytes, p.sha256 FROM photo_data d JOIN photos p USING(photo_id) WHERE d.photo_id=? AND d.variant=?",
    )
    .bind(&id)
    .bind(&variant)
    .fetch_optional(state.db.pool())
    .await;
    let (bytes, sha) = match row {
        Ok(Some(found)) => found,
        Ok(None) => return not_found(),
        Err(_) => return storage_error(),
    };
    let etag = format!("\"{variant}-{sha}\"");
    let cache = [
        (header::CACHE_CONTROL, HeaderValue::from_static("no-cache")),
        (
            header::ETAG,
            HeaderValue::from_str(&etag).unwrap_or(HeaderValue::from_static("\"\"")),
        ),
    ];
    if headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        == Some(etag.as_str())
    {
        return (StatusCode::NOT_MODIFIED, cache).into_response();
    }
    (
        [(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"))],
        cache,
        bytes,
    )
        .into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    fn jpeg(width: u32, height: u32) -> Vec<u8> {
        let image = DynamicImage::ImageRgb8(image::RgbImage::from_pixel(
            width,
            height,
            image::Rgb([40, 160, 60]),
        ));
        encode(&image, 90).unwrap()
    }

    /// A JPEG with an EXIF block that names a GPS position and a camera.
    fn with_exif(plain: &[u8]) -> Vec<u8> {
        let payload = b"Exif\0\0MM\0*\0\0\0\x08GPSLatitude 52.5200 N GPSLongitude 13.4050 E SerialNumber CAM-12345";
        let length = (payload.len() + 2) as u16;
        let mut out = plain[..2].to_vec();
        out.extend_from_slice(&[0xFF, 0xE1]);
        out.extend_from_slice(&length.to_be_bytes());
        out.extend_from_slice(payload);
        out.extend_from_slice(&plain[2..]);
        out
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        haystack.windows(needle.len()).any(|w| w == needle)
    }

    #[test]
    fn metadata_and_position_are_left_out() {
        let input = with_exif(&jpeg(64, 48));
        assert!(contains(&input, b"GPSLatitude"));
        let out = process(&input).unwrap();
        for bytes in [&out.full, &out.thumb] {
            assert!(!contains(bytes, b"Exif"));
            assert!(!contains(bytes, b"GPS"));
            assert!(!contains(bytes, b"CAM-12345"));
        }
        assert_eq!((out.width, out.height), (64, 48));
        assert_eq!(out.sha256.len(), 64);
    }

    #[test]
    fn large_pictures_are_scaled_and_get_a_thumbnail() {
        let out = process(&jpeg(3000, 1500)).unwrap();
        assert_eq!((out.width, out.height), (2048, 1024));
        let thumb = image::load_from_memory(&out.thumb).unwrap();
        assert_eq!((thumb.width(), thumb.height()), (400, 200));
    }

    #[test]
    fn transparent_png_is_accepted_on_white() {
        let image = DynamicImage::ImageRgba8(image::RgbaImage::from_pixel(
            10,
            10,
            image::Rgba([0, 0, 0, 0]),
        ));
        let mut png = Vec::new();
        image
            .write_to(&mut Cursor::new(&mut png), ImageFormat::Png)
            .unwrap();
        let out = process(&png).unwrap();
        let decoded = image::load_from_memory(&out.full).unwrap().to_rgb8();
        assert!(decoded.get_pixel(5, 5).0.iter().all(|c| *c > 240));
    }

    #[test]
    fn anything_else_is_refused() {
        assert_eq!(process(b"").unwrap_err(), Refusal::Empty);
        assert_eq!(process(b"GIF89a....").unwrap_err(), Refusal::NotAPicture);
        assert_eq!(
            process(b"<svg xmlns='http://www.w3.org/2000/svg'/>").unwrap_err(),
            Refusal::NotAPicture
        );
        let mut broken = jpeg(32, 32);
        broken.truncate(40);
        assert_eq!(process(&broken).unwrap_err(), Refusal::Broken);
        assert_eq!(
            process(&vec![0xFF; MAX_UPLOAD + 1]).unwrap_err(),
            Refusal::TooLarge
        );
    }
}
