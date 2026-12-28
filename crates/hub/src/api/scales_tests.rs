//! Scales through the Hub API (M16): calibration bound to the physical unit,
//! tare apart from it, reservoir and pump views, the dose check and its alert.
#![allow(clippy::unwrap_used)]
use super::testsupport::{TestApi, base};
use serde_json::{Value, json};

/// The simulated scale's true constants, which the Hub must discover.
const ZERO: f64 = -12_480.0;
const PER_GRAM: f64 = 418.6;
const BASE: &str = "/api/v1/nodes/node-01/scales/scale-0";

async fn node_with_scale(a: &TestApi) {
    a.with_node().await;
    // The status a NAU7802 Node publishes, through the real ingest path.
    let mut status: Value = serde_json::from_slice(include_bytes!(
        "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
    ))
    .unwrap();
    status["message_id"] = json!(uuid::Uuid::now_v7().to_string());
    status["sequence"] = json!(13);
    status["data"]["commands"] = json!(["water", "calibrate"]);
    status["data"]["capabilities"]["sensors"].as_array_mut().unwrap().push(json!({"sensor_id":"scale-0","point":"scale","kinds":["scale_raw","scale_spread"],"present":true,"healthy":true,"errors":0,"model":"nau7802","bus":"i2c","evidence":"responding"}));
    let envelope =
        rhizo_mqtt_contract::Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
            status.to_string().as_bytes(),
        )
        .unwrap();
    rhizo_storage::repo::ingest::persist_status(&a.db, &envelope, base().timestamp_millis())
        .await
        .unwrap();
    a.node_connected().await;
}

/// One burst as the Node reports it, at the clock's now.
async fn burst(a: &TestApi, grams: f64, spread: f64) {
    let at = a.clock.now().timestamp_millis();
    let batch = uuid::Uuid::now_v7().to_string();
    let raw = if grams.is_nan() {
        8_388_607.0
    } else {
        ZERO + PER_GRAM * grams
    };
    for (kind, value) in [("scale_raw", raw), ("scale_spread", spread)] {
        sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01','scale-0','scale',?,?,'count',?,?,?,'live')")
            .bind(kind).bind(value).bind(if grams.is_nan() { "suspect" } else { "ok" }).bind(at).bind(&batch).execute(a.db.pool()).await.unwrap();
    }
}

async fn still(a: &TestApi, grams: f64, n: usize) {
    for i in 0..n {
        burst(a, grams + (i % 2) as f64 * 0.1, 200.0).await;
        a.clock.advance(chrono::Duration::seconds(10));
    }
}

#[tokio::test]
async fn calibrate_tare_replace_and_reservoir() {
    let a = TestApi::start().await;
    node_with_scale(&a).await;
    let (_, v) = a.get(BASE).await;
    let (_, n) = a.get("/api/v1/hardware/nodes/node-01").await;
    assert_eq!(
        (v["quality"].as_str(), v["calibrated"].as_bool()),
        (Some("no_data"), Some(false)),
        "{v} {}",
        n["components"]
    );
    // Raw readings only until calibrated; no gram is invented.
    still(&a, 0.0, 4).await;
    let (_, v) = a.get(BASE).await;
    assert_eq!(v["quality"], "uncalibrated");
    assert!(v["mass"].is_null());
    // Zero, then a 1 kg reference: the factor is found, not assumed.
    assert_eq!(
        a.json(
            "POST",
            &format!("{BASE}/reference"),
            json!({"grams": 1000.0})
        )
        .await
        .0,
        409,
        "zero first"
    );
    assert_eq!(
        a.json("POST", &format!("{BASE}/zero"), json!({})).await.0,
        200
    );
    still(&a, 1_000.0, 5).await;
    let (code, v) = a
        .json(
            "POST",
            &format!("{BASE}/reference"),
            json!({"grams": 1000.0}),
        )
        .await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["preview"]["ok"], true, "{v}");
    let factor = v["preview"]["calibration"]["counts_per_gram"]
        .as_f64()
        .unwrap();
    assert!((factor - PER_GRAM).abs() / PER_GRAM < 0.001, "{factor}");
    let (code, v) = a
        .json(
            "POST",
            &format!("{BASE}/accept"),
            accept_body(&a, BASE).await,
        )
        .await;
    assert_eq!(
        (code.as_u16(), v["calibrated"].as_bool()),
        (200, Some(true)),
        "{v}"
    );
    assert!((v["mass"]["gross_g"].as_f64().unwrap() - 1_000.0).abs() < 1.0);
    // Verification with the same reference.
    let (_, check) = a
        .json("POST", &format!("{BASE}/verify"), json!({"grams": 1000.0}))
        .await;
    assert_eq!(check["passed"], true, "{check}");
    // Tare is its own offset: the factor stays.
    still(&a, 640.0, 4).await;
    let (_, v) = a.json("POST", &format!("{BASE}/tare"), json!({})).await;
    assert!(v["mass"]["net_g"].as_f64().unwrap().abs() < 1.0, "{v}");
    assert!((v["calibration"]["counts_per_gram"].as_f64().unwrap() - factor).abs() < 1e-9);
    // An unstable reading is reported as such, with its grams.
    burst(&a, 700.0, 50_000.0).await;
    assert_eq!(a.get(BASE).await.1["quality"], "unstable");
    // At the rail: an overload, never a mass.
    burst(&a, f64::NAN, 0.0).await;
    assert_eq!(a.get(BASE).await.1["quality"], "overload");
    a.clock.advance(chrono::Duration::seconds(10));

    // Reservoir: container 640 g tared off, 4.5 kg capacity, low below 500 g.
    let settings = json!({"role":"reservoir","container_g":0.0,"capacity_g":4500.0,"density":1.0,"low_water_g":500.0,"stability_g":2.0});
    let (code, _) = a.json("PUT", BASE, settings).await;
    assert_eq!(code, 200);
    for g in [4_000.0, 3_960.0, 3_920.0] {
        still(&a, 640.0 + g, 3).await;
        a.clock.advance(chrono::Duration::minutes(30));
    }
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    still(&a, 640.0 + 300.0, 3).await;
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    let (_, r) = a.get(&format!("{BASE}/reservoir?hours=6")).await;
    assert_eq!(r["reservoir"]["low"], true, "{r}");
    assert!((r["reservoir"]["water_g"].as_f64().unwrap() - 300.0).abs() < 1.0);
    let (code, listed) = a.get("/api/v1/scales").await;
    assert_eq!(code, 200);
    assert_eq!(listed[0]["role"], "reservoir", "{listed}");
    assert!(
        (listed[0]["mass"]["gross_g"].as_f64().unwrap() - 940.0).abs() < 1.0,
        "{listed}"
    );
    assert_eq!(a.get("/api/v1/scales?plant_id=other").await.1, json!([]));
    let alerts = a.get("/api/v1/journal?kind=reservoir.low.detected").await.1;
    assert_eq!(alerts["items"].as_array().unwrap().len(), 1, "{alerts}");
    // A refill is recorded as an event, once.
    still(&a, 640.0 + 4_200.0, 3).await;
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    assert_eq!(
        a.get("/api/v1/journal?kind=reservoir.refilled").await.1["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    // A replaced load cell has no calibration and its tare does not apply.
    let (code, _) = a
        .json(
            "POST",
            "/api/v1/nodes/node-01/components/scale-0/replaced",
            json!({}),
        )
        .await;
    assert!(code.is_success(), "{code}");
    let (_, v) = a.get(BASE).await;
    assert_eq!(
        (v["calibrated"].as_bool(), v["tare_g"].clone()),
        (Some(false), Value::Null),
        "{v}"
    );
    assert_eq!(v["unit"], 2);
}

#[tokio::test]
async fn weighed_pump_runs_and_dose_checks_send_nothing() {
    let a = TestApi::start().await;
    node_with_scale(&a).await;
    a.plant("fern").await;
    // A calibrated catch scale under the receiving container.
    still(&a, 0.0, 4).await;
    a.json("POST", &format!("{BASE}/zero"), json!({})).await;
    still(&a, 500.0, 4).await;
    a.json(
        "POST",
        &format!("{BASE}/reference"),
        json!({"grams": 500.0}),
    )
    .await;
    assert_eq!(
        a.json(
            "POST",
            &format!("{BASE}/accept"),
            accept_body(&a, BASE).await
        )
        .await
        .0,
        200
    );
    a.json(
        "PUT",
        BASE,
        json!({"role":"calibration","container_g":300.0,"density":1.0,"stability_g":2.0}),
    )
    .await;
    still(&a, 300.0, 6).await;
    let commands_before = a.transport.commands().len();
    // One completed calibration run the Node says pumped 40 ml in 4.9 s.
    let issued = a.clock.now().timestamp_millis();
    sqlx::query("INSERT INTO commands(command_id,node_id,kind,requested_ml,mode,issued_at,expires_at,status,settled_at) VALUES('cal-1','node-01','calibrate',NULL,'manual',?,?,'completed',?)")
        .bind(issued).bind(issued + 60_000).bind(issued + 5_000).execute(a.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO command_results(message_id,command_id,node_id,result_json,received_at) VALUES('m1','cal-1','node-01',?,?)")
        .bind(json!({"status":"completed","duration_ms":4900,"delivered_ml":40.0}).to_string()).bind(issued + 5_000).execute(a.db.pool()).await.unwrap();
    a.clock.advance(chrono::Duration::seconds(10));
    still(&a, 339.6, 6).await;
    // The run weighed by the scale, at 1 g/ml: about 39.6 ml.
    let pump = crate::api::setup::tests_weighed(&a, "cal-1").await;
    assert!(
        matches!(pump, Ok(ml) if (ml - 39.6).abs() < 0.5),
        "{pump:?}"
    );
    // The dose check confirms delivery to the container and opens nothing.
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    let outcome: String =
        sqlx::query_scalar("SELECT outcome FROM dose_checks WHERE command_id='cal-1'")
            .fetch_one(a.db.pool())
            .await
            .unwrap();
    assert_eq!(outcome, "confirmed");

    // A second run the scale did not see arrive: not detected, an alert.
    let issued = a.clock.now().timestamp_millis();
    sqlx::query("INSERT INTO commands(command_id,node_id,kind,requested_ml,mode,issued_at,expires_at,status,settled_at) VALUES('cal-2','node-01','calibrate',NULL,'manual',?,?,'completed',?)")
        .bind(issued).bind(issued + 60_000).bind(issued + 5_000).execute(a.db.pool()).await.unwrap();
    sqlx::query("INSERT INTO command_results(message_id,command_id,node_id,result_json,received_at) VALUES('m2','cal-2','node-01',?,?)")
        .bind(json!({"status":"completed","duration_ms":4900,"delivered_ml":40.0}).to_string()).bind(issued + 5_000).execute(a.db.pool()).await.unwrap();
    a.clock.advance(chrono::Duration::seconds(10));
    still(&a, 339.6, 6).await;
    crate::notify::pass(a.db.pool(), a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    let outcome: String =
        sqlx::query_scalar("SELECT outcome FROM dose_checks WHERE command_id='cal-2'")
            .fetch_one(a.db.pool())
            .await
            .unwrap();
    assert_eq!(outcome, "not_detected");
    let alerts = a
        .get("/api/v1/journal?kind=watering.not_delivered.detected")
        .await
        .1;
    assert_eq!(alerts["items"].as_array().unwrap().len(), 1, "{alerts}");
    // Diagnostic only: the check sent no command, no retry, no extra dose.
    assert_eq!(a.transport.commands().len(), commands_before);
}

/// A DFRobot KIT0176 at 0x66 beside the NAU7802: the shared logic, its load
/// cell, its buttons and a changed load cell on the NAU7802.
#[tokio::test]
async fn kit0176_buttons_load_cells_and_rated_load() {
    const KIT: &str = "/api/v1/nodes/node-01/scales/scale-66";
    let a = TestApi::start().await;
    a.with_node().await;
    let mut status: Value = serde_json::from_slice(include_bytes!(
        "../../../../test/fixtures/protocol/valid/status-with-capabilities.json"
    ))
    .unwrap();
    status["message_id"] = json!(uuid::Uuid::now_v7().to_string());
    status["sequence"] = json!(13);
    let sensors = status["data"]["capabilities"]["sensors"]
        .as_array_mut()
        .unwrap();
    sensors.push(json!({"sensor_id":"scale-0","point":"scale","kinds":["scale_raw","scale_spread"],"present":true,"healthy":true,"errors":0,"model":"nau7802","bus":"i2c","evidence":"detected"}));
    sensors.push(json!({"sensor_id":"scale-66","point":"scale-66","kinds":["scale_raw","scale_spread","scale_event"],"present":true,"healthy":true,"errors":0,"model":"kit0176","bus":"i2c","evidence":"responding"}));
    let envelope =
        rhizo_mqtt_contract::Envelope::<rhizo_mqtt_contract::payload::NodeStatus>::from_json(
            status.to_string().as_bytes(),
        )
        .unwrap();
    rhizo_storage::repo::ingest::persist_status(&a.db, &envelope, base().timestamp_millis())
        .await
        .unwrap();
    a.node_connected().await;
    let pool = a.db.pool();
    // The kit's own constants, unknown to the Hub.
    let ar = &a;
    let kit = |grams: f64, event: f64| async move {
        let a = ar;
        let at = a.clock.now().timestamp_millis();
        let batch = uuid::Uuid::now_v7().to_string();
        for (kind, value) in [
            ("scale_raw", -84_300.0 + 2_236.0 * grams),
            ("scale_spread", 300.0),
            ("scale_event", event),
        ] {
            sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01','scale-66','scale-66',?,?,'count','ok',?,?,'live')")
                .bind(kind).bind(value).bind(at).bind(&batch).execute(a.db.pool()).await.unwrap();
        }
        a.clock.advance(chrono::Duration::seconds(10));
    };
    let (code, v) = a.get(KIT).await;
    assert_eq!(code, 200, "{v}");
    assert_eq!(v["module"]["low_power"], false, "the kit cannot sleep");
    let cells: Vec<&str> = v["load_cells"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["key"].as_str().unwrap())
        .collect();
    assert_eq!(cells, ["kit0176-cell"]);
    // A loose cell does not go on the kit, the kit's cell does.
    let wrong =
        json!({"role":"generic","density":1.0,"stability_g":2.0,"load_cell":"adafruit-4541"});
    assert_eq!(a.json("PUT", KIT, wrong).await.0, 400);
    let right = json!({"role":"generic","density":1.0,"stability_g":2.0,"load_cell":"kit0176-cell","platform_g":150.0});
    assert_eq!(a.json("PUT", KIT, right).await.0, 200);
    // The Hub's own calibration, as for the NAU7802; the reference plus the
    // 150 g platform must stay within the 1 kg rating.
    for _ in 0..4 {
        kit(0.0, 0.0).await;
    }
    assert_eq!(
        a.json("POST", &format!("{KIT}/zero"), json!({})).await.0,
        200
    );
    for _ in 0..4 {
        kit(500.0, 0.0).await;
    }
    let (code, body) = a
        .json("POST", &format!("{KIT}/reference"), json!({"grams": 900.0}))
        .await;
    assert_eq!(
        (code.as_u16(), body["error"]["code"].as_str()),
        (400, Some("reference_above_rated")),
        "{body}"
    );
    assert_eq!(
        a.json("POST", &format!("{KIT}/reference"), json!({"grams": 500.0}))
            .await
            .0,
        200
    );
    assert_eq!(
        a.json("POST", &format!("{KIT}/accept"), accept_body(&a, KIT).await)
            .await
            .0,
        200
    );
    let (_, v) = a.get(KIT).await;
    assert_eq!(v["calibrated"], true, "{v}");
    // An unresolved episode, detected or already active (warnings wait 60 s).
    let open = |kind: &'static str| async move {
        sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE kind=? AND component_id='scale-66' AND resolved IS NULL)")
            .bind(kind).fetch_one(ar.db.pool()).await.unwrap()
    };
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    assert!(!open("scale.check_calibration").await);
    // CAL pressed on the module: recorded once, never applied; a check is due.
    kit(500.0, 2.0).await;
    kit(500.0, 0.0).await;
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    assert!(open("scale.check_calibration").await);
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM observer_events WHERE kind='scale.module_calibrated'",
    )
    .fetch_one(pool)
    .await
    .unwrap();
    assert_eq!(n, 1, "one press, one event");
    // A flag the kit keeps set after reading is still one press, and the
    // check closes once a known mass passes (not reopened by every poll).
    kit(500.0, 1.0).await;
    kit(500.0, 1.0).await;
    kit(500.0, 1.0).await;
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    let tares: i64 =
        sqlx::query_scalar("SELECT count(*) FROM observer_events WHERE kind='scale.module_tare'")
            .fetch_one(pool)
            .await
            .unwrap();
    assert_eq!(tares, 1, "a held flag is one press");
    let (_, v) = a.get(KIT).await;
    assert!(
        (v["mass"]["gross_g"].as_f64().unwrap() - 500.0).abs() < 1.0,
        "the Hub's calibration stays: {v}"
    );
    // A known mass passes: the check closes.
    for _ in 0..4 {
        kit(500.0, 0.0).await;
    }
    let (_, verified) = a
        .json("POST", &format!("{KIT}/verify"), json!({"grams": 500.0}))
        .await;
    assert_eq!(verified["passed"], true, "{verified}");
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    assert!(!open("scale.check_calibration").await);
    // 950 g plus the 150 g platform is above the 1 kg rating: overload.
    for _ in 0..3 {
        kit(950.0, 0.0).await;
    }
    crate::notify::pass(pool, a.clock.now().timestamp_millis(), true)
        .await
        .unwrap();
    assert!(open("scale.overload").await);

    // On the NAU7802: a load cell, then another one. The second is a new
    // physical unit and has no calibration until it gets its own.
    const NAU: &str = "/api/v1/nodes/node-01/scales/scale-0";
    let cell = |c: &str| json!({"role":"generic","density":1.0,"stability_g":2.0,"load_cell":c});
    assert_eq!(
        a.json("PUT", NAU, cell("kit0176-cell")).await.0,
        400,
        "the kit's cell is not loose"
    );
    assert_eq!(a.json("PUT", NAU, cell("adafruit-4540")).await.0, 200);
    let (_, v) = a.get(NAU).await;
    let unit = v["unit"].as_i64().unwrap();
    assert_eq!(v["rated_g"], 1000.0);
    assert_eq!(a.json("PUT", NAU, cell("adafruit-4540")).await.0, 200);
    assert_eq!(
        a.get(NAU).await.1["unit"].as_i64(),
        Some(unit),
        "same cell, same unit"
    );
    assert_eq!(a.json("PUT", NAU, cell("sparkfun-tal220b")).await.0, 200);
    let (_, v) = a.get(NAU).await;
    assert_eq!(
        (v["unit"].as_i64(), v["rated_g"].as_f64()),
        (Some(unit + 1), Some(5000.0))
    );
    assert_eq!(v["calibrated"], false);
}

/// What `POST /accept` names: the draft and revision the view shows now.
async fn accept_body(a: &TestApi, base: &str) -> Value {
    let (_, v) = a.get(base).await;
    json!({"calibration_id": v["draft_id"], "revision": v["draft_revision"]})
}

/// Zero and a 1 kg reference, ready to accept, with a tare in place.
async fn ready_to_accept(a: &TestApi) {
    node_with_scale(a).await;
    still(a, 0.0, 4).await;
    assert_eq!(
        a.json("POST", &format!("{BASE}/zero"), json!({})).await.0,
        200
    );
    still(a, 1_000.0, 5).await;
    assert_eq!(
        a.json(
            "POST",
            &format!("{BASE}/reference"),
            json!({"grams": 1000.0})
        )
        .await
        .0,
        200
    );
    sqlx::query("INSERT INTO scale_settings(node_id,component_id,tare_g,tare_unit,tared_at,updated_at) VALUES('node-01','scale-0',640.0,1,1,1) ON CONFLICT(node_id,component_id) DO UPDATE SET tare_g=640.0,tare_unit=1,tared_at=1")
        .execute(a.db.pool())
        .await
        .unwrap();
}

/// Accepted factors, the tare and the recorded facts of `scale-0`.
async fn calibration_state(a: &TestApi) -> (i64, Option<f64>, i64) {
    let pool = a.db.pool();
    let accepted: i64 = sqlx::query_scalar("SELECT count(*) FROM component_calibrations WHERE component_id='scale-0' AND state='accepted'")
        .fetch_one(pool).await.unwrap();
    let tare: Option<f64> =
        sqlx::query_scalar("SELECT tare_g FROM scale_settings WHERE component_id='scale-0'")
            .fetch_optional(pool)
            .await
            .unwrap()
            .flatten();
    let facts: i64 =
        sqlx::query_scalar("SELECT count(*) FROM observer_events WHERE kind='scale.calibrated'")
            .fetch_one(pool)
            .await
            .unwrap();
    (accepted, tare, facts)
}

/// MOD-03: the factor, the tare clear and the fact commit together. A failed
/// required write leaves all three as they were and answers with an error.
#[tokio::test]
async fn accepting_a_calibration_is_all_or_nothing() {
    let a = TestApi::start().await;
    ready_to_accept(&a).await;
    sqlx::query("CREATE TRIGGER fail_tare BEFORE UPDATE ON scale_settings BEGIN SELECT RAISE(ABORT, 'injected'); END")
        .execute(a.db.pool())
        .await
        .unwrap();
    let body = accept_body(&a, BASE).await;
    let (code, _) = a
        .json("POST", &format!("{BASE}/accept"), body.clone())
        .await;
    assert!(code.is_server_error(), "{code}");
    assert_eq!(calibration_state(&a).await, (0, Some(640.0), 0));
    sqlx::query("DROP TRIGGER fail_tare")
        .execute(a.db.pool())
        .await
        .unwrap();
    // The same draft is accepted once the write succeeds.
    let (code, v) = a
        .json("POST", &format!("{BASE}/accept"), body.clone())
        .await;
    assert_eq!(
        (code.as_u16(), v["calibrated"].as_bool()),
        (200, Some(true)),
        "{v}"
    );
    assert_eq!(calibration_state(&a).await, (1, None, 1));
    // A repeated acceptance finds no draft and records nothing twice.
    let (code, v) = a
        .json("POST", &format!("{BASE}/accept"), body.clone())
        .await;
    assert_eq!(
        (code.as_u16(), v["error"]["code"].as_str()),
        (409, Some("no_series")),
        "{v}"
    );
    assert_eq!(calibration_state(&a).await, (1, None, 1));
}

/// A series taken before a replacement belongs to the old unit: accepting
/// after the replacement accepts nothing and keeps the tare.
#[tokio::test]
async fn a_series_of_a_replaced_unit_is_not_accepted() {
    let a = TestApi::start().await;
    ready_to_accept(&a).await;
    let body = accept_body(&a, BASE).await;
    crate::scale::new_unit(a.db.pool(), "node-01", "scale-0", Some("nau7802"), 2, None)
        .await
        .unwrap();
    let (code, _) = a.json("POST", &format!("{BASE}/accept"), body).await;
    assert_eq!(code.as_u16(), 409);
    assert_eq!(calibration_state(&a).await, (0, Some(640.0), 0));
}

/// Review P1: an acceptance names the draft and series it previewed. A new
/// reference taken after the preview makes it stale: 409, nothing accepted;
/// the fresh preview is accepted.
#[tokio::test]
async fn a_stale_preview_is_not_accepted() {
    let a = TestApi::start().await;
    ready_to_accept(&a).await;
    let previewed = accept_body(&a, BASE).await;
    // Someone else takes another reference meanwhile.
    still(&a, 2_000.0, 5).await;
    assert_eq!(
        a.json(
            "POST",
            &format!("{BASE}/reference"),
            json!({"grams": 2000.0})
        )
        .await
        .0,
        200
    );
    let (code, v) = a.json("POST", &format!("{BASE}/accept"), previewed).await;
    assert_eq!(
        (code.as_u16(), v["error"]["code"].as_str()),
        (409, Some("calibration_changed")),
        "{v}"
    );
    assert_eq!(calibration_state(&a).await.0, 0);
    let (code, v) = a
        .json(
            "POST",
            &format!("{BASE}/accept"),
            accept_body(&a, BASE).await,
        )
        .await;
    assert_eq!(code.as_u16(), 200, "{v}");
    assert!(
        (v["calibration"]["reference_g"].as_f64().unwrap() - 2000.0).abs() < 1e-9,
        "{v}"
    );
}

/// Follow-up review P2: the draft write goes only over the draft the request
/// saw. Two requests that both found no draft cannot both create one, and a
/// write over a series changed meanwhile writes nothing.
#[tokio::test]
async fn draft_writes_lose_races_visibly() {
    use crate::scale::{DraftSeen, write_draft};
    let a = TestApi::start().await;
    node_with_scale(&a).await;
    let pool = a.db.pool();
    let at = ("node-01", "scale-0", 1);
    let model = ("nau7802", false);
    let zero = json!({"mean": 1.0, "sd": 0.1, "n": 5, "at": 1});
    assert!(
        write_draft(pool, at, None, "zero", zero.clone(), model, 1)
            .await
            .unwrap()
    );
    assert!(
        !write_draft(pool, at, None, "zero", zero.clone(), model, 2)
            .await
            .unwrap(),
        "a second draft for the same unit is refused"
    );
    let (id, raw): (String, String) = sqlx::query_as("SELECT calibration_id,samples_json FROM component_calibrations WHERE component_id='scale-0' AND state='draft'")
        .fetch_one(pool)
        .await
        .unwrap();
    let seen = DraftSeen {
        id,
        samples_json: raw,
    };
    let reference = json!({"mean": 2.0, "sd": 0.1, "n": 5, "at": 2, "grams": 100.0});
    assert!(
        write_draft(
            pool,
            at,
            Some(&seen),
            "reference",
            reference.clone(),
            model,
            3
        )
        .await
        .unwrap()
    );
    assert!(
        !write_draft(pool, at, Some(&seen), "zero", zero, model, 4)
            .await
            .unwrap(),
        "the series changed since it was seen"
    );
    let drafts: i64 = sqlx::query_scalar("SELECT count(*) FROM component_calibrations WHERE component_id='scale-0' AND state='draft'")
        .fetch_one(pool)
        .await
        .unwrap();
    assert_eq!(drafts, 1);
}

/// Fourth review P2: a zero taken right after the scale was replaced uses
/// only readings of the new unit (none yet: refused), and a draft write
/// planned on the old unit is refused once the new one is fitted.
#[tokio::test]
async fn a_replacement_keeps_old_readings_and_writes_out() {
    use crate::scale::{UnitNow, unit_now, write_draft};
    let a = TestApi::start().await;
    node_with_scale(&a).await;
    still(&a, 0.0, 5).await;
    let old = unit_now(a.db.pool(), "node-01", "scale-0").await.unwrap();
    assert_eq!(
        old,
        UnitNow {
            unit: 1,
            replaced_at: None
        }
    );
    crate::scale::new_unit(
        a.db.pool(),
        "node-01",
        "scale-0",
        Some("nau7802"),
        a.clock.now().timestamp_millis(),
        None,
    )
    .await
    .unwrap();
    let (code, body) = a.json("POST", &format!("{BASE}/zero"), json!({})).await;
    assert_eq!(code.as_u16(), 409, "{body}");
    assert_eq!(body["error"]["code"], "not_enough_readings", "{body}");
    // Readings of the new unit are taken.
    a.clock.advance(chrono::Duration::seconds(1));
    still(&a, 0.0, 5).await;
    let (code, body) = a.json("POST", &format!("{BASE}/zero"), json!({})).await;
    assert_eq!(code.as_u16(), 200, "{body}");
    // A write planned on unit 1 after unit 2 was fitted: nothing written.
    let zero = json!({"mean": 1.0, "sd": 0.1, "n": 5, "at": 1});
    let written = write_draft(
        a.db.pool(),
        ("node-01", "scale-0", old.unit),
        None,
        "zero",
        zero,
        ("nau7802", false),
        9,
    )
    .await
    .unwrap();
    assert!(!written, "the unit changed since the operation started");
}

/// Ninth review P1-01: a change of load cell is one transaction. When its
/// history entry cannot be written, neither the new unit nor the settings
/// stand; two saves of the same change at once make one new unit.
#[tokio::test]
async fn a_load_cell_change_is_one_write() {
    let a = TestApi::start().await;
    node_with_scale(&a).await;
    const NAU: &str = "/api/v1/nodes/node-01/scales/scale-0";
    let cell = |c: &str| json!({"role":"generic","density":1.0,"stability_g":2.0,"load_cell":c});
    assert_eq!(a.json("PUT", NAU, cell("adafruit-4540")).await.0, 200);
    let unit = a.get(NAU).await.1["unit"].as_i64().unwrap();
    sqlx::query("CREATE TRIGGER no_history BEFORE INSERT ON node_config_history BEGIN SELECT RAISE(ABORT,'refused'); END")
        .execute(a.db.pool())
        .await
        .unwrap();
    let (status, _) = a.json("PUT", NAU, cell("sparkfun-tal220b")).await;
    assert!(status.is_server_error(), "{status}");
    let (_, v) = a.get(NAU).await;
    assert_eq!(
        v["unit"].as_i64(),
        Some(unit),
        "no new unit without its entry"
    );
    assert_eq!(v["settings"]["load_cell"], "adafruit-4540", "{v}");
    sqlx::query("DROP TRIGGER no_history")
        .execute(a.db.pool())
        .await
        .unwrap();
    let (x, y) = tokio::join!(
        a.json("PUT", NAU, cell("sparkfun-tal220b")),
        a.json("PUT", NAU, cell("sparkfun-tal220b"))
    );
    assert_eq!((x.0.as_u16(), y.0.as_u16()), (200, 200));
    assert_eq!(
        a.get(NAU).await.1["unit"].as_i64(),
        Some(unit + 1),
        "one new unit"
    );
}
