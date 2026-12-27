//! Restarts of the broker and the Hub in the middle of work.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn broker_restart<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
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
        h.stop_service("mosquitto")?;
        // Let the Hub finish what it had already read before sampling.
        // Stopping the broker ends *delivery*; the messages in the ingestion
        // channel are still the Hub's to commit, and at this time scale the
        // few hundred milliseconds that takes is hours of virtual time. The
        // assertion below is an exact equality, so it has to start from a count
        // that is no longer moving for a reason unrelated to the outage.
        let during = wait_batches_settled(h).await?;
        // Well past `max_sample_age` at the overlay's scale: 500 ms is thirty
        // virtual minutes against a fifteen-minute threshold, which is also what
        // makes the lockout below inevitable rather than lucky.
        tokio::time::sleep(Duration::from_millis(500)).await;
        let still: i64 = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(
            still == during,
            "telemetry advanced while the broker was stopped: {during} -> {still}"
        );
        let outage_lockout: Option<String> =
            sqlx::query_scalar("SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'")
                .fetch_one(&h.sqlite)
                .await?;
        h.start_service("mosquitto")?;
        ensure!(
            outage_lockout.is_some(),
            "outage beyond max_sample_age did not lock the plant"
        );
        for _ in 0..300 {
            let after: i64 =
                sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
                    .fetch_one(&h.sqlite)
                    .await?;
            if after > during {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let after: i64 = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(
            after > during,
            "telemetry did not resume after broker restart"
        );
        let duplicates: i64 = sqlx::query_scalar("SELECT count(*) - count(DISTINCT node_id || ':' || batch_id || ':' || sample_index) FROM measurements WHERE sample_index IS NOT NULL").fetch_one(&h.sqlite).await?;
        ensure!(
            duplicates == 0,
            "broker restart corrupted telemetry uniqueness"
        );
        let mut retained_status = false;
        for _ in 0..400 {
            if h.mqtt()
                .await
                .into_iter()
                .any(|m| m.retain && m.topic.ends_with("/status"))
            {
                retained_status = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            retained_status,
            "retained Node status was not redelivered after the broker restart"
        );
        for _ in 0..200 {
            let lockout: Option<String> = sqlx::query_scalar(
                "SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if lockout.is_none() {
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("outage lockout did not auto-clear after telemetry resumed")
    })
}

pub(super) fn restart_mid_command<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        api_ok(
            h,
            Method::PUT,
            "/api/v1/profiles/scenario-profile",
            json!({
                "name":"Restart profile", "target_min_vwc":28.0,
                "target_max_vwc":45.0, "dose_ml":80.0,
                "max_doses_per_cycle":2, "max_daily_ml":500.0,
                "dry_confirm_minutes":30, "cooldown_hours":6.0,
                "absorption_minutes":15, "recovery_delta_vwc":3.0,
                "tank_min_percent":15.0, "command_ttl_seconds":600
            }),
        )
        .await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":42.0,"tank_percent":100.0,"leak":"clear"}),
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
        h.arm_service_fault("hub", "/var/lib/rhizo/fault-exit-after-command-publish")?;
        h.clear_mqtt().await;
        h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
            .await?;
        let published = wait_mqtt(h, |m| m.topic.ends_with("/commands/water"), 500).await?;
        let command: Value = serde_json::from_slice(&published.payload)?;
        let command_id = command["data"]["command_id"]
            .as_str()
            .context("published command_id")?
            .to_owned();
        let requested_ml = command["data"]["requested_ml"]
            .as_f64()
            .context("published requested_ml")?;
        for _ in 0..200 {
            if !h.service_running("hub")? {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            !h.service_running("hub")?,
            "Hub fault hook did not terminate the process"
        );
        // The spy is deliberately *not* cleared here. SAFETY-010 is a claim
        // about both process lifetimes together - "only one command was ever
        // published" - and a window that starts after the restart cannot
        // distinguish a Hub that republished from one that did not, because
        // the count it compares against would be the republished one.
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        for _ in 0..400 {
            let status: Option<String> =
                sqlx::query_scalar("SELECT status FROM commands WHERE command_id=?")
                    .bind(&command_id)
                    .fetch_optional(&h.sqlite)
                    .await?;
            if status.as_deref() == Some("completed") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let publications = h
            .mqtt()
            .await
            .into_iter()
            .filter(|m| m.topic.ends_with("/commands/water"))
            .count();
        ensure!(
            publications == 1,
            "SAFETY-010: {publications} water commands were published across the crash and the \
             restart, and exactly one may ever be"
        );
        let row: (String, i64, f64) = sqlx::query_as(
            "SELECT c.status,count(w.watering_event_id),coalesce(sum(w.delivered_ml),0) FROM commands c LEFT JOIN watering_events w ON w.command_id=c.command_id WHERE c.command_id=? GROUP BY c.status",
        )
        .bind(&command_id)
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            row.0 == "completed" && row.1 == 1 && (row.2 - requested_ml).abs() < 0.01,
            "late result did not settle exactly once: {row:?}"
        );
        let state: (String, Option<i64>) = sqlx::query_as(
            "SELECT state,wait_until FROM irrigation_state WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            state.0 == "wait_for_absorption" && state.1.is_some(),
            "restart lost absorption state: {state:?}"
        );
        Ok(())
    })
}

pub(super) fn restart_mid_absorption<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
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
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/water",
            json!({"ml":40.0,"mode":"manual"}),
        )
        .await?;
        let mut before = None;
        for _ in 0..300 {
            let state: Option<(String, Option<i64>, i64)> = sqlx::query_as(
                "SELECT state,wait_until,doses_this_cycle FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_optional(&h.sqlite)
            .await?;
            if state
                .as_ref()
                .is_some_and(|row| row.0 == "wait_for_absorption")
            {
                before = state;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let before = before.context("plant never entered absorption wait")?;
        ensure!(before.1.is_some(), "absorption wait had no deadline");
        h.stop_service("hub")?;
        let stopped: (String, Option<i64>, i64) = sqlx::query_as(
            "SELECT state,wait_until,doses_this_cycle FROM irrigation_state WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(stopped == before, "stopping Hub changed persisted state");
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        let restored: (String, Option<i64>, i64) = sqlx::query_as(
            "SELECT state,wait_until,doses_this_cycle FROM irrigation_state WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            restored == before,
            "restart did not restore exact wait state"
        );
        for _ in 0..400 {
            let state: String = sqlx::query_scalar(
                "SELECT state FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if state == "normal" {
                let events: i64 = sqlx::query_scalar(
                    "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant'",
                )
                .fetch_one(&h.sqlite)
                .await?;
                ensure!(events == 1, "restart changed the completed dose count");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("restored absorption cycle did not complete normally")
    })
}
