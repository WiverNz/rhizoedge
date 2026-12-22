//! The last drawing of each Node's wiring, and pictures of parts.
//!
//! An optional program brings both from Bench Wiring (`crates/wiring`). The Hub
//! asks nobody for them, so nothing here depends on another program running. A
//! drawing says how something is meant to be wired. It is never taken as a sign
//! that a Component is there.
use super::{ApiState, support::error, support::storage_error, support::timestamp};
use axum::{
    Json,
    extract::{Path, State},
    http::{StatusCode, header},
    response::{IntoResponse, Response},
};
use rhizo_wiring::{Wiring, is_id, version, view_box};
use serde::Deserialize;
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};

/// The most one picture may take.
pub(super) const MAX_PICTURE: usize = 512 * 1024;
/// The most pictures that are kept.
const MAX_PICTURES: i64 = 300;

fn invalid(message: &str) -> Response {
    error(StatusCode::UNPROCESSABLE_ENTITY, "invalid_wiring", message)
}

/// `PUT /hardware/nodes/{id}/wiring`: replaces the drawing of a Node.
pub async fn put(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(wiring): Json<Wiring>,
) -> Response {
    if let Err(problem) = wiring.check() {
        return invalid(problem);
    }
    let Ok(text) = serde_json::to_string(&wiring) else {
        return invalid("the drawing cannot be stored");
    };
    let now = state.clock.now().timestamp_millis();
    let done = sqlx::query(
        "INSERT INTO node_wiring(node_id,revision,wiring_json,synced_at,checked_at)
         SELECT node_id,?2,?3,?4,?4 FROM nodes WHERE node_id=?1
         ON CONFLICT(node_id) DO UPDATE SET revision=excluded.revision,
             wiring_json=excluded.wiring_json,synced_at=excluded.synced_at,
             checked_at=excluded.checked_at,problem=NULL",
    )
    .bind(&id)
    .bind(&wiring.revision)
    .bind(text)
    .bind(now)
    .execute(state.db.pool())
    .await;
    match done {
        Ok(done) if done.rows_affected() == 0 => {
            error(StatusCode::NOT_FOUND, "node_not_found", "unknown Node")
        }
        Ok(_) => Json(json!({"node_id": id, "revision": wiring.revision})).into_response(),
        Err(_) => storage_error(),
    }
}

/// The outcome of a look at the source that brought no new drawing.
#[derive(Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Checked {
    /// This revision is still the current one.
    Current {
        /// The revision that was seen.
        revision: String,
    },
    /// `drawing_missing` or `drawing_unusable`.
    Problem {
        /// Its code.
        problem: String,
    },
}

/// `POST /hardware/nodes/{id}/wiring/checked`. `409` when the Hub does not have
/// that drawing.
pub async fn checked(
    State(state): State<ApiState>,
    Path(id): Path<String>,
    Json(body): Json<Checked>,
) -> Response {
    let query = match body {
        Checked::Current { revision } => sqlx::query(
            "UPDATE node_wiring SET checked_at=?,problem=NULL WHERE node_id=? AND revision=?",
        )
        .bind(state.clock.now().timestamp_millis())
        .bind(&id)
        .bind(revision),
        Checked::Problem { problem } => {
            if !matches!(problem.as_str(), "drawing_missing" | "drawing_unusable") {
                return invalid("unknown problem");
            }
            sqlx::query("UPDATE node_wiring SET problem=? WHERE node_id=?")
                .bind(problem)
                .bind(&id)
        }
    };
    match query.execute(state.db.pool()).await {
        Ok(done) if done.rows_affected() == 0 => error(
            StatusCode::CONFLICT,
            "drawing_not_stored",
            "the Hub does not have this drawing",
        ),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

/// The body of `PUT /hardware/pictures/{type}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Picture {
    svg: String,
}

/// `PUT /hardware/pictures/{type}`.
pub async fn put_picture(
    State(state): State<ApiState>,
    Path(kind): Path<String>,
    Json(body): Json<Picture>,
) -> Response {
    let Some(area) = view_box(&body.svg).filter(|_| is_id(&kind)) else {
        return invalid("not an SVG picture with a viewBox");
    };
    let done = sqlx::query(
        "INSERT INTO part_pictures(bench_type,version,view_box,svg)
         SELECT ?1,?2,?3,?4 WHERE (SELECT count(*) FROM part_pictures)<?5
             OR EXISTS(SELECT 1 FROM part_pictures WHERE bench_type=?1)
         ON CONFLICT(bench_type) DO UPDATE SET version=excluded.version,
             view_box=excluded.view_box,svg=excluded.svg",
    )
    .bind(&kind)
    .bind(version(&body.svg))
    .bind(json!(area).to_string())
    .bind(&body.svg)
    .bind(MAX_PICTURES)
    .execute(state.db.pool())
    .await;
    match done {
        Ok(done) if done.rows_affected() == 0 => invalid("too many pictures"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

/// `GET /hardware/pictures`: version and `viewBox` of every picture, by type.
pub async fn pictures(State(state): State<ApiState>) -> Response {
    let rows: Result<Vec<(String, String, String)>, _> =
        sqlx::query_as("SELECT bench_type,version,view_box FROM part_pictures")
            .fetch_all(state.db.pool())
            .await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let all: BTreeMap<String, Value> = rows
        .into_iter()
        .map(|(kind, version, area)| {
            let area: Value = serde_json::from_str(&area).unwrap_or_default();
            (kind, json!({"version": version, "view_box": area}))
        })
        .collect();
    Json(all).into_response()
}

/// `GET /hardware/pictures/{type}`.
pub async fn picture(State(state): State<ApiState>, Path(kind): Path<String>) -> Response {
    let svg: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT svg FROM part_pictures WHERE bench_type=?")
            .bind(kind)
            .fetch_optional(state.db.pool())
            .await;
    match svg {
        // It came from another program: opened alone, it may run and load nothing.
        Ok(Some(svg)) => (
            [
                (header::CONTENT_TYPE, "image/svg+xml"),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
                (
                    header::CONTENT_SECURITY_POLICY,
                    "default-src 'none'; style-src 'unsafe-inline'; sandbox",
                ),
                // The page asks with the version in the address.
                (header::CACHE_CONTROL, "private, max-age=86400"),
            ],
            svg,
        )
            .into_response(),
        Ok(None) => error(StatusCode::NOT_FOUND, "picture_not_found", "no picture"),
        Err(_) => storage_error(),
    }
}

/// The drawing of a Node and where it differs from what the Node says.
/// `known` tells whether a type of part is a Component that a Node can report.
pub(super) async fn of(
    state: &ApiState,
    node: &Value,
    known: impl Fn(&str) -> bool,
) -> Result<Value, sqlx::Error> {
    let row: Option<(String, i64, i64, Option<String>)> = sqlx::query_as(
        "SELECT wiring_json,synced_at,checked_at,problem FROM node_wiring WHERE node_id=?",
    )
    .bind(node["node_id"].as_str())
    .fetch_optional(state.db.pool())
    .await?;
    let Some((text, synced, checked, problem)) = row else {
        return Ok(Value::Null);
    };
    let Ok(wiring) = serde_json::from_str::<Wiring>(&text) else {
        return Ok(Value::Null);
    };
    Ok(json!({
        "drawing": wiring, "synced_at": timestamp(synced), "checked_at": timestamp(checked),
        "problem": problem, "differences": differences(&wiring, node, known),
    }))
}

/// Where a drawing and the Node disagree. `part` is the drawn one.
fn differences(wiring: &Wiring, node: &Value, known: impl Fn(&str) -> bool) -> Vec<Value> {
    let mut found = Vec::new();
    let mut add = |code: &str, component: Option<&str>, part: Option<&str>| {
        found.push(json!({"code": code, "component_id": component, "part": part}));
    };
    let kind = |part: &str| wiring.parts.get(part).map(|p| p.kind.as_str());
    let differs = |part: &str, said: &Value| said.is_string() && said.as_str() != kind(part);
    if differs(&wiring.node, &node["board"]["bench_type"]) {
        add("board_differs", None, Some(&wiring.node));
    }
    let mut reported = HashSet::new();
    for part in node["components"].as_array().into_iter().flatten() {
        let id = part["id"].as_str().unwrap_or_default();
        reported.insert(id);
        match wiring.components.get(id) {
            None => add("not_drawn", Some(id), None),
            Some(drawn) if differs(drawn, &part["bench_type"]) => {
                add("model_differs", Some(id), Some(drawn));
            }
            Some(_) => {}
        }
    }
    for (id, part) in &wiring.components {
        if !reported.contains(id.as_str()) {
            add("not_reported", Some(id), Some(part));
        }
    }
    let linked: HashSet<&String> = wiring.components.values().collect();
    for (id, part) in &wiring.parts {
        if !linked.contains(id) && *id != wiring.node && known(&part.kind) {
            add("not_reported", None, Some(id));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;
    use axum::body::Body;
    use axum::http::Request;

    fn drawing() -> Value {
        let part = |kind: &str, column: u32, pin: &str| {
            json!({"type": kind, "name": kind, "label": {"en": kind}, "size": [10, 20],
                   "column": column, "pins": {pin: [0, 1]}})
        };
        json!({
            "diagram": "bench", "revision": "r1",
            "drawn_at": "2026-12-22T00:00:00Z", "node": "esp", "components": {"soil-1": "SOIL1"},
            "parts": {"esp": part("esp", 0, "J1"), "SOIL1": part("sen0601", 1, "A"), "OLED": part("sh1106", 1, "SDA")},
            "wires": [{"from": {"part": "esp", "pin": "J1", "name": "IO4"},
                       "to": {"part": "SOIL1", "pin": "A", "name": "A"}, "kind": "signal", "color": "#00aa00"}],
        })
    }

    const PATH: &str = "/api/v1/hardware/nodes/node-01/wiring";

    #[tokio::test]
    async fn the_last_drawing_is_kept_and_checked() {
        let api = TestApi::start().await;
        let put = |body: Value| api.json("PUT", PATH, body);
        assert_eq!(put(drawing()).await.0, StatusCode::NOT_FOUND);
        api.with_node().await;
        let check = |body: Value| {
            let path = format!("{PATH}/checked");
            let api = &api;
            async move { api.json("POST", &path, body).await.0 }
        };
        assert_eq!(check(json!({"revision": "r1"})).await, StatusCode::CONFLICT);
        assert_eq!(put(drawing()).await.0, StatusCode::OK);
        assert_eq!(
            check(json!({"revision": "r1"})).await,
            StatusCode::NO_CONTENT
        );
        assert_eq!(check(json!({"revision": "r2"})).await, StatusCode::CONFLICT);
        assert_eq!(
            check(json!({"problem": "drawing_missing"})).await,
            StatusCode::NO_CONTENT
        );
        // A source that lost the drawing takes nothing away.
        let (_, node) = api.get("/api/v1/hardware/nodes/node-01").await;
        assert_eq!(node["wiring"]["problem"], "drawing_missing");
        assert_eq!(node["wiring"]["drawing"]["revision"], "r1");
        assert!(node["wiring"]["synced_at"].is_string());

        let mut bad = drawing();
        bad["wires"][0]["color"] = json!("url(https://example.org)");
        assert_eq!(put(bad).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        // The regular looks do not fill the record of changes, a new drawing is in it.
        let (_, log) = api.get("/api/v1/audit").await;
        let log = log.to_string();
        assert!(
            log.contains("/wiring") && !log.contains("/checked"),
            "{log}"
        );
    }

    #[tokio::test]
    async fn pictures_cannot_run_anything() {
        let api = TestApi::start().await;
        let path = "/api/v1/hardware/pictures/esp";
        let put = |svg: String| api.json("PUT", path, json!({"svg": svg}));
        assert_eq!(put("<p>".into()).await.0, StatusCode::UNPROCESSABLE_ENTITY);
        // Larger than every other request may be.
        let svg = format!(r#"<svg viewBox="0 0 2 3">{}</svg>"#, " ".repeat(200_000));
        assert_eq!(put(svg).await.0, StatusCode::NO_CONTENT);
        let huge = format!(
            r#"<svg viewBox="0 0 2 3">{}</svg>"#,
            " ".repeat(MAX_PICTURE)
        );
        assert_eq!(put(huge).await.0, StatusCode::PAYLOAD_TOO_LARGE);
        let (_, all) = api.get("/api/v1/hardware/pictures").await;
        assert_eq!(all["esp"]["view_box"], json!([0.0, 0.0, 2.0, 3.0]));
        let request = Request::get(path).body(Body::empty()).unwrap();
        let answer = api.raw(request).await;
        assert_eq!(answer.headers()["content-type"], "image/svg+xml");
        assert!(
            answer.headers()["content-security-policy"]
                .to_str()
                .unwrap()
                .contains("sandbox")
        );
    }

    #[test]
    fn a_drawn_part_is_not_a_present_one() {
        let wiring: Wiring = serde_json::from_value(drawing()).unwrap();
        let find = |node: Value| -> Vec<(String, Option<String>)> {
            differences(&wiring, &node, |kind| kind != "esp")
                .iter()
                .map(|d| {
                    let id = d["component_id"].as_str().or(d["part"].as_str());
                    (d["code"].as_str().unwrap().into(), id.map(Into::into))
                })
                .collect()
        };
        let row = |code: &str, id: &str| (code.to_owned(), Some(id.to_owned()));
        let same = json!({"board": {"bench_type": "esp"}, "components": [{"id": "soil-1", "bench_type": "sen0601"}]});
        assert_eq!(find(same), [row("not_reported", "OLED")]);
        let other = json!({"board": {"bench_type": "rp2350w"}, "components": [
            {"id": "soil-1", "bench_type": "sen0641"}, {"id": "air-1", "bench_type": null}]});
        assert_eq!(
            find(other),
            [
                row("board_differs", "esp"),
                row("model_differs", "soil-1"),
                row("not_drawn", "air-1"),
                row("not_reported", "OLED")
            ]
        );
        // An old firmware says nothing about models: no false alarm.
        let old = json!({"board": null, "components": [{"id": "soil-1", "bench_type": null}]});
        assert_eq!(find(old), [row("not_reported", "OLED")]);
        let gone = json!({"board": {"bench_type": "esp"}, "components": []});
        assert_eq!(
            find(gone),
            [row("not_reported", "soil-1"), row("not_reported", "OLED")]
        );
    }
}
