//! What the owner adds by hand (PRD 132): their own plant species, a
//! description and cover picture of a plant, their own hardware models, the
//! pieces of hardware that stand near a Node or plant, and where things are on
//! the diagram.
//!
//! None of it is a built-in catalog and none of it changes one. An update of
//! Rhizo Edge replaces the catalogs that come with the program and never these
//! tables. A hardware model written here gets no driver: `driver_model` only
//! links it to a built-in model that has one. A piece of hardware that stands
//! next to a Node is not connected to it unless the owner says how.
#![allow(missing_docs)]
use super::{
    ApiState, catalog,
    photos::forget_subject,
    support::{error, error_with, storage_error, timestamp},
};
use axum::{
    Json,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_storage::HubDb;
use serde::{Deserialize, Deserializer};
use serde_json::{Map, Value, json};
use sqlx::Row as _;

const MAX_NAME: usize = 80;
const MAX_TEXT: usize = 4000;
const MAX_SHORT: usize = 120;
const MAX_CUSTOM_SPECS: usize = 20;
const MAX_ITEMS: i64 = 2000;

/// The type of a characteristic.
#[derive(Clone, Copy)]
enum Field {
    Number(f64, f64),
    Integer(i64, i64),
    Text,
    Yes,
    /// `HH:MM`, local time of the owner. Only a note: nothing switches by it.
    Time,
}

/// Categories of hardware and the characteristics each one has.
/// A characteristic: its key, its type and its unit.
type Spec = (&'static str, Field, &'static str);
const CATEGORIES: &[(&str, &[Spec])] = &[
    (
        "grow_light",
        &[
            ("power_w", Field::Number(0.0, 5000.0), "W"),
            ("lamp_count", Field::Integer(1, 100), ""),
            ("distance_cm", Field::Number(0.0, 1000.0), "cm"),
            ("spectrum", Field::Text, ""),
            ("dimmable", Field::Yes, ""),
            ("schedule_on", Field::Time, ""),
            ("schedule_off", Field::Time, ""),
        ],
    ),
    (
        "camera",
        &[
            ("resolution", Field::Text, ""),
            ("interface", Field::Text, ""),
            ("power_w", Field::Number(0.0, 100.0), "W"),
        ],
    ),
    (
        "power_supply",
        &[
            ("output_v", Field::Number(0.0, 400.0), "V"),
            ("output_a", Field::Number(0.0, 100.0), "A"),
            ("power_w", Field::Number(0.0, 5000.0), "W"),
            ("input", Field::Text, ""),
        ],
    ),
    (
        "fan",
        &[
            ("diameter_mm", Field::Number(0.0, 2000.0), "mm"),
            ("voltage_v", Field::Number(0.0, 400.0), "V"),
            ("airflow_m3h", Field::Number(0.0, 100_000.0), "m3/h"),
            ("speed_rpm", Field::Integer(0, 100_000), "rpm"),
        ],
    ),
    (
        "reservoir",
        &[
            ("volume_l", Field::Number(0.0, 10_000.0), "L"),
            ("material", Field::Text, ""),
            ("level_sensor", Field::Yes, ""),
        ],
    ),
    (
        "pump",
        &[
            ("voltage_v", Field::Number(0.0, 400.0), "V"),
            ("flow_l_h", Field::Number(0.0, 100_000.0), "L/h"),
            ("head_m", Field::Number(0.0, 1000.0), "m"),
        ],
    ),
    (
        "pot",
        &[
            ("volume_l", Field::Number(0.0, 10_000.0), "L"),
            ("diameter_cm", Field::Number(0.0, 1000.0), "cm"),
            ("material", Field::Text, ""),
            ("drainage", Field::Yes, ""),
        ],
    ),
    (
        "battery",
        &[
            ("voltage_v", Field::Number(0.0, 400.0), "V"),
            ("capacity_mah", Field::Integer(0, 10_000_000), "mAh"),
            ("chemistry", Field::Text, ""),
        ],
    ),
    (
        "module",
        &[
            ("function", Field::Text, ""),
            ("voltage_v", Field::Number(0.0, 400.0), "V"),
        ],
    ),
    (
        "sensor",
        &[
            ("measures", Field::Text, ""),
            ("interface", Field::Text, ""),
        ],
    ),
    ("other", &[]),
];

/// How a piece of hardware may be connected, as the owner says.
const CONNECTIONS: [&str; 11] = [
    "none",
    "gpio",
    "i2c",
    "rs485_modbus",
    "uart",
    "pwm",
    "analog",
    "power",
    "usb",
    "wireless",
    "other",
];
/// Interfaces a model can have.
const INTERFACES: [&str; 13] = [
    "i2c",
    "rs485_modbus",
    "uart",
    "gpio",
    "pwm",
    "servo_pwm",
    "analog",
    "usb",
    "dc",
    "mains",
    "wireless",
    "spi",
    "other",
];

fn fields(category: &str) -> Option<&'static [(&'static str, Field, &'static str)]> {
    CATEGORIES
        .iter()
        .find(|(c, _)| *c == category)
        .map(|(_, f)| *f)
}

/// `GET /equipment/categories`: what each category can say about itself.
pub async fn categories() -> Response {
    let list: Vec<Value> = CATEGORIES
        .iter()
        .map(|(id, fields)| {
            let fields: Vec<Value> = fields
                .iter()
                .map(|(key, field, unit)| {
                    let (kind, min, max) = match field {
                        Field::Number(a, b) => ("number", json!(a), json!(b)),
                        Field::Integer(a, b) => ("integer", json!(a), json!(b)),
                        Field::Text => ("text", Value::Null, Value::Null),
                        Field::Yes => ("bool", Value::Null, Value::Null),
                        Field::Time => ("time", Value::Null, Value::Null),
                    };
                    json!({"key": key, "type": kind, "unit": unit, "min": min, "max": max})
                })
                .collect();
            json!({"category": id, "fields": fields})
        })
        .collect();
    Json(json!({"categories": list, "connections": CONNECTIONS, "interfaces": INTERFACES}))
        .into_response()
}

type Refused = Box<Response>;

fn refuse(code: &str, message: &str) -> Refused {
    Box::new(error(StatusCode::UNPROCESSABLE_ENTITY, code, message))
}

/// A text without control characters or direction overrides, trimmed; empty is none.
fn text(value: Option<String>, max: usize, what: &str) -> Result<Option<String>, Refused> {
    let Some(value) = value else { return Ok(None) };
    let value = value.trim();
    let hidden = |c: char| {
        (c.is_control() && c != '\n')
            || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
    };
    if value.chars().count() > max || value.chars().any(hidden) {
        return Err(refuse(
            "invalid_text",
            &format!("{what} has at most {max} characters and no control characters"),
        ));
    }
    Ok((!value.is_empty()).then(|| value.to_owned()))
}

fn name(value: String) -> Result<String, Refused> {
    text(Some(value), MAX_NAME, "name")?
        .filter(|n| !n.contains('\n'))
        .ok_or_else(|| {
            refuse(
                "invalid_name",
                "a name of 1 to 80 characters on one line is required",
            )
        })
}

fn is_time(text: &str) -> bool {
    let b = text.as_bytes();
    b.len() == 5
        && b[2] == b':'
        && text[..2].parse::<u8>().is_ok_and(|h| h < 24)
        && text[3..].parse::<u8>().is_ok_and(|m| m < 60)
        && b[..2].iter().chain(&b[3..]).all(u8::is_ascii_digit)
}

/// Characteristics of a category, plus up to 20 of the owner's own as
/// `custom: [{name, value}]`. Unknown keys are refused, so a typo is noticed.
pub(super) fn specs(category: &str, specs: Option<Value>) -> Result<Value, Refused> {
    let allowed = fields(category).ok_or_else(|| refuse("invalid_category", "unknown category"))?;
    let Some(specs) = specs.filter(|s| !s.is_null()) else {
        return Ok(json!({}));
    };
    let Value::Object(given) = specs else {
        return Err(refuse("invalid_specs", "specs is an object"));
    };
    let mut out = Map::new();
    for (key, value) in given {
        if value.is_null() {
            continue;
        }
        if key == "custom" {
            let Value::Array(items) = value else {
                return Err(refuse("invalid_specs", "custom is a list of {name, value}"));
            };
            if items.len() > MAX_CUSTOM_SPECS {
                return Err(refuse("invalid_specs", "at most 20 own characteristics"));
            }
            let mut own = Vec::new();
            for item in items {
                let label = text(
                    item["name"].as_str().map(Into::into),
                    60,
                    "a characteristic",
                )?;
                let said = text(item["value"].as_str().map(Into::into), MAX_SHORT, "a value")?;
                match (label, said) {
                    (Some(label), Some(said)) => own.push(json!({"name": label, "value": said})),
                    (None, None) => {}
                    _ => {
                        return Err(refuse(
                            "invalid_specs",
                            "each own characteristic has a name and a value",
                        ));
                    }
                }
            }
            if !own.is_empty() {
                out.insert(key, Value::Array(own));
            }
            continue;
        }
        let Some((_, field, _)) = allowed.iter().find(|(k, _, _)| *k == key) else {
            return Err(refuse(
                "invalid_specs",
                &format!("{key} is not a characteristic of {category}"),
            ));
        };
        let checked = match (field, &value) {
            (Field::Number(min, max), Value::Number(n)) => n
                .as_f64()
                .filter(|v| v.is_finite() && (*min..=*max).contains(v))
                .map(|_| value.clone()),
            (Field::Integer(min, max), Value::Number(n)) => n
                .as_i64()
                .filter(|v| (*min..=*max).contains(v))
                .map(|_| value.clone()),
            (Field::Text, Value::String(_)) => {
                text(value.as_str().map(Into::into), MAX_SHORT, &key)?.map(Value::String)
            }
            (Field::Yes, Value::Bool(_)) => Some(value.clone()),
            (Field::Time, Value::String(t)) if is_time(t) => Some(value.clone()),
            _ => None,
        };
        match checked {
            Some(v) => {
                out.insert(key, v);
            }
            None if matches!(field, Field::Text) => {}
            None => {
                return Err(refuse(
                    "invalid_specs",
                    &format!("{key} has a value out of its range"),
                ));
            }
        }
    }
    Ok(Value::Object(out))
}

/// An id the owner may choose, or a new one.
fn new_id(given: Option<String>, prefix: &str) -> Result<String, Refused> {
    match given {
        None => Ok(format!(
            "{prefix}-{}",
            &uuid::Uuid::now_v7().simple().to_string()[..16]
        )),
        Some(id)
            if (1..=64).contains(&id.len())
                && id
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c)) =>
        {
            Ok(id)
        }
        Some(_) => Err(refuse(
            "invalid_id",
            "an id has 1 to 64 letters, digits, '-', '_' or '.'",
        )),
    }
}

fn present<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    d: D,
) -> Result<Option<Option<T>>, D::Error> {
    Option::<T>::deserialize(d).map(Some)
}

fn parse<T: serde::de::DeserializeOwned>(body: Value) -> Result<T, Refused> {
    serde_json::from_value(body).map_err(|e| refuse("invalid_body", &e.to_string()))
}

async fn photo_of(db: &HubDb, photo: &str, kind: &str, subject: &str) -> Result<bool, sqlx::Error> {
    let found: Option<i64> = sqlx::query_scalar(
        "SELECT 1 FROM photos WHERE photo_id=? AND subject_kind=? AND subject_id=?",
    )
    .bind(photo)
    .bind(kind)
    .bind(subject)
    .fetch_optional(db.pool())
    .await?;
    Ok(found.is_some())
}

macro_rules! tri {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(r) => return *r,
        }
    };
}
macro_rules! db {
    ($e:expr) => {
        match $e {
            Ok(v) => v,
            Err(_) => return storage_error(),
        }
    };
}

// ------------------------------------------------------------- own species

fn species_json(row: &sqlx::sqlite::SqliteRow) -> Value {
    json!({
        "species_id": row.get::<String, _>("species_id"),
        "name": row.get::<String, _>("name"),
        "scientific_name": row.get::<Option<String>, _>("scientific_name"),
        "description": row.get::<Option<String>, _>("description"),
        "photo_id": row.get::<Option<String>, _>("photo_id"),
        "created_at": timestamp(row.get("created_at")),
        "updated_at": timestamp(row.get("updated_at")),
        "source": "user",
    })
}

macro_rules! species_sql {
    () => {
        "SELECT species_id,name,scientific_name,description,photo_id,created_at,updated_at FROM user_species WHERE deleted_at IS NULL"
    };
}

/// `GET /species`: the owner's species, apart from the built-in plant catalog.
pub async fn list_species(State(state): State<ApiState>) -> Response {
    let rows = db!(sqlx::query(concat!(species_sql!(), " ORDER BY name"))
        .fetch_all(state.db.pool())
        .await);
    Json(json!({"species": rows.iter().map(species_json).collect::<Vec<_>>()})).into_response()
}

async fn one_species(state: &ApiState, id: &str) -> Response {
    match sqlx::query(concat!(species_sql!(), " AND species_id=?"))
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
    {
        Ok(Some(row)) => Json(species_json(&row)).into_response(),
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "species_not_found",
            "unknown species",
        ),
        Err(_) => storage_error(),
    }
}

pub async fn get_species(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    one_species(&state, &id).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeciesBody {
    #[serde(default)]
    species_id: Option<String>,
    name: String,
    #[serde(default)]
    scientific_name: Option<String>,
    #[serde(default)]
    description: Option<String>,
}

/// `POST /species`.
pub async fn create_species(State(state): State<ApiState>, Json(body): Json<Value>) -> Response {
    let body: SpeciesBody = tri!(parse(body));
    let id = tri!(new_id(body.species_id, "species"));
    let name = tri!(name(body.name));
    let scientific = tri!(text(body.scientific_name, MAX_SHORT, "scientific_name"));
    let description = tri!(text(body.description, MAX_TEXT, "description"));
    let count: i64 = db!(sqlx::query_scalar("SELECT count(*) FROM user_species")
        .fetch_one(state.db.pool())
        .await);
    if count >= MAX_ITEMS {
        return error(StatusCode::CONFLICT, "too_many", "at most 2000 species");
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query("INSERT INTO user_species(species_id,name,scientific_name,description,created_at,updated_at) VALUES(?,?,?,?,?,?)")
        .bind(&id)
        .bind(&name)
        .bind(&scientific)
        .bind(&description)
        .bind(now)
        .bind(now)
        .execute(state.db.pool())
        .await;
    match done {
        Ok(_) => (StatusCode::CREATED, one_species(&state, &id).await).into_response(),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            error(StatusCode::CONFLICT, "species_exists", "this id is taken")
        }
        Err(_) => storage_error(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SpeciesPatch {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    scientific_name: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    description: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    photo_id: Option<Option<String>>,
}

/// `PATCH /species/{id}`.
pub async fn patch_species(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let body: SpeciesPatch = tri!(parse(body));
    let name = tri!(body.name.map(name).transpose());
    let scientific = tri!(
        body.scientific_name
            .map(|v| text(v, MAX_SHORT, "scientific_name"))
            .transpose()
    );
    let description = tri!(
        body.description
            .map(|v| text(v, MAX_TEXT, "description"))
            .transpose()
    );
    if let Some(Some(photo)) = &body.photo_id
        && !db!(photo_of(&state.db, photo, "species", &id).await)
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_photo",
            "the picture belongs to something else",
        );
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query(
        "UPDATE user_species SET name=coalesce(?,name),
            scientific_name=CASE WHEN ? THEN ? ELSE scientific_name END,
            description=CASE WHEN ? THEN ? ELSE description END,
            photo_id=CASE WHEN ? THEN ? ELSE photo_id END, updated_at=?
         WHERE species_id=? AND deleted_at IS NULL",
    )
    .bind(name)
    .bind(scientific.is_some())
    .bind(scientific.flatten())
    .bind(description.is_some())
    .bind(description.flatten())
    .bind(body.photo_id.is_some())
    .bind(body.photo_id.flatten())
    .bind(now)
    .bind(&id)
    .execute(state.db.pool())
    .await;
    match done {
        Ok(d) if d.rows_affected() == 0 => error(
            StatusCode::NOT_FOUND,
            "species_not_found",
            "unknown species",
        ),
        Ok(_) => one_species(&state, &id).await,
        Err(_) => storage_error(),
    }
}

/// `DELETE /species/{id}`: plants keep their name of the species as text.
pub async fn delete_species(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let done = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let gone = sqlx::query(
            "UPDATE user_species SET deleted_at=? WHERE species_id=? AND deleted_at IS NULL",
        )
        .bind(now)
        .bind(&id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        sqlx::query("UPDATE plant_details SET user_species_id=NULL WHERE user_species_id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        forget_subject(&mut tx, "species", &id, now).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(gone)
    };
    match done.await {
        Ok(0) => error(
            StatusCode::NOT_FOUND,
            "species_not_found",
            "unknown species",
        ),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

// ------------------------------------------------------------ plant details

/// What a plant row does not hold, as fields of the plant.
pub(super) async fn plant_details(db: &HubDb, plant: &str) -> Result<Value, sqlx::Error> {
    let row = sqlx::query(
        "SELECT d.description, d.user_species_id, d.cover_photo_id, s.name AS species_name
         FROM plant_details d LEFT JOIN user_species s ON s.species_id=d.user_species_id AND s.deleted_at IS NULL
         WHERE d.plant_id=?",
    )
    .bind(plant)
    .fetch_optional(db.pool())
    .await?;
    let photos: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM photos WHERE subject_kind='plant' AND subject_id=?",
    )
    .bind(plant)
    .fetch_one(db.pool())
    .await?;
    let get = |c: &str| row.as_ref().and_then(|r| r.get::<Option<String>, _>(c));
    let cover = get("cover_photo_id");
    Ok(json!({
        "description": get("description"),
        "user_species_id": get("user_species_id"),
        "user_species_name": get("species_name"),
        "cover_photo_id": cover,
        "cover_thumb": cover.as_ref().map(|id| format!("/api/v1/photos/{id}/thumb")),
        "photo_count": photos,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DetailsBody {
    #[serde(default, deserialize_with = "present")]
    description: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    user_species_id: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    cover_photo_id: Option<Option<String>>,
}

/// `PATCH /plants/{id}/details`: an absent field stays, `null` clears it.
pub async fn patch_plant_details(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let body: DetailsBody = tri!(parse(body));
    let exists: Option<i64> = db!(sqlx::query_scalar(
        "SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL"
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await);
    if exists.is_none() {
        return error(StatusCode::NOT_FOUND, "plant_not_found", "unknown plant");
    }
    let description = tri!(
        body.description
            .map(|v| text(v, MAX_TEXT, "description"))
            .transpose()
    );
    if let Some(Some(species)) = &body.user_species_id {
        let found: Option<i64> = db!(sqlx::query_scalar(
            "SELECT 1 FROM user_species WHERE species_id=? AND deleted_at IS NULL"
        )
        .bind(species)
        .fetch_optional(state.db.pool())
        .await);
        if found.is_none() {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "species_not_found",
                "unknown species",
            );
        }
    }
    if let Some(Some(photo)) = &body.cover_photo_id
        && !db!(photo_of(&state.db, photo, "plant", &id).await)
    {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_photo",
            "the picture is not one of this plant",
        );
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query(
        "INSERT INTO plant_details(plant_id,updated_at) VALUES(?,?) ON CONFLICT(plant_id) DO NOTHING;",
    )
    .bind(&id)
    .bind(now)
    .execute(state.db.pool())
    .await;
    db!(done);
    let done = sqlx::query(
        "UPDATE plant_details SET description=CASE WHEN ? THEN ? ELSE description END,
            user_species_id=CASE WHEN ? THEN ? ELSE user_species_id END,
            cover_photo_id=CASE WHEN ? THEN ? ELSE cover_photo_id END, updated_at=? WHERE plant_id=?",
    )
    .bind(description.is_some())
    .bind(description.flatten())
    .bind(body.user_species_id.is_some())
    .bind(body.user_species_id.flatten())
    .bind(body.cover_photo_id.is_some())
    .bind(body.cover_photo_id.flatten())
    .bind(now)
    .bind(&id)
    .execute(state.db.pool())
    .await;
    db!(done);
    match plant_details(&state.db, &id).await {
        Ok(v) => Json(v).into_response(),
        Err(_) => storage_error(),
    }
}

// ---------------------------------------------------------- hardware models

fn model_json(row: &sqlx::sqlite::SqliteRow, instances: i64) -> Value {
    let parse =
        |c: &str| serde_json::from_str::<Value>(&row.get::<String, _>(c)).unwrap_or(Value::Null);
    let driver: Option<String> = row.get("driver_model");
    let photo: Option<String> = row.get("photo_id");
    // A driver is only what the built-in catalog says of the linked model.
    let support = driver
        .as_deref()
        .and_then(catalog::known)
        .map_or(Value::Null, |(_, e)| e["support"].clone());
    json!({
        "model_id": row.get::<String, _>("model_id"),
        "name": row.get::<String, _>("name"),
        "category": row.get::<String, _>("category"),
        "manufacturer": row.get::<Option<String>, _>("manufacturer"),
        "model": row.get::<Option<String>, _>("model"),
        "description": row.get::<Option<String>, _>("description"),
        "specs": parse("specs_json"),
        "interfaces": parse("interfaces_json"),
        "doc_url": row.get::<Option<String>, _>("doc_url"),
        "driver_model": driver,
        "driver_support": support,
        "photo_id": photo,
        "thumb": photo.as_ref().map(|id| format!("/api/v1/photos/{id}/thumb")),
        "instances": instances,
        "source": "user",
        "created_at": timestamp(row.get("created_at")),
        "updated_at": timestamp(row.get("updated_at")),
    })
}

macro_rules! models_sql {
    () => {
        "SELECT m.*, (SELECT count(*) FROM equipment e WHERE e.model_id=m.model_id) AS instances FROM hardware_models m WHERE m.deleted_at IS NULL"
    };
}

/// `GET /hardware/models`: the owner's models, apart from the built-in catalog.
pub async fn list_models(State(state): State<ApiState>) -> Response {
    let rows = db!(sqlx::query(concat!(models_sql!(), " ORDER BY m.name"))
        .fetch_all(state.db.pool())
        .await);
    let items: Vec<Value> = rows
        .iter()
        .map(|r| model_json(r, r.get("instances")))
        .collect();
    Json(json!({"models": items})).into_response()
}

async fn one_model(state: &ApiState, id: &str) -> Response {
    match sqlx::query(concat!(models_sql!(), " AND m.model_id=?"))
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
    {
        Ok(Some(row)) => Json(model_json(&row, row.get("instances"))).into_response(),
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "model_not_found",
            "unknown hardware model",
        ),
        Err(_) => storage_error(),
    }
}

pub async fn get_model(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    one_model(&state, &id).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModelBody {
    #[serde(default)]
    model_id: Option<String>,
    name: String,
    category: String,
    #[serde(default)]
    manufacturer: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    specs: Option<Value>,
    #[serde(default)]
    interfaces: Vec<String>,
    #[serde(default)]
    doc_url: Option<String>,
    #[serde(default)]
    driver_model: Option<String>,
}

fn interfaces(list: Vec<String>) -> Result<Value, Refused> {
    let mut out: Vec<String> = Vec::new();
    for i in list {
        if !INTERFACES.contains(&i.as_str()) {
            return Err(refuse(
                "invalid_interface",
                &format!("{i} is not a known interface"),
            ));
        }
        if !out.contains(&i) {
            out.push(i);
        }
    }
    Ok(json!(out))
}

fn doc_url(url: Option<String>) -> Result<Option<String>, Refused> {
    let url = text(url, 500, "doc_url")?;
    if url.as_ref().is_some_and(|u| {
        !(u.starts_with("https://") || u.starts_with("http://")) || u.contains(char::is_whitespace)
    }) {
        return Err(refuse(
            "invalid_url",
            "the documentation link starts with http:// or https://",
        ));
    }
    Ok(url)
}

/// A built-in model or board that has a driver, or none.
fn driver(id: Option<String>) -> Result<Option<String>, Refused> {
    let Some(id) = id.filter(|i| !i.is_empty()) else {
        return Ok(None);
    };
    match catalog::known(&id) {
        Some(("model" | "board", entry)) if entry["driver"].is_string() => Ok(Some(id)),
        _ => Err(refuse(
            "unknown_driver",
            "only a built-in model or board with a driver can be linked; adding a model does not add a driver",
        )),
    }
}

/// `POST /hardware/models`.
pub async fn create_model(State(state): State<ApiState>, Json(body): Json<Value>) -> Response {
    let body: ModelBody = tri!(parse(body));
    let id = tri!(new_id(body.model_id, "model"));
    let name = tri!(name(body.name));
    let specs = tri!(specs(&body.category, body.specs));
    let ifaces = tri!(interfaces(body.interfaces));
    let url = tri!(doc_url(body.doc_url));
    let driver = tri!(driver(body.driver_model));
    let manufacturer = tri!(text(body.manufacturer, MAX_SHORT, "manufacturer"));
    let model = tri!(text(body.model, MAX_SHORT, "model"));
    let description = tri!(text(body.description, MAX_TEXT, "description"));
    let count: i64 = db!(sqlx::query_scalar("SELECT count(*) FROM hardware_models")
        .fetch_one(state.db.pool())
        .await);
    if count >= MAX_ITEMS {
        return error(StatusCode::CONFLICT, "too_many", "at most 2000 models");
    }
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query("INSERT INTO hardware_models(model_id,name,category,manufacturer,model,description,specs_json,interfaces_json,doc_url,driver_model,created_at,updated_at) VALUES(?,?,?,?,?,?,?,?,?,?,?,?)")
        .bind(&id)
        .bind(&name)
        .bind(&body.category)
        .bind(manufacturer)
        .bind(model)
        .bind(description)
        .bind(specs.to_string())
        .bind(ifaces.to_string())
        .bind(url)
        .bind(driver)
        .bind(now)
        .bind(now)
        .execute(state.db.pool())
        .await;
    match done {
        Ok(_) => (StatusCode::CREATED, one_model(&state, &id).await).into_response(),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            error(StatusCode::CONFLICT, "model_exists", "this id is taken")
        }
        Err(_) => storage_error(),
    }
}

/// `PUT /hardware/models/{id}`: the whole model again. `photo_id` may be added.
pub async fn put_model(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(mut body): Json<Value>,
) -> Response {
    let photo = body.as_object_mut().and_then(|o| o.remove("photo_id"));
    let body: ModelBody = tri!(parse(body));
    let name = tri!(name(body.name));
    let specs = tri!(specs(&body.category, body.specs));
    let ifaces = tri!(interfaces(body.interfaces));
    let url = tri!(doc_url(body.doc_url));
    let driver = tri!(driver(body.driver_model));
    let manufacturer = tri!(text(body.manufacturer, MAX_SHORT, "manufacturer"));
    let model = tri!(text(body.model, MAX_SHORT, "model"));
    let description = tri!(text(body.description, MAX_TEXT, "description"));
    let photo = match photo {
        None | Some(Value::Null) => None,
        Some(Value::String(p)) if db!(photo_of(&state.db, &p, "hardware_model", &id).await) => {
            Some(p)
        }
        Some(_) => {
            return error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_photo",
                "the picture belongs to something else",
            );
        }
    };
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query("UPDATE hardware_models SET name=?,category=?,manufacturer=?,model=?,description=?,specs_json=?,interfaces_json=?,doc_url=?,driver_model=?,photo_id=?,updated_at=? WHERE model_id=? AND deleted_at IS NULL")
        .bind(&name)
        .bind(&body.category)
        .bind(manufacturer)
        .bind(model)
        .bind(description)
        .bind(specs.to_string())
        .bind(ifaces.to_string())
        .bind(url)
        .bind(driver)
        .bind(photo)
        .bind(now)
        .bind(&id)
        .execute(state.db.pool())
        .await;
    match done {
        Ok(d) if d.rows_affected() == 0 => error(
            StatusCode::NOT_FOUND,
            "model_not_found",
            "unknown hardware model",
        ),
        Ok(_) => one_model(&state, &id).await,
        Err(_) => storage_error(),
    }
}

/// `DELETE /hardware/models/{id}`: refused while pieces of it are registered.
pub async fn delete_model(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let used: i64 = db!(
        sqlx::query_scalar("SELECT count(*) FROM equipment WHERE model_id=?")
            .bind(&id)
            .fetch_one(state.db.pool())
            .await
    );
    if used > 0 {
        return error_with(
            StatusCode::CONFLICT,
            "model_in_use",
            "pieces of hardware of this model are registered; remove or change them first",
            json!({"instances": used}),
        );
    }
    let now = state.clock.now().timestamp_millis();
    let done = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        let gone = sqlx::query(
            "UPDATE hardware_models SET deleted_at=? WHERE model_id=? AND deleted_at IS NULL",
        )
        .bind(now)
        .bind(&id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
        forget_subject(&mut tx, "hardware_model", &id, now).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(gone)
    };
    match done.await {
        Ok(0) => error(
            StatusCode::NOT_FOUND,
            "model_not_found",
            "unknown hardware model",
        ),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

// --------------------------------------------------------------- equipment

async fn equipment_json(db: &HubDb, row: &sqlx::sqlite::SqliteRow) -> Result<Value, sqlx::Error> {
    let id: String = row.get("equipment_id");
    let plants: Vec<String> = sqlx::query_scalar(
        "SELECT plant_id FROM equipment_plants WHERE equipment_id=? ORDER BY plant_id",
    )
    .bind(&id)
    .fetch_all(db.pool())
    .await?;
    let parse = |c: &str| {
        row.get::<Option<String>, _>(c)
            .and_then(|t| serde_json::from_str::<Value>(&t).ok())
            .unwrap_or(Value::Null)
    };
    let catalog_id: Option<String> = row.get("catalog_id");
    let catalog_entry = catalog_id.as_deref().and_then(catalog::known);
    let photo: Option<String> = row.get("photo_id");
    let connection = parse("connection_json");
    // A line to the Node only where the owner named a way it is connected.
    let wired = connection["method"].as_str().is_some_and(|m| m != "none");
    Ok(json!({
        "equipment_id": id,
        "name": row.get::<String, _>("name"),
        "category": row.get::<String, _>("category"),
        "catalog_id": catalog_id,
        "catalog_name": catalog_entry.map(|(_, e)| e["name"].clone()),
        "catalog_bench_type": catalog_entry.map(|(_, e)| e["bench_type"].clone()),
        "model_id": row.get::<Option<String>, _>("model_id"),
        "model_name": row.get::<Option<String>, _>("model_name"),
        "manufacturer": row.get::<Option<String>, _>("manufacturer"),
        "model": row.get::<Option<String>, _>("model"),
        "specs": parse("specs_json"),
        "notes": row.get::<Option<String>, _>("notes"),
        "location": row.get::<Option<String>, _>("location"),
        "at_hub": row.get::<i64, _>("at_hub") != 0,
        "node_id": row.get::<Option<String>, _>("node_id"),
        "plant_ids": plants,
        "connection": connection,
        "electrically_connected": wired,
        "plan_state": row.get::<String, _>("plan_state"),
        "photo_id": photo,
        "thumb": photo.as_ref().map(|p| format!("/api/v1/photos/{p}/thumb")),
        "source": "manual",
        "created_at": timestamp(row.get("created_at")),
        "updated_at": timestamp(row.get("updated_at")),
    }))
}

macro_rules! equipment_sql {
    () => {
        "SELECT e.*, m.name AS model_name FROM equipment e LEFT JOIN hardware_models m ON m.model_id=e.model_id"
    };
}

#[derive(Deserialize)]
pub struct EquipmentQuery {
    node_id: Option<String>,
    plant_id: Option<String>,
    category: Option<String>,
}

/// `GET /equipment?node_id=&plant_id=&category=`.
pub async fn list_equipment(
    State(state): State<ApiState>,
    Query(q): Query<EquipmentQuery>,
) -> Response {
    let rows = db!(sqlx::query(concat!(equipment_sql!(), " WHERE (?1 IS NULL OR e.node_id=?1) AND (?2 IS NULL OR e.category=?2)
           AND (?3 IS NULL OR EXISTS(SELECT 1 FROM equipment_plants p WHERE p.equipment_id=e.equipment_id AND p.plant_id=?3))
         ORDER BY e.name"))
    .bind(&q.node_id)
    .bind(&q.category)
    .bind(&q.plant_id)
    .fetch_all(state.db.pool())
    .await);
    let mut items = Vec::new();
    for row in &rows {
        items.push(db!(equipment_json(&state.db, row).await));
    }
    Json(json!({"equipment": items})).into_response()
}

async fn one_equipment(state: &ApiState, id: &str) -> Response {
    match sqlx::query(concat!(equipment_sql!(), " WHERE e.equipment_id=?"))
        .bind(id)
        .fetch_optional(state.db.pool())
        .await
    {
        Ok(Some(row)) => match equipment_json(&state.db, &row).await {
            Ok(v) => Json(v).into_response(),
            Err(_) => storage_error(),
        },
        Ok(None) => error(
            StatusCode::NOT_FOUND,
            "equipment_not_found",
            "unknown piece of hardware",
        ),
        Err(_) => storage_error(),
    }
}

pub async fn get_equipment(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    one_equipment(&state, &id).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct EquipmentBody {
    #[serde(default)]
    equipment_id: Option<String>,
    name: String,
    category: String,
    #[serde(default)]
    catalog_id: Option<String>,
    #[serde(default)]
    model_id: Option<String>,
    #[serde(default)]
    manufacturer: Option<String>,
    #[serde(default)]
    model: Option<String>,
    #[serde(default)]
    specs: Option<Value>,
    #[serde(default)]
    notes: Option<String>,
    #[serde(default)]
    location: Option<String>,
    #[serde(default)]
    at_hub: bool,
    #[serde(default)]
    node_id: Option<String>,
    #[serde(default)]
    plant_ids: Vec<String>,
    #[serde(default)]
    connection: Option<Value>,
    #[serde(default)]
    plan_state: Option<String>,
    #[serde(default)]
    photo_id: Option<String>,
}

struct Checked {
    name: String,
    specs: Value,
    connection: Option<Value>,
    plan_state: String,
    texts: [Option<String>; 4],
}

async fn check_equipment(
    state: &ApiState,
    id: &str,
    body: &mut EquipmentBody,
) -> Result<Checked, Refused> {
    let name = name(std::mem::take(&mut body.name))?;
    let specs = specs(&body.category, body.specs.take())?;
    let plan_state = body.plan_state.take().unwrap_or_else(|| "installed".into());
    if plan_state != "installed" && plan_state != "planned" {
        return Err(refuse(
            "invalid_plan_state",
            "plan_state is installed or planned",
        ));
    }
    if let Some(c) = body.catalog_id.as_deref().filter(|c| !c.is_empty())
        && catalog::known(c).is_none()
    {
        return Err(refuse(
            "unknown_catalog_entry",
            "not in the built-in hardware catalog",
        ));
    }
    body.catalog_id = body.catalog_id.take().filter(|c| !c.is_empty());
    body.model_id = body.model_id.take().filter(|c| !c.is_empty());
    body.node_id = body.node_id.take().filter(|c| !c.is_empty());
    let fail = |_| Box::new(storage_error());
    if let Some(m) = &body.model_id {
        let found: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM hardware_models WHERE model_id=? AND deleted_at IS NULL",
        )
        .bind(m)
        .fetch_optional(state.db.pool())
        .await
        .map_err(fail)?;
        if found.is_none() {
            return Err(refuse("model_not_found", "unknown hardware model"));
        }
    }
    if let Some(n) = &body.node_id {
        let found: Option<i64> = sqlx::query_scalar("SELECT 1 FROM nodes WHERE node_id=?")
            .bind(n)
            .fetch_optional(state.db.pool())
            .await
            .map_err(fail)?;
        if found.is_none() {
            return Err(refuse("node_not_found", "unknown Node"));
        }
    }
    if body.plant_ids.len() > 50 {
        return Err(refuse("invalid_plants", "at most 50 plants"));
    }
    body.plant_ids.sort();
    body.plant_ids.dedup();
    for p in &body.plant_ids {
        let found: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM plants WHERE plant_id=? AND deleted_at IS NULL")
                .bind(p)
                .fetch_optional(state.db.pool())
                .await
                .map_err(fail)?;
        if found.is_none() {
            return Err(refuse("plant_not_found", &format!("unknown plant {p}")));
        }
    }
    let connection = match body.connection.take().filter(|c| !c.is_null()) {
        None => None,
        Some(Value::Object(c)) => {
            let method = c.get("method").and_then(Value::as_str).unwrap_or("none");
            if !CONNECTIONS.contains(&method) {
                return Err(refuse("invalid_connection", "unknown way of connecting"));
            }
            if method != "none" && body.node_id.is_none() && !body.at_hub {
                return Err(refuse(
                    "invalid_connection",
                    "a connection needs the Node or Hub it goes to",
                ));
            }
            let detail = text(
                c.get("detail").and_then(Value::as_str).map(Into::into),
                MAX_SHORT,
                "detail",
            )?;
            let component = text(
                c.get("component_id")
                    .and_then(Value::as_str)
                    .map(Into::into),
                64,
                "component_id",
            )?;
            if c.keys()
                .any(|k| !["method", "detail", "component_id"].contains(&k.as_str()))
            {
                return Err(refuse(
                    "invalid_connection",
                    "a connection has method, detail and component_id",
                ));
            }
            Some(json!({"method": method, "detail": detail, "component_id": component}))
        }
        Some(_) => return Err(refuse("invalid_connection", "connection is an object")),
    };
    if let Some(p) = body.photo_id.as_deref().filter(|p| !p.is_empty())
        && !photo_of(&state.db, p, "equipment", id)
            .await
            .map_err(fail)?
    {
        return Err(refuse(
            "invalid_photo",
            "the picture belongs to something else",
        ));
    }
    body.photo_id = body.photo_id.take().filter(|p| !p.is_empty());
    Ok(Checked {
        name,
        specs,
        connection,
        plan_state,
        texts: [
            text(body.manufacturer.take(), MAX_SHORT, "manufacturer")?,
            text(body.model.take(), MAX_SHORT, "model")?,
            text(body.notes.take(), MAX_TEXT, "notes")?,
            text(body.location.take(), MAX_SHORT, "location")?,
        ],
    })
}

async fn store_equipment(
    state: &ApiState,
    id: &str,
    body: &EquipmentBody,
    c: Checked,
    create: bool,
) -> Result<u64, sqlx::Error> {
    let now = state.clock.now().timestamp_millis();
    let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
    let [manufacturer, model, notes, location] = c.texts;
    let sql = if create {
        "INSERT INTO equipment(name,category,catalog_id,model_id,manufacturer,model,specs_json,notes,location,at_hub,node_id,connection_json,plan_state,photo_id,updated_at,created_at,equipment_id) VALUES(?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)"
    } else {
        "UPDATE equipment SET name=?,category=?,catalog_id=?,model_id=?,manufacturer=?,model=?,specs_json=?,notes=?,location=?,at_hub=?,node_id=?,connection_json=?,plan_state=?,photo_id=?,updated_at=?,created_at=coalesce(?,created_at) WHERE equipment_id=?"
    };
    let done = sqlx::query(sql)
        .bind(&c.name)
        .bind(&body.category)
        .bind(&body.catalog_id)
        .bind(&body.model_id)
        .bind(manufacturer)
        .bind(model)
        .bind(c.specs.to_string())
        .bind(notes)
        .bind(location)
        .bind(body.at_hub)
        .bind(&body.node_id)
        .bind(c.connection.map(|v| v.to_string()))
        .bind(&c.plan_state)
        .bind(&body.photo_id)
        .bind(now)
        .bind(create.then_some(now))
        .bind(id)
        .execute(&mut *tx)
        .await?
        .rows_affected();
    if done == 0 {
        return Ok(0);
    }
    sqlx::query("DELETE FROM equipment_plants WHERE equipment_id=?")
        .bind(id)
        .execute(&mut *tx)
        .await?;
    for p in &body.plant_ids {
        sqlx::query("INSERT INTO equipment_plants(equipment_id,plant_id) VALUES(?,?)")
            .bind(id)
            .bind(p)
            .execute(&mut *tx)
            .await?;
    }
    tx.commit().await?;
    Ok(done)
}

/// `POST /equipment`: a piece of hardware registered by hand.
pub async fn create_equipment(State(state): State<ApiState>, Json(body): Json<Value>) -> Response {
    let mut body: EquipmentBody = tri!(parse(body));
    let id = tri!(new_id(body.equipment_id.take(), "eq"));
    let count: i64 = db!(sqlx::query_scalar("SELECT count(*) FROM equipment")
        .fetch_one(state.db.pool())
        .await);
    if count >= MAX_ITEMS {
        return error(
            StatusCode::CONFLICT,
            "too_many",
            "at most 2000 pieces of hardware",
        );
    }
    let checked = tri!(check_equipment(&state, &id, &mut body).await);
    match store_equipment(&state, &id, &body, checked, true).await {
        Ok(_) => (StatusCode::CREATED, one_equipment(&state, &id).await).into_response(),
        Err(sqlx::Error::Database(e)) if e.is_unique_violation() => {
            error(StatusCode::CONFLICT, "equipment_exists", "this id is taken")
        }
        Err(_) => storage_error(),
    }
}

/// `PUT /equipment/{id}`: the whole piece again.
pub async fn put_equipment(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let mut body: EquipmentBody = tri!(parse(body));
    if body.equipment_id.as_ref().is_some_and(|e| *e != id) {
        return error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_id",
            "the id cannot change",
        );
    }
    let checked = tri!(check_equipment(&state, &id, &mut body).await);
    match store_equipment(&state, &id, &body, checked, false).await {
        Ok(0) => error(
            StatusCode::NOT_FOUND,
            "equipment_not_found",
            "unknown piece of hardware",
        ),
        Ok(_) => one_equipment(&state, &id).await,
        Err(_) => storage_error(),
    }
}

/// `DELETE /equipment/{id}`.
pub async fn delete_equipment(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let now = state.clock.now().timestamp_millis();
    let done = async {
        let mut tx = state.db.pool().begin_with("BEGIN IMMEDIATE").await?;
        sqlx::query("DELETE FROM equipment_plants WHERE equipment_id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await?;
        let gone = sqlx::query("DELETE FROM equipment WHERE equipment_id=?")
            .bind(&id)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        forget_subject(&mut tx, "equipment", &id, now).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(gone)
    };
    match done.await {
        Ok(0) => error(
            StatusCode::NOT_FOUND,
            "equipment_not_found",
            "unknown piece of hardware",
        ),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

// ------------------------------------------------------------------ layout

/// `GET /hardware/nodes/{id}/layout`: where the owner put things.
pub async fn get_layout(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let row: Option<(String, i64)> = db!(sqlx::query_as(
        "SELECT layout_json,updated_at FROM diagram_layouts WHERE node_id=?"
    )
    .bind(&id)
    .fetch_optional(state.db.pool())
    .await);
    match row {
        Some((layout, at)) => Json(json!({
            "layout": serde_json::from_str::<Value>(&layout).unwrap_or(json!({})),
            "updated_at": timestamp(at),
        }))
        .into_response(),
        None => Json(json!({"layout": {"positions": {}, "hidden": []}, "updated_at": null}))
            .into_response(),
    }
}

/// Positions of at most 300 items and up to 20 hidden categories.
fn layout(value: Value) -> Result<Value, Refused> {
    let bad = || {
        refuse(
            "invalid_layout",
            "a layout is {positions: {key: {x, y}}, hidden: [category]}",
        )
    };
    let Value::Object(mut map) = value else {
        return Err(bad());
    };
    let positions = match map.remove("positions") {
        None => Map::new(),
        Some(Value::Object(p)) => p,
        Some(_) => return Err(bad()),
    };
    if positions.len() > 300 {
        return Err(refuse("invalid_layout", "at most 300 positions"));
    }
    let mut kept = Map::new();
    for (key, at) in positions {
        let ok = |v: &Value| v.as_f64().filter(|f| f.is_finite() && f.abs() <= 10_000.0);
        let (Some(x), Some(y)) = (ok(&at["x"]), ok(&at["y"])) else {
            return Err(bad());
        };
        if key.is_empty() || key.len() > 100 || key.chars().any(char::is_control) {
            return Err(bad());
        }
        kept.insert(key, json!({"x": x.round(), "y": y.round()}));
    }
    let hidden = match map.remove("hidden") {
        None => Vec::new(),
        Some(Value::Array(h)) if h.len() <= 20 => h
            .into_iter()
            .map(|v| {
                v.as_str()
                    .filter(|s| s.len() <= 40)
                    .map(str::to_owned)
                    .ok_or_else(bad)
            })
            .collect::<Result<Vec<_>, _>>()?,
        Some(_) => return Err(bad()),
    };
    if !map.is_empty() {
        return Err(bad());
    }
    Ok(json!({"positions": kept, "hidden": hidden}))
}

/// `PUT /hardware/nodes/{id}/layout`. Bench Wiring never writes it.
pub async fn put_layout(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Value>,
) -> Response {
    let layout = tri!(layout(body));
    let known: Option<i64> = db!(sqlx::query_scalar("SELECT 1 FROM nodes WHERE node_id=?")
        .bind(&id)
        .fetch_optional(state.db.pool())
        .await);
    if known.is_none() {
        return error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node");
    }
    let now = state.clock.now().timestamp_millis();
    db!(sqlx::query("INSERT INTO diagram_layouts(node_id,layout_json,updated_at) VALUES(?,?,?) ON CONFLICT(node_id) DO UPDATE SET layout_json=excluded.layout_json, updated_at=excluded.updated_at")
        .bind(&id)
        .bind(layout.to_string())
        .bind(now)
        .execute(state.db.pool())
        .await);
    Json(json!({"layout": layout, "updated_at": timestamp(now)})).into_response()
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;

    #[test]
    fn characteristics_follow_the_category() {
        let lamp = specs("grow_light", Some(json!({"power_w": 65, "lamp_count": 2, "schedule_on": "06:30", "dimmable": true, "custom": [{"name": "Colour", "value": "4000 K"}]}))).unwrap();
        assert_eq!(lamp["power_w"], 65);
        assert_eq!(lamp["custom"][0]["value"], "4000 K");
        assert!(specs("grow_light", Some(json!({"volume_l": 3}))).is_err());
        assert!(specs("grow_light", Some(json!({"power_w": -1}))).is_err());
        assert!(specs("grow_light", Some(json!({"schedule_on": "25:00"}))).is_err());
        assert!(specs("grow_light", Some(json!({"lamp_count": 1.5}))).is_err());
        assert!(specs("toaster", None).is_err());
        assert_eq!(
            specs("pot", Some(json!({"material": "  "}))).unwrap(),
            json!({})
        );
    }

    #[test]
    fn a_layout_is_bounded() {
        let ok = layout(json!({"positions": {"eq-1": {"x": 10.4, "y": -3}}, "hidden": ["pot"]}))
            .unwrap();
        assert_eq!(ok["positions"]["eq-1"]["x"], 10.0);
        assert!(layout(json!({"positions": {"a": {"x": 1e9, "y": 0}}})).is_err());
        assert!(layout(json!({"positions": {}, "other": 1})).is_err());
    }

    #[test]
    fn only_a_model_with_a_driver_can_be_linked() {
        assert_eq!(
            driver(Some("sen0601".into())).unwrap().as_deref(),
            Some("sen0601")
        );
        assert!(driver(Some("dho814".into())).is_err());
        assert!(driver(Some("no-such".into())).is_err());
        assert_eq!(driver(None).unwrap(), None);
    }
}
