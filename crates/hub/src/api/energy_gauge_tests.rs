//! Fuel gauges on the energy pages, alerts and plans (ADR-036).
#![allow(clippy::unwrap_used)]
use crate::api::testsupport::TestApi;
use axum::http::StatusCode;
use serde_json::{Value, json};

/// A battery Node whose status declares a gauge `gauge-0` of `model`.
async fn with_gauge(api: &TestApi, model: &str, firmware: Option<&str>) {
    api.with_node().await;
    let mut hardware = json!({"model": model, "bus": "i2c", "evidence": "detected"});
    if let Some(f) = firmware {
        hardware["firmware"] = json!(f);
    }
    // `hardware` is flattened into the sensor in the contract.
    let mut sensor = json!({"sensor_id": "gauge-0", "point": "battery",
        "kinds": ["battery_voltage", "battery_percent", "battery_gauge_event"],
        "present": true, "healthy": true, "errors": 0});
    for (k, v) in hardware.as_object().unwrap() {
        sensor[k] = v.clone();
    }
    let status = json!({
        "boot_generation": 1, "status": "online",
        "hardware": {"manifest_version": 1, "board": "devkitm1", "chip": "esp32c3",
            "power_modes": ["always_on", "battery"],
            "sleep_limits": {"max_sleep_seconds": 3600, "min_awake_seconds_per_day": 600, "awake_seconds_after_reset": 600}},
        "capabilities": {"sensors": [sensor], "actuators": []},
    });
    sqlx::query("UPDATE nodes SET applied_config_version=3,desired_config_version=3,telemetry_interval_seconds=60,status_json=?")
        .bind(status.to_string())
        .execute(api.db.pool())
        .await
        .unwrap();
    sqlx::query("DELETE FROM node_capabilities WHERE class='actuator'")
        .execute(api.db.pool())
        .await
        .unwrap();
    api.node_connected().await;
}

async fn reading(api: &TestApi, kind: &str, value: f64, quality: &str, unit: &str) {
    let now = api.clock.now().timestamp_millis();
    sqlx::query("INSERT INTO measurements(node_id,sensor_id,point,kind,value_num,unit,quality,received_at,batch_id,origin) VALUES('node-01','gauge-0','battery',?,?,?,?,?,'b-gauge','live')")
        .bind(kind)
        .bind(value)
        .bind(unit)
        .bind(quality)
        .bind(now)
        .execute(api.db.pool())
        .await
        .unwrap();
}

async fn laskakit_source(api: &TestApi) -> Value {
    let (status, v) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/energy/source",
            json!({"kind": "battery", "battery": "laskakit-lipol-6060100-5000", "gauge": "gauge-0", "full_at_ms": 0}),
        )
        .await;
    assert_eq!(status, StatusCode::OK, "{v}");
    v
}

#[tokio::test]
async fn the_battery_list_pairs_every_profile_with_every_gauge_module() {
    let api = TestApi::start().await;
    let (status, v) = api.get("/api/v1/energy/batteries").await;
    assert_eq!(status, StatusCode::OK);
    let ids: Vec<&str> = v["batteries"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|b| b["id"].as_str())
        .collect();
    assert!(ids.contains(&"laskakit-lipol-6060100-5000") && ids.contains(&"generic-lipo-1s"));
    let pair = |b: &str, m: &str| {
        v["pairs"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["battery"] == b && p["module"] == m)
            .cloned()
            .unwrap()
    };
    let baby = pair("laskakit-lipol-6060100-5000", "sparkfun-battery-babysitter");
    assert_eq!(baby["allowed"], true, "{baby}");
    assert_eq!(baby["parameters"]["design_capacity_mah"], 5000);
    assert_eq!(baby["parameters"]["design_energy_mwh"], 18_500);
    assert_eq!(baby["parameters"]["terminate_mv"], 3200);
    // 0.2C (1 A) recommended: 500 mA is the preferred switch setting, and
    // the Taper Rate follows its 151 mA termination.
    assert_eq!(baby["preferred_charge_ma"], 500.0);
    assert_eq!(baby["parameters"]["taper_rate"], 301);
    assert!(
        baby["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["code"] == "charge_above_recommended" && c["detail"]["charge_ma"] == 1508.0)
    );
    let g1b = pair("laskakit-lipol-6060100-5000", "bq27441-g1b");
    assert_eq!(g1b["allowed"], false, "a 4.2 V cell on a G1B");
    // The generic profile has no capacity until the owner sets one.
    let generic = pair("generic-lipo-1s", "sparkfun-battery-babysitter");
    assert_eq!(generic["allowed"], false);
    let hat = v["modules"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model"] == "dfr0528")
        .unwrap();
    assert_eq!(
        hat["measures"],
        json!(["battery_voltage", "battery_percent"])
    );
}

#[tokio::test]
async fn a_gauge_gives_the_charge_and_names_what_it_cannot_measure() {
    let api = TestApi::start().await;
    with_gauge(&api, "dfr0528", Some("0x11")).await;
    let saved = laskakit_source(&api).await;
    assert_eq!(
        saved["source"]["capacity_mah"], 5000.0,
        "filled from the profile"
    );
    assert_eq!(saved["source"]["energy_wh"], 18.5);
    reading(&api, "battery_voltage", 3.91, "ok", "volt").await;
    reading(&api, "battery_percent", 62.5, "ok", "percent").await;
    reading(&api, "battery_gauge_event", 0.0, "ok", "count").await;
    let (status, v) = api.get("/api/v1/nodes/node-01/energy").await;
    assert_eq!(status, StatusCode::OK);
    let g = &v["gauge"];
    assert_eq!(g["model"], "dfr0528");
    assert_eq!(g["readings"]["battery_percent"]["value"], 62.5);
    assert!(
        g["readings"].get("battery_current").is_none(),
        "no current reading, not a zero one"
    );
    let unavailable: Vec<&str> = g["unavailable"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(unavailable.contains(&"battery_current") && unavailable.contains(&"battery_health"));
    assert_eq!(g["cutoff"]["version"], "V1.1");
    assert_eq!(g["cutoff"]["off_below_percent"], 5);
    assert_eq!(
        g["remaining"]["quality"], "estimated",
        "Wh are never measured here"
    );
    assert_eq!(v["remaining_basis"], "gauge");
    assert_eq!(v["remaining_percent"], 62.5);
}

#[tokio::test]
async fn a_ups_cut_off_raises_the_critical_level_and_a_wrong_gauge_alerts() {
    let api = TestApi::start().await;
    with_gauge(&api, "dfr0528", None).await;
    laskakit_source(&api).await;
    // 12 %: above the owner's default 10 % critical, but an unknown HAT
    // version may cut at 10 %, so critical starts at 15 %.
    reading(&api, "battery_percent", 12.0, "ok", "percent").await;
    reading(&api, "battery_gauge_event", 4.0, "ok", "count").await;
    crate::energy::pass(&api.commander, api.clock.now())
        .await
        .unwrap();
    let state: String = sqlx::query_scalar("SELECT energy_state FROM node_power")
        .fetch_one(api.db.pool())
        .await
        .unwrap();
    assert_eq!(state, "critical");
    let now = api.clock.now().timestamp_millis();
    crate::notify::pass(api.db.pool(), now + 1, true)
        .await
        .unwrap();
    let open = |kind: &'static str| {
        let pool = api.db.pool().clone();
        async move {
            sqlx::query_scalar::<_, bool>(
                "SELECT EXISTS(SELECT 1 FROM alert_episodes WHERE kind=? AND resolved IS NULL)",
            )
            .bind(kind)
            .fetch_one(&pool)
            .await
            .unwrap()
        }
    };
    assert!(open("power.gauge").await, "variant mismatch alerts");
    assert!(open("power.energy_low").await);
}

#[tokio::test]
async fn a_gauge_reset_is_journalled_once() {
    let api = TestApi::start().await;
    with_gauge(&api, "bq27441-g1a", None).await;
    laskakit_source(&api).await;
    reading(&api, "battery_gauge_event", 1.0, "ok", "count").await;
    for _ in 0..2 {
        crate::energy::pass(&api.commander, api.clock.now())
            .await
            .unwrap();
    }
    let n: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM observer_events WHERE kind='power.gauge_restored'",
    )
    .fetch_one(api.db.pool())
    .await
    .unwrap();
    assert_eq!(n, 1);
}

#[tokio::test]
async fn an_unknown_battery_profile_is_refused() {
    let api = TestApi::start().await;
    with_gauge(&api, "max17043", None).await;
    let (status, v) = api
        .json(
            "PUT",
            "/api/v1/nodes/node-01/energy/source",
            json!({"kind": "battery", "battery": "no-such-cell"}),
        )
        .await;
    assert_eq!(status, StatusCode::UNPROCESSABLE_ENTITY);
    assert_eq!(v["error"]["code"], "unknown_battery");
}
