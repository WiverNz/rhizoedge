//! Hardware setup through the Hub (M13-057): board tables, statuses,
//! history, the wiring guide, calibration and replacement.
#![allow(clippy::unwrap_used)]
use super::testsupport::{TestApi, base};
use axum::http::StatusCode;
use serde_json::{Value, json};

const PLAN: &str = "/api/v1/nodes/node-01/components/plan";

/// The fixture Node as a DevKitM-1 with named parts that takes peripherals
/// through the Hub.
async fn devkit(api: &TestApi) {
    api.with_node().await;
    sqlx::query(
        "UPDATE nodes SET status_json=json_set(status_json,
            '$.hardware', json('{\"manifest_version\":1,\"board\":\"devkitm1\",\"chip\":\"esp32c3\"}'),
            '$.commands', json('[\"water\",\"calibrate\",\"config.peripherals\"]'),
            '$.capabilities.sensors[0].model', 'sen0601',
            '$.capabilities.sensors[0].bus', 'rs485_modbus',
            '$.capabilities.actuators[0].model', 'dfr0523',
            '$.capabilities.actuators[0].bus', 'servo_pwm',
            '$.water_usage', json('{\"delivered_24h_ml\":0,\"remaining_ml\":500,\"pump_rate_ml_per_min\":[100,400]}'))
         WHERE node_id='node-01'",
    )
    .execute(api.db.pool())
    .await
    .unwrap();
}

fn codes(plan: &Value) -> Vec<String> {
    plan["issues"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            format!(
                "{}:{}",
                i["severity"].as_str().unwrap(),
                i["code"].as_str().unwrap()
            )
        })
        .collect()
}

async fn put(api: &TestApi, components: Value) -> Value {
    let (status, plan) = api
        .json("PUT", PLAN, json!({"components": components}))
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    plan
}

#[tokio::test]
async fn the_board_table_refuses_what_the_node_would_refuse() {
    let api = TestApi::start().await;
    devkit(&api).await;
    // Two lamps leave no pins for the SPI camera on the DevKitM-1.
    let plan = put(
        &api,
        json!([
            {"id": "lamp-1", "model": "dfr0457", "channel": 1},
            {"id": "lamp-2", "model": "dfr0457", "channel": 2},
            {"id": "cam", "model": "arducam-mega"},
        ]),
    )
    .await;
    assert!(
        codes(&plan).contains(&"error:resource_conflict".into()),
        "{:?}",
        codes(&plan)
    );
    let (status, _) = api.json("POST", &format!("{PLAN}/apply"), json!({})).await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(api.transport.published().is_empty(), "nothing is sent");

    // No full-tank contact on this board; the pins of the bus are shown.
    let plan = put(
        &api,
        json!([
            {"id": "high", "model": "sen0368", "role": "tank_high"},
            {"id": "air", "model": "sht45"},
        ]),
    )
    .await;
    assert!(codes(&plan).contains(&"error:board_missing_group".into()));
    let air = plan["placements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["component_id"] == "air")
        .unwrap();
    assert_eq!(air["group"], "i2c");
    assert_eq!(air["address"], 0x44);
    assert_eq!(air["pins"][0]["pin"], 3);
    assert_eq!(air["pins"][0]["role"], "sda");
    // SCL on GPIO2, a strapping pin: said, not refused.
    assert!(codes(&plan).contains(&"info:pin_note".into()));
    assert_eq!(plan["board_resources"]["pins_verified"], true);
}

#[tokio::test]
async fn a_suggestion_fills_addresses_and_channels_and_stores_nothing() {
    let api = TestApi::start().await;
    devkit(&api).await;
    let (status, s) = api
        .json(
            "POST",
            &format!("{PLAN}/suggest"),
            json!({"components": [], "add": ["ina260", "ina260", "sen0641", "dfr0457"]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{s}");
    let c = s["components"].as_array().unwrap();
    assert_eq!(
        (c[0]["address"].clone(), c[1]["address"].clone()),
        (json!(0x40), json!(0x41))
    );
    assert_eq!(c[2]["address"], 10);
    assert_eq!(c[3]["channel"], 1);
    assert_ne!(c[0]["id"], c[1]["id"]);
    let (_, history) = api.get(&format!("{PLAN}/history")).await;
    assert!(history["history"].as_array().unwrap().is_empty());
}

#[tokio::test]
async fn a_refusal_of_the_node_shows_as_rejected_with_its_reason() {
    let api = TestApi::start().await;
    devkit(&api).await;
    let (_, plan) = api.get(PLAN).await;
    assert_eq!(plan["status"], "applied");
    let mut list = plan["desired"]["components"].as_array().unwrap().clone();
    list.push(json!({"id": "air-0", "model": "sht45"}));
    let plan = put(&api, Value::Array(list)).await;
    assert_eq!(plan["status"], "pending");
    let (status, plan) = api.json("POST", &format!("{PLAN}/apply"), json!({})).await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["status"], "applying");
    let version = plan["sent"]["config_version"].as_i64().unwrap();
    sqlx::query("UPDATE nodes SET status_json=json_set(status_json,'$.config_rejected',json(?)) WHERE node_id='node-01'")
        .bind(json!({"config_version": version, "reason": "resources"}).to_string())
        .execute(api.db.pool())
        .await
        .unwrap();
    let (_, plan) = api.get(PLAN).await;
    assert_eq!(plan["status"], "rejected");
    assert_eq!(plan["rejection"]["reason"], "resources");
    let (_, history) = api.get(&format!("{PLAN}/history")).await;
    let events: Vec<&str> = history["history"]
        .as_array()
        .unwrap()
        .iter()
        .map(|h| h["event"].as_str().unwrap())
        .collect();
    assert_eq!(events[..3], ["rejected", "sent", "saved"]);
}

#[tokio::test]
async fn nothing_is_sent_while_a_dose_is_open_and_a_plan_comes_back_from_history() {
    let api = TestApi::start().await;
    devkit(&api).await;
    let first = put(&api, json!([{"id": "air-0", "model": "sht45"}])).await;
    assert_eq!(first["revision"], 1);
    sqlx::query("INSERT INTO commands(command_id,node_id,kind,mode,issued_at,expires_at,status) VALUES('c1','node-01','water','manual',?,?,'published')")
        .bind(base().timestamp_millis())
        .bind(base().timestamp_millis() + 120_000)
        .execute(api.db.pool())
        .await
        .unwrap();
    let (status, body) = api.json("POST", &format!("{PLAN}/apply"), json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "watering_in_progress", "{body}");
    assert!(api.transport.published().is_empty());

    put(&api, json!([{"id": "lux-0", "model": "veml7700"}])).await;
    let (_, history) = api.get(&format!("{PLAN}/history")).await;
    let old = history["history"]
        .as_array()
        .unwrap()
        .iter()
        .find(|h| h["revision"] == 1)
        .unwrap()["id"]
        .clone();
    let (status, plan) = api
        .json(
            "POST",
            &format!("{PLAN}/restore"),
            json!({"history_id": old}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{plan}");
    assert_eq!(plan["desired"]["components"][0]["id"], "air-0");
    assert!(
        api.transport.published().is_empty(),
        "a restore sends nothing"
    );
}

#[tokio::test]
async fn an_expected_node_gets_a_plan_and_a_wiring_guide_before_it_connects() {
    let api = TestApi::start().await;
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/nodes/expected",
            json!({"node_id": "node-new", "board": "devkitm1", "name": "Shelf", "role": "monitoring"}),
        )
        .await;
    assert_eq!(status, StatusCode::CREATED);
    let (status, _) = api
        .json(
            "POST",
            "/api/v1/nodes/expected",
            json!({"node_id": "Bad Id", "board": "devkitm1"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    let plan = "/api/v1/nodes/node-new/components/plan";
    let (status, _) = api
        .json(
            "PUT",
            plan,
            json!({"components": [{"id": "soil-1", "model": "sen0601", "address": 1}, {"id": "air-1", "model": "sht45"}]}),
        )
        .await;
    assert_eq!(status, StatusCode::OK);
    let (status, body) = api.json("POST", &format!("{plan}/apply"), json!({})).await;
    assert_eq!(status, StatusCode::CONFLICT);
    assert_eq!(body["error"]["code"], "node_not_connected");
    let (_, guide) = api.get(&format!("{plan}/wiring")).await;
    assert_eq!(guide["verified"], false);
    let step = |id: &str| {
        guide["steps"]
            .as_array()
            .unwrap()
            .iter()
            .find(|s| s["component_id"] == id)
            .unwrap()
            .clone()
    };
    let soil = &step("soil-1");
    // The converter's board side, as DFRobot's V1.0 schematic and the bench
    // show it: T takes the board's TX on GPIO18, R feeds its RX. Not crossed.
    let converter = step("soil-1-dfr0845");
    let rx = converter["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["part_pin"] == "T")
        .unwrap()
        .clone();
    assert_eq!(rx["to"]["pin"], 18);
    assert_eq!(rx["to"]["role"], "tx");
    assert_eq!(soil["group"], "rs485");
    assert_eq!(soil["board_pins"][0]["pin"], 18);
    assert_eq!(soil["walkthrough"], "m10-dfr0845-sen0601");
    assert_eq!(guide["extra_parts"][0]["part"], "dfr0845");
    let air = &step("air-1");
    let sda = air["connections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["part_pin"] == "SDA")
        .unwrap();
    assert_eq!(sda["to"]["pin"], 3);
    let (_, list) = api.get("/api/v1/nodes/expected").await;
    assert_eq!(list["nodes"][0]["connected"], false);
    let (_, boards) = api.get("/api/v1/hardware/boards").await;
    assert!(boards["boards"].as_array().unwrap().len() >= 8);
}

/// Three measured cup runs give a rate; a new pump does not inherit it and
/// is switched off.
#[tokio::test]
async fn a_pump_calibration_belongs_to_one_physical_pump() {
    let api = TestApi::start().await;
    devkit(&api).await;
    let at = base().timestamp_millis();
    for (n, ms) in [(1, 5000), (2, 5000), (3, 5100)] {
        let id = format!("cal-{n}");
        sqlx::query("INSERT INTO commands(command_id,node_id,kind,mode,issued_at,expires_at,status) VALUES(?,'node-01','calibrate','manual',?,?,'completed')")
            .bind(&id)
            .bind(at)
            .bind(at + 60_000)
            .execute(api.db.pool())
            .await
            .unwrap();
        sqlx::query("INSERT INTO command_results(message_id,command_id,node_id,result_json,received_at) VALUES(?,?,'node-01',?,?)")
            .bind(format!("m-{n}"))
            .bind(&id)
            .bind(json!({"command_id": id, "status": "completed", "requested_ml": 40.0, "duration_ms": ms}).to_string())
            .bind(at)
            .execute(api.db.pool())
            .await
            .unwrap();
    }
    let base_path = "/api/v1/nodes/node-01/components/pump-0/calibration";
    let (_, c) = api.get(base_path).await;
    assert_eq!(c["kind"], "pump_rate", "{c}");
    assert_eq!(c["source"], "real");
    let (status, _) = api
        .json("POST", &format!("{base_path}/accept"), json!({}))
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "nothing measured yet");
    for (n, ml) in [(1, 20.0), (2, 20.5), (3, 20.2)] {
        let (status, c) = api
            .json(
                "POST",
                &format!("{base_path}/runs"),
                json!({"command_id": format!("cal-{n}"), "measured_ml": ml}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{c}");
    }
    let (status, _) = api
        .json(
            "POST",
            &format!("{base_path}/runs"),
            json!({"command_id": "cal-1", "measured_ml": 20.0}),
        )
        .await;
    assert_eq!(status, StatusCode::CONFLICT, "one run counts once");
    let (status, c) = api
        .json("POST", &format!("{base_path}/accept"), json!({}))
        .await;
    assert_eq!(status, StatusCode::OK, "{c}");
    let rate = c["current"]["result"]["estimate"]["ml_per_second"]
        .as_f64()
        .unwrap();
    assert!((rate - 4.0).abs() < 0.1, "{rate}");
    assert!(
        api.transport.published().is_empty(),
        "accepting sends nothing"
    );

    let (status, c) = api
        .json(
            "POST",
            "/api/v1/nodes/node-01/components/pump-0/replaced",
            json!({"note": "new pump"}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{c}");
    assert_eq!(c["unit"], 2);
    assert!(c["current"].is_null(), "the new pump has no calibration");
    assert_eq!(c["history"][0]["applies"], false);
    let sent = api.transport.published();
    let config: Value = serde_json::from_slice(&sent[0].payload).unwrap();
    assert_eq!(
        config["data"]["pump"]["enabled"], false,
        "the new pump is off"
    );
    let (_, d) = api
        .get("/api/v1/nodes/node-01/components/diagnostics")
        .await;
    assert_eq!(d["components"].as_array().unwrap().len(), 4);
}

/// The catalog, the shared model table and the Hub agree on what travels
/// without USB and on the I2C addresses, so no list drifts.
#[test]
fn the_catalog_and_the_shared_model_table_agree() {
    use rhizo_board_resources::models::{MODELS, Need};
    for spec in MODELS {
        let Some((_, entry)) = super::catalog::known(spec.key) else {
            assert_eq!(spec.key, "fake", "{} is not in the catalog", spec.key);
            continue;
        };
        let setup = &entry["setup"];
        if setup.is_null() {
            continue;
        }
        assert_eq!(
            setup["how"] == "node_config",
            spec.remote.settable(),
            "{}",
            spec.key
        );
        if let Need::I2c { allowed, default } = spec.need {
            let p = setup["parameters"]
                .as_array()
                .unwrap()
                .iter()
                .find(|p| p["key"] == "address")
                .unwrap();
            assert_eq!(p["default"], default, "{}", spec.key);
            assert_eq!(p["allowed"], json!(allowed), "{}", spec.key);
        }
    }
}
