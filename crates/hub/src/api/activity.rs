//! One list of what happened: what people asked for, what the Hub did by
//! itself, what Nodes said, and errors.
//!
//! Nothing is stored twice. Every entry is read from the table that already
//! keeps it, and named here, so a page needs no knowledge of API paths.
use super::{ApiState, support::storage_error, support::timestamp};
use axum::{
    Json,
    extract::{Query, State},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};
use sqlx::Row as _;
use std::collections::HashMap;

/// Rows read in one go, and the most for one answer. A rare filter then takes
/// several pages instead of one slow request.
const BATCH: i64 = 1_000;
const MOST_ROWS: usize = 5_000;

/// Words in the name of a field whose value is never shown or kept.
const SECRET: [&str; 7] = [
    "password",
    "passwd",
    "secret",
    "token",
    "credential",
    "psk",
    "ssid",
];

/// Takes out everything that looks like a credential.
pub(super) fn redact(value: &mut Value) {
    match value {
        Value::Object(fields) => {
            for (name, value) in fields {
                let name = name.to_lowercase();
                let key = name == "key" || name.ends_with("_key") || name == "authorization";
                if key || SECRET.iter().any(|word| name.contains(word)) {
                    *value = json!("***");
                } else {
                    redact(value);
                }
            }
        }
        Value::Array(all) => all.iter_mut().for_each(redact),
        _ => {}
    }
}

/// Filters of `GET /activity`. All of them together, newest first.
#[derive(Deserialize, Default)]
pub struct ActivityQuery {
    node: Option<String>,
    component: Option<String>,
    plant: Option<String>,
    /// `user`, `hub`, `node` or `error`.
    kind: Option<String>,
    /// A group of operations, such as `watering`.
    operation: Option<String>,
    /// `ok`, `refused`, `failed`, `unknown` or `warning`.
    result: Option<String>,
    /// Epoch milliseconds.
    from: Option<i64>,
    to: Option<i64>,
    /// Part of a name, an id or a code.
    q: Option<String>,
    limit: Option<usize>,
    /// `next` of the page before.
    before: Option<String>,
}

/// What an entry is about.
#[derive(Default)]
struct Entry {
    kind: &'static str,
    operation: String,
    node: Option<String>,
    component: Option<String>,
    plant: Option<String>,
    result: Option<&'static str>,
    code: Option<String>,
    source: Option<String>,
    details: Value,
}

/// The name of a request, and the Node, Component or plant in its path.
fn request(method: &str, path: &str, body: &Value) -> (&'static str, [Option<String>; 3]) {
    let parts: Vec<&str> = path.trim_start_matches("/api/v1/").split('/').collect();
    let own = |text: &str| Some(text.to_owned());
    let field = |name: &str| body[name].as_str().map(str::to_owned);
    match (method, parts.as_slice()) {
        (_, ["hub"]) => ("rename_hub", [None, None, None]),
        (_, ["hardware", "nodes", node, "wiring"]) => ("wiring", [own(node), None, None]),
        ("DELETE", ["firmware", _]) => ("firmware_delete", [None, None, None]),
        (_, ["firmware"]) => ("firmware_import", [None, None, None]),
        ("PATCH", ["nodes", node]) => ("rename_node", [own(node), None, None]),
        (_, ["nodes", node, "components", part]) => {
            ("rename_component", [own(node), own(part), None])
        }
        (_, ["nodes", node, "lights", part]) => ("light", [own(node), own(part), None]),
        (_, ["nodes", node, rest @ ..]) => {
            let operation = match rest {
                ["telemetry-interval"] => "telemetry_interval",
                ["power"] => "power",
                ["config"] => "config",
                ["pump", "stop"] => "stop",
                ["commands", "tare"] => "tare",
                ["commands", "calibrate"] => "calibrate",
                ["firmware", "update"] => "firmware_update",
                ["firmware", "rollback"] => "firmware_rollback",
                ["firmware", "cancel"] => "firmware_cancel",
                ["restart"] => "restart",
                ["identify"] => "identify",
                ["diagnostics"] => "diagnostics",
                ["log-level"] => "log_level",
                ["experimental"] => "experimental",
                _ => "other",
            };
            let part = field("sensor_id").or_else(|| field("actuator_id"));
            (operation, [own(node), part, None])
        }
        (_, ["plants"]) => ("plant_add", [None, None, field("plant_id")]),
        (_, ["plants", plant, rest @ ..]) => {
            let operation = match (method, rest) {
                ("DELETE", []) => "plant_remove",
                (_, []) => "plant_edit",
                (_, ["water"]) => "water",
                (_, ["auto-watering", "enable"]) => "auto_on",
                (_, ["auto-watering", "disable"]) => "auto_off",
                (_, ["lockout", "clear"]) => "lockout_clear",
                ("DELETE", ["moisture-reference"]) => "reference_clear",
                (_, ["moisture-reference"]) => "reference_set",
                (_, ["apply-preset"]) => "preset",
                ("DELETE", ["bindings", ..]) => "unbind",
                (_, ["bindings", ..]) => "bind",
                (_, ["offline-policy", ..]) => "offline_policy",
                (_, ["measurement-policies", ..]) => "thresholds",
                _ => "other",
            };
            let part = field("sensor_id").or_else(|| field("actuator_id"));
            (operation, [field("node_id"), part, own(plant)])
        }
        (_, ["profiles", ..]) => ("thresholds", [None, None, None]),
        _ => ("other", [None, None, None]),
    }
}

/// The group that an operation is filtered by.
fn group(operation: &str) -> &'static str {
    match operation {
        "water"
        | "stop"
        | "calibrate"
        | "auto_on"
        | "auto_off"
        | "lockout_clear"
        | "command_result"
        | "autonomous_watering"
        | "lockout_set"
        | "lockout_cleared"
        | "lockout.set"
        | "lockout.cleared"
        | "watering.offline_autonomous"
        | "offline.refused"
        | "irrigation_state_changed"
        | "manual_watering_detected" => "watering",
        "rename_hub" | "rename_node" | "rename_component" => "names",
        "telemetry_interval" | "power" | "config" | "light" | "tare" | "power_save_on"
        | "power_save_off" | "config_drift" | "policy.activated" => "settings",
        "plant_add"
        | "plant_edit"
        | "plant_remove"
        | "preset"
        | "bind"
        | "unbind"
        | "reference_set"
        | "reference_clear"
        | "offline_policy"
        | "thresholds"
        | "plant_state_changed"
        | "ec_high" => "plants",
        "wiring" => "wiring",
        "firmware_import" | "firmware_delete" | "firmware_update" | "firmware_rollback"
        | "firmware_cancel" | "restart" | "identify" | "diagnostics" | "log_level"
        | "experimental" => {
            "firmware"
        }
        "online"
        | "offline"
        | "stale"
        | "boot"
        | "node_restart"
        | "node_shutdown"
        | "node_slept"
        | "node_woke"
        | "node_wake_missed"
        | "node_registered"
        | "node.isolated"
        | "node.reconciled"
        | "reconciling"
        | "boot_id_thrash"
        | "history_unavailable" => "connection",
        "sensor_invalid"
        | "sensor_stuck"
        | "message_rejected"
        | "sequence_regression"
        | "history.gap" => "data",
        _ => "other",
    }
}

fn read(row: &sqlx::sqlite::SqliteRow) -> Entry {
    let text = |name: &str| row.get::<Option<String>, _>(name);
    let mut details: Value = text("detail")
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    redact(&mut details);
    let (a, b) = (text("a"), text("b"));
    let by_severity = match b.as_deref() {
        Some("warning") => Some("warning"),
        Some("error" | "critical") => Some("failed"),
        _ => None,
    };
    match row.get::<&str, _>("src") {
        "audit" => {
            let (method, path) = (a.unwrap_or_default(), b.unwrap_or_default());
            let status: Option<i64> = row.get("n");
            let (operation, [node, component, plant]) = request(&method, &path, &details);
            let result = match status {
                None => "unknown",
                Some(200..=299) => "ok",
                Some(500..) => "failed",
                Some(_) => "refused",
            };
            Entry {
                kind: match (result, operation) {
                    ("failed", _) => "error",
                    // The sync program sends drawings without being asked.
                    (_, "wiring") => "hub",
                    _ => "user",
                },
                operation: operation.into(),
                node,
                component,
                plant,
                result: Some(result),
                code: text("code"),
                source: text("source"),
                details: json!({"method": method, "path": path, "status": status, "request": details}),
            }
        }
        // An automatic dose, or how a command ended.
        "command" => {
            let status = b.unwrap_or_default();
            let settled = text("source").as_deref() == Some("settled");
            Entry {
                kind: if settled && status != "expired" {
                    "node"
                } else {
                    "hub"
                },
                operation: if settled {
                    "command_result".into()
                } else {
                    a.clone().unwrap_or_default()
                },
                node: text("node"),
                plant: text("plant"),
                result: settled.then_some(match status.as_str() {
                    "completed" => "ok",
                    "expired" => "unknown",
                    "failed" => "failed",
                    _ => "refused",
                }),
                code: text("code"),
                details: json!({"command": a, "status": status, "request": details}),
                ..Entry::default()
            }
        }
        "watering" => Entry {
            kind: "node",
            operation: "autonomous_watering".into(),
            node: text("node"),
            plant: text("plant"),
            result: Some(if b.as_deref() == Some("completed") {
                "ok"
            } else {
                "unknown"
            }),
            details,
            ..Entry::default()
        },
        "message" => Entry {
            kind: "error",
            operation: "message_rejected".into(),
            node: text("node"),
            result: Some("refused"),
            code: b,
            // Never the message itself: it can be anything.
            details: json!({"topic": a}),
            ..Entry::default()
        },
        source => {
            let operation = a.unwrap_or_default();
            let seen_by_hub = [
                "stale",
                "offline",
                "node_wake_missed",
                "node_registered",
                "node.isolated",
                "node.reconciled",
            ];
            let trouble = [
                "sensor_invalid",
                "sensor_stuck",
                "sequence_regression",
                "history_unavailable",
            ];
            let kind = if by_severity == Some("failed") || trouble.contains(&operation.as_str()) {
                "error"
            } else if source == "plant" || seen_by_hub.contains(&operation.as_str()) {
                "hub"
            } else {
                "node"
            };
            Entry {
                kind,
                node: text("node").or_else(|| details["node_id"].as_str().map(str::to_owned)),
                component: details["sensor_id"].as_str().map(str::to_owned),
                plant: text("plant"),
                result: by_severity,
                code: details["reason"].as_str().map(str::to_owned),
                operation,
                details,
                source: None,
            }
        }
    }
}

/// Everything in one shape: when, where from, its id, and what it says.
const ALL: &str = "SELECT * FROM (
    SELECT at,'audit' AS src,printf('%012d',id) AS id,NULL AS node,NULL AS plant,method AS a,path AS b,
           status AS n,code,source,body AS detail FROM audit_log
    UNION ALL SELECT occurred_at,'node',event_id,node_id,NULL,kind,severity,NULL,NULL,NULL,detail_json FROM node_events
    UNION ALL SELECT occurred_at,'plant',event_id,NULL,plant_id,kind,severity,NULL,NULL,NULL,detail_json FROM plant_events
    UNION ALL SELECT issued_at,'command',command_id||'/sent',node_id,plant_id,kind,status,NULL,NULL,'sent',
           json_object('mode',mode,'ml',requested_ml) FROM commands WHERE mode='automatic'
    UNION ALL SELECT settled_at,'command',command_id||'/settled',node_id,plant_id,kind,status,NULL,reason,'settled',
           json_object('mode',mode,'ml',requested_ml) FROM commands WHERE settled_at IS NOT NULL
    UNION ALL SELECT started_at,'watering',watering_event_id,node_id,plant_id,NULL,status,NULL,NULL,NULL,
           json_object('delivered_ml',delivered_ml) FROM watering_events WHERE origin='offline_autonomous'
    UNION ALL SELECT received_at,'message',printf('%012d',id),node_id,NULL,topic,error,NULL,NULL,NULL,NULL FROM quarantined_messages
) WHERE at>=?1 AND at<=?2 AND (at<?3 OR (at=?3 AND src||':'||id<?4))
  ORDER BY at DESC,src||':'||id DESC LIMIT ?5";

/// `GET /activity`: the newest first. `next` is set while there may be more,
/// also when this page is empty because the filter is rare.
pub async fn list(State(state): State<ApiState>, Query(query): Query<ActivityQuery>) -> Response {
    let names = async {
        let of = |sql: &'static str| {
            sqlx::query_as::<_, (String, String)>(sql).fetch_all(state.db.pool())
        };
        Ok::<_, sqlx::Error>(
            [
                of("SELECT node_id,name FROM nodes WHERE name IS NOT NULL").await?,
                of("SELECT node_id||'/'||component_id,name FROM component_names").await?,
                of("SELECT plant_id,name FROM plants").await?,
            ]
            .map(|rows| rows.into_iter().collect::<HashMap<_, _>>()),
        )
    };
    let Ok([nodes, parts, plants]) = names.await else {
        return storage_error();
    };
    let limit = query.limit.unwrap_or(50).clamp(1, 200);
    let to = query.to.unwrap_or(i64::MAX);
    let mut place = query
        .before
        .as_deref()
        .and_then(|b| b.split_once(':'))
        .and_then(|(at, id)| Some((at.parse::<i64>().ok()?, id.to_owned())))
        // `~` is after every id.
        .unwrap_or((i64::MAX, "~".to_owned()));
    let q = query.q.as_deref().unwrap_or_default().trim().to_lowercase();
    let same = |wanted: &Option<String>, value: Option<&str>| {
        wanted
            .as_deref()
            .is_none_or(|w| w.is_empty() || value == Some(w))
    };
    let (mut entries, mut seen, mut more) = (Vec::new(), 0, false);
    'pages: loop {
        let rows = sqlx::query(ALL)
            .bind(query.from.unwrap_or(0))
            .bind(to)
            .bind(place.0)
            .bind(&place.1)
            .bind(BATCH)
            .fetch_all(state.db.pool())
            .await;
        let Ok(rows) = rows else {
            return storage_error();
        };
        let full = rows.len() as i64 == BATCH;
        for row in &rows {
            let at: i64 = row.get("at");
            let id = format!("{}:{}", row.get::<&str, _>("src"), row.get::<&str, _>("id"));
            let e = read(row);
            let node_name = e.node.as_ref().and_then(|n| nodes.get(n));
            let part_name = e
                .node
                .as_ref()
                .zip(e.component.as_ref())
                .and_then(|(n, c)| parts.get(&format!("{n}/{c}")));
            let plant_name = e.plant.as_ref().and_then(|p| plants.get(p));
            let found = same(&query.node, e.node.as_deref())
                && same(&query.component, e.component.as_deref())
                && same(&query.plant, e.plant.as_deref())
                && same(&query.kind, Some(e.kind))
                && same(&query.operation, Some(group(&e.operation)))
                && same(&query.result, e.result)
                && (q.is_empty()
                    || [
                        Some(&e.operation),
                        e.node.as_ref(),
                        e.component.as_ref(),
                        e.plant.as_ref(),
                        e.code.as_ref(),
                        e.source.as_ref(),
                        node_name,
                        part_name,
                        plant_name,
                    ]
                    .into_iter()
                    .flatten()
                    .any(|t| t.to_lowercase().contains(&q)));
            if found {
                if entries.len() == limit {
                    more = true;
                    break 'pages;
                }
                entries.push(json!({
                    "id": id, "at": timestamp(at), "kind": e.kind, "operation": e.operation,
                    "group": group(&e.operation), "result": e.result, "code": e.code, "source": e.source,
                    "node_id": e.node, "node_name": node_name, "component_id": e.component,
                    "component_name": part_name, "plant_id": e.plant, "plant_name": plant_name,
                    "details": e.details,
                }));
            }
            place = (at, id);
        }
        seen += rows.len();
        if !full {
            break;
        }
        if seen >= MOST_ROWS {
            more = true;
            break;
        }
    }
    let next = more.then(|| format!("{}:{}", place.0, place.1));
    Json(json!({"entries": entries, "next": next})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::TestApi;

    async fn all(api: &TestApi, filter: &str) -> Vec<Value> {
        let (code, page) = api.get(&format!("/api/v1/activity?{filter}")).await;
        assert_eq!(code, 200, "{page}");
        page["entries"].as_array().unwrap().clone()
    }

    #[tokio::test]
    async fn people_the_hub_nodes_and_errors_are_told_apart() {
        let api = TestApi::start().await;
        api.waterable("monstera-01").await;
        api.json("PATCH", "/api/v1/nodes/node-01", json!({"name": "Balcony"}))
            .await;
        api.json(
            "PATCH",
            "/api/v1/nodes/node-01/components/pump-0",
            json!({"name": "Small pump"}),
        )
        .await;
        for (id, node, kind, severity) in [
            ("a", "node-01", "node_restart", "info"),
            ("b", "node-01", "stale", "warning"),
            ("c", "node-02", "sensor_invalid", "warning"),
        ] {
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at) VALUES(?,?,?,?,1)")
                .bind(id).bind(node).bind(kind).bind(severity)
                .execute(api.db.pool()).await.unwrap();
        }
        sqlx::query(
            "INSERT INTO quarantined_messages(node_id,topic,payload,error,received_at) VALUES('node-02','x/y','hunter2','bad json',2);
             INSERT INTO commands(command_id,node_id,plant_id,kind,requested_ml,mode,issued_at,expires_at,status,settled_at,reason)
             VALUES('k','node-01','monstera-01','water',30,'automatic',3,4,'rejected',4,'leak_detected')",
        )
        .execute(api.db.pool()).await.unwrap();

        let kinds = |of: &str| {
            let query = format!("kind={of}&limit=200");
            let api = &api;
            async move {
                let mut found: Vec<_> = all(api, &query)
                    .await
                    .iter()
                    .map(|e| e["operation"].as_str().unwrap().to_owned())
                    .collect();
                found.dedup();
                found
            }
        };
        assert_eq!(kinds("error").await, ["message_rejected", "sensor_invalid"]);
        assert_eq!(
            kinds("node").await,
            ["online", "command_result", "node_restart"]
        );
        let hub = kinds("hub").await;
        assert!(
            hub.contains(&"water".into()) && hub.contains(&"stale".into()),
            "{hub:?}"
        );
        let user = all(&api, "kind=user").await;
        let named = user
            .iter()
            .find(|e| e["operation"] == "rename_component")
            .unwrap();
        assert_eq!(
            (
                &named["node_name"],
                &named["component_name"],
                &named["result"]
            ),
            (&json!("Balcony"), &json!("Small pump"), &json!("ok"))
        );

        // Each filter alone and together.
        assert_eq!(all(&api, "node=node-02").await.len(), 2);
        assert_eq!(all(&api, "component=pump-0&operation=names").await.len(), 1);
        assert_eq!(
            all(&api, "result=refused&kind=node").await[0]["code"],
            "leak_detected"
        );
        assert_eq!(all(&api, "q=small%20pump&operation=names").await.len(), 1);
        assert_eq!(all(&api, "from=2&to=3").await.len(), 2);
        assert!(
            !json!(all(&api, "limit=200").await)
                .to_string()
                .contains("hunter2")
        );
    }

    #[tokio::test]
    async fn pages_follow_each_other_without_gaps_or_repeats() {
        let api = TestApi::start().await;
        for i in 0..2_500 {
            // Many at the same moment.
            sqlx::query("INSERT INTO node_events(event_id,node_id,kind,severity,occurred_at) VALUES(?,'node-01',?,'info',?)")
                .bind(format!("e{i:05}")).bind(if i % 50 == 0 { "boot" } else { "online" }).bind(i / 100)
                .execute(api.db.pool()).await.unwrap();
        }
        for (filter, expected) in [("limit=200", 2_500), ("limit=7&q=boot", 50)] {
            let (mut ids, mut next) = (Vec::new(), String::new());
            loop {
                let (_, page) = api.get(&format!("/api/v1/activity?{filter}{next}")).await;
                ids.extend(
                    page["entries"]
                        .as_array()
                        .unwrap()
                        .iter()
                        .map(|e| e["id"].to_string()),
                );
                let Some(place) = page["next"].as_str() else {
                    break;
                };
                next = format!("&before={place}");
            }
            assert_eq!(ids.len(), expected);
            ids.sort();
            ids.dedup();
            assert_eq!(ids.len(), expected);
        }
    }

    #[tokio::test]
    async fn credentials_are_neither_shown_nor_kept() {
        let api = TestApi::start().await;
        let body = json!({"name": "x", "wifi": {"Password": "hunter2", "ssid": "home"}, "api_key": "hunter2", "list": [{"token": "hunter2"}]});
        api.json("PATCH", "/api/v1/hub", body).await;
        let kept: String = sqlx::query_scalar("SELECT body FROM audit_log")
            .fetch_one(api.db.pool())
            .await
            .unwrap();
        assert!(
            !kept.contains("hunter2") && !kept.contains("home") && kept.contains("\"x\""),
            "{kept}"
        );
        // Written by an older version.
        sqlx::query("UPDATE audit_log SET body='{\"password\":\"hunter2\"}'")
            .execute(api.db.pool())
            .await
            .unwrap();
        let entries = json!(all(&api, "").await).to_string();
        assert!(
            !entries.contains("hunter2") && entries.contains("***"),
            "{entries}"
        );
        // What cannot be read cannot be cleaned, so it is not shown.
        sqlx::query("UPDATE audit_log SET body='{\"password\":\"hunt'")
            .execute(api.db.pool())
            .await
            .unwrap();
        assert!(!json!(all(&api, "").await).to_string().contains("hunt"));
    }

    #[test]
    fn every_request_has_a_name() {
        for (method, path, operation) in [
            ("PATCH", "/api/v1/hub", "rename_hub"),
            ("PUT", "/api/v1/nodes/n/power", "power"),
            ("POST", "/api/v1/nodes/n/pump/stop", "stop"),
            ("DELETE", "/api/v1/plants/p", "plant_remove"),
            ("DELETE", "/api/v1/plants/p/bindings/actuator", "unbind"),
            (
                "POST",
                "/api/v1/plants/p/offline-policy/enable",
                "offline_policy",
            ),
            ("POST", "/api/v1/nodes/n/firmware/update", "firmware_update"),
            ("POST", "/api/v1/nodes/n/restart", "restart"),
            ("PUT", "/api/v1/nodes/n/log-level", "log_level"),
            ("POST", "/api/v1/firmware", "firmware_import"),
            ("DELETE", "/api/v1/firmware/devkitm1-r10", "firmware_delete"),
            ("POST", "/api/v1/brand-new", "other"),
        ] {
            assert_eq!(request(method, path, &Value::Null).0, operation, "{path}");
        }
        let (_, about) = request(
            "PUT",
            "/api/v1/plants/p/bindings/sensors",
            &json!({"node_id": "n", "sensor_id": "s"}),
        );
        assert_eq!(about, ["n", "s", "p"].map(|t| Some(t.to_owned())));
    }
}
