//! The hardware catalog: everything Rhizo Edge knows about, connected or not.
//!
//! Three sources that stay apart. `docs/hardware/catalog.json` says what exists
//! and what this project really did with it. Bench Wiring describes the part
//! itself; an optional program brings its texts here and the Hub keeps the last
//! copy. The Nodes and drawings say where a part is used now. None of them is
//! copied into another, and what nobody said is left out, not guessed.
use super::{ApiState, hardware, support::error, support::storage_error, support::timestamp};
use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use rhizo_wiring::{Details, Wiring, is_id, version};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::sync::LazyLock;

/// The most one description may take.
pub(super) const MAX_DETAILS: usize = 512 * 1024;
/// The most descriptions that are kept.
const MAX_ENTRIES: i64 = 300;
/// The lists of the catalog and the key of each entry. Only the first two can
/// be named by a Node.
const LISTS: [(&str, &str); 3] = [
    ("boards", "board"),
    ("components", "model"),
    ("parts", "part"),
];

static CATALOG: LazyLock<Value> = LazyLock::new(|| {
    serde_json::from_str(include_str!("../../../../docs/hardware/catalog.json"))
        .unwrap_or(Value::Null)
});
static BY_KEY: LazyLock<HashMap<&str, HashMap<&str, &Value>>> = LazyLock::new(|| {
    LISTS
        .iter()
        .map(|(list, key)| {
            let entries = CATALOG[*list].as_array().into_iter().flatten();
            let entries = entries.filter_map(|e| Some((e[*key].as_str()?, e)));
            (*key, entries.collect())
        })
        .collect()
});

/// The entry of a `board` or a `model`.
pub(crate) fn entry(key: &str, id: Option<&str>) -> Option<&'static Value> {
    BY_KEY.get(key)?.get(id?).copied()
}

/// An entry of the built-in catalog by its id, with its kind.
pub(crate) fn known(id: &str) -> Option<(&'static str, &'static Value)> {
    shown()
        .find(|(_, name, _)| *name == id)
        .map(|(kind, _, e)| (kind, e))
}

/// One word for how far an entry is: `hardware_verified`, `simulator_tested`,
/// `implemented`, `planned` or `unsupported`. Being listed is not a driver.
pub(super) fn status(entry: &Value) -> &'static str {
    let has = |s: &str| {
        entry["support"]
            .as_array()
            .is_some_and(|l| l.iter().any(|v| v == s))
    };
    if has("hardware_verified") {
        "hardware_verified"
    } else if has("simulator_tested") {
        "simulator_tested"
    } else if has("implemented") {
        "implemented"
    } else if has("planned") {
        "planned"
    } else {
        "unsupported"
    }
}

/// Whether a type of Bench Wiring is a Component that a Node can report.
pub(super) fn reportable(bench_type: &str) -> bool {
    let models = CATALOG["components"].as_array();
    models.is_some_and(|m| m.iter().any(|e| e["bench_type"] == bench_type))
}

/// What the pages show, as (kind, id, entry). The simulator and its test sensor
/// are not hardware and have no category.
pub(super) fn shown() -> impl Iterator<Item = (&'static str, &'static str, &'static Value)> {
    LISTS.iter().flat_map(|(list, key)| {
        let entries = CATALOG[*list].as_array().into_iter().flatten();
        entries
            .filter(|e| e["category"].is_string())
            .filter_map(move |e| Some((*key, e[*key].as_str()?, e)))
    })
}

/// Whether a Component on this bus can be wired to this board.
fn fits(board: &Value, part: &Value) -> bool {
    let buses = board["buses"].as_array();
    part["bus"].is_string() && buses.is_some_and(|b| b.contains(&part["bus"]))
}

/// One place where a part is configured or drawn.
fn uses(
    nodes: &[Value],
    drawings: &HashMap<String, Wiring>,
    key: &str,
    id: &str,
    entry: &Value,
) -> Vec<Value> {
    let mut found = Vec::new();
    for node in nodes {
        let node_id = node["node_id"].as_str().unwrap_or_default();
        let mut add = |component: Value,
                       name: Value,
                       state: &Value,
                       configured: bool,
                       detected: bool,
                       drawn: bool| {
            found.push(json!({
                "node_id": node_id, "node_name": node["name"], "component_id": component,
                "component_name": name, "state": state,
                "configured": configured, "detected": detected, "drawn": drawn,
            }));
        };
        let drawing = drawings.get(node_id);
        let is_drawn = |part: &str| {
            drawing
                .and_then(|d| d.parts.get(part))
                .is_some_and(|p| entry["bench_type"] == p.kind.as_str())
        };
        // Parts of the drawing that a reported one stands for.
        let mut taken = Vec::new();
        if key == "board" && node["board"]["id"] == id {
            let part = drawing.map(|d| d.node.as_str()).filter(|p| is_drawn(p));
            taken.extend(part);
            add(
                Value::Null,
                Value::Null,
                &node["state"],
                true,
                node["state"] != "offline",
                part.is_some(),
            );
        }
        for c in node["components"].as_array().into_iter().flatten() {
            if key != "model" || c["model"] != id {
                continue;
            }
            let part = drawing
                .and_then(|d| d.components.get(c["id"].as_str().unwrap_or_default()))
                .filter(|p| is_drawn(p));
            taken.extend(part.map(String::as_str));
            let detected = c["state"] == "working"
                && matches!(c["evidence"].as_str(), Some("detected" | "responding"));
            add(
                c["id"].clone(),
                c["name"].clone(),
                &c["state"],
                true,
                detected,
                part.is_some(),
            );
        }
        for part in drawing.into_iter().flat_map(|d| d.parts.keys()) {
            if is_drawn(part) && !taken.contains(&part.as_str()) {
                add(Value::Null, Value::Null, &Value::Null, false, false, true);
            }
        }
    }
    found
}

fn count(uses: &[Value], what: &str) -> usize {
    uses.iter().filter(|u| u[what] == true).count()
}

async fn drawings(state: &ApiState) -> Result<HashMap<String, Wiring>, sqlx::Error> {
    let rows: Vec<(String, String)> = sqlx::query_as("SELECT node_id,wiring_json FROM node_wiring")
        .fetch_all(state.db.pool())
        .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, text)| Some((id, serde_json::from_str(&text).ok()?)))
        .collect())
}

/// `GET /hardware/catalog`: every entry with where it is used.
pub async fn list(State(state): State<ApiState>) -> Response {
    let details: Result<Vec<(String, String)>, _> =
        sqlx::query_as("SELECT bench_type,details_json FROM part_details")
            .fetch_all(state.db.pool())
            .await;
    let (Ok(nodes), Ok(drawings), Ok(details)) =
        (hardware::all(&state).await, drawings(&state).await, details)
    else {
        return storage_error();
    };
    let details: HashMap<String, Value> = details
        .into_iter()
        .filter_map(|(kind, text)| Some((kind, serde_json::from_str(&text).ok()?)))
        .collect();
    let items: Vec<Value> = shown()
        .map(|(key, id, entry)| {
            let uses = uses(&nodes, &drawings, key, id, entry);
            let about = entry["bench_type"].as_str().and_then(|t| details.get(t));
            let of = |name: &str| about.map_or(Value::Null, |d| d[name].clone());
            json!({
                "id": id, "kind": key, "entry": entry, "status": status(entry),
                "resources": (key == "board").then(|| rhizo_board_resources::boards::by_id(id).is_some()),
                "description": of("description"), "summary": of("summary"),
                "interfaces": of("interfaces"), "supply": of("supply"),
                "configured": count(&uses, "configured"), "detected": count(&uses, "detected"),
                "drawn": count(&uses, "drawn"),
            })
        })
        .collect();
    Json(json!({"version": CATALOG["version"], "items": items})).into_response()
}

/// `GET /hardware/catalog/{id}`: one entry with all that is known about it.
pub async fn get(State(state): State<ApiState>, Path(id): Path<String>) -> Response {
    let Some((key, id, entry)) = shown().find(|(_, name, _)| *name == id) else {
        return error(
            StatusCode::NOT_FOUND,
            "hardware_not_found",
            "not in the hardware catalog",
        );
    };
    let details: Result<Option<String>, _> =
        sqlx::query_scalar("SELECT details_json FROM part_details WHERE bench_type=?")
            .bind(entry["bench_type"].as_str())
            .fetch_optional(state.db.pool())
            .await;
    let (Ok(nodes), Ok(drawings), Ok(details)) =
        (hardware::all(&state).await, drawings(&state).await, details)
    else {
        return storage_error();
    };
    let details: Value = details
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default();
    // The other side: boards for a part, parts for a board. Worked out from the
    // interfaces of the firmware, so it says "can be wired", not "was tried".
    let partners: Vec<Value> = shown()
        .filter(|(kind, _, other)| {
            if key == "board" {
                *kind != "board" && fits(entry, other)
            } else {
                *kind == "board" && fits(other, entry)
            }
        })
        .map(|(kind, name, other)| {
            let (part, board) = if key == "board" { (other, id) } else { (entry, name) };
            let tried = part["evidence"]["boards"]
                .as_array()
                .is_some_and(|b| b.iter().any(|b| b == board));
            json!({"id": name, "kind": kind, "name": other["name"], "category": other["category"], "verified": tried})
        })
        .collect();
    Json(json!({
        "id": id, "kind": key, "entry": entry, "status": status(entry),
        "remote": rhizo_board_resources::models::spec(id).map(|s| s.remote.settable()),
        "max_per_node": rhizo_board_resources::models::spec(id).and_then(|s| s.max_per_node),
        "resources": (key == "board").then(|| rhizo_board_resources::boards::by_id(id).is_some()),
        "details": details, "partners": partners,
        "uses": uses(&nodes, &drawings, key, id, entry),
        "as_of": timestamp(state.clock.now().timestamp_millis()),
    }))
    .into_response()
}

/// `GET /hardware/parts`: the version of every description, by type.
pub async fn parts(State(state): State<ApiState>) -> Response {
    let rows: Result<Vec<(String, String)>, _> =
        sqlx::query_as("SELECT bench_type,version FROM part_details")
            .fetch_all(state.db.pool())
            .await;
    rows.map_or_else(
        |_| storage_error(),
        |rows| Json(rows.into_iter().collect::<BTreeMap<_, _>>()).into_response(),
    )
}

/// `PUT /hardware/parts/{type}`: replaces a description.
pub async fn put_part(
    State(state): State<ApiState>,
    Path(kind): Path<String>,
    Json(details): Json<Details>,
) -> Response {
    let invalid = |text: &str| {
        error(
            StatusCode::UNPROCESSABLE_ENTITY,
            "invalid_part_details",
            text,
        )
    };
    if !is_id(&kind) {
        return invalid("invalid type");
    }
    if let Err(problem) = details.check() {
        return invalid(problem);
    }
    let Ok(text) = serde_json::to_string(&details) else {
        return invalid("the description cannot be stored");
    };
    let done = sqlx::query(
        "INSERT INTO part_details(bench_type,version,details_json)
         SELECT ?1,?2,?3 WHERE (SELECT count(*) FROM part_details)<?4
             OR EXISTS(SELECT 1 FROM part_details WHERE bench_type=?1)
         ON CONFLICT(bench_type) DO UPDATE SET version=excluded.version,
             details_json=excluded.details_json",
    )
    .bind(&kind)
    .bind(version(&text))
    .bind(text)
    .bind(MAX_ENTRIES)
    .execute(state.db.pool())
    .await;
    match done {
        Ok(done) if done.rows_affected() == 0 => invalid("too many descriptions"),
        Ok(_) => StatusCode::NO_CONTENT.into_response(),
        Err(_) => storage_error(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::testsupport::{TestApi, base};
    use rhizo_mqtt_contract::payload::{Evidence, MeasurementKind};
    use std::collections::HashSet;

    const LIST: &str = "/api/v1/hardware/catalog";
    const CATEGORIES: [&str; 16] = [
        "microcontrollers",
        "soil_sensors",
        "air_sensors",
        "light_sensors",
        "level_sensors",
        "leak_sensors",
        "weight_sensors",
        "weather_sensors",
        "pumps",
        "drivers",
        "displays",
        "power",
        "communication",
        "lighting",
        "cameras",
        "other",
    ];

    fn root() -> std::path::PathBuf {
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn the_catalog_has_unique_ids_and_known_words() {
        let all: Vec<_> = shown().collect();
        let ids: HashSet<_> = all.iter().map(|e| e.1).collect();
        assert_eq!(ids.len(), all.len());
        assert!(ids.iter().all(|id| is_id(id)));
        let mut buses = HashSet::new();
        for (key, id, e) in &all {
            assert!(
                CATEGORIES.contains(&e["category"].as_str().unwrap()),
                "{id}"
            );
            assert!(
                e["manufacturer"].is_string() && e["name"].is_string(),
                "{id}"
            );
            if *key == "board" {
                buses.extend(e["buses"].as_array().unwrap().iter().map(Value::to_string));
            }
            for note in e["notes"].as_array().into_iter().flatten() {
                assert!(
                    ["en", "ru", "de", "es"].iter().all(|l| note[l].is_string()),
                    "{id}"
                );
            }
        }
        for (_, id, e) in &all {
            assert!(
                e["bus"].is_null() || buses.contains(&e["bus"].to_string()),
                "{id}"
            );
            for kind in e["kinds"].as_array().into_iter().flatten() {
                let known: MeasurementKind = serde_json::from_value(kind.clone()).unwrap();
                let acts = ["irrigation_pump", "grow_light"].iter().any(|k| kind == *k);
                assert!(known.spec().is_some() || acts, "{kind}");
            }
        }
        for e in CATALOG["components"].as_array().unwrap() {
            let evidence: Evidence = serde_json::from_value(e["presence"].clone()).unwrap();
            assert_ne!(evidence, Evidence::Unknown, "{e}");
        }
    }

    /// A claim of support needs the code, and one of a check on real hardware
    /// needs the record of it.
    #[test]
    fn support_is_backed_by_code_and_evidence() {
        for (_, id, e) in shown() {
            let support: Vec<&str> = e["support"]
                .as_array()
                .into_iter()
                .flatten()
                .map(|s| s.as_str().unwrap())
                .collect();
            let has = |s: &str| support.contains(&s);
            assert!(
                support.iter().all(|s| {
                    [
                        "planned",
                        "implemented",
                        "simulator_tested",
                        "hardware_verified",
                    ]
                    .contains(s)
                }),
                "{id}"
            );
            assert_eq!(has("implemented"), e["driver"].is_string(), "{id}");
            if let Some(path) = e["driver"].as_str() {
                assert!(root().join(path).exists(), "{path}");
            }
            assert!(!has("simulator_tested") || has("implemented"), "{id}");
            assert_eq!(has("hardware_verified"), e["evidence"].is_object(), "{id}");
            if let Some(path) = e["evidence"]["document"].as_str() {
                let text = std::fs::read_to_string(root().join(path)).unwrap();
                assert!(
                    text.contains(e["evidence"]["date"].as_str().unwrap()),
                    "{id}"
                );
            }
        }
    }

    #[test]
    fn everything_owned_or_ordered_is_in_the_catalog() {
        let known: HashSet<_> = shown()
            .filter_map(|(.., e)| e["bench_type"].as_str())
            .collect();
        let text = std::fs::read_to_string(root().join("docs/hardware/inventory.md")).unwrap();
        let mut seen = 0;
        for row in text.lines().filter(|l| l.starts_with("| ")) {
            // The column with the part type and the inventory id.
            let cell = row.split('|').nth(4).unwrap_or_default().trim();
            if let Some((kind, _)) = cell.strip_prefix('`').and_then(|c| c.split_once('`')) {
                assert!(known.contains(kind), "{kind} is missing");
                seen += 1;
            }
        }
        assert!(seen >= 30, "{seen}");
    }

    #[tokio::test]
    async fn an_entry_shows_what_is_known_and_where_it_is_used() {
        let api = TestApi::start().await;
        let (code, all) = api.get(LIST).await;
        assert_eq!(code, 200, "{all}");
        let items = all["items"].as_array().unwrap();
        assert!(items.len() > 40);
        assert!(
            items
                .iter()
                .all(|i| i["configured"] == 0 && i["summary"].is_null())
        );
        assert!(
            !items
                .iter()
                .any(|i| i["id"] == "simulator" || i["id"] == "fake")
        );
        assert_eq!(api.get(&format!("{LIST}/simulator")).await.0, 404);
        assert_eq!(api.get(&format!("{LIST}/nothing")).await.0, 404);
        // Nothing was said about it yet, and that is what the answer says.
        let (_, one) = api.get(&format!("{LIST}/sen0601")).await;
        assert!(one["details"].is_null());
        assert_eq!(one["uses"], json!([]));
        let boards = one["partners"].as_array().unwrap();
        assert_eq!(boards.len(), 8);
        let tried: Vec<_> = boards.iter().filter(|b| b["verified"] == true).collect();
        assert_eq!((tried.len(), &tried[0]["id"]), (1, &json!("devkitm1")));

        api.with_node().await;
        sqlx::query(
            "UPDATE nodes SET status_json=json_set(status_json,
                 '$.capabilities.sensors[0].model','sen0601','$.capabilities.sensors[0].bus','rs485_modbus',
                 '$.capabilities.sensors[0].evidence','responding')",
        )
        .execute(api.db.pool())
        .await
        .unwrap();
        api.sample(base(), 30.0).await;
        let drawing = json!({
            "diagram": "bench", "revision": "r1", "drawn_at": "", "node": "m", "components": {"soil-0": "S1"},
            "parts": {"m": part("esp"), "S1": part("sen0601"), "S2": part("sen0601"), "C": part("dfr0845")},
            "wires": [],
        });
        let path = "/api/v1/hardware/nodes/node-01/wiring";
        assert_eq!(api.json("PUT", path, drawing).await.0, 200);
        let (_, one) = api.get(&format!("{LIST}/sen0601")).await;
        let uses = one["uses"].as_array().unwrap();
        assert_eq!(uses.len(), 2, "{uses:?}");
        assert_eq!(
            (
                count(uses, "configured"),
                count(uses, "detected"),
                count(uses, "drawn")
            ),
            (1, 1, 2)
        );
        // A converter that no Node can report is known from the drawing only.
        let (_, one) = api.get(&format!("{LIST}/dfr0845")).await;
        assert_eq!(
            (&one["uses"][0]["configured"], &one["uses"][0]["drawn"]),
            (&json!(false), &json!(true))
        );
    }

    fn part(kind: &str) -> Value {
        json!({"type": kind, "name": kind, "label": {}, "size": [1, 1], "column": 1, "pins": {}})
    }

    #[tokio::test]
    async fn a_description_is_kept_and_checked() {
        let api = TestApi::start().await;
        let details = |url: &str| {
            json!({
                "name": "DFRobot SEN0601", "manufacturer": "DFRobot", "model": null, "chip": null, "size_mm": null,
                "description": {"en": "Soil sensor"}, "summary": {"en": "x".repeat(100_000)}, "uses": {}, "care": {}, "warnings": [],
                "limitations": null, "unverified": [], "interfaces": ["RS485"], "supply": null, "limits": [],
                "requirements": [], "pin_count": 4, "pins": [], "protocols": [],
                "documents": [{"title": "Page", "url": url, "kind": "page"}], "examples": [], "diagrams": [],
            })
        };
        let path = "/api/v1/hardware/parts/sen0601";
        let bad = api.json("PUT", path, details("javascript:alert(1)")).await;
        assert_eq!(bad.0, 422);
        let good = api
            .json("PUT", path, details("https://maker.example/"))
            .await;
        assert_eq!(good.0, 204, "{}", good.1);
        let (_, versions) = api.get("/api/v1/hardware/parts").await;
        assert!(versions["sen0601"].is_string());
        let (_, one) = api.get(&format!("{LIST}/sen0601")).await;
        assert_eq!(one["details"]["interfaces"], json!(["RS485"]));
        // A program repeats this by itself, so it is no change by a person.
        assert_eq!(api.get("/api/v1/audit").await.1["entries"], json!([]));
    }
}
