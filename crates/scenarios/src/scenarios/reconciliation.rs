//! Reconciliation of buffered history after a reconnect.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn reconciliation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        provision_offline_policy(h).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "disconnect:50400", true).await?;
        wait_simulator(h, 3_000, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default() >= 79.99
        })
        .await?;
        h.clear_mqtt().await;
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 600, |s| s["connected"] == true).await?;
        for _ in 0..800 {
            let rows: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant' AND origin='offline_autonomous'").fetch_one(&h.sqlite).await?;
            if rows >= 2 {
                let sum: f64 = sqlx::query_scalar("SELECT coalesce(sum(delivered_ml),0) FROM watering_events WHERE plant_id='scenario-plant' AND origin='offline_autonomous'").fetch_one(&h.sqlite).await?;
                ensure!(sum >= 79.99, "replayed budget lost a dose: {sum}");
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let mqtt = h.mqtt().await;
        let commands = mqtt
            .iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(
            commands == 0,
            "Hub published {commands} commands during reconciliation"
        );
        let mut saw_complete = false;
        for message in mqtt.iter().filter(|m| m.topic.ends_with("/events")) {
            let value: Value = serde_json::from_slice(&message.payload)?;
            let seqs = value["data"]["events"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|e| e["node_seq"].as_u64())
                .collect::<Vec<_>>();
            ensure!(
                seqs.windows(2).all(|w| w[0] < w[1]),
                "replay sequence was not ordered"
            );
            saw_complete |= value["data"]["complete"] == true;
        }
        ensure!(saw_complete, "replay never published complete=true");

        // M11-018: the pause runs from the replayed offline dose, not from the
        // moment the replay ended. The plant is still dry, so once the pause is
        // over the Hub doses it; it must not do so earlier. Six virtual hours
        // is the profile's `cooldown_hours` (`setup_plant`), six real seconds.
        let last_offline: i64 = sqlx::query_scalar("SELECT max(completed_at) FROM watering_events WHERE plant_id='scenario-plant' AND origin='offline_autonomous'").fetch_one(&h.sqlite).await?;
        let pause_ms = 6 * 3_600_000;
        let mut first: Option<i64> = None;
        for _ in 0..1_200 {
            first = sqlx::query_scalar("SELECT min(issued_at) FROM commands WHERE plant_id='scenario-plant' AND kind='water'").fetch_one(&h.sqlite).await?;
            if first.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let first = first.context("no automatic dose came after the pause")?;
        ensure!(
            first >= last_offline + pause_ms,
            "an automatic dose was issued {} ms after the replayed offline dose, inside the {pause_ms} ms pause",
            first - last_offline
        );
        Ok(())
    })
}

pub(super) fn duplicate_replay<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        // One autonomous dose is sufficient to prove replay idempotency and
        // avoids manufacturing an unnecessary reconnect burst while the Hub
        // is deliberately stopped.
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
        h.stop_service("hub")?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "disconnect:7200", true).await?;
        wait_simulator(h, 1_200, |s| {
            s["delivered_today_ml"].as_f64().unwrap_or_default()
                >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML
        })
        .await?;
        h.clear_mqtt().await;
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 100, |s| s["isolation_remaining_ms"] == 0).await?;
        wait_simulator(h, 2_000, |s| s["connected"] == true).await?;
        let batches = captured_replay_batches(h).await?;
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        h.clear_mqtt().await;
        for _ in 0..3 {
            for payload in batches.iter().rev() {
                h.publish(&format!("rhizo/v1/nodes/{node}/events"), payload.clone())
                    .await?;
            }
        }
        for _ in 0..600 {
            let distinct: i64 = sqlx::query_scalar("SELECT count(DISTINCT watering_event_id) FROM watering_events WHERE origin='offline_autonomous'").fetch_one(&h.sqlite).await?;
            let total: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM watering_events WHERE origin='offline_autonomous'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if distinct > 0 {
                ensure!(total == distinct, "triple replay duplicated watering rows");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("triple replay did not persist")
    })
}

pub(super) fn restart_mid_replay<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        provision_offline_policy(h).await?;
        h.stop_service("hub")?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":35.0}))
            .await?;
        fault(h, "disconnect:86400", true).await?;
        let mut expected = 0;
        for _ in 0..17 {
            fault(h, "leak", true).await?;
            expected += 1;
            wait_simulator(h, 100, |s| {
                s["buffered_events"].as_u64().unwrap_or_default() >= expected
            })
            .await?;
            fault(h, "leak", false).await?;
            fault(h, "tank-empty", true).await?;
            expected += 1;
            wait_simulator(h, 100, |s| {
                s["buffered_events"].as_u64().unwrap_or_default() >= expected
            })
            .await?;
            fault(h, "tank-empty", false).await?;
            h.simulator_post("/sim/state", json!({"tank_percent":100.0}))
                .await?;
        }
        wait_simulator(h, 2_000, |s| {
            s["buffered_events"].as_u64().unwrap_or_default() > 32
        })
        .await?;
        h.clear_mqtt().await;
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 500, |s| s["connected"] == true).await?;
        let batches = captured_replay_batches(h).await?;
        ensure!(
            batches.len() > 1,
            "mid-replay scenario needs multiple batches"
        );
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        h.arm_service_fault("hub", "/var/lib/rhizo/fault-exit-mid-replay")?;
        h.clear_mqtt().await;
        h.publish(&format!("rhizo/v1/nodes/{node}/events"), batches[0].clone())
            .await?;
        for _ in 0..200 {
            if !h.service_running("hub")? {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            !h.service_running("hub")?,
            "Hub did not exit at the mid-replay hook"
        );
        let commands_before = h
            .mqtt()
            .await
            .iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(commands_before == 0);
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        for payload in &batches {
            h.publish(&format!("rhizo/v1/nodes/{node}/events"), payload.clone())
                .await?;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        let duplicates: i64 = sqlx::query_scalar("SELECT count(*) FROM (SELECT event_id FROM node_events GROUP BY event_id HAVING count(*)>1)").fetch_one(&h.sqlite).await?;
        ensure!(duplicates == 0, "restart mid-replay duplicated events");
        let complete: i64 =
            sqlx::query_scalar("SELECT count(*) FROM replay_progress WHERE complete=1")
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(complete > 0, "replay did not complete after Hub restart");
        let commands = h
            .mqtt()
            .await
            .iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(commands == 0, "command published across mid-replay restart");
        Ok(())
    })
}

pub(super) fn history_gap<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, false).await?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":5.0}))
            .await?;
        // **The isolation ceiling must outlast the fill, on any machine.**
        //
        // The overlay runs at `--time-scale 3600` with `--telemetry-interval
        // 300`, so one telemetry cycle is 83 ms of real time and the 259 200
        // virtual seconds this fault used to request were **72 real seconds**
        // of isolation. Filling the buffer takes 257 cycles - about 21 real
        // seconds when the simulator keeps its cadence, and several times that
        // on a runner sharing two cores with six containers.
        //
        // So the scenario was a race: win it and the predicate holds while the
        // Node is still isolated; lose it and the isolation expires, the
        // Node reconnects, the telemetry ring flushes to zero, and
        // `buffered_cycles >= 16` can never be true again. CI lost it, and the
        // failure said so exactly - `buffered_events: 257` with
        // `buffered_cycles: 0`, `connected: true`, `isolation_remaining_ms: 0`.
        //
        // The duration is only a **ceiling**: the fault is disabled the moment
        // the predicate holds, so asking for a long one costs nothing on a fast
        // machine. It is set beyond the wait budget below on purpose, so the
        // budget is always the binding limit and a genuine problem is reported
        // as a diagnostic rather than as a silent reconnection.
        //
        // 3 240 000 virtual seconds = 900 real seconds at this scale.
        fault(h, "disconnect:3240000", true).await?;
        // The slowest wait in the suite, and inherently so: the telemetry tier
        // holds 256 events, and the threshold is one above it because an
        // eviction - and therefore a gap - is the thing being tested. Reaching
        // it means driving 257 real telemetry cycles through the simulator, so
        // the cost is set by how fast the host can run six containers, not by
        // anything the scenario does.
        //
        // Measured: about 21 real seconds when the cadence is kept, and several
        // times that on a runner. Ten minutes is generous against both, and the
        // failure carries the last observed state so a budget that is one day
        // genuinely too small says what it was still waiting for.
        wait_simulator_until(h, Duration::from_secs(600), |s| {
            s["buffered_cycles"].as_u64().unwrap_or_default() >= 16
                && s["buffered_events"].as_u64().unwrap_or_default() >= 257
        })
        .await?;
        fault(h, "disconnect:1", false).await?;
        wait_simulator(h, 600, |s| s["connected"] == true).await?;
        for _ in 0..1_000 {
            let gaps: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM history_gaps WHERE lost_count>0 AND from_seq<=to_seq",
            )
            .fetch_one(&h.sqlite)
            .await?;
            let audits: i64 =
                sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='offline.refused'")
                    .fetch_one(&h.sqlite)
                    .await?;
            if gaps > 0 {
                ensure!(
                    audits > 0,
                    "audit events did not survive telemetry eviction"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("overflow replay produced no explicit history gap")
    })
}
