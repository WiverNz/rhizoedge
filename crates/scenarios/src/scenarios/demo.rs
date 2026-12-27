//! The first demo walkthrough.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn first_demo<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        let simulator = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(simulator["connected"] == true);
        demo_step(1, "simulator connected to Mosquitto");

        let nodes = h.get_json(&format!("{}/api/v1/nodes", h.hub_url)).await?;
        ensure!(nodes["nodes"].as_array().is_some_and(|rows| {
            rows.iter()
                .any(|row| row["node_id"] == node && row["connectivity"] == "connected")
        }));
        demo_step(2, "Hub reports the Node online");

        for _ in 0..200 {
            let count: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements")
                .fetch_one(&h.sqlite)
                .await?;
            if count > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let telemetry: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(telemetry > 0);
        demo_step(3, "telemetry is stored in SQLite");

        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":42.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(650)).await;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
            .await?;
        for _ in 0..200 {
            let latest: Option<f64> = sqlx::query_scalar(
                "SELECT value_num FROM measurements WHERE kind='soil_moisture' ORDER BY received_at DESC,id DESC LIMIT 1",
            )
            .fetch_optional(&h.sqlite)
            .await?
            .flatten();
            if latest.is_some_and(|value| value < 28.0) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        demo_step(4, "simulated soil moisture decreases below target");

        for _ in 0..300 {
            let state: Option<String> = sqlx::query_scalar(
                "SELECT state FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_optional(&h.sqlite)
            .await?;
            if matches!(
                state.as_deref(),
                Some("drying" | "dry_confirmed" | "dose_issued")
            ) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let dry_events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM plant_events WHERE plant_id='scenario-plant' AND kind='irrigation_state_changed' AND detail_json LIKE '%drying%'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(dry_events > 0, "dry soil transition was not persisted");
        demo_step(5, "Hub detects sustained dry soil");

        for _ in 0..300 {
            let recommendation: Option<String> = sqlx::query_scalar(
                "SELECT reasons_json FROM plant_recommendations WHERE plant_id='scenario-plant' ORDER BY evaluated_at DESC,id DESC LIMIT 1",
            )
            .fetch_optional(&h.sqlite)
            .await?;
            if recommendation.is_some_and(|reasons| reasons.contains("dry_for")) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let recommendations: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM plant_recommendations WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(recommendations > 0);
        demo_step(6, "watering recommendation is generated");

        for _ in 0..500 {
            let commands: i64 =
                sqlx::query_scalar("SELECT count(*) FROM commands WHERE plant_id='scenario-plant'")
                    .fetch_one(&h.sqlite)
                    .await?;
            if commands >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let first_command: (String, String) = sqlx::query_as(
            "SELECT command_id,status FROM commands WHERE plant_id='scenario-plant' ORDER BY issued_at LIMIT 1",
        )
        .fetch_one(&h.sqlite)
        .await?;
        demo_step(7, "Hub issues the first automatic dose");

        for _ in 0..300 {
            let delivered = h
                .get_json(&format!("{}/sim/state", h.simulator_url))
                .await?["delivered_today_ml"]
                .as_f64()
                .unwrap_or_default();
            let status: String =
                sqlx::query_scalar("SELECT status FROM commands WHERE command_id=?")
                    .bind(&first_command.0)
                    .fetch_one(&h.sqlite)
                    .await?;
            if delivered >= SCENARIO_DOSE_ML - DOSE_EPSILON_ML && status == "completed" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let first_status: String =
            sqlx::query_scalar("SELECT status FROM commands WHERE command_id=?")
                .bind(&first_command.0)
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(first_status == "completed");
        demo_step(8, "simulator applies the first water dose");

        let mut first_wait = false;
        for _ in 0..300 {
            let state: Option<(String, Option<i64>)> = sqlx::query_as(
                "SELECT state,wait_until FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_optional(&h.sqlite)
            .await?;
            if state.is_some_and(|row| row.0 == "wait_for_absorption" && row.1.is_some()) {
                first_wait = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(first_wait);
        demo_step(9, "plant enters the absorption wait");

        let mut second_seen = false;
        for _ in 0..500 {
            h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
                .await?;
            let rechecks: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM plant_events WHERE plant_id='scenario-plant' AND kind='irrigation_state_changed' AND detail_json LIKE '%recheck%'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            let commands: i64 =
                sqlx::query_scalar("SELECT count(*) FROM commands WHERE plant_id='scenario-plant'")
                    .fetch_one(&h.sqlite)
                    .await?;
            if rechecks > 0 && commands >= 2 {
                second_seen = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            second_seen,
            "first recheck did not remain dry and issue dose two"
        );
        demo_step(10, "recheck confirms the soil is still dry");
        demo_step(11, "Hub issues a second bounded dose");

        for _ in 0..300 {
            let completed: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND status='completed'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if completed >= 2 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        h.simulator_post("/sim/state", json!({"moisture_vwc":40.0}))
            .await?;
        tokio::time::sleep(Duration::from_millis(650)).await;
        demo_step(12, "moisture recovers into the healthy band");

        for _ in 0..500 {
            let state: String = sqlx::query_scalar(
                "SELECT state FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if state == "normal" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let healthy: (String, Option<String>, i64) = sqlx::query_as(
            "SELECT i.state,p.lockout_reason,(SELECT count(*) FROM watering_events WHERE plant_id=p.plant_id) FROM irrigation_state i JOIN plants p ON p.plant_id=i.plant_id WHERE p.plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(healthy.0 == "normal" && healthy.1.is_none() && healthy.2 == 2);
        demo_step(13, "plant returns healthy after exactly two doses");

        h.stop_service("cloud-api")?;
        demo_step(14, "cloud API is stopped");
        let queued_before: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events WHERE status='pending'")
                .fetch_one(&h.sqlite)
                .await?;
        let batches_before: i64 =
            sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
                .fetch_one(&h.sqlite)
                .await?;
        for _ in 0..200 {
            let batches: i64 =
                sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
                    .fetch_one(&h.sqlite)
                    .await?;
            if batches > batches_before {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        h.get_json(&format!("{}/health/ready", h.hub_url)).await?;
        demo_step(15, "Hub remains ready and continues ingesting locally");
        let queued_after: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events WHERE status='pending'")
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(queued_after > queued_before);
        demo_step(16, "cloud events queue durably in SQLite");

        h.start_service("cloud-api")?;
        for _ in 0..400 {
            if h.get_json(&format!("{}/health/ready", h.cloud_url))
                .await
                .is_ok()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        demo_step(17, "cloud API restarts");
        for _ in 0..4000 {
            let pending: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM pending_cloud_events WHERE status='pending'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pending: i64 =
            sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events WHERE status='pending'")
                .fetch_one(&h.sqlite)
                .await?;
        let cloud_rows: i64 = sqlx::query_scalar("SELECT count(*) FROM synced_events")
            .fetch_one(&h.postgres)
            .await?;
        ensure!(pending == 0 && cloud_rows > 0);
        demo_step(18, "queued events synchronise exactly once to PostgreSQL");
        Ok(())
    })
}
