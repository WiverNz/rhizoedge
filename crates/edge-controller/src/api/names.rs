//! User-chosen names of the Hub, a Node and its Components.
//!
//! A name is a label for people. The technical ids (`edge_id`, `device_id`,
//! `capability_id`) stay the only keys: nothing is looked up by name, names need
//! not be unique, and none of them is ever sent to a device.
use super::{ApiState, devices, support::error, support::storage_error};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer};
use std::collections::BTreeMap;

const MAX_CHARS: usize = 60;

/// `{"name": "Kitchen"}`. `null` or an empty text removes the name. The field is
/// required, so that an empty body removes nothing.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rename {
    #[serde(deserialize_with = "required")]
    name: Option<String>,
}

/// Without this, serde reads a missing field as `None`.
fn required<'de, D: Deserializer<'de>>(value: D) -> Result<Option<String>, D::Error> {
    Option::deserialize(value)
}

impl Rename {
    /// The name to store.
    fn checked(self) -> Result<Option<String>, Box<Response>> {
        let name = self.name.unwrap_or_default();
        let name = name.trim();
        let refuse = |message: &str| {
            Err(Box::new(error(
                StatusCode::UNPROCESSABLE_ENTITY,
                "invalid_name",
                message,
            )))
        };
        if name.chars().count() > MAX_CHARS {
            return refuse("Name can have at most 60 characters");
        }
        // Direction overrides could make one name look like another.
        let hidden = |c: char| {
            c.is_control()
                || matches!(c, '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        };
        if name.chars().any(hidden) {
            return refuse("Name cannot contain control characters");
        }
        Ok((!name.is_empty()).then(|| name.to_owned()))
    }
}

/// The Hub as clients show it.
pub(super) async fn hub(state: &ApiState) -> Result<serde_json::Value, sqlx::Error> {
    let name: Option<Option<String>> =
        sqlx::query_scalar("SELECT name FROM hub_settings WHERE singleton=1")
            .fetch_optional(state.db.pool())
            .await?;
    Ok(serde_json::json!({
        "edge_id": state.edge_id, "name": name.flatten(), "edge_version": env!("RHIZO_BUILD_VERSION")
    }))
}

/// Names of the components of one Node, by capability id.
pub(super) async fn components(
    db: &rhizo_storage::EdgeDb,
    device: &str,
) -> Result<BTreeMap<String, String>, sqlx::Error> {
    let rows: Vec<(String, String)> =
        sqlx::query_as("SELECT component_id,name FROM component_names WHERE device_id=?")
            .bind(device)
            .fetch_all(db.pool())
            .await?;
    Ok(rows.into_iter().collect())
}

/// `GET /hub`.
pub async fn get_hub(State(state): State<ApiState>) -> Response {
    match hub(&state).await {
        Ok(hub) => Json(hub).into_response(),
        Err(_) => storage_error(),
    }
}

/// `PATCH /hub`.
pub async fn patch_hub(State(state): State<ApiState>, Json(body): Json<Rename>) -> Response {
    let name = match body.checked() {
        Ok(name) => name,
        Err(response) => return *response,
    };
    let done = sqlx::query(
        "INSERT INTO hub_settings(singleton,name) VALUES(1,?)
         ON CONFLICT(singleton) DO UPDATE SET name=excluded.name",
    )
    .bind(name)
    .execute(state.db.pool())
    .await;
    match done {
        Ok(_) => get_hub(State(state)).await,
        Err(_) => storage_error(),
    }
}

/// `PATCH /devices/{id}`.
pub async fn patch_node(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Rename>,
) -> Response {
    let name = match body.checked() {
        Ok(name) => name,
        Err(response) => return *response,
    };
    let done = sqlx::query("UPDATE devices SET name=? WHERE device_id=?")
        .bind(name)
        .bind(&id)
        .execute(state.db.pool())
        .await;
    match done {
        // An unknown device answers 404 from here.
        Ok(_) => devices::get(State(state), Path(id)).await,
        Err(_) => storage_error(),
    }
}

/// `PATCH /devices/{id}/components/{component_id}`. Only a declared component
/// can get a name. It keeps the name when the Node stops declaring it.
pub async fn patch_component(
    State(state): State<ApiState>,
    Path((device, component)): Path<(String, String)>,
    Json(body): Json<Rename>,
) -> Response {
    let name = match body.checked() {
        Ok(name) => name,
        Err(response) => return *response,
    };
    let query = match &name {
        Some(name) => sqlx::query(
            "INSERT INTO component_names(device_id,component_id,name)
             SELECT device_id,capability_id,?3 FROM device_capabilities
             WHERE device_id=?1 AND capability_id=?2
             ON CONFLICT(device_id,component_id) DO UPDATE SET name=excluded.name",
        )
        .bind(&device)
        .bind(&component)
        .bind(name),
        None => sqlx::query("DELETE FROM component_names WHERE device_id=? AND component_id=?")
            .bind(&device)
            .bind(&component),
    };
    match query.execute(state.db.pool()).await {
        Ok(done) if name.is_some() && done.rows_affected() == 0 => error(
            StatusCode::NOT_FOUND,
            "component_not_found",
            "unknown component",
        ),
        Ok(_) => devices::get(State(state), Path(device)).await,
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    use crate::api::testsupport::TestApi;
    use serde_json::{Value, json};

    const NODE: &str = "/api/v1/devices/plant-node-01";

    fn component<'a>(node: &'a Value, id: &str) -> &'a Value {
        node["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .find(|c| c["id"] == id)
            .unwrap()
    }

    #[tokio::test]
    async fn names_are_labels_beside_unchanged_ids() {
        let api = TestApi::start().await;
        api.with_device().await;
        let (_, before) = api.get(NODE).await;
        let id = before["capabilities"][0]["id"].as_str().unwrap().to_owned();
        assert!(before["name"].is_null() && component(&before, &id)["name"].is_null());

        let (code, hub) = api
            .json("PATCH", "/api/v1/hub", json!({"name": "  Дом  "}))
            .await;
        assert_eq!((code.as_u16(), &hub["name"]), (200, &json!("Дом")));
        assert_eq!(hub["edge_id"], "test-edge");
        let (code, node) = api.json("PATCH", NODE, json!({"name": "Kitchen"})).await;
        assert_eq!((code.as_u16(), &node["name"]), (200, &json!("Kitchen")));
        let path = format!("{NODE}/components/{id}");
        let (code, node) = api.json("PATCH", &path, json!({"name": "Basil"})).await;
        assert_eq!(code, 200, "{node}");
        assert_eq!(component(&node, &id)["name"], "Basil");
        assert_eq!(node["device_id"], "plant-node-01");

        // A new status report replaces the declarations, not the names.
        api.with_device().await;
        let (_, list) = api.get("/api/v1/devices").await;
        assert_eq!(list["hub"]["name"], "Дом");
        assert_eq!(component(&list["devices"][0], &id)["name"], "Basil");
        assert_eq!(list["devices"][0]["name"], "Kitchen");

        for (path, empty) in [
            (path.as_str(), json!(null)),
            (NODE, json!("  ")),
            ("/api/v1/hub", json!("")),
        ] {
            let (code, _) = api.json("PATCH", path, json!({"name": empty})).await;
            assert_eq!(code, 200);
        }
        let (_, list) = api.get("/api/v1/devices").await;
        assert!(list["hub"]["name"].is_null() && list["devices"][0]["name"].is_null());
        assert!(component(&list["devices"][0], &id)["name"].is_null());
    }

    #[tokio::test]
    async fn a_name_that_cannot_be_shown_or_has_no_owner_is_refused() {
        let api = TestApi::start().await;
        api.with_device().await;
        for path in ["/api/v1/hub", NODE] {
            for body in [
                json!({"name": "x".repeat(61)}),
                json!({"name": "a\nb"}),
                json!({"name": "a\u{202e}b"}),
                json!({}),
                json!({"name": "a", "edge_id": "b"}),
            ] {
                assert_eq!(api.json("PATCH", path, body).await.0, 422);
            }
        }
        for path in [
            "/api/v1/devices/other",
            "/api/v1/devices/plant-node-01/components/other",
        ] {
            assert_eq!(api.json("PATCH", path, json!({"name": "a"})).await.0, 404);
        }
    }

    #[tokio::test]
    async fn a_foreign_page_cannot_rename() {
        use axum::{body::Body, http::Request};
        let api = TestApi::start().await;
        api.with_device().await;
        for path in ["/api/v1/hub", NODE] {
            let request = Request::patch(path)
                .header("origin", "http://evil.example")
                .header("host", "127.0.0.1:8080")
                .header("content-type", "application/json")
                .body(Body::from(r#"{"name":"x"}"#))
                .unwrap();
            assert_eq!(api.send(request).await.0, 403);
        }
    }
}
