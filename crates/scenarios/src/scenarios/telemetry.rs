//! Telemetry, sensor faults, the clock and recommendations.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn normal_telemetry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let mut observed = 0i64;
        for _ in 0..400 {
            observed = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
                .fetch_one(&h.sqlite)
                .await?;
            if observed >= TELEMETRY_BATCHES {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        ensure!(
            observed >= TELEMETRY_BATCHES,
            "{TELEMETRY_BATCHES} telemetry intervals did not arrive within eight seconds; \
             observed {observed}"
        );

        // Stop the publisher and let ingestion settle before measuring anything.
        //
        // **Stopping the publisher does not stop ingestion.** `docker compose
        // stop` takes a moment, and a batch already on the broker is still
        // delivered afterwards - so a count read immediately after the stop can
        // catch one mid-flight. `wait_batches_settled` is what turns this into
        // a stable snapshot worth asserting against.
        h.stop_service("node-simulator")?;
        let batches = wait_batches_settled(h).await?;
        let samples: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;

        // The cadence delivered at least what was asked for. It is deliberately
        // **not** asserted to be exactly `TELEMETRY_BATCHES`: the count is read
        // by a poller and the publisher is stopped by a container runtime, so
        // one further batch can always be produced between the two. That extra
        // batch is the system working, and an assertion that fails on it is
        // testing the harness's reflexes rather than the Node's cadence.
        ensure!(
            batches >= TELEMETRY_BATCHES,
            "expected at least {TELEMETRY_BATCHES} telemetry batches, observed {batches}"
        );
        ensure!(
            samples >= batches,
            "{samples} samples across {batches} batches: a batch stored no measurement"
        );

        // **The property that actually matters.** A batch is one message with
        // one envelope and one deduplication key, so it is ingested atomically
        // and every measurement in it carries the same Hub receipt instant
        // (protocol §3). A batch split across two `received_at` values would
        // mean a redelivery had been allowed to tear one apart.
        let split_batches: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT batch_id FROM measurements GROUP BY batch_id HAVING count(DISTINCT received_at) > 1)",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            split_batches == 0,
            "{split_batches} batches were stored across more than one received_at"
        );

        // The converse: two batches must not be merged into one instant either,
        // which would mean the Hub stamped a receipt time it had not taken.
        let instants: i64 =
            sqlx::query_scalar("SELECT count(DISTINCT received_at) FROM measurements")
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(
            instants == batches,
            "{batches} batches were stored under {instants} distinct received_at values"
        );

        let regressions: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (SELECT received_at, lag(received_at) OVER (ORDER BY id) previous FROM measurements) WHERE previous > received_at",
        ).fetch_one(&h.sqlite).await?;
        ensure!(
            regressions == 0,
            "received_at regressed {regressions} times"
        );
        Ok(())
    })
}

pub(super) fn recommendation_without_automation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, false).await?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
            .await?;
        for _ in 0..200 {
            let plant = h
                .get_json(&format!("{}/api/v1/plants/scenario-plant", h.hub_url))
                .await?;
            if plant["state"] == "water_recommended" {
                let recommendation = h
                    .get_json(&format!(
                        "{}/api/v1/plants/scenario-plant/recommendation",
                        h.hub_url
                    ))
                    .await?;
                let reasons = recommendation["reasons"]
                    .as_array()
                    .context("recommendation reasons")?;
                ensure!(reasons.iter().any(|v| v["code"] == "moisture_below_target"));
                ensure!(reasons.iter().any(|v| v["code"] == "dry_for"));
                let commands = h
                    .mqtt()
                    .await
                    .into_iter()
                    .filter(|m| is_hub_command(&m.topic))
                    .count();
                ensure!(
                    commands == 0,
                    "automation-off scenario published {commands} MQTT commands"
                );
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        bail!("plant did not reach water_recommended")
    })
}

pub(super) fn stale_sensor<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":20.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        // A Node whose clock is a day ahead, still publishing. SAFETY-005 says
        // freshness is judged by the **Hub's** `received_at` and never by a
        // timestamp the Node chose, and this is what makes the two
        // distinguishable: withholding the stream alone stops both clocks
        // together, so the scenario would pass against a build that trusted
        // either one. M8-013's second mutation stayed green until this step
        // existed.
        //
        // A day, because the assertion below has to outlast the lie. The
        // staleness threshold is 900 logical seconds; a build dating samples by
        // `node_time_ms` would call this sample fresh for 86 400 more, which
        // is far past the window `wait_lockout` watches.
        fault(h, "clock-skew:86400", true).await?;
        let skewed = wait_measurement_newer_than(h, "soil_moisture", now_ms(h).await?).await?;
        ensure!(
            skewed,
            "no soil sample arrived while the Node clock was skewed"
        );

        fault(h, "stale-soil", true).await?;
        wait_lockout(h, Some("stale_data"), 200).await?;
        // The quiet window opens *after* the lockout, which is what SCEN-022
        // actually claims: "after `max_sample_age`, the plant enters
        // `Lock(StaleData)`; no command is issued". Opening it at the moment
        // the fault is injected asserts something else and something false -
        // the last reading is still fresh then, the plant is still dry, and an
        // Hub that issued a dose on it would be behaving correctly. SAFETY-005
        // is about acting on data that has *aged out*, not about the instant a
        // sensor fell silent.
        h.clear_mqtt().await;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let commands = h
            .mqtt()
            .await
            .into_iter()
            .filter(|m| is_hub_command(&m.topic))
            .count();
        ensure!(
            commands == 0,
            "stale sensor allowed {commands} command publications"
        );
        fault(h, "stale-soil", false).await?;
        fault(h, "clock-skew:0", false).await?;
        wait_lockout(h, None, 200).await?;
        Ok(())
    })
}

pub(super) fn invalid_sensor<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":20.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        fault(h, "invalid-soil:1", true).await?;
        tokio::time::sleep(Duration::from_millis(100)).await;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        h.clear_mqtt().await;
        wait_lockout(h, Some("sensor_fault"), 200).await?;
        for _ in 0..200 {
            let events: i64 =
                sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='sensor_invalid'")
                    .fetch_one(&h.sqlite)
                    .await?;
            if events > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let nulled: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM measurements WHERE kind='soil_moisture' AND value_num IS NULL",
        )
        .fetch_one(&h.sqlite)
        .await?;
        let events: i64 =
            sqlx::query_scalar("SELECT count(*) FROM node_events WHERE kind='sensor_invalid'")
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(
            nulled > 0 && events > 0,
            "invalid soil was not nulled and surfaced: nulled={nulled}, events={events}"
        );
        let commands = h
            .mqtt()
            .await
            .into_iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(
            commands == 0,
            "invalid sensor allowed {commands} water commands"
        );
        Ok(())
    })
}

pub(super) fn clock_unsynced<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        let before: i64 = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        fault(h, "clock-unsync", true).await?;
        h.simulator_post("/sim/restart", json!({})).await?;
        // Reaching the state under test is a precondition, not a hope: a
        // command sent before the restarted Node is connected fails later
        // and further from its cause.
        let mut reached = false;
        for _ in 0..400 {
            let state = h
                .get_json(&format!("{}/sim/state", h.simulator_url))
                .await?;
            if state["connected"] == true && state["clock_synced"] == false {
                reached = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            reached,
            "the restarted Node never came up connected with an unsynchronised clock"
        );
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(600)).await;
        h.clear_mqtt().await;
        let _ = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                json!({"ml":40.0,"mode":"manual"}),
            )
            .await?;
        // The hold lasts the refused command's TTL on the Hub clock, which at
        // --time-scale 3600 is milliseconds of real time: the plant's current
        // lockout field can be set and gone between two polls. The durable
        // record of the hold is what this scenario asserts.
        let mut held = false;
        for _ in 0..400 {
            held = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM plant_events WHERE plant_id='scenario-plant' AND kind='lockout_set' AND json_extract(detail_json,'$.reason')='clock_unsynced')",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if held {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            held,
            "no clock_unsynced hold was recorded for the refused command"
        );
        let rejected = wait_mqtt(
            h,
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload)
                        .is_ok_and(|v| v["data"]["reason"] == "clock_unsynced")
            },
            200,
        )
        .await?;
        ensure!(!rejected.payload.is_empty());
        // Telemetry continues: wait for a new batch rather than read once,
        // so a refusal that came before the next sampling tick is not
        // mistaken for stopped telemetry.
        let mut after = before;
        for _ in 0..400 {
            after = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
                .fetch_one(&h.sqlite)
                .await?;
            if after > before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            after > before,
            "telemetry stopped while the clock was unsynchronised"
        );
        Ok(())
    })
}
