//! The record of every change asked for through the API, and answers that are
//! given only once (ADR-027).
//!
//! The record is written **before** a request runs. If that fails the request is
//! refused, except for stopping a pump, which nothing may delay. There are no
//! users yet, so it says which page or program asked, not which person.
use super::{ApiState, support::error, support::storage_error, support::timestamp};
use axum::{
    Json,
    body::{Body, Bytes, to_bytes},
    extract::{Query, Request, State},
    http::{HeaderMap, Method, StatusCode, header},
    middleware::Next,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;

/// The most a request may carry, as everywhere in this API.
const MAX_BODY: usize = 64 * 1024;
/// The most of a body that is kept.
const KEPT_BODY: usize = 1024;
/// How many entries are kept.
const KEPT_ENTRIES: i64 = 20_000;
/// How long an answer is kept for a repeated key.
const KEY_LIFE_MS: i64 = 7 * 86_400_000;

/// Whether a method only reads.
#[must_use]
pub fn reads(method: &Method) -> bool {
    matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS)
}

/// The one request that must always get through.
#[must_use]
pub fn is_stop(path: &str) -> bool {
    path.starts_with("/api/v1/nodes/") && path.ends_with("/pump/stop")
}

fn source(headers: &HeaderMap) -> String {
    // The dashboard's proxy removes the origin and names itself instead.
    let value = [header::ORIGIN.as_str(), "x-rhizo-client"]
        .iter()
        .find_map(|name| headers.get(*name)?.to_str().ok())
        .unwrap_or("program");
    value.chars().take(100).collect()
}

/// Runs a request and gives its body back, for the record and for a repeat.
async fn run(next: Next, request: Request) -> (StatusCode, HeaderMap, Bytes) {
    let (parts, body) = next.run(request).await.into_parts();
    let body = to_bytes(body, usize::MAX).await.unwrap_or_default();
    (parts.status, parts.headers, body)
}

/// Requests that change no setting: a program repeats them on its own.
fn is_routine(path: &str) -> bool {
    path == "/api/v1/hardware/bench-history"
        || path == "/api/v1/hardware/bench-cursor"
        || path.starts_with("/api/v1/hardware/pictures/")
        || path.starts_with("/api/v1/hardware/parts/")
        || (path.starts_with("/api/v1/hardware/nodes/") && path.ends_with("/wiring/checked"))
}

/// What the record keeps of a body: no credentials, and of a drawing only which
/// one it is. A body that is not JSON was refused, so only its size is of use.
fn kept_body(path: &str, body: &[u8]) -> Option<String> {
    if path.starts_with("/api/v1/notifications") || body.is_empty() {
        return None;
    }
    let Ok(mut value) = serde_json::from_slice::<Value>(body) else {
        return Some(json!({"unreadable_bytes": body.len()}).to_string());
    };
    if path.ends_with("/wiring") {
        value = json!({"diagram": value["diagram"], "revision": value["revision"]});
    }
    super::activity::redact(&mut value);
    let text = value.to_string();
    Some(if text.len() > KEPT_BODY {
        json!({"too_long_bytes": text.len()}).to_string()
    } else {
        text
    })
}

/// Records every change. Annotations keep their own history of revisions.
pub async fn record(State(state): State<ApiState>, request: Request, next: Next) -> Response {
    let path = request.uri().path().to_owned();
    if reads(request.method())
        || !path.starts_with("/api/v1/")
        || path.contains("/annotations")
        || is_routine(&path)
    {
        return next.run(request).await;
    }
    if is_upload(request.method(), &path) {
        return record_upload(state, request, next).await;
    }
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            "the request is too large",
        );
    };
    let kept = kept_body(&path, &body);
    let entry = sqlx::query("INSERT INTO audit_log(at,method,path,source,body) VALUES(?,?,?,?,?)")
        .bind(state.clock.now().timestamp_millis())
        .bind(parts.method.as_str())
        .bind(&path)
        .bind(source(&parts.headers))
        .bind(kept)
        .execute(state.db.pool())
        .await
        .map(|done| done.last_insert_rowid());
    if entry.is_err() && !is_stop(&path) {
        return storage_error();
    }
    let (status, headers, answer) = run(next, Request::from_parts(parts, Body::from(body))).await;
    if let Ok(id) = entry {
        let code = serde_json::from_slice::<Value>(&answer)
            .ok()
            .and_then(|v| v["error"]["code"].as_str().map(str::to_owned));
        // A missing answer already means "outcome unknown", so a failure here
        // hides nothing.
        let _ = sqlx::query("UPDATE audit_log SET status=?,code=? WHERE id=?")
            .bind(i64::from(status.as_u16()))
            .bind(code)
            .bind(id)
            .execute(state.db.pool())
            .await;
        let _ = sqlx::query("DELETE FROM audit_log WHERE id<=?")
            .bind(id - KEPT_ENTRIES)
            .execute(state.db.pool())
            .await;
    }
    (status, headers, answer).into_response()
}

/// A picture upload: its bytes are never buffered here or kept in the record.
fn is_upload(method: &Method, path: &str) -> bool {
    (*method == Method::POST && (path == "/api/v1/photos" || path == "/api/v1/firmware"))
        || (*method == Method::PUT
            && path.starts_with("/api/v1/photos/")
            && path.ends_with("/image"))
}

/// Records an upload by its size only, and passes it on unread.
async fn record_upload(state: ApiState, request: Request, next: Next) -> Response {
    let size = request
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    let entry = sqlx::query("INSERT INTO audit_log(at,method,path,source,body) VALUES(?,?,?,?,?)")
        .bind(state.clock.now().timestamp_millis())
        .bind(request.method().as_str())
        .bind(request.uri().path())
        .bind(source(request.headers()))
        .bind(json!({"picture_bytes": size}).to_string())
        .execute(state.db.pool())
        .await
        .map(|done| done.last_insert_rowid());
    let Ok(id) = entry else {
        return storage_error();
    };
    let response = next.run(request).await;
    let _ = sqlx::query("UPDATE audit_log SET status=? WHERE id=?")
        .bind(i64::from(response.status().as_u16()))
        .bind(id)
        .execute(state.db.pool())
        .await;
    response
}

/// Answers a repeated `Idempotency-Key` from storage instead of acting twice.
///
/// The key is claimed before the request runs. A claim without an answer means
/// that nobody knows whether it ran, so it is refused and never run again.
pub async fn once(State(state): State<ApiState>, request: Request, next: Next) -> Response {
    if request.uri().path() == "/api/v1/notifications/settings" {
        return next.run(request).await;
    }
    let key = match request.headers().get("idempotency-key") {
        None => return next.run(request).await,
        Some(key) => key.to_str().unwrap_or_default().to_owned(),
    };
    if key.is_empty() || key.len() > 100 || !key.bytes().all(|b| b.is_ascii_graphic()) {
        return error(
            StatusCode::BAD_REQUEST,
            "invalid_idempotency_key",
            "Idempotency-Key must be 1 to 100 visible characters",
        );
    }
    let path = request.uri().path().to_owned();
    let (parts, body) = request.into_parts();
    let Ok(body) = to_bytes(body, MAX_BODY).await else {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            "body_too_large",
            "the request is too large",
        );
    };
    let now = state.clock.now().timestamp_millis();
    let pool = state.db.pool();
    let _ = sqlx::query("DELETE FROM idempotency_keys WHERE created_at<?")
        .bind(now - KEY_LIFE_MS)
        .execute(pool)
        .await;
    let claimed = sqlx::query(
        "INSERT INTO idempotency_keys(key,path,body,created_at) VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
    )
    .bind(&key)
    .bind(&path)
    .bind(&body[..])
    .bind(now)
    .execute(pool)
    .await;
    match claimed {
        Err(_) => return storage_error(),
        Ok(done) if done.rows_affected() == 0 => {
            let Ok(row) =
                sqlx::query("SELECT path,body,status,answer FROM idempotency_keys WHERE key=?")
                    .bind(&key)
                    .fetch_one(pool)
                    .await
            else {
                return storage_error();
            };
            if row.get::<&str, _>("path") != path || row.get::<&[u8], _>("body") != &body[..] {
                return error(
                    StatusCode::UNPROCESSABLE_ENTITY,
                    "idempotency_key_reused",
                    "this key was used for a different request",
                );
            }
            let status = row
                .get::<Option<i64>, _>("status")
                .and_then(|s| StatusCode::from_u16(u16::try_from(s).ok()?).ok());
            return match status {
                Some(status) => (
                    status,
                    [(header::CONTENT_TYPE, "application/json")],
                    row.get::<Option<Vec<u8>>, _>("answer").unwrap_or_default(),
                )
                    .into_response(),
                None => error(
                    StatusCode::CONFLICT,
                    "outcome_unknown",
                    "this request was already sent and its outcome is not known; look at the command history",
                ),
            };
        }
        Ok(_) => {}
    }
    let (status, headers, answer) = run(next, Request::from_parts(parts, Body::from(body))).await;
    let _ = sqlx::query("UPDATE idempotency_keys SET status=?,answer=? WHERE key=?")
        .bind(i64::from(status.as_u16()))
        .bind(&answer[..])
        .bind(&key)
        .execute(pool)
        .await;
    (status, headers, answer).into_response()
}

/// Filters of `GET /audit`.
#[derive(Deserialize)]
pub struct AuditQuery {
    /// Only changes to this Node.
    node: Option<String>,
    limit: Option<i64>,
    before_id: Option<i64>,
}

/// `GET /audit`: the newest changes first.
pub async fn list(State(state): State<ApiState>, Query(query): Query<AuditQuery>) -> Response {
    let path = query.node.map(|node| format!("/api/v1/nodes/{node}"));
    let rows = sqlx::query(
        "SELECT * FROM audit_log WHERE id<?1
           AND (?2 IS NULL OR path=?2 OR substr(path,1,length(?2)+1)=?2||'/')
         ORDER BY id DESC LIMIT ?3",
    )
    .bind(query.before_id.unwrap_or(i64::MAX))
    .bind(path)
    .bind(query.limit.unwrap_or(50).clamp(1, 200))
    .fetch_all(state.db.pool())
    .await;
    let Ok(rows) = rows else {
        return storage_error();
    };
    let entries: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "id": r.get::<i64, _>("id"), "at": timestamp(r.get("at")),
                "method": r.get::<&str, _>("method"), "path": r.get::<&str, _>("path"),
                "source": r.get::<&str, _>("source"), "body": r.get::<Option<&str>, _>("body"),
                "status": r.get::<Option<i64>, _>("status"), "code": r.get::<Option<&str>, _>("code"),
            })
        })
        .collect();
    Json(json!({"entries": entries})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;

    async fn send(
        api: &TestApi,
        path: &str,
        body: &str,
        headers: &[(&str, &str)],
    ) -> (StatusCode, Value) {
        let mut request = Request::post(path).header(header::CONTENT_TYPE, "application/json");
        for (name, value) in headers {
            request = request.header(*name, *value);
        }
        api.send(request.body(Body::from(body.to_owned())).unwrap())
            .await
    }

    const WATER: &str = "/api/v1/plants/monstera-01/water";

    #[tokio::test]
    async fn a_repeated_key_gives_one_dose_and_the_same_answer() {
        let api = TestApi::start().await;
        api.waterable("monstera-01").await;
        api.node_connected().await;
        let key = [("idempotency-key", "k-1")];
        let first = send(&api, WATER, r#"{"ml":30.0}"#, &key).await;
        assert_eq!(first.0, 202, "{}", first.1);
        assert_eq!(send(&api, WATER, r#"{"ml":30.0}"#, &key).await, first);
        assert_eq!(api.transport.commands().len(), 1);
        let (code, body) = send(&api, WATER, r#"{"ml":80.0}"#, &key).await;
        assert_eq!(
            (code.as_u16(), &body["error"]["code"]),
            (422, &json!("idempotency_key_reused"))
        );
        // The Hub stopped between the claim and the answer.
        sqlx::query("UPDATE idempotency_keys SET status=NULL,answer=NULL")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (code, body) = send(&api, WATER, r#"{"ml":30.0}"#, &key).await;
        assert_eq!(
            (code.as_u16(), &body["error"]["code"]),
            (409, &json!("outcome_unknown"))
        );
        assert_eq!(
            send(&api, WATER, "{}", &[("idempotency-key", "")]).await.0,
            400
        );
        assert_eq!(api.transport.commands().len(), 1);
    }

    #[tokio::test]
    async fn every_change_is_recorded_and_a_foreign_page_changes_nothing() {
        let api = TestApi::start().await;
        api.with_node().await;
        let tare = "/api/v1/nodes/node-01/commands/tare";
        let foreign = [
            ("origin", "http://evil.example"),
            ("host", "127.0.0.1:8080"),
        ];
        assert_eq!(send(&api, tare, "", &foreign).await.0, 403);
        assert!(api.transport.commands().is_empty());
        // Nothing may stand between a person and the stop.
        assert_eq!(
            send(&api, "/api/v1/nodes/node-01/pump/stop", "", &foreign)
                .await
                .0,
            202
        );
        api.json("PATCH", "/api/v1/hub", json!({"name": "Home"}))
            .await;
        let (_, all) = api.get("/api/v1/audit").await;
        let entries = all["entries"].as_array().unwrap();
        assert_eq!(entries.len(), 3);
        assert_eq!(
            (&entries[0]["path"], &entries[0]["status"]),
            (&json!("/api/v1/hub"), &json!(200))
        );
        assert_eq!(entries[0]["source"], "program");
        assert_eq!(
            (&entries[2]["status"], &entries[2]["code"]),
            (&json!(403), &json!("origin_not_allowed"))
        );
        assert_eq!(entries[2]["source"], "http://evil.example");
        let (_, one) = api.get("/api/v1/audit?node=node-0").await;
        assert_eq!(one["entries"], json!([]), "a prefix is another Node");
        assert_eq!(
            api.get("/api/v1/audit?node=node-01").await.1["entries"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[tokio::test]
    async fn without_a_record_nothing_changes_except_a_stop() {
        let api = TestApi::start().await;
        api.with_node().await;
        sqlx::query("DROP TABLE audit_log")
            .execute(api.db.pool())
            .await
            .unwrap();
        let (code, _) = api
            .json("PATCH", "/api/v1/hub", json!({"name": "Home"}))
            .await;
        assert_eq!(code, 500);
        assert!(api.get("/api/v1/hub").await.1["name"].is_null());
        assert_eq!(
            send(&api, "/api/v1/nodes/node-01/pump/stop", "", &[])
                .await
                .0,
            202
        );
    }
}
