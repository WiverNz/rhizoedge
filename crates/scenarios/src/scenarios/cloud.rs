//! The optional Cloud: outages and independence from local control.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn cloud_unavailable<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        h.stop_service("cloud-api")?;
        full_watering_cycle(h).await?;
        let ready = h.get_json(&format!("{}/health/ready", h.hub_url)).await?;
        ensure!(
            ready["status"] == "ready",
            "Hub became unready without cloud"
        );
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events")
            .fetch_one(&h.sqlite)
            .await?;
        let measurements: i64 = sqlx::query_scalar("SELECT count(*) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(
            pending > 0 && measurements > 0,
            "local ingestion/outbox did not operate with cloud down"
        );
        Ok(())
    })
}

pub(super) fn cloud_independence<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let with_cloud = cloud_safety_run(h).await?;
        h.reset_scenario().await?;
        h.stop_service("cloud-api")?;
        let without_cloud = cloud_safety_run(h).await?;
        ensure!(
            with_cloud == without_cloud,
            "cloud availability changed commands or lockouts: up={with_cloud:?}, down={without_cloud:?}"
        );
        ensure!(
            !with_cloud.0.is_empty() && with_cloud.1 == vec!["leak"],
            "differential fixture exercised no command or lockout"
        );
        Ok(())
    })
}

pub(super) fn cloud_outage_recovery<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        h.stop_service("cloud-api")?;
        h.stop_service("node-simulator")?;
        sqlx::query("DELETE FROM pending_cloud_events")
            .execute(&h.sqlite)
            .await?;
        for index in 0..500 {
            api_ok(
                h,
                Method::POST,
                "/api/v1/plants",
                json!({
                    "plant_id":format!("cloud-{index:03}"),
                    "name":format!("Cloud load {index}"),
                    "profile_id":"default", "pot_volume_ml":2000.0
                }),
            )
            .await?;
        }
        h.stop_service("hub")?;
        // Plant creation can legitimately trigger recommendation/state events
        // on the concurrent control loop. Freeze the documented outage at the
        // first 500 Hub-emitted ledger entries so the recovery cardinality is
        // deterministic rather than scheduler-dependent.
        sqlx::query(
            "DELETE FROM pending_cloud_events WHERE event_id NOT IN (SELECT event_id FROM pending_cloud_events ORDER BY created_at,event_id LIMIT 500)",
        )
        .execute(&h.sqlite)
        .await?;
        // The plants were load generators, not recovery subjects. Remove them
        // while the Hub is stopped so restarting the control loop cannot add
        // scheduler-dependent state-change events to the frozen outbox.
        sqlx::query("DELETE FROM plant_lockouts")
            .execute(&h.sqlite)
            .await?;
        sqlx::query("DELETE FROM plants").execute(&h.sqlite).await?;
        let emitted: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(
            emitted == 500,
            "expected exactly 500 emitted events, got {emitted}"
        );
        let sample: (String, String, String, i64) = sqlx::query_as(
            "SELECT event_id,kind,payload_json,created_at FROM pending_cloud_events ORDER BY created_at,event_id LIMIT 1",
        )
        .fetch_one(&h.sqlite)
        .await?;
        // The exact identities being recovered, captured before the Hub is
        // restarted. Counting *all* of `synced_events` afterwards would fold in
        // whatever the restarted Hub legitimately emits about itself - Node
        // status, config, connectivity - and turn "exactly once" into "exactly
        // 500", which is a different and false claim. Exactly-once is a
        // statement about these identities, so these are what get counted.
        let recovering: Vec<String> =
            sqlx::query_scalar("SELECT event_id FROM pending_cloud_events")
                .fetch_all(&h.sqlite)
                .await?;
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
        h.get_json(&format!("{}/health/ready", h.cloud_url))
            .await
            .context("cloud did not become ready for recovery")?;
        sqlx::query(
            "UPDATE pending_cloud_events SET status='pending',attempts=0,next_attempt_at=0,last_error=NULL",
        )
        .execute(&h.sqlite)
        .await?;
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        for _ in 0..8000 {
            let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events")
                .fetch_one(&h.sqlite)
                .await?;
            if pending == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let pending: i64 = sqlx::query_scalar("SELECT count(*) FROM pending_cloud_events")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(pending == 0, "cloud outbox did not drain: {pending} remain");
        let (rows, distinct): (i64, i64) = sqlx::query_as(
            "SELECT count(*),count(DISTINCT event_id) FROM synced_events WHERE hub_id='home-01' AND event_id::text = ANY($1)",
        )
        .bind(&recovering)
        .fetch_one(&h.postgres)
        .await?;
        ensure!(
            rows == emitted && distinct == emitted,
            "PostgreSQL ledger mismatch for the recovered events: rows={rows}, \
             distinct={distinct}, emitted={emitted}"
        );
        let occurred_at = chrono::DateTime::from_timestamp_millis(sample.3)
            .context("outbox timestamp outside chrono range")?
            .to_rfc3339();
        let payload: Value = serde_json::from_str(&sample.2)?;
        let (status, response) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/hubs/home-01/events", h.cloud_url),
                json!({"events":[{
                    "event_id":sample.0, "kind":sample.1, "occurred_at":occurred_at,
                    "node_id":payload.get("node_id"), "plant_id":payload.get("plant_id"),
                    "payload":payload
                }]}),
            )
            .await?;
        ensure!(
            status.is_success() && response["results"][0]["status"] == "duplicate",
            "re-POST was not duplicate: {status} {response}"
        );
        let after: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM synced_events WHERE hub_id='home-01' AND event_id::text = ANY($1)",
        )
        .bind(&recovering)
        .fetch_one(&h.postgres)
        .await?;
        ensure!(after == rows, "duplicate re-POST created a PostgreSQL row");
        Ok(())
    })
}
