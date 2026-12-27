//! Isolation and offline autonomy of a Node.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn isolation_no_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, false).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        let before = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        let delivered_before = before["delivered_today_ml"].as_f64().unwrap_or_default();
        fault(h, "disconnect:21600", true).await?;
        let isolated = wait_simulator(h, 400, |s| {
            s["connected"] == false && s["buffered_cycles"].as_u64().unwrap_or_default() > 0
        })
        .await?;
        ensure!(isolated["buffered_events"].as_u64().unwrap_or_default() > 0);
        let during = wait_simulator(h, 1600, |s| s["connected"] == true).await?;
        ensure!(
            (during["delivered_today_ml"].as_f64().unwrap_or_default() - delivered_before).abs()
                < 0.01,
            "an unprovisioned isolated Node actuated: {during}"
        );
        for _ in 0..400 {
            let refusal: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM node_events WHERE node_id=? AND kind='offline.refused' AND detail_json LIKE '%no_valid_policy%'",
            )
            .bind(&node)
            .fetch_one(&h.sqlite)
            .await?;
            if refusal > 0 {
                let doses: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant'",
                )
                .fetch_one(&h.sqlite)
                .await?;
                ensure!(
                    doses == 0,
                    "unprovisioned plant has {doses} watering events"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("replayed history did not expose the no_valid_policy audit refusal")
    })
}

pub(super) fn isolation_automation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        provision_offline_policy(h).await?;
        fault(h, "disconnect:7200", true).await?;
        wait_simulator(h, 200, |s| s["connected"] == false).await?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":5.0}))
            .await?;
        let dosed = wait_simulator(h, 1000, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        ensure!(
            dosed["delivered_today_ml"].as_f64().unwrap_or_default()
                <= SCENARIO_DOSE_ML + DOSE_EPSILON_ML,
            "the isolated Node delivered more than one bounded dose"
        );
        h.simulator_post("/sim/state", json!({"moisture_vwc":46.0}))
            .await?;
        let reconnected = wait_simulator(h, 800, |s| s["connected"] == true).await?;
        ensure!(
            reconnected["delivered_today_ml"]
                .as_f64()
                .unwrap_or_default()
                <= SCENARIO_DOSE_ML + DOSE_EPSILON_ML,
            "more than one autonomous dose was delivered: {reconnected}"
        );
        for _ in 0..400 {
            let rows: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant' AND origin='offline_autonomous' AND abs(delivered_ml - ?) < ?",
            )
            .bind(SCENARIO_DOSE_ML)
            .bind(DOSE_EPSILON_ML)
            .fetch_one(&h.sqlite)
            .await?;
            if rows == 1 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("exactly one autonomous {SCENARIO_DOSE_ML} ml watering event was not reconciled")
    })
}

pub(super) fn isolation_mid_dose<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        fault(h, "disconnect-mid-dose", true).await?;
        h.clear_mqtt().await;
        let response = api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/water",
            json!({"ml":80.0,"mode":"manual"}),
        )
        .await?;
        let command_id = response["command_id"]
            .as_str()
            .context("manual water command_id")?
            .to_owned();
        wait_simulator(h, 300, |s| s["connected"] == false).await?;
        let completed = wait_simulator(h, 400, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default() >= 79.99
        })
        .await?;
        ensure!(completed["pending_results"].as_u64().unwrap_or_default() > 0);
        let command_publications = h
            .mqtt()
            .await
            .iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(
            command_publications == 1,
            "Hub re-issued the command during isolation"
        );
        wait_simulator(h, 500, |s| s["connected"] == true).await?;
        for _ in 0..400 {
            let settled: Option<(String, f64)> = sqlx::query_as(
                "SELECT status,delivered_ml FROM watering_events WHERE command_id=?",
            )
            .bind(&command_id)
            .fetch_optional(&h.sqlite)
            .await?;
            if settled
                .as_ref()
                .is_some_and(|(status, ml)| status == "completed" && (*ml - 80.0).abs() < 0.01)
            {
                let count: i64 =
                    sqlx::query_scalar("SELECT count(*) FROM watering_events WHERE command_id=?")
                        .bind(&command_id)
                        .fetch_one(&h.sqlite)
                        .await?;
                ensure!(
                    count == 1,
                    "command reconciled into {count} watering events"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("buffered result did not settle original command {command_id}")
    })
}

pub(super) fn reconnect_fresh_sync<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "clock-unsync", true).await?;
        fault(h, "disconnect:3600", true).await?;
        let autonomous = wait_simulator(h, 500, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        ensure!(
            autonomous["clock_synced"] == false,
            "autonomy depended on wall time"
        );
        wait_simulator(h, 500, |s| s["connected"] == true).await?;
        let (first_id, first) = direct_water_payload(h, &node).await?;
        h.clear_mqtt().await;
        h.publish(&format!("rhizo/v1/nodes/{node}/commands/water"), first)
            .await?;
        wait_mqtt(
            h,
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload).is_ok_and(|v| {
                        v["data"]["command_id"] == first_id
                            && v["data"]["status"] == "rejected"
                            && v["data"]["reason"] == "clock_unsynced"
                    })
            },
            300,
        )
        .await?;
        fault(h, "clock-unsync", false).await?;
        wait_simulator(h, 400, |s| s["clock_synced"] == true).await?;
        let (second_id, second) = direct_water_payload(h, &node).await?;
        h.clear_mqtt().await;
        h.publish(&format!("rhizo/v1/nodes/{node}/commands/water"), second)
            .await?;
        wait_mqtt(
            h,
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload).is_ok_and(|v| {
                        v["data"]["command_id"] == second_id && v["data"]["status"] == "completed"
                    })
            },
            400,
        )
        .await?;
        Ok(())
    })
}

pub(super) fn isolation_corrupt_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        h.stop_service("node-simulator")?;
        h.clear_retained(&format!("rhizo/v1/nodes/{node}/policy"))
            .await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        h.corrupt_simulator_policy()?;
        h.start_service("node-simulator")?;
        h.wait_simulator_ready().await?;
        wait_http_simulator(h).await?;
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(
            state["applied_policy_versions"]
                .as_object()
                .is_some_and(|v| v.is_empty())
        );
        ensure!(state["persistent_state_fault"].is_null());
        ensure!(state["last_policy_rejection"] == "malformed");
        h.simulator_post("/sim/state", json!({"moisture_vwc":5.0}))
            .await?;
        fault(h, "disconnect:3600", true).await?;
        let reconnected = wait_simulator(h, 500, |s| s["connected"] == true).await?;
        ensure!(
            reconnected["delivered_today_ml"]
                .as_f64()
                .unwrap_or_default()
                == 0.0
        );
        ensure!(reconnected["persistent_state_fault"].is_null());
        for _ in 0..400 {
            let invalid: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM node_events WHERE kind='offline.refused' AND detail_json LIKE '%policy_invalid%'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if invalid > 0 {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("policy_invalid audit event was not visible after reconnect")
    })
}

pub(super) fn long_isolation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants",
            json!({"plant_id":"unprovisioned-plant","name":"Unprovisioned plant","profile_id":"default","pot_volume_ml":2000.0}),
        )
        .await?;
        api_ok(
            h,
            Method::PUT,
            "/api/v1/plants/unprovisioned-plant/bindings/sensors",
            json!({"node_id":node,"sensor_id":"soil-1","point":"soil-1","kind":"soil_moisture","role":"control"}),
        )
        .await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        let started = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?["uptime_ms"]
            .as_u64()
            .context("simulator uptime")?;
        h.stop_service("hub")?;
        fault(h, "disconnect:172800", true).await?;
        // Start the Hub during the final eight virtual hours so its MQTT
        // subscription is established before the Node reconnects and replays.
        wait_simulator(h, 14_000, |s| {
            s["uptime_ms"]
                .as_u64()
                .is_some_and(|now| now.saturating_sub(started) >= 144_000_000)
        })
        .await?;
        let isolated = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(isolated["connected"] == false);
        ensure!(isolated["delivered_today_ml"].as_f64().unwrap_or_default() > 0.0);
        ensure!(isolated["delivered_today_ml"].as_f64().unwrap_or_default() <= 500.0);
        ensure!(isolated["buffered_cycles"].as_u64().unwrap_or_default() > 0);
        ensure!(isolated["buffered_events"].as_u64().unwrap_or_default() > 0);
        h.clear_mqtt().await;
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        wait_mqtt(h, |m| m.topic == "rhizo/v1/health/broker", 1_200).await?;
        wait_simulator(h, 3_000, |s| s["connected"] == true).await?;
        for _ in 0..800 {
            let provisioned: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant' AND origin='offline_autonomous'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            let unprovisioned: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM watering_events WHERE plant_id='unprovisioned-plant'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if provisioned > 0 {
                ensure!(unprovisioned == 0, "unprovisioned plant was watered");
                let duplicates: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM (SELECT watering_event_id FROM watering_events GROUP BY watering_event_id HAVING count(*) > 1)",
                )
                .fetch_one(&h.sqlite)
                .await?;
                ensure!(
                    duplicates == 0,
                    "isolation replay created duplicate watering rows"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("48-hour autonomous history did not reconcile after Hub restart")
    })
}

pub(super) fn policy_activation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        let mut active = provision_offline_policy(h).await?;
        for step in ["validate", "stage", "verify", "activate", "acknowledge"] {
            let before = h
                .get_json(&format!("{}/sim/state", h.simulator_url))
                .await?;
            let boot = before["boot_count"].as_u64().context("boot_count")?;
            fault(h, &format!("policy-interrupt:{step}"), true).await?;
            let authored = api_ok(
                h,
                Method::PUT,
                "/api/v1/plants/scenario-plant/offline-policy",
                json!({}),
            )
            .await?;
            let offered = authored["policy_version"]
                .as_u64()
                .context("policy version")?;
            let state = wait_simulator(h, 400, |s| {
                s["boot_count"].as_u64().unwrap_or_default() > boot
                    && s["applied_policy_versions"]["scenario-plant"]
                        .as_u64()
                        .is_some_and(|v| v == active || v == offered)
            })
            .await?;
            let held = state["applied_policy_versions"]["scenario-plant"]
                .as_u64()
                .context("held policy version")?;
            ensure!(
                held == active || held == offered,
                "mixed policy state after {step}"
            );
            let enabled = api_ok(
                h,
                Method::POST,
                "/api/v1/plants/scenario-plant/offline-policy/enable",
                json!({}),
            )
            .await?;
            active = enabled["policy_version"]
                .as_u64()
                .context("enabled version")?;
            wait_simulator(h, 400, |s| {
                s["applied_policy_versions"]["scenario-plant"] == active
            })
            .await?;
        }
        Ok(())
    })
}

pub(super) fn offline_budget<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        let started = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?["uptime_ms"]
            .as_u64()
            .context("uptime")?;
        fault(h, "disconnect:259200", true).await?;
        let mut first_used = 0.0_f64;
        let mut first_window_complete = false;
        for _ in 0..5_000 {
            let state = h
                .get_json(&format!("{}/sim/state", h.simulator_url))
                .await?;
            first_used =
                first_used.max(state["offline_budget_used_ml"].as_f64().unwrap_or_default());
            if state["uptime_ms"]
                .as_u64()
                .is_some_and(|v| v.saturating_sub(started) >= 86_400_000)
            {
                first_window_complete = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            first_window_complete,
            "first rolling budget window did not complete"
        );
        ensure!(
            first_used > 0.0 && first_used <= 300.01,
            "first rolling budget maximum was {first_used}"
        );
        let final_state = wait_simulator(h, 8_000, |s| s["connected"] == true).await?;
        ensure!(
            final_state["offline_budget_used_ml"]
                .as_f64()
                .unwrap_or_default()
                <= 300.01
        );
        for _ in 0..800 {
            let hub_sum: f64 = sqlx::query_scalar(
                "SELECT CAST(coalesce(sum(delivered_ml),0) AS REAL) FROM watering_events WHERE origin='offline_autonomous'",
            ).fetch_one(&h.sqlite).await?;
            if hub_sum > 0.0 {
                let refusals: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM node_events WHERE kind='offline.refused' AND detail_json LIKE '%budget_exhausted%'",
                )
                .fetch_one(&h.sqlite)
                .await?;
                ensure!(
                    hub_sum <= 900.01,
                    "72-hour replay exceeded three rolling budgets: {hub_sum}"
                );
                ensure!(
                    refusals > 0,
                    "budget exhaustion produced no durable audit event"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("72-hour offline budget history did not reconcile")
    })
}

pub(super) fn isolated_restart<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        api_ok(
            h,
            Method::PUT,
            "/api/v1/profiles/scenario-profile",
            json!({
                "name":"Scenario profile", "target_min_vwc":28.0, "target_max_vwc":45.0,
                "dose_ml":SCENARIO_DOSE_ML, "max_doses_per_cycle":1, "max_daily_ml":300.0,
                "dry_confirm_minutes":30, "cooldown_hours":6.0,
                "absorption_minutes":15, "recovery_delta_vwc":3.0,
                "tank_min_percent":15.0, "command_ttl_seconds":600
            }),
        )
        .await?;
        provision_offline_policy(h).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "disconnect:43200", true).await?;
        let dosed = wait_simulator(h, 1_000, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        let delivered = dosed["delivered_today_ml"].as_f64().unwrap_or_default();
        let cooling = wait_simulator(h, 1_000, |s| {
            s["offline_cooldown_remaining_ms"]
                .as_u64()
                .unwrap_or_default()
                > 0
        })
        .await?;
        let mut remaining = cooling["offline_cooldown_remaining_ms"]
            .as_u64()
            .context("cooldown")?;
        ensure!(remaining > 0 && cooling["buffered_events"].as_u64().unwrap_or_default() > 0);
        for _ in 0..3 {
            h.simulator_post("/sim/restart", json!({})).await?;
            let restarted = h
                .get_json(&format!("{}/sim/state", h.simulator_url))
                .await?;
            let now = restarted["offline_cooldown_remaining_ms"]
                .as_u64()
                .context("cooldown")?;
            ensure!(
                now <= remaining && now > 0,
                "restart reset or erased cooldown"
            );
            ensure!(
                (restarted["delivered_today_ml"].as_f64().unwrap_or_default() - delivered).abs()
                    < 0.01
            );
            ensure!(restarted["buffered_events"].as_u64().unwrap_or_default() > 0);
            remaining = now;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let before_cooldown = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(
            (before_cooldown["delivered_today_ml"]
                .as_f64()
                .unwrap_or_default()
                - delivered)
                .abs()
                < 0.01
        );
        Ok(())
    })
}

pub(super) fn isolated_no_wall_clock<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        fault(h, "clock-unsync", true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        h.clear_mqtt().await;
        fault(h, "disconnect:7200", true).await?;
        let dosed = wait_simulator(h, 1_200, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        ensure!(dosed["clock_synced"] == false);
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 500, |s| s["connected"] == true).await?;
        // `connected` is the simulator's view of its socket, and the replay
        // follows it: reading the capture once at that instant raced the very
        // publish being asserted on. Wait for the replayed dose itself, then
        // assert on its time fields, so a regression in those still fails here
        // with the payload in hand rather than as a timeout.
        let offline_doses = |m: &crate::harness::CapturedMqtt| -> Vec<Value> {
            if !m.topic.ends_with("/events") {
                return Vec::new();
            }
            serde_json::from_slice::<Value>(&m.payload)
                .ok()
                .and_then(|v| v["data"]["events"].as_array().cloned())
                .unwrap_or_default()
                .into_iter()
                .filter(|e| e["kind"] == "watering.offline_autonomous")
                .collect()
        };
        wait_mqtt_until(
            h,
            Duration::from_secs(60),
            "the replayed watering.offline_autonomous event",
            |m| !offline_doses(m).is_empty(),
        )
        .await?;
        let replayed: Vec<Value> = h.mqtt().await.iter().flat_map(offline_doses).collect();
        ensure!(
            replayed
                .iter()
                .any(|e| e["node_time_ms"].is_null() && e["monotonic_ms"].as_u64().is_some()),
            "offline event did not preserve monotonic-only time: {replayed:?}"
        );
        let (id, payload) = direct_water_payload(h, &node).await?;
        h.publish(&format!("rhizo/v1/nodes/{node}/commands/water"), payload)
            .await?;
        wait_mqtt(
            h,
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload).is_ok_and(|v| {
                        v["data"]["command_id"] == id && v["data"]["reason"] == "clock_unsynced"
                    })
            },
            400,
        )
        .await?;
        Ok(())
    })
}

pub(super) fn required_measurement<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        fault(h, "stale-tank", true).await?;
        fault(h, "stale-leak", true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "disconnect:10800", true).await?;
        let refused = wait_simulator(h, 1_500, |s| {
            s["buffered_events"].as_u64().unwrap_or_default() >= 2
        })
        .await?;
        ensure!(
            refused["delivered_today_ml"].as_f64().unwrap_or_default() < 0.01,
            "missing required measurement actuated"
        );
        fault(h, "stale-tank", false).await?;
        fault(h, "stale-leak", false).await?;
        let allowed = wait_simulator(h, 1_500, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        ensure!(
            allowed["delivered_today_ml"].as_f64().unwrap_or_default()
                <= SCENARIO_DOSE_ML + DOSE_EPSILON_ML,
            "the restored measurement allowed more than one bounded dose"
        );
        Ok(())
    })
}

pub(super) fn stale_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        let old_version = provision_offline_policy(h).await?;
        let old_payload = h
            .mqtt()
            .await
            .into_iter()
            .rev()
            .find(|m| {
                m.topic.ends_with("/policy")
                    && serde_json::from_slice::<Value>(&m.payload)
                        .is_ok_and(|v| v["data"]["policies"][0]["policy_version"] == old_version)
            })
            .context("old retained policy payload")?
            .payload;
        fault(h, "disconnect:7200", true).await?;
        let mut latest = old_version;
        for _ in 0..2 {
            api_ok(
                h,
                Method::PUT,
                "/api/v1/plants/scenario-plant/offline-policy",
                json!({}),
            )
            .await?;
            let enabled = api_ok(
                h,
                Method::POST,
                "/api/v1/plants/scenario-plant/offline-policy/enable",
                json!({}),
            )
            .await?;
            latest = enabled["policy_version"]
                .as_u64()
                .context("latest policy version")?;
        }
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 600, |s| {
            s["applied_policy_versions"]["scenario-plant"] == latest
        })
        .await?;
        h.publish(&format!("rhizo/v1/nodes/{node}/policy"), old_payload)
            .await?;
        tokio::time::sleep(Duration::from_millis(300)).await;
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(
            state["applied_policy_versions"]["scenario-plant"] == latest,
            "stale policy replaced v{latest}"
        );
        let db_version: i64 = sqlx::query_scalar(
            "SELECT policy_version FROM offline_policies WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(db_version == latest as i64, "Hub policy drifted from Node");
        Ok(())
    })
}

pub(super) fn advisory_measurement<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        fault(h, "stale-weight", true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "disconnect:7200", true).await?;
        let state = wait_simulator(h, 1_500, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        ensure!(
            state["delivered_today_ml"].as_f64().unwrap_or_default()
                <= SCENARIO_DOSE_ML + DOSE_EPSILON_ML,
            "missing advisory measurement blocked or over-dosed"
        );
        Ok(())
    })
}
