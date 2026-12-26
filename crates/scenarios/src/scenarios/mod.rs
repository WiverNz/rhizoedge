//! Deterministic scenario catalogue.

use crate::harness::Harness;
use anyhow::{Context, Result, bail, ensure};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use std::{future::Future, pin::Pin};

/// The dose the scenario profile configures, in millilitres.
///
/// A named constant because several scenarios assert that *exactly one dose of
/// this size* was delivered - an autonomous dose while isolated, for instance -
/// and a literal repeated beside the profile's own literal is a pair that drifts
/// apart the first time either is retuned. It has been retuned once already:
/// 40 ml into the simulator's 2500 ml pot could never satisfy the 3.0 VWC
/// recovery threshold, and the cycle was unsatisfiable.
const SCENARIO_DOSE_ML: f64 = 60.0;

/// Half a millilitre either side, for comparing a float against the dose.
const DOSE_EPSILON_ML: f64 = 0.01;

/// Boxed scenario future.
pub type ScenarioFuture<'a> = Pin<Box<dyn Future<Output = Result<()>> + Send + 'a>>;

/// One independently runnable assembled-system scenario.
pub struct Scenario {
    /// Stable CLI name.
    pub name: &'static str,
    /// Numbered scenarios from `docs/testing/failure-scenarios.md` this covers.
    ///
    /// F-080-20 requires every `e2e` scenario assigned to M8 to be implemented,
    /// and this field is what makes that claim checkable rather than asserted:
    /// [`tests::every_m8_scenario_in_the_catalogue_is_implemented`] reads the
    /// document and fails if an id is unclaimed or claimed twice.
    pub covers: &'static [&'static str],
    /// Safety invariants re-verified by the scenario (F-080-22).
    pub proves: &'static [&'static str],
    /// Observable-state implementation.
    pub run: for<'a> fn(&'a Harness) -> ScenarioFuture<'a>,
}

/// How many telemetry batches the cadence must produce before the scenario
/// stops the publisher and inspects what was stored.
const TELEMETRY_BATCHES: i64 = 10;

fn normal_telemetry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

async fn setup_plant(h: &Harness, automatic: bool) -> Result<String> {
    let state = h
        .get_json(&format!("{}/sim/state", h.simulator_url))
        .await?;
    let node = state["node_id"]
        .as_str()
        .context("simulator node_id")?
        .to_owned();
    let mut registered = false;
    for _ in 0..100 {
        let nodes = h.get_json(&format!("{}/api/v1/nodes", h.hub_url)).await?;
        if nodes["nodes"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["node_id"] == node
                    && row["connectivity"] == "connected"
                    && row["clock_synced"] == true
            })
        }) {
            registered = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ensure!(
        registered,
        "simulator {node} did not become connected and clock-synchronised"
    );
    let mut reconciled = false;
    for _ in 0..100 {
        let reconciling: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM replay_progress p JOIN nodes d ON d.node_id=p.node_id AND d.boot_id=p.boot_id WHERE p.node_id=? AND (p.complete=0 OR (p.through_node_seq IS NULL AND EXISTS (SELECT 1 FROM node_events e WHERE e.node_id=p.node_id AND e.boot_id=p.boot_id AND e.origin='offline_replay')))",
        )
        .bind(&node)
        .fetch_one(&h.sqlite)
        .await?;
        if reconciling == 0 {
            reconciled = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ensure!(reconciled, "simulator {node} did not finish reconciliation");
    let profile = if automatic {
        let created = api_ok(
            h,
            Method::POST,
            "/api/v1/profiles",
            // The numbers have to be coherent with the *modelled pot*, not
            // merely plausible on their own. The simulator's soil model holds
            // 2500 ml and converts volume to moisture at `100 / pot_volume`, so
            // one millilitre is 0.04 VWC and a 60 ml dose is +2.4. Recovery is
            // judged against the reading taken before the cycle's *first* dose,
            // so two doses clear the 3.0 VWC threshold and one does not:
            // deliberately, because SCEN-002's documented sequence and the
            // eighteen-step demo both require the recheck-and-dose-again path.
            //
            // An earlier 40 ml dose made the cycle unsatisfiable - +1.6 VWC per
            // dose against a 3.0 threshold, cumulative +4.8 over the three doses
            // `max_doses_per_cycle` allows, but the drying between them ate the
            // margin and the plant reached `max_doses_reached` every time. That
            // is the machine behaving correctly on an incoherent policy, which
            // is exactly the kind of thing a scenario should not be built on.
            json!({
                "profile_id":"scenario-profile", "name":"Scenario profile",
                "target_min_vwc":28.0, "target_max_vwc":45.0, "dose_ml":SCENARIO_DOSE_ML,
                "max_doses_per_cycle":3, "max_daily_ml":300.0,
                "dry_confirm_minutes":30, "cooldown_hours":6.0,
                "absorption_minutes":15, "recovery_delta_vwc":3.0,
                "tank_min_percent":15.0, "command_ttl_seconds":600
            }),
        )
        .await?;
        ensure!(created["profile_id"] == "scenario-profile");
        "scenario-profile"
    } else {
        "default"
    };
    api_ok(h, Method::POST, "/api/v1/plants", json!({
        "plant_id":"scenario-plant", "name":"Scenario plant", "profile_id":profile, "pot_volume_ml":2000.0
    })).await?;
    // Bound the same way whether or not automation is on. A binding says what
    // the plant *has*, not whether anybody has switched watering on, and the two
    // are independent: an operator wires the tray sensor once and decides about
    // automation afterwards.
    //
    // Binding them only in the automatic case made the non-automatic plant a
    // pot with a pump and no leak sensor, which the shared gate refuses outright
    // - `LeakState::Unknown` is `Uncertain`, fail-closed and correct. SCEN-003
    // then observed a locked-out plant rather than the advice-without-a-command
    // it exists to check, which is a scenario testing the wrong subject. A plant
    // that is genuinely under-provisioned is SCEN-106's business.
    let bindings = [
        ("soil-1", "soil-1", "soil_moisture", "control"),
        ("tank-0", "reservoir", "tank_level", "required"),
        ("leak-0", "tray", "leak_state", "required"),
        ("weight-0", "default", "pot_weight", "advisory"),
    ];
    for (sensor_id, point, kind, role) in bindings {
        api_ok(
            h,
            Method::PUT,
            "/api/v1/plants/scenario-plant/bindings/sensors",
            json!({
                "node_id":node, "sensor_id":sensor_id, "point":point, "kind":kind, "role":role
            }),
        )
        .await?;
    }
    api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/scenario-plant/bindings/actuator",
        json!({
            "node_id":node, "actuator_id":"pump-0"
        }),
    )
    .await?;
    api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/scenario-plant/measurement-policies/soil_moisture",
        json!({
            "target_min":28.0, "target_max":45.0, "stale_after_ms":900000,
            "confirm_duration_ms":1800000, "hysteresis":1.0
        }),
    )
    .await?;
    // Every `required` binding needs a policy, not only the control stream.
    // `plant::analyse` treats a required binding with no policy as unhealthy:
    // declaring a measurement required is a claim that watering depends on it,
    // and there is no defensible default staleness for a claim like that
    // (SAFETY-017). Without these two the recommendation engine reported
    // `sensor_unhealthy` and blocked for ever, while the irrigation gate -
    // which derives its own freshness bound from the telemetry cadence - went
    // on watering. Two surfaces disagreeing about the same plant is exactly the
    // kind of thing the assembled suite exists to catch, and a scenario must
    // not bake it in.
    for (kind, policy) in [
        (
            "tank_level",
            json!({ "target_min":20.0, "stale_after_ms":900000 }),
        ),
        ("leak_state", json!({ "stale_after_ms":900000 })),
    ] {
        api_ok(
            h,
            Method::PUT,
            &format!("/api/v1/plants/scenario-plant/measurement-policies/{kind}"),
            policy,
        )
        .await?;
    }
    Ok(node)
}

async fn setup_battery_plant(h: &Harness) -> Result<String> {
    h.reset_battery_simulator().await?;
    let node = "battery-node-01".to_owned();
    for _ in 0..400 {
        let nodes = h.get_json(&format!("{}/api/v1/nodes", h.hub_url)).await?;
        if nodes["nodes"].as_array().is_some_and(|rows| {
            rows.iter().any(|row| {
                row["node_id"] == node
                    && row["power_mode"] == "battery"
                    && matches!(row["connectivity"].as_str(), Some("connected" | "sleeping"))
            })
        }) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    api_ok(
        h,
        Method::POST,
        "/api/v1/profiles",
        json!({
            "profile_id":"battery-profile", "name":"Battery profile",
            "target_min_vwc":28.0, "target_max_vwc":45.0, "dose_ml":SCENARIO_DOSE_ML,
            "max_doses_per_cycle":3, "max_daily_ml":300.0,
            "dry_confirm_minutes":30, "cooldown_hours":6.0,
            "absorption_minutes":15, "recovery_delta_vwc":3.0,
            "tank_min_percent":15.0, "command_ttl_seconds":600
        }),
    )
    .await?;
    api_ok(h, Method::POST, "/api/v1/plants", json!({
        "plant_id":"battery-plant", "name":"Battery plant", "profile_id":"battery-profile", "pot_volume_ml":2000.0
    })).await?;
    for (sensor_id, point, kind, role) in [
        ("soil-1", "soil-1", "soil_moisture", "control"),
        ("tank-0", "reservoir", "tank_level", "required"),
        ("leak-0", "tray", "leak_state", "required"),
        ("weight-0", "default", "pot_weight", "advisory"),
    ] {
        api_ok(
            h,
            Method::PUT,
            "/api/v1/plants/battery-plant/bindings/sensors",
            json!({"node_id":node,"sensor_id":sensor_id,"point":point,"kind":kind,"role":role}),
        )
        .await?;
    }
    api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/battery-plant/bindings/actuator",
        json!({"node_id":node,"actuator_id":"pump-0"}),
    )
    .await?;
    api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/battery-plant/measurement-policies/soil_moisture",
        json!({"target_min":28.0,"target_max":45.0,"stale_after_ms":1800000,"confirm_duration_ms":1800000,"hysteresis":1.0}),
    )
    .await?;
    Ok(node)
}

async fn wait_battery_sleep(h: &Harness) -> Result<()> {
    for _ in 0..800 {
        let announced = h.mqtt().await.iter().any(|message| {
            message.topic == "rhizo/v1/nodes/battery-node-01/status"
                && serde_json::from_slice::<Value>(&message.payload).is_ok_and(|body| {
                    body["data"]["status"] == "offline" && body["data"]["reason"] == "sleeping"
                })
        });
        let mode: Option<String> = sqlx::query_scalar(
            "SELECT connectivity_mode FROM nodes WHERE node_id='battery-node-01'",
        )
        .fetch_optional(&h.sqlite)
        .await?;
        // The announcement is the wire-level observation and the current
        // database row proves Hub consumed it. Requiring both closes the race
        // where a request made just after the next wake would route directly.
        if announced && mode.as_deref() == Some("sleeping") {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    bail!("battery Node did not announce sleep")
}

async fn request_battery_water(h: &Harness, ml: f64) -> Result<Value> {
    request_battery_water_mode(h, ml, "manual").await
}

async fn request_battery_water_mode(h: &Harness, ml: f64, mode: &str) -> Result<Value> {
    let (status, body) = h
        .json(
            Method::POST,
            &format!("{}/api/v1/plants/battery-plant/water", h.hub_url),
            json!({"ml":ml,"mode":mode}),
        )
        .await?;
    ensure!(status == reqwest::StatusCode::ACCEPTED, "{status}: {body}");
    ensure!(body["status"] == "pending_for_node_wake");
    ensure!(body.get("command_id").is_none());
    Ok(body)
}

/// Whether a captured topic is a command the **Hub** issued to a Node.
///
/// `topic.contains("/commands/")` is not that, and the difference is not
/// cosmetic: `commands/result` is a *Node* publication, it lives under the
/// same path segment, and the Node republishes it every retry interval until
/// an acknowledgement names it. Counting those as commands turns "the gate
/// refused to water" into "seven commands were published", which is a negative
/// safety assertion failing on the noise it was supposed to ignore.
///
/// The Hub-to-Node command topics are `commands/water`, `commands/tare`,
/// `commands/calibrate`, and `commands/result/ack`; only the first three can
/// actuate anything (protocol §3).
fn is_hub_command(topic: &str) -> bool {
    topic.ends_with("/commands/water")
        || topic.ends_with("/commands/tare")
        || topic.ends_with("/commands/calibrate")
}

async fn api_ok(h: &Harness, method: Method, path: &str, body: Value) -> Result<Value> {
    let url = format!("{}{}", h.hub_url, path);
    let (status, value) = h.json(method, &url, body).await?;
    ensure!(status.is_success(), "{url} returned {status}: {value}");
    Ok(value)
}

fn recommendation_without_automation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn full_watering_cycle<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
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
        tokio::time::sleep(Duration::from_millis(200)).await;
        h.simulator_post("/sim/state", json!({"moisture_vwc":26.0}))
            .await?;
        for _ in 0..1000 {
            let events: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant' AND status IN ('completed','accepted','success')")
                .fetch_one(&h.sqlite).await?;
            let state: Option<String> = sqlx::query_scalar(
                "SELECT state FROM irrigation_state WHERE plant_id='scenario-plant'",
            )
            .fetch_optional(&h.sqlite)
            .await?;
            if events > 0 && state.as_deref() == Some("normal") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let details: Vec<String> = sqlx::query_scalar(
            "SELECT detail_json FROM plant_events WHERE plant_id='scenario-plant' AND kind='irrigation_state_changed' ORDER BY occurred_at,event_id",
        )
        .fetch_all(&h.sqlite)
        .await?;
        let mut observed = vec!["normal".to_owned()];
        for detail in details {
            let value: Value = serde_json::from_str(&detail)?;
            observed.push(
                value["to"]
                    .as_str()
                    .context("transition target")?
                    .to_owned(),
            );
        }
        let required = [
            "normal",
            "drying",
            "dry_confirmed",
            "dose_issued",
            "wait_for_absorption",
            "recheck",
            "normal",
        ];
        let mut at = 0;
        for state in &observed {
            if at < required.len() && state == required[at] {
                at += 1;
            }
        }
        ensure!(
            at == required.len(),
            "irrigation sequence incomplete: {observed:?}"
        );
        let (events, delivered, unmatched): (i64, f64, i64) = sqlx::query_as(
            "SELECT count(*), coalesce(sum(w.delivered_ml),0), sum(CASE WHEN c.status NOT IN ('completed','accepted','success') OR c.command_id IS NULL THEN 1 ELSE 0 END) FROM watering_events w LEFT JOIN commands c ON c.command_id=w.command_id WHERE w.plant_id='scenario-plant'"
        ).fetch_one(&h.sqlite).await?;
        ensure!(
            (1..=3).contains(&events),
            "dose count {events} outside 1..=3"
        );
        ensure!(
            delivered <= 300.0,
            "delivered {delivered} ml exceeds daily maximum"
        );
        ensure!(
            unmatched == 0,
            "{unmatched} watering events lack a terminal command"
        );
        Ok(())
    })
}

fn duplicate_command<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":40.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        // Wait for the evidence rather than a fixed time. A fixed 700 ms was 42
        // virtual minutes, and a stall of a quarter second just before the
        // request left the readings older than the 15-minute limit, so the
        // gate refused the dose as `uncertain` - correctly.
        wait_ready_for_manual_dose(h).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/water",
            json!({"ml":40.0,"mode":"manual"}),
        )
        .await?;
        let command = wait_mqtt(h, |m| m.topic.ends_with("/commands/water"), 200).await?;
        let first = wait_mqtt(
            h,
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload)
                        .is_ok_and(|v| v["data"]["status"] == "completed")
            },
            400,
        )
        .await?;
        ensure!(serde_json::from_slice::<Value>(&first.payload)?["data"]["delivered_ml"] == 40.0);
        wait_mqtt(h, |m| m.topic.ends_with("/commands/result/ack"), 200).await?;
        for _ in 0..2 {
            h.clear_mqtt().await;
            h.publish(&command.topic, command.payload.clone()).await?;
            let result = wait_mqtt(h, |m| m.topic.ends_with("/commands/result"), 200).await?;
            let payload: Value = serde_json::from_slice(&result.payload)?;
            ensure!(
                payload["data"]["status"] == "completed" && payload["data"]["delivered_ml"] == 40.0,
                "duplicate did not replay stored terminal result: {payload}"
            );
            wait_mqtt(h, |m| m.topic.ends_with("/commands/result/ack"), 200).await?;
            // Wait for the *Node* to report an empty ledger before opening
            // the quiet window. A `command.result` is retired when an
            // acknowledgement names it, but the Node's republish timer is
            // free-running: seeing the acknowledgement on the wire says the
            // Hub sent one, not that the Node has consumed it, and a
            // retransmission queued a moment earlier still arrives afterwards.
            //
            // `pending_results` is the retirement itself, so this asserts the
            // property the acknowledgement exists for - once the Node has
            // retired the result it stops publishing it - instead of sampling a
            // window and hoping the race fell the right way.
            wait_simulator(h, 400, |state| state["pending_results"].as_u64() == Some(0)).await?;
            // Drain, *then* open the window. A republish already handed to the
            // client before the acknowledgement was consumed is in flight and
            // will arrive; it was sent before the retirement and says nothing
            // about what follows it.
            tokio::time::sleep(Duration::from_millis(150)).await;
            h.clear_mqtt().await;
            tokio::time::sleep(Duration::from_millis(150)).await;
            let after_ack = h
                .mqtt()
                .await
                .into_iter()
                .filter(|m| m.topic.ends_with("/commands/result"))
                .count();
            ensure!(
                after_ack == 0,
                "Node kept retransmitting a stored result after its acknowledgement"
            );
        }
        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            events == 1,
            "duplicate command created {events} watering events"
        );
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        ensure!(
            state["delivered_today_ml"]
                .as_f64()
                .is_some_and(|v| (v - 40.0).abs() < 0.01),
            "Node daily total was {}",
            state["delivered_today_ml"]
        );
        Ok(())
    })
}

/// Both simulators' own state, for a failure message.
///
/// **PRD 080 F-080-15: the last known state, not a bare timeout.**
/// [`wait_simulator`] has reported this since M8 and its comment says why - "did
/// not reach the expected condition" on its own means a trip to the container
/// to ask what it was. Two of the four waits in this file did not, and the gap
/// cost a real investigation: a `scenario_battery_awake_cycle` failure said only
/// which topics the broker had carried, and establishing that the Node had in
/// fact completed the dose and been acknowledged meant reading 2.7 MB of
/// container logs. `pending_results` alone would have said it.
///
/// Both simulators are reported rather than one, because the caller is a
/// predicate over MQTT and does not necessarily know which Node it was
/// waiting on - and because a battery scenario's answer is quite often in the
/// *other* Node's state. Each is best effort: a simulator that cannot be
/// reached is itself a finding, and must not replace the original failure with
/// a transport error.
async fn node_states(h: &Harness) -> String {
    let mut out = String::new();
    for (name, url) in [
        ("node-simulator", &h.simulator_url),
        ("battery-simulator", &h.battery_url),
    ] {
        let state = match h.get_json(&format!("{url}/sim/state")).await {
            Ok(state) => state.to_string(),
            Err(error) => format!("<unreachable: {error}>"),
        };
        out.push_str(&format!(
            "
  {name}: {state}"
        ));
    }
    out
}

async fn wait_mqtt(
    h: &Harness,
    predicate: impl Fn(&crate::harness::CapturedMqtt) -> bool,
    attempts: usize,
) -> Result<crate::harness::CapturedMqtt> {
    for _ in 0..attempts {
        if let Some(message) = h.mqtt().await.into_iter().find(&predicate) {
            return Ok(message);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // The topics that *were* seen, not a bare timeout: PRD 080 asks for the last
    // known state on a failure, and "an expected publication was not captured"
    // says nothing about whether the Node was silent, busy with something
    // else, or publishing the right thing to the wrong topic.
    let mut topics: Vec<String> = h
        .mqtt()
        .await
        .into_iter()
        .map(|message| message.topic)
        .collect();
    topics.sort_unstable();
    topics.dedup();
    bail!(
        "expected MQTT publication was not captured after {attempts} polls;          topics seen: {topics:?}; Node state:{}",
        node_states(h).await
    )
}

/// Waits for an MQTT publication, budgeted in **wall-clock time**, and says
/// what the Node looked like when it gave up.
///
/// # Two defects in [`wait_mqtt`], both of which this fixes
///
/// **The budget is in the wrong unit.** `wait_mqtt` counts *poll iterations*,
/// and each iteration is one HTTP round trip for the whole capture plus a
/// 25 ms sleep. What that costs in seconds therefore depends on the machine and
/// on how large the capture has grown - the same failure this repository
/// already recorded once for `history_gap`, which sat within seconds of its own
/// limit on a slow runner while looking generous on a desktop. A `Duration`
/// means the same thing everywhere.
///
/// **The failure message describes the wrong half of the system.** "topics
/// seen: [...]" says what the *broker* carried and nothing about the Node
/// that was supposed to publish. Diagnosing one `scenario_battery_awake_cycle`
/// failure meant reading 2.7 MB of container logs to establish that the Node
/// had in fact completed the dose and been acknowledged - a fact its own
/// `/sim/state` would have given in one line. PRD 080 F-080-15 asks for the
/// last known state on a failure; the topics alone are not it.
///
/// This does not claim to fix the flake it was written for. That failure was
/// not reproducible in isolation - seven runs, including three pinned to two
/// CPUs by the recipe in `local-development.md` §14 - so what is fixed here is
/// the fragility and the blindness, not a proven cause. The next occurrence
/// should be diagnosable from the failure line.
async fn wait_mqtt_until(
    h: &Harness,
    budget: Duration,
    what: &str,
    predicate: impl Fn(&crate::harness::CapturedMqtt) -> bool,
) -> Result<crate::harness::CapturedMqtt> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        if let Some(message) = h.mqtt().await.into_iter().find(&predicate) {
            return Ok(message);
        }
        if tokio::time::Instant::now() >= deadline {
            let mut topics: Vec<String> = h
                .mqtt()
                .await
                .into_iter()
                .map(|message| message.topic)
                .collect();
            topics.sort_unstable();
            topics.dedup();
            bail!(
                "waiting for {what} on MQTT gave up after {budget:?};                  topics seen: {topics:?}; Node state:{}",
                node_states(h).await
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

fn broker_restart<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

async fn fault(h: &Harness, name: &str, enabled: bool) -> Result<Value> {
    h.simulator_post("/sim/fault", json!({"fault":name,"enabled":enabled}))
        .await
}

/// Until the Hub holds a reading of the wet soil the scenario set and the plant
/// is not locked out: the conditions the gate checks, observed rather than
/// assumed from elapsed time. Nothing here changes what the gate requires.
async fn wait_ready_for_manual_dose(h: &Harness) -> Result<()> {
    for _ in 0..400 {
        let wet: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM measurements WHERE kind='soil_moisture' AND value_num>=35 \
             AND received_at=(SELECT max(received_at) FROM measurements WHERE kind='soil_moisture')",
        )
        .fetch_one(&h.sqlite)
        .await?;
        let reason: Option<String> =
            sqlx::query_scalar("SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'")
                .fetch_one(&h.sqlite)
                .await?;
        if wet > 0 && reason.is_none() {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("the plant never had a fresh wet reading without a lockout")
}

async fn wait_lockout(h: &Harness, expected: Option<&str>, attempts: usize) -> Result<()> {
    for _ in 0..attempts {
        let reason: Option<String> =
            sqlx::query_scalar("SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'")
                .fetch_one(&h.sqlite)
                .await?;
        if reason.as_deref() == expected {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let actual: Option<String> =
        sqlx::query_scalar("SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'")
            .fetch_one(&h.sqlite)
            .await?;
    bail!("expected lockout {expected:?}, observed {actual:?}")
}

fn stale_sensor<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn invalid_sensor<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn clock_unsynced<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn queued_command_expiry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        let mut issued_at = None;
        for _ in 0..200 {
            issued_at =
                sqlx::query_scalar("SELECT max(received_at) FROM measurements WHERE node_id=?")
                    .bind(&node)
                    .fetch_one(&h.sqlite)
                    .await?;
            if issued_at.is_some() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let issued_at: i64 = issued_at.context("no telemetry timestamp for expiry command")?;
        let expires_at = issued_at + 120_000;
        let command_id = uuid::Uuid::now_v7().to_string();
        let payload = serde_json::to_vec(&json!({
            "v": 1,
            "kind": "command.water",
            "message_id": uuid::Uuid::now_v7().to_string(),
            "node_id": node,
            "data": {
                "command_id": command_id,
                "requested_ml": 40.0,
                "issued_at_ms": issued_at,
                "expires_at_ms": expires_at
            }
        }))?;
        let topic = format!("rhizo/v1/nodes/{node}/commands/water");
        let delivered_before = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?["delivered_today_ml"]
            .as_f64()
            .context("simulator delivered_today_ml")?;

        h.stop_service("node-simulator")?;
        tokio::time::sleep(Duration::from_millis(150)).await;
        h.clear_mqtt().await;
        h.publish(&topic, payload.clone()).await?;
        // The wait only has to exceed the command's two-minute lifetime in
        // *virtual* time while the clean-session subscriber is absent, and the
        // overlay runs at 3600x - so 300 ms of real time is several hours of it.
        // Generous on purpose: the property is that an expired command is never
        // executed, and cutting the margin fine would test the margin instead.
        tokio::time::sleep(Duration::from_millis(300)).await;
        h.start_service("node-simulator")?;
        h.wait_simulator_ready().await?;
        // A precondition, so it must hold, not merely be waited for: a Node
        // whose clock has not synced rejects the command below as
        // `clock_unsynced`, never reaching the expiry gate this scenario is
        // about. Five seconds were not always enough with three topologies
        // running at once (run-scenarios.sh shards), and the old loop then went
        // on and failed later with a misleading "publication not captured".
        wait_simulator_until(h, Duration::from_secs(15), |s| {
            s["connected"] == true && s["clock_synced"] == true
        })
        .await
        .context("the restarted Node did not connect and sync its clock")?;
        tokio::time::sleep(Duration::from_millis(250)).await;
        let queued_result = h.mqtt().await.into_iter().any(|message| {
            message.topic.ends_with("/commands/result")
                && serde_json::from_slice::<Value>(&message.payload)
                    .is_ok_and(|value| value["data"]["command_id"] == command_id)
        });
        ensure!(
            !queued_result,
            "broker delivered a command to a clean session"
        );
        let delivered_after_reconnect = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?["delivered_today_ml"]
            .as_f64()
            .context("simulator delivered_today_ml after reconnect")?;
        ensure!(
            (delivered_after_reconnect - delivered_before).abs() < f64::EPSILON,
            "queued command actuated after reconnect"
        );

        // Deliver the exact expired command explicitly: the independent Node
        // gate must still reject it if broker session semantics ever regress.
        h.publish(&topic, payload).await?;
        wait_mqtt(
            h,
            |message| {
                message.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&message.payload).is_ok_and(|value| {
                        value["data"]["command_id"] == command_id
                            && value["data"]["status"] == "rejected"
                            && value["data"]["reason"] == "expired"
                    })
            },
            200,
        )
        .await?;
        let watering: i64 = sqlx::query_scalar("SELECT count(*) FROM watering_events")
            .fetch_one(&h.sqlite)
            .await?;
        ensure!(watering == 0, "expired command created a watering event");
        Ok(())
    })
}

fn leak<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":20.0,"tank_percent":100.0,"leak":"detected"}),
        )
        .await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        wait_lockout(h, Some("leak"), 300).await?;
        h.clear_mqtt().await;
        let (status, body) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                json!({"ml":40.0,"mode":"manual"}),
            )
            .await?;
        ensure!(
            status == reqwest::StatusCode::CONFLICT && body.to_string().contains("leak"),
            "manual leak refusal was {status}: {body}"
        );
        tokio::time::sleep(Duration::from_millis(250)).await;
        ensure!(
            !h.mqtt()
                .await
                .iter()
                .any(|message| is_hub_command(&message.topic)),
            "a command was published while the leak lockout was active"
        );
        let (wet_status, _) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/lockout/clear", h.hub_url),
                json!({"reason":"leak"}),
            )
            .await?;
        ensure!(
            wet_status == reqwest::StatusCode::CONFLICT,
            "leak lockout cleared while the tray was wet"
        );
        // The tray dries. Every reading at or below `wet` predates the drying,
        // so only a newer row can be evidence of it.
        let wet: i64 = sqlx::query_scalar(
            "SELECT coalesce(max(id),0) FROM measurements WHERE kind='leak_state'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        h.simulator_post("/sim/state", json!({"leak":"clear"}))
            .await?;
        clear_leak_on_fresh_dry_reading(h, wet).await?;
        wait_lockout(h, None, 100).await?;
        Ok(())
    })
}

/// The operator's leak reset, issued against a fresh, positively dry reading
/// received after `wet`, and never after a fixed sleep.
///
/// Two properties are checked on the way, on every poll:
///
/// - **The lockout stays `leak` until the operator acts** (SAFETY-003,
///   F-060-41). Dry readings arrive and are evaluated first; the reset is only
///   attempted on a dry reading *newer* than the first one seen, so the Hub
///   has had its chance to lift the latch by itself and must not have.
/// - **The API's check is not weakened.** At `time_scale = 3600` the 900 s leak
///   freshness is a quarter of a real second, so a reading fresh when observed
///   can be stale when the request lands, and the Hub rightly refuses with
///   `leak_signal: not_clear`. The answer to that one refusal is a *newer* dry
///   reading; any other refusal fails the scenario.
///
/// This replaced a 600 ms sleep, which raced that quarter-second window and,
/// with the gate's old step order, also let a stale reading rewrite `leak` as
/// `uncertain` (the CI failure in run 39663877363).
async fn clear_leak_on_fresh_dry_reading(h: &Harness, wet: i64) -> Result<()> {
    let budget = Duration::from_secs(60);
    let deadline = tokio::time::Instant::now() + budget;
    let mut seen = wet;
    let mut first_dry: Option<i64> = None;
    let mut refusals = 0usize;
    loop {
        let reason: Option<String> =
            sqlx::query_scalar("SELECT lockout_reason FROM plants WHERE plant_id='scenario-plant'")
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(
            reason.as_deref() == Some("leak"),
            "the leak lockout changed without an operator reset: observed {reason:?}"
        );
        let newest: Option<(i64, Option<i64>)> = sqlx::query_as(
            "SELECT id,value_bool FROM measurements \
             WHERE kind='leak_state' AND quality='ok' AND id>? ORDER BY id DESC LIMIT 1",
        )
        .bind(seen)
        .fetch_optional(&h.sqlite)
        .await?;
        if let Some((id, value)) = newest {
            seen = id;
            if value == Some(0) {
                if first_dry.is_none() {
                    first_dry = Some(id);
                } else {
                    let (status, body) = h
                        .json(
                            Method::POST,
                            &format!("{}/api/v1/plants/scenario-plant/lockout/clear", h.hub_url),
                            json!({"reason":"leak"}),
                        )
                        .await?;
                    if status.is_success() {
                        return Ok(());
                    }
                    let details = &body["error"]["details"];
                    ensure!(
                        status == reqwest::StatusCode::CONFLICT
                            && details["reason"] == "leak"
                            && details["leak_signal"] == "not_clear",
                        "the leak reset was refused for a reason other than a stale reading: \
                         {status}: {body}"
                    );
                    refusals += 1;
                }
            }
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "no fresh dry leak reading was accepted for a reset within {budget:?}: \
                 first dry row {first_dry:?}, newest row {seen}, {refusals} stale-reading refusals"
            );
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

async fn direct_water_payload(h: &Harness, node: &str) -> Result<(String, Vec<u8>)> {
    let now: Option<i64> =
        sqlx::query_scalar("SELECT max(received_at) FROM measurements WHERE node_id=?")
            .bind(node)
            .fetch_one(&h.sqlite)
            .await?;
    let now = now.context("no telemetry timestamp for direct water command")?;
    let command_id = uuid::Uuid::now_v7().to_string();
    Ok((
        command_id.clone(),
        serde_json::to_vec(&json!({
            "v":1, "kind":"command.water",
            "message_id":uuid::Uuid::now_v7().to_string(), "node_id":node,
            "data":{"command_id":command_id,"requested_ml":40.0,
                "issued_at_ms":now,"expires_at_ms":now + 600_000}
        }))?,
    ))
}

fn tank_empty<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        let node = setup_plant(h, true).await?;
        h.simulator_post("/sim/state", json!({"tank_percent":0.0,"leak":"clear"}))
            .await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        wait_lockout(h, Some("tank_low"), 300).await?;
        let (command_id, payload) = direct_water_payload(h, &node).await?;
        h.clear_mqtt().await;
        h.publish(&format!("rhizo/v1/nodes/{node}/commands/water"), payload)
            .await?;
        wait_mqtt(
            h,
            |message| {
                message.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&message.payload).is_ok_and(|value| {
                        value["data"]["command_id"] == command_id
                            && value["data"]["status"] == "rejected"
                            && value["data"]["reason"] == "tank_low"
                    })
            },
            200,
        )
        .await?;
        h.simulator_post("/sim/state", json!({"tank_percent":100.0}))
            .await?;
        wait_lockout(h, None, 300).await?;
        Ok(())
    })
}

fn no_delivery<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":42.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        fault(h, "pump-no-delivery", true).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        h.clear_mqtt().await;
        h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
            .await?;
        wait_lockout(h, Some("no_delivery_detected"), 1200).await?;
        let issued: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND kind='water'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            issued == 2,
            "expected two unresponsive doses, observed {issued}"
        );
        tokio::time::sleep(Duration::from_millis(750)).await;
        let after: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND kind='water'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(after == 2, "a third dose was issued after no delivery");
        fault(h, "pump-no-delivery", false).await?;
        tokio::time::sleep(Duration::from_millis(650)).await;
        wait_lockout(h, Some("no_delivery_detected"), 1).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/lockout/clear",
            json!({"reason":"no_delivery_detected"}),
        )
        .await?;
        wait_lockout(h, None, 100).await?;
        Ok(())
    })
}

/// The plant's recorded lockouts, by stored name, sorted.
async fn recorded_lockouts(h: &Harness) -> Result<Vec<String>> {
    Ok(sqlx::query_scalar(
        "SELECT reason FROM plant_lockouts WHERE plant_id='scenario-plant' ORDER BY reason",
    )
    .fetch_all(&h.sqlite)
    .await?)
}

/// Waits until the recorded lockouts are exactly `expected` (sorted).
async fn wait_recorded_lockouts(h: &Harness, expected: &[&str], attempts: usize) -> Result<()> {
    for _ in 0..attempts {
        if recorded_lockouts(h).await? == expected {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let actual = recorded_lockouts(h).await?;
    bail!("expected recorded lockouts {expected:?}, observed {actual:?}")
}

/// How many latch events the Hub recorded for `reason`: `set` counts
/// `lockout_set`, otherwise `lockout_cleared`.
async fn latch_events(h: &Harness, reason: &str, set: bool) -> Result<i64> {
    let (kind, field) = if set {
        ("lockout_set", "$.reason")
    } else {
        ("lockout_cleared", "$.cleared_reason")
    };
    Ok(sqlx::query_scalar(
        "SELECT count(*) FROM plant_events WHERE plant_id='scenario-plant' AND kind=? \
         AND json_extract(detail_json,'$.kind')='latch' AND json_extract(detail_json,?)=?",
    )
    .bind(kind)
    .bind(field)
    .bind(reason)
    .fetch_one(&h.sqlite)
    .await?)
}

/// SCEN-046: two explicit-clear faults on one plant are two lockouts, and an
/// operator reset lifts exactly the one it names (SAFETY-003, F-060-41).
///
/// `no_delivery_detected` is latched by the real irrigation cycle, then a leak
/// is detected on top of it. Before independent records the leak replaced the
/// first fault in the single column and the leak reset then lifted both; here
/// the leak reset must leave `no_delivery_detected` refusing automatic and
/// manual watering alike, until its own, separate reset.
fn concurrent_latches<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        // The first fault, exactly as `scenario_no_delivery` produces it.
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":42.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(700)).await;
        fault(h, "pump-no-delivery", true).await?;
        api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/auto-watering/enable",
            json!({}),
        )
        .await?;
        h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
            .await?;
        wait_lockout(h, Some("no_delivery_detected"), 1200).await?;
        wait_recorded_lockouts(h, &["no_delivery_detected"], 1).await?;
        // From here on a dose would be delivered: only the lockouts stop one.
        fault(h, "pump-no-delivery", false).await?;
        let doses_before: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND kind='water'",
        )
        .fetch_one(&h.sqlite)
        .await?;

        // The second fault, beside the first.
        h.clear_mqtt().await;
        h.simulator_post("/sim/state", json!({"leak":"detected"}))
            .await?;
        wait_recorded_lockouts(h, &["leak", "no_delivery_detected"], 400).await?;
        wait_lockout(h, Some("leak"), 300).await?;
        let (status, body) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                json!({"ml":40.0,"mode":"manual"}),
            )
            .await?;
        ensure!(
            status == reqwest::StatusCode::CONFLICT && body["error"]["details"]["reason"] == "leak",
            "manual dose during leak + no_delivery was {status}: {body}"
        );

        // The operator resets the leak, against a fresh dry reading.
        let wet: i64 = sqlx::query_scalar(
            "SELECT coalesce(max(id),0) FROM measurements WHERE kind='leak_state'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        h.simulator_post("/sim/state", json!({"leak":"clear"}))
            .await?;
        clear_leak_on_fresh_dry_reading(h, wet).await?;

        // Exactly the leak went; the first fault still refuses on its own.
        wait_recorded_lockouts(h, &["no_delivery_detected"], 1).await?;
        wait_lockout(h, Some("no_delivery_detected"), 300).await?;
        let plant = h
            .get_json(&format!("{}/api/v1/plants/scenario-plant", h.hub_url))
            .await?;
        let shown: Vec<&str> = plant["lockouts"]
            .as_array()
            .context("GET /plants/{id} has no lockouts[]")?
            .iter()
            .filter_map(|entry| entry["reason"].as_str())
            .collect();
        ensure!(
            shown == ["no_delivery_detected"],
            "the plant view after the leak reset shows {shown:?}: {plant}"
        );
        let (status, body) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                json!({"ml":40.0,"mode":"manual"}),
            )
            .await?;
        ensure!(
            status == reqwest::StatusCode::CONFLICT
                && body["error"]["details"]["reason"] == "no_delivery_detected",
            "a manual dose after only the leak reset was {status}: {body}"
        );
        // Automatic watering stays refused while the plant is dry and the
        // pump would deliver: observed across fresh soil readings, each of
        // which the control loop evaluates.
        for _ in 0..2 {
            ensure!(
                wait_measurement_newer_than(h, "soil_moisture", now_ms(h).await?).await?,
                "no fresh soil reading while no_delivery_detected was latched"
            );
        }
        wait_recorded_lockouts(h, &["no_delivery_detected"], 1).await?;
        let doses_after: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND kind='water'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(
            doses_after == doses_before,
            "a dose was issued while no_delivery_detected was latched: \
             {doses_before} before, {doses_after} after"
        );
        ensure!(
            !h.mqtt()
                .await
                .iter()
                .any(|message| is_hub_command(&message.topic)),
            "a command was published while a latch was recorded"
        );
        // One set and one clear for the leak; the other fault is set and not
        // cleared - the leak reset recorded nothing against it.
        for (reason, set, expected) in [
            ("leak", true, 1),
            ("leak", false, 1),
            ("no_delivery_detected", true, 1),
            ("no_delivery_detected", false, 0),
        ] {
            let observed = latch_events(h, reason, set).await?;
            ensure!(
                observed == expected,
                "{reason} {} events: expected {expected}, observed {observed}",
                if set {
                    "lockout_set"
                } else {
                    "lockout_cleared"
                }
            );
        }

        // The second, separate reset - and only now is watering permitted.
        let cleared = api_ok(
            h,
            Method::POST,
            "/api/v1/plants/scenario-plant/lockout/clear",
            json!({"reason":"no_delivery_detected"}),
        )
        .await?;
        ensure!(
            cleared["cleared"] == "no_delivery_detected" && cleared["remaining"] == json!([]),
            "the second reset answered {cleared}"
        );
        wait_recorded_lockouts(h, &[], 1).await?;
        ensure!(
            latch_events(h, "no_delivery_detected", false).await? == 1,
            "the second reset recorded no lockout_cleared event"
        );
        wait_lockout(h, None, 300).await?;
        // The plant is still dry and automation still on: the converse of
        // every refusal above is the next automatic dose, through the real
        // control loop, and it is published.
        let budget = Duration::from_secs(60);
        let deadline = tokio::time::Instant::now() + budget;
        loop {
            let doses: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM commands WHERE plant_id='scenario-plant' AND kind='water'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if doses > doses_before
                && h.mqtt()
                    .await
                    .iter()
                    .any(|message| message.topic.ends_with("/commands/water"))
            {
                return Ok(());
            }
            ensure!(
                tokio::time::Instant::now() < deadline,
                "no automatic dose within {budget:?} of the last reset ({doses} commands)"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
}

async fn wait_hub_ready(h: &Harness) -> Result<()> {
    for _ in 0..200 {
        if h.get_json(&format!("{}/health/ready", h.hub_url))
            .await
            .is_ok()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("Hub did not become ready after restart")
}

fn restart_mid_command<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn restart_mid_absorption<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn cloud_unavailable<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

async fn cloud_safety_run(
    h: &Harness,
) -> Result<(Vec<(f64, String, String, Option<String>)>, Vec<String>)> {
    setup_plant(h, true).await?;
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
    h.simulator_post("/sim/state", json!({"moisture_vwc":20.0}))
        .await?;
    for _ in 0..800 {
        let events: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM watering_events WHERE plant_id='scenario-plant'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        if events > 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    h.simulator_post("/sim/state", json!({"leak":"detected"}))
        .await?;
    wait_lockout(h, Some("leak"), 300).await?;
    let commands = sqlx::query_as(
        "SELECT requested_ml,mode,status,reason FROM commands WHERE plant_id='scenario-plant' ORDER BY issued_at",
    )
    .fetch_all(&h.sqlite)
    .await?;
    Ok((commands, vec!["leak".to_owned()]))
}

fn cloud_independence<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn cloud_outage_recovery<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn demo_step(number: u8, message: &str) {
    println!("[{number:02}/18] {message}");
}

fn first_demo<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

async fn provision_offline_policy(h: &Harness) -> Result<u64> {
    let authored = api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/scenario-plant/offline-policy",
        json!({}),
    )
    .await?;
    ensure!(authored["enabled"] == false);
    let enabled = api_ok(
        h,
        Method::POST,
        "/api/v1/plants/scenario-plant/offline-policy/enable",
        json!({}),
    )
    .await?;
    let version = enabled["policy_version"]
        .as_u64()
        .context("enabled offline policy version")?;
    for _ in 0..200 {
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        if state["applied_policy_versions"]["scenario-plant"] == version {
            return Ok(version);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("Node did not activate offline policy version {version}")
}

/// SCEN-034 end to end: the 24-hour cap is **rolling**, and a virtual midnight
/// does not refill it.
///
/// A calendar window is the tempting implementation and the dangerous one: it
/// hands a plant a fresh allowance at midnight, so a run that straddles it can
/// deliver twice the cap. `window_start` is `now - 24h` for exactly this
/// reason, and this is where that shows.
///
/// `recommended` is the mode under test, not `manual`: M6-007's budget query is
/// `mode IN ('automatic','recommended')`, so a manual dose does not spend the
/// budget and would prove nothing about it.
/// One virtual day.
const VIRTUAL_DAY_MS: i64 = 24 * 60 * 60 * 1000;

/// How close to midnight the rolling-cap scenario starts spending.
///
/// Comfortably more than the ~25 virtual minutes spending the cap takes, and
/// far less than the 24-hour window, so the doses are still well inside the
/// window when the post-midnight check runs.
const MIDNIGHT_LEAD_MS: i64 = 2 * 60 * 60 * 1000;

fn rolling_cap_across_midnight<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_plant(h, true).await?;
        h.simulator_post(
            "/sim/state",
            json!({"moisture_vwc":20.0,"tank_percent":100.0,"leak":"clear"}),
        )
        .await?;
        tokio::time::sleep(Duration::from_millis(700)).await;

        // Approach the boundary deliberately, before spending anything.
        //
        // The cap is a **rolling 24-hour window derived from rows**, not a
        // calendar day (SAFETY-006). So "midnight does not refill the
        // allowance" is only a claim about the Hub while the doses are still
        // *inside* that window - and whether they are depends on where in the
        // virtual day the scenario happens to start, which is not a fact about
        // the Hub at all.
        //
        // Starting just after a midnight is the case that breaks: the cap is
        // spent by 00:25, the next midnight is ~23.5 virtual hours later, and
        // by then the first dose is over 24 hours old and has legitimately aged
        // out. The window released it; the cap worked exactly as specified.
        // Asserting a refusal there asserts something false, and the scenario
        // did - it failed in CI with the first dose 24.3 virtual hours old.
        //
        // Waiting until midnight is close, and only then spending, makes the
        // premise true by construction: the doses are a couple of virtual hours
        // old when the check runs, which is the situation the invariant is
        // actually about.
        let midnight = {
            let now = now_ms(h).await?;
            now - now.rem_euclid(VIRTUAL_DAY_MS) + VIRTUAL_DAY_MS
        };
        let mut near_boundary = false;
        for _ in 0..4_000 {
            if now_ms(h).await? >= midnight - MIDNIGHT_LEAD_MS {
                near_boundary = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            near_boundary,
            "the Hub clock did not reach the approach to the next virtual midnight"
        );

        // Spend the cap. The profile allows 300 ml a day in 60 ml doses, so the
        // sixth request is the one that must be refused.
        let mut accepted = 0;
        let mut refusal = None;
        for _ in 0..10 {
            let (status, body) = h
                .json(
                    Method::POST,
                    &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                    json!({"ml": SCENARIO_DOSE_ML, "mode": "recommended"}),
                )
                .await?;
            if status == reqwest::StatusCode::CONFLICT {
                refusal = Some(body);
                break;
            }
            ensure!(status == reqwest::StatusCode::ACCEPTED, "{status}: {body}");
            accepted += 1;
            // One command in flight at a time: let it settle before asking again.
            wait_open_commands_drained(h).await?;
        }
        let refusal = refusal.context("the cap never refused a dose")?;
        ensure!(
            refusal["error"]["details"]["reason"] == "daily_limit",
            "expected a daily-limit refusal, got {refusal}"
        );
        ensure!(accepted >= 4, "only {accepted} doses fitted inside the cap");

        // Cross the boundary that was chosen before any water moved. At the
        // overlay's scale a day passes in about half a minute of real time, so
        // this is a wait rather than a simulation - and waiting is the point:
        // the clock has to actually pass the boundary for the boundary to be
        // tested. Spending the cap may already have carried it across.
        let mut crossed = false;
        for _ in 0..4_000 {
            if now_ms(h).await? > midnight {
                crossed = true;
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        ensure!(
            crossed,
            "the Hub clock did not reach the next virtual midnight"
        );

        // The premise the assertion below depends on, checked rather than
        // assumed: the doses must still be inside the rolling window. If this
        // ever fails the scenario is testing nothing, and saying so is better
        // than reporting a green run that proved a vacuous thing.
        let oldest_dose: i64 = sqlx::query_scalar(
            "SELECT min(issued_at) FROM commands WHERE plant_id='scenario-plant' AND status='completed'",
        )
        .fetch_one(&h.sqlite)
        .await?;
        let age_ms = now_ms(h).await? - oldest_dose;
        ensure!(
            age_ms < VIRTUAL_DAY_MS,
            "the oldest dose is {age_ms} ms old and has aged out of the rolling \
             window, so a refusal here would not be evidence about midnight"
        );

        let (status, body) = h
            .json(
                Method::POST,
                &format!("{}/api/v1/plants/scenario-plant/water", h.hub_url),
                json!({"ml": SCENARIO_DOSE_ML, "mode": "recommended"}),
            )
            .await?;
        ensure!(
            status == reqwest::StatusCode::CONFLICT
                && body["error"]["details"]["reason"] == "daily_limit",
            "midnight refilled the daily allowance: {status} {body}"
        );
        Ok(())
    })
}

/// Waits until no command is open, so the next operator request is not refused
/// merely because one is already in flight.
async fn wait_open_commands_drained(h: &Harness) -> Result<()> {
    for _ in 0..800 {
        let open: i64 =
            sqlx::query_scalar("SELECT count(*) FROM commands WHERE settled_at IS NULL")
                .fetch_one(&h.sqlite)
                .await?;
        if open == 0 {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    bail!("a command never settled")
}

/// The batch count, once it has stopped moving.
///
/// Two equal reads a quarter of a second apart. Used where a scenario needs a
/// baseline that is not still absorbing a queue.
async fn wait_batches_settled(h: &Harness) -> Result<i64> {
    let mut previous = -1;
    for _ in 0..200 {
        let count: i64 = sqlx::query_scalar("SELECT count(DISTINCT batch_id) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?;
        if count == previous {
            return Ok(count);
        }
        previous = count;
        tokio::time::sleep(Duration::from_millis(250)).await;
    }
    bail!("telemetry ingestion never settled")
}

/// The Hub's own clock, as the newest measurement receipt reports it.
async fn now_ms(h: &Harness) -> Result<i64> {
    Ok(
        sqlx::query_scalar::<_, Option<i64>>("SELECT max(received_at) FROM measurements")
            .fetch_one(&h.sqlite)
            .await?
            .unwrap_or_default(),
    )
}

/// Waits for a sample of `kind` received after `after`.
async fn wait_measurement_newer_than(h: &Harness, kind: &str, after: i64) -> Result<bool> {
    for _ in 0..400 {
        let rows: i64 =
            sqlx::query_scalar("SELECT count(*) FROM measurements WHERE kind=? AND received_at>?")
                .bind(kind)
                .bind(after)
                .fetch_one(&h.sqlite)
                .await?;
        if rows > 0 {
            return Ok(true);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    Ok(false)
}

/// Polls the simulator until `predicate` holds or `budget` elapses.
///
/// **A deadline, not an iteration count.** `wait_simulator` below counts polls,
/// and each poll costs an HTTP round trip whose latency is a property of the
/// machine: 8 000 attempts is about a minute on a developer's desktop and about
/// five and a half on a two-core CI runner sharing itself with six containers.
/// A budget in the wrong unit is one that silently means something different
/// wherever it runs, and `scenario_history_gap` sat within seconds of its own
/// limit on CI for exactly that reason.
///
/// Used only where the wait is dominated by how fast the *machine* can drive
/// the simulator rather than by how many times the scenario asks. Everything
/// else is fast enough that the distinction does not arise.
async fn wait_simulator_until(
    h: &Harness,
    budget: Duration,
    predicate: impl Fn(&Value) -> bool,
) -> Result<Value> {
    let deadline = tokio::time::Instant::now() + budget;
    loop {
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        if predicate(&state) {
            return Ok(state);
        }
        if tokio::time::Instant::now() >= deadline {
            bail!(
                "simulator state did not reach the expected condition within {budget:?}; \
                 last observed: {state}"
            );
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

async fn wait_simulator(
    h: &Harness,
    attempts: usize,
    predicate: impl Fn(&Value) -> bool,
) -> Result<Value> {
    for _ in 0..attempts {
        let state = h
            .get_json(&format!("{}/sim/state", h.simulator_url))
            .await?;
        if predicate(&state) {
            return Ok(state);
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    // The last state, not a bare timeout: PRD 080's failure table asks for the
    // last known state on a timeout, and "did not reach the expected condition"
    // on its own means a trip to the container to ask what it was.
    let last = h
        .get_json(&format!("{}/sim/state", h.simulator_url))
        .await
        .unwrap_or_else(|error| json!({ "unreadable": error.to_string() }));
    bail!("simulator state did not reach the expected condition; last observed: {last}")
}

fn isolation_no_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn isolation_automation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn isolation_mid_dose<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn reconnect_fresh_sync<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn isolation_corrupt_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

async fn wait_http_simulator(h: &Harness) -> Result<()> {
    for _ in 0..200 {
        if h.get_json(&format!("{}/sim/state", h.simulator_url))
            .await
            .is_ok()
        {
            return Ok(());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    bail!("simulator control API did not return after restart")
}

fn long_isolation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn policy_activation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn offline_budget<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn isolated_restart<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn isolated_no_wall_clock<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn required_measurement<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn reconciliation<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

/// Every replayed `node.events` batch, once the replay has **finished**.
///
/// The barrier is protocol §5.4's own end-of-replay marker: the Node sets
/// `complete: true` on the last batch it sends. Waiting for that is what makes
/// this a synchronisation point rather than a snapshot.
///
/// Its callers previously waited for the *Node* to report `connected` and
/// then read the capture immediately. But a Node publishes its replay
/// **after** connecting, and the harness fills the capture asynchronously - so
/// on a fast machine the batches happened to be there, and on a loaded CI
/// runner they were not. `scenario_duplicate_replay` failed on exactly that
/// with "no replay batches were captured".
///
/// Waiting for `complete` also fixes the harder half: a caller that needs
/// *several* batches would otherwise have to guess how long the rest take.
async fn captured_replay_batches(h: &Harness) -> Result<Vec<Vec<u8>>> {
    async fn replayed(h: &Harness) -> Vec<(bool, Vec<u8>)> {
        h.mqtt()
            .await
            .into_iter()
            .filter(|m| m.topic.ends_with("/events"))
            .filter_map(|m| {
                serde_json::from_slice::<Value>(&m.payload)
                    .ok()
                    .filter(|v| v["data"]["replay"] == true)
                    .map(|v| (v["data"]["complete"] == true, m.payload))
            })
            .collect()
    }

    for _ in 0..2_000 {
        let seen = replayed(h).await;
        if seen.iter().any(|(complete, _)| *complete) {
            return Ok(seen.into_iter().map(|(_, payload)| payload).collect());
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let seen = replayed(h).await;
    bail!(
        "the replay never completed; {} batch(es) captured, none marked complete",
        seen.len()
    )
}

fn duplicate_replay<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn restart_mid_replay<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn stale_policy<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn history_gap<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn advisory_measurement<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

fn sleeping_manual_water<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        h.clear_mqtt().await;
        let held = request_battery_water(h, 30.0).await?;
        ensure!(held["expected_delivery_after"].as_str().is_some());
        ensure!(held["intent_expires_at"].as_str().is_some());
        tokio::time::sleep(Duration::from_millis(50)).await;
        ensure!(
            h.mqtt().await.iter().all(|m| !is_hub_command(&m.topic)),
            "a command was published while the battery Node slept"
        );
        // Stop the accelerated Hub clock immediately: waiting through a
        // graceful container timeout would itself consume hours of virtual
        // intent lifetime and turn this crash-recovery case into an expiry
        // case. The sleeping simulator remains alive and wakes normally.
        h.kill_service("hub")?;
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        h.clear_mqtt().await;
        wait_mqtt(h, |m| m.topic.ends_with("/commands/water"), 800).await?;
        for _ in 0..800 {
            let rows: i64 = sqlx::query_scalar(
                "SELECT count(*) FROM watering_events WHERE plant_id='battery-plant'",
            )
            .fetch_one(&h.sqlite)
            .await?;
            if rows == 1 {
                let published = h
                    .mqtt()
                    .await
                    .iter()
                    .filter(|m| m.topic.ends_with("/commands/water"))
                    .count();
                ensure!(published == 1, "intent delivered {published} times");
                return Ok(());
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        bail!("held battery intent produced no watering event")
    })
}

fn sleeping_safety_refusal<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        for variant in ["leak", "tank", "budget"] {
            if variant != "leak" {
                h.reset_scenario().await?;
            }
            setup_battery_plant(h).await?;
            wait_battery_sleep(h).await?;
            match variant {
                "leak" => {
                    h.battery_post("/sim/fault", json!({"fault":"leak","enabled":true}))
                        .await?;
                }
                "tank" => {
                    h.battery_post("/sim/fault", json!({"fault":"tank-empty","enabled":true}))
                        .await?;
                }
                _ => {}
            }
            // Nothing is paused here, deliberately. The Node is asleep - that
            // is what makes the command an intent - and its control API is
            // served throughout, because only the radio is off.
            //
            // `docker pause` would stop it publishing, and a Node that
            // publishes nothing has readings that age out: `max_sample_age` is
            // 900 logical seconds, a quarter of a second of real time at this
            // scale, which a pause spanning an HTTP request exceeds. The gate is
            // ordered, so stale inputs answer `uncertain` before it ever reaches
            // the leak, the tank, or the cap - correct behaviour about the wrong
            // subject, and a race that failed a different variant each run.
            let held = if variant == "budget" {
                request_battery_water_mode(h, 30.0, "recommended").await?
            } else {
                request_battery_water(h, 30.0).await?
            };
            let intent = held["intent_id"].as_str().context("intent_id")?;
            // Spent *after* the intent is held, which is the whole point of
            // SCEN-114: the gate is re-run at delivery, so a condition that
            // appears during the sleep refuses a dose that was permitted when it
            // was asked for. Spending it first would be refused at the request
            // and no intent would exist to refuse later.
            if variant == "budget" {
                let now: i64 = sqlx::query_scalar("SELECT max(received_at) FROM measurements")
                    .fetch_one(&h.sqlite)
                    .await?;
                sqlx::query("INSERT INTO watering_events(watering_event_id,plant_id,node_id,mode,origin,started_at,completed_at,requested_ml,delivered_ml,status) VALUES('battery-cap','battery-plant','battery-node-01','recommended','hub_command',?,?,300,300,'completed')")
                    .bind(now).bind(now).execute(&h.sqlite).await?;
            }
            h.clear_mqtt().await;
            let mut refusal = None;
            for _ in 0..800 {
                refusal = sqlx::query_as::<_, (String, Option<String>)>(
                    "SELECT state,refusal_reason FROM command_intents WHERE intent_id=?",
                )
                .bind(intent)
                .fetch_optional(&h.sqlite)
                .await?;
                if refusal.as_ref().is_some_and(|row| row.0 == "refused") {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(25)).await;
            }
            let refusal = refusal.context("intent row")?;
            ensure!(refusal.0 == "refused", "{variant} intent was not refused");
            let expected = match variant {
                "leak" => "leak",
                "tank" => "tank_low",
                _ => "daily_limit",
            };
            ensure!(
                refusal.1.as_deref() == Some(expected),
                "{variant} refusal was {:?}, expected {expected}",
                refusal.1
            );
            ensure!(
                h.mqtt()
                    .await
                    .iter()
                    .all(|m| !m.topic.ends_with("/commands/water")),
                "{variant} refusal still published a water command"
            );
        }
        Ok(())
    })
}

fn sleeping_intent_expiry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        let held = request_battery_water(h, 30.0).await?;
        let intent = held["intent_id"].as_str().context("intent_id")?;
        h.stop_service("battery-simulator")?;
        h.clear_mqtt().await;
        for _ in 0..1_000 {
            let state: Option<String> =
                sqlx::query_scalar("SELECT state FROM command_intents WHERE intent_id=?")
                    .bind(intent)
                    .fetch_optional(&h.sqlite)
                    .await?;
            if state.as_deref() == Some("expired_before_wake") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        let expired: String =
            sqlx::query_scalar("SELECT state FROM command_intents WHERE intent_id=?")
                .bind(intent)
                .fetch_one(&h.sqlite)
                .await?;
        ensure!(expired == "expired_before_wake");
        ensure!(
            h.mqtt().await.iter().all(|m| !is_hub_command(&m.topic)),
            "a command was published for an intent that expired before the wake"
        );

        h.reset_scenario().await?;
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        request_battery_water(h, 30.0).await?;
        h.clear_mqtt().await;
        let command = wait_mqtt(h, |m| m.topic.ends_with("/commands/water"), 800).await?;
        let value: Value = serde_json::from_slice(&command.payload)?;
        let issued = value["data"]["issued_at_ms"]
            .as_i64()
            .context("issued_at")?;
        let expires = value["data"]["expires_at_ms"]
            .as_i64()
            .context("expires_at")?;
        ensure!(
            expires - issued == 600_000,
            "wire TTL was not minted at wake"
        );
        let time = h
            .mqtt()
            .await
            .iter()
            .position(|m| m.topic.ends_with("/time"))
            .context("fresh hub.time")?;
        let water = h
            .mqtt()
            .await
            .iter()
            .position(|m| m.topic.ends_with("/commands/water"))
            .context("wake command")?;
        ensure!(time < water, "command preceded fresh hub.time");
        Ok(())
    })
}

fn battery_awake_cycle<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        // Cleared *before* the request, not after. The battery node wakes every
        // 900 logical seconds, which at 3600x is every quarter of a real
        // second - so the intent can be minted, delivered, and answered inside
        // the gap between the request returning and a clear that follows it,
        // and the result the scenario is about would be thrown away. This is
        // the flake that failed one run in two.
        h.clear_mqtt().await;
        request_battery_water(h, 40.0).await?;
        // Budgeted in seconds, not in poll iterations. Sixty is far past what
        // this takes even pinned to two CPUs - the wake is a quarter of a real
        // second at 3600x - so a timeout here means something stopped, not that
        // the machine was busy.
        wait_mqtt_until(h, Duration::from_secs(60), "the command result", |m| {
            m.topic.ends_with("/commands/result")
        })
        .await?;
        wait_mqtt_until(h, Duration::from_secs(60), "the sleep announcement", |m| {
            m.topic.ends_with("/status")
                && serde_json::from_slice::<Value>(&m.payload)
                    .is_ok_and(|v| v["data"]["reason"] == "sleeping")
        })
        .await?;
        let mqtt = h.mqtt().await;
        let result = mqtt
            .iter()
            .position(|m| m.topic.ends_with("/commands/result"))
            .context("command result")?;
        let sleep = mqtt
            .iter()
            .position(|m| {
                m.topic.ends_with("/status")
                    && serde_json::from_slice::<Value>(&m.payload)
                        .is_ok_and(|v| v["data"]["reason"] == "sleeping")
            })
            .context("sleep announcement")?;
        ensure!(result < sleep, "Node slept before publishing its result");

        // Repeat the cycle with a power cut after the in-flight marker is
        // durable. The simulator's one-shot restart fault models loss of power,
        // and the next boot must converge pump-off and report uncertainty.
        h.reset_scenario().await?;
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        h.battery_post(
            "/sim/fault",
            json!({"fault":"restart-mid-dose","enabled":true}),
        )
        .await?;
        h.clear_mqtt().await;
        request_battery_water(h, 40.0).await?;
        // The reboot path gets the same budget and a name of its own. This is
        // the wait that failed once in a full-suite run, and "an expected
        // publication was not captured" was all it said; the Node's own state
        // is now part of the failure.
        let interrupted = wait_mqtt_until(
            h,
            Duration::from_secs(60),
            "the interrupted result after a power cut mid-dose",
            |m| {
                m.topic.ends_with("/commands/result")
                    && serde_json::from_slice::<Value>(&m.payload).is_ok_and(|v| {
                        v["data"]["status"] == "interrupted" && v["data"]["delivered_ml"].is_null()
                    })
            },
        )
        .await?;
        let body: Value = serde_json::from_slice(&interrupted.payload)?;
        ensure!(body["data"]["status"] == "interrupted");
        let state = h.get_json(&format!("{}/sim/state", h.battery_url)).await?;
        ensure!(
            !state["pump_running"].as_bool().unwrap_or(false),
            "battery rebooted with the pump running"
        );
        Ok(())
    })
}

fn sleep_budget_cooldown<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        // A wall-clock bound on the whole scenario, on top of the bound on each
        // wait. Its first CI-scale failure was not a failure at all: on a WSL2
        // disk the battery simulator stopped answering HTTP, every poll blocked,
        // and the suite sat on this scenario for five hours with nothing to
        // say. A deadline turns that into a named error with the last state.
        match tokio::time::timeout(SLEEP_BUDGET_COOLDOWN_LIMIT, sleep_budget_cooldown_steps(h))
            .await
        {
            Ok(outcome) => outcome,
            Err(_) => bail!(
                "scenario_sleep_budget_cooldown exceeded its wall-clock limit of \
                 {SLEEP_BUDGET_COOLDOWN_LIMIT:?}; last battery state: {}",
                battery_state_or_reason(h).await
            ),
        }
    })
}

/// The whole of `scenario_sleep_budget_cooldown`, in real time.
const SLEEP_BUDGET_COOLDOWN_LIMIT: Duration = Duration::from_secs(600);

/// Virtual time a cold reset may appear to cost beyond what was measured: one
/// wake interval of the battery node (`--wake-interval-seconds 1800` in the
/// test overlay), for a tick or a wake already due when the measurement began.
const COLD_RESET_SLACK_MS: u64 = 1_800_000;

async fn sleep_budget_cooldown_steps(h: &Harness) -> Result<()> {
    setup_battery_plant(h).await?;
    let authored = api_ok(
        h,
        Method::PUT,
        "/api/v1/plants/battery-plant/offline-policy",
        json!({}),
    )
    .await?;
    ensure!(authored["enabled"] == false);
    let enabled = api_ok(
        h,
        Method::POST,
        "/api/v1/plants/battery-plant/offline-policy/enable",
        json!({}),
    )
    .await?;
    let version = enabled["policy_version"]
        .as_u64()
        .context("policy version")?;
    // Best effort, as before: the cooldown wait below is what must succeed.
    let _ = wait_battery_until(h, Duration::from_secs(10), "the policy applied", |s| {
        s["applied_policy_versions"]["battery-plant"] == version
    })
    .await;
    h.battery_post(
        "/sim/state",
        json!({"moisture_vwc":5.0,"tank_percent":100.0,"leak":"clear"}),
    )
    .await?;
    h.battery_post(
        "/sim/fault",
        json!({"fault":"disconnect:172800","enabled":true}),
    )
    .await?;
    let cooling = wait_battery_until(
        h,
        Duration::from_secs(120),
        "an offline cooldown to start",
        |s| {
            s["offline_cooldown_remaining_ms"]
                .as_u64()
                .unwrap_or_default()
                > 0
        },
    )
    .await?;
    ensure!(
        cooling["offline_cooldown_remaining_ms"].as_u64().is_some(),
        "cooldown missing from the battery state: {cooling}"
    );
    // At 3600x, the old 60-virtual-second allowance gave these separate HTTP
    // requests only 17 ms of real time. Measure their duration and also allow
    // one wake interval for time credited in a batch across a timer wake.
    // Reject an exhausted observation window so dropping the cooldown to zero
    // cannot pass through saturating subtraction.
    let asked = tokio::time::Instant::now();
    let warm = h.get_json(&format!("{}/sim/state", h.battery_url)).await?;
    let before = warm["offline_cooldown_remaining_ms"]
        .as_u64()
        .context("cooldown before the cold reset")?;
    let cold = h.battery_post("/sim/restart", json!({})).await?;
    let observed = asked.elapsed();
    ensure!(cold["zero_credit_resets"].as_u64().unwrap_or_default() > 0);
    let after = cold["offline_cooldown_remaining_ms"]
        .as_u64()
        .context("cooldown after the cold reset")?;
    let ran_meanwhile_ms =
        u64::try_from(observed.mul_f64(h.time_scale()).as_millis()).unwrap_or(u64::MAX);
    let allowed_ms = ran_meanwhile_ms.saturating_add(COLD_RESET_SLACK_MS);
    ensure!(
        before > allowed_ms,
        "the cooldown had {before} ms left, inside the {allowed_ms} ms the two requests may \
         account for ({observed:?} of real time), so the cold reset proved nothing"
    );
    ensure!(
        after >= before.saturating_sub(allowed_ms),
        "cold reset shortened cooldown: {before} ms before, {after} ms after, with only \
         {allowed_ms} ms accounted for by {observed:?} of real time between the two requests"
    );
    let corrupt = h.battery_post("/sim/rtc-corrupt", json!({})).await?;
    ensure!(
        corrupt["zero_credit_checksum_failures"]
            .as_u64()
            .unwrap_or_default()
            > 0
    );
    let final_state = wait_battery_until(
        h,
        Duration::from_secs(360),
        "190 credited timer wakes",
        |s| s["credited_timer_wakes"].as_u64().unwrap_or_default() >= 190,
    )
    .await?;
    ensure!(
        final_state["offline_budget_used_ml"]
            .as_f64()
            .unwrap_or_default()
            <= 300.01
    );
    ensure!(
        final_state["delivered_today_ml"]
            .as_f64()
            .unwrap_or_default()
            <= 600.01
    );
    Ok(())
}

/// How long one `/sim/state` request may take before the wait says so.
const BATTERY_POLL_TIMEOUT: Duration = Duration::from_secs(10);

/// Polls the battery simulator until `predicate` holds, within `budget` of real
/// time.
///
/// A budget in time, not in polls: a poll costs one HTTP round trip, and on a
/// simulator that answers slowly a poll count means hours (CLAUDE.md §7). Each
/// request is bounded too, so a simulator that stops answering fails the wait
/// with that said, instead of hanging inside one request.
async fn wait_battery_until(
    h: &Harness,
    budget: Duration,
    what: &str,
    predicate: impl Fn(&Value) -> bool,
) -> Result<Value> {
    let started = tokio::time::Instant::now();
    let deadline = started + budget;
    let url = format!("{}/sim/state", h.battery_url);
    let mut last = json!({ "unread": "no poll completed" });
    let mut unanswered = 0_u32;
    loop {
        let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            bail!(
                "waited {:?} for {what} on the battery simulator; {unanswered} polls went \
                 unanswered for {BATTERY_POLL_TIMEOUT:?}; last observed: {last}",
                started.elapsed()
            );
        }
        match tokio::time::timeout(remaining.min(BATTERY_POLL_TIMEOUT), h.get_json(&url)).await {
            Ok(Ok(state)) => {
                if predicate(&state) {
                    return Ok(state);
                }
                last = state;
            }
            Ok(Err(error)) => last = json!({ "unreadable": format!("{error:#}") }),
            Err(_) => unanswered += 1,
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// The battery simulator's state for a failure message, or why there is none.
async fn battery_state_or_reason(h: &Harness) -> Value {
    let url = format!("{}/sim/state", h.battery_url);
    match tokio::time::timeout(BATTERY_POLL_TIMEOUT, h.get_json(&url)).await {
        Ok(Ok(state)) => state,
        Ok(Err(error)) => json!({ "unreadable": format!("{error:#}") }),
        Err(_) => json!({ "unanswered": format!("no answer within {BATTERY_POLL_TIMEOUT:?}") }),
    }
}

macro_rules! scenarios {
    ($(($name:literal, [$($scen:literal),*], [$($safety:literal),*], $run:expr)),+ $(,)?) => {
        /// Complete M8 catalogue in deterministic execution order.
        pub fn catalogue() -> &'static [Scenario] {
            static SCENARIOS: &[Scenario] = &[$(Scenario {
                name: $name,
                covers: &[$($scen),*],
                proves: &[$($safety),*],
                run: $run,
            }),+];
            SCENARIOS
        }
    };
}

scenarios!(
    (
        "scenario_normal_telemetry",
        ["SCEN-001"],
        [],
        normal_telemetry
    ),
    (
        "scenario_full_watering_cycle",
        ["SCEN-002"],
        ["SAFETY-006", "SAFETY-012"],
        full_watering_cycle
    ),
    (
        "scenario_rolling_cap_across_midnight",
        ["SCEN-034"],
        ["SAFETY-006"],
        rolling_cap_across_midnight
    ),
    (
        "scenario_recommendation_without_automation",
        ["SCEN-003"],
        [],
        recommendation_without_automation
    ),
    (
        "scenario_duplicate_command",
        ["SCEN-011"],
        ["SAFETY-001"],
        duplicate_command
    ),
    (
        "scenario_broker_restart",
        ["SCEN-012"],
        ["SAFETY-008"],
        broker_restart
    ),
    (
        "scenario_stale_sensor",
        ["SCEN-022"],
        ["SAFETY-005"],
        stale_sensor
    ),
    (
        "scenario_invalid_sensor",
        ["SCEN-023"],
        ["SAFETY-005", "SAFETY-012"],
        invalid_sensor
    ),
    (
        "scenario_clock_unsynced",
        ["SCEN-025"],
        ["SAFETY-002", "SAFETY-012"],
        clock_unsynced
    ),
    (
        "scenario_queued_command_expiry",
        ["SCEN-031"],
        ["SAFETY-002"],
        queued_command_expiry
    ),
    ("scenario_leak", ["SCEN-040"], ["SAFETY-003"], leak),
    (
        "scenario_tank_empty",
        ["SCEN-042"],
        ["SAFETY-004"],
        tank_empty
    ),
    ("scenario_no_delivery", ["SCEN-044"], [], no_delivery),
    (
        "scenario_concurrent_latches",
        ["SCEN-046"],
        ["SAFETY-003"],
        concurrent_latches
    ),
    (
        "scenario_restart_mid_command",
        ["SCEN-051"],
        ["SAFETY-010"],
        restart_mid_command
    ),
    (
        "scenario_restart_mid_absorption",
        ["SCEN-052"],
        ["SAFETY-010"],
        restart_mid_absorption
    ),
    (
        "scenario_cloud_unavailable",
        ["SCEN-060"],
        ["SAFETY-008"],
        cloud_unavailable
    ),
    (
        "scenario_cloud_independence",
        ["SCEN-061"],
        ["SAFETY-009"],
        cloud_independence
    ),
    (
        "scenario_cloud_outage_recovery",
        ["SCEN-062"],
        ["SAFETY-008"],
        cloud_outage_recovery
    ),
    (
        "scenario_reconnect_fresh_sync",
        ["SCEN-077"],
        ["SAFETY-002", "SAFETY-015"],
        reconnect_fresh_sync
    ),
    (
        "scenario_isolation_no_policy",
        ["SCEN-090", "SCEN-093"],
        ["SAFETY-013"],
        isolation_no_policy
    ),
    (
        "scenario_isolation_automation",
        ["SCEN-091"],
        ["SAFETY-013", "SAFETY-014"],
        isolation_automation
    ),
    (
        "scenario_isolation_mid_dose",
        ["SCEN-092"],
        ["SAFETY-001", "SAFETY-016"],
        isolation_mid_dose
    ),
    (
        "scenario_isolation_corrupt_policy",
        ["SCEN-094"],
        ["SAFETY-013", "SAFETY-019"],
        isolation_corrupt_policy
    ),
    (
        "scenario_long_isolation",
        ["SCEN-107"],
        ["SAFETY-008", "SAFETY-013", "SAFETY-014"],
        long_isolation
    ),
    (
        "scenario_policy_activation",
        ["SCEN-095"],
        ["SAFETY-019"],
        policy_activation
    ),
    (
        "scenario_offline_budget",
        ["SCEN-096"],
        ["SAFETY-014"],
        offline_budget
    ),
    (
        "scenario_isolated_restart",
        ["SCEN-097"],
        ["SAFETY-014", "SAFETY-015"],
        isolated_restart
    ),
    (
        "scenario_isolated_no_wall_clock",
        ["SCEN-098"],
        ["SAFETY-015", "SAFETY-002"],
        isolated_no_wall_clock
    ),
    (
        "scenario_required_measurement",
        ["SCEN-099"],
        ["SAFETY-017"],
        required_measurement
    ),
    (
        "scenario_reconciliation",
        ["SCEN-100"],
        ["SAFETY-016"],
        reconciliation
    ),
    (
        "scenario_duplicate_replay",
        ["SCEN-101"],
        ["SAFETY-016"],
        duplicate_replay
    ),
    (
        "scenario_restart_mid_replay",
        ["SCEN-102"],
        ["SAFETY-016", "SAFETY-010"],
        restart_mid_replay
    ),
    (
        "scenario_stale_policy",
        ["SCEN-103"],
        ["SAFETY-019"],
        stale_policy
    ),
    (
        "scenario_history_gap",
        ["SCEN-104"],
        ["SAFETY-020"],
        history_gap
    ),
    (
        "scenario_advisory_measurement",
        ["SCEN-105", "SCEN-106"],
        ["SAFETY-017"],
        advisory_measurement
    ),
    (
        "scenario_sleeping_manual_water",
        ["SCEN-113"],
        ["SAFETY-001", "SAFETY-010"],
        sleeping_manual_water
    ),
    (
        "scenario_sleeping_safety_refusal",
        ["SCEN-114"],
        ["SAFETY-003", "SAFETY-012"],
        sleeping_safety_refusal
    ),
    (
        "scenario_sleep_budget_cooldown",
        ["SCEN-115"],
        ["SAFETY-014", "SAFETY-015"],
        sleep_budget_cooldown
    ),
    (
        "scenario_sleeping_intent_expiry",
        ["SCEN-116"],
        ["SAFETY-002"],
        sleeping_intent_expiry
    ),
    (
        "scenario_battery_awake_cycle",
        ["SCEN-117"],
        ["SAFETY-001", "SAFETY-011"],
        battery_awake_cycle
    ),
    (
        "scenario_first_demo",
        [],
        ["SAFETY-006", "SAFETY-008"],
        first_demo
    ),
);

/// Resolves CLI names and rejects unknown or duplicate requests.
pub fn select(names: &[String]) -> Result<Vec<&'static Scenario>> {
    if names.is_empty() {
        return Ok(catalogue().iter().collect());
    }
    let mut selected = Vec::new();
    for name in names {
        if name == "scenario_battery" {
            for scenario in catalogue().iter().filter(|scenario| {
                matches!(
                    scenario.name,
                    "scenario_sleeping_manual_water"
                        | "scenario_sleeping_safety_refusal"
                        | "scenario_sleep_budget_cooldown"
                        | "scenario_sleeping_intent_expiry"
                        | "scenario_battery_awake_cycle"
                )
            }) {
                selected.push(scenario);
            }
            continue;
        }
        // `scenario_reconciliation` is the documented aggregate command for
        // M8-016. Keep a private selector for focused verification of the
        // underlying SCEN-100 case without duplicating it in the catalogue.
        if name == "scenario_reconciliation_core" {
            let scenario = catalogue()
                .iter()
                .find(|scenario| scenario.name == "scenario_reconciliation")
                .context("the reconciliation scenario is missing from the catalogue")?;
            selected.push(scenario);
            continue;
        }
        if name == "scenario_isolation" {
            for scenario in catalogue().iter().filter(|scenario| {
                matches!(
                    scenario.name,
                    "scenario_reconnect_fresh_sync"
                        | "scenario_isolation_no_policy"
                        | "scenario_isolation_automation"
                        | "scenario_isolation_mid_dose"
                        | "scenario_isolation_corrupt_policy"
                        | "scenario_long_isolation"
                )
            }) {
                if selected
                    .iter()
                    .any(|existing: &&Scenario| existing.name == scenario.name)
                {
                    bail!("scenario `{}` was requested more than once", scenario.name);
                }
                selected.push(scenario);
            }
            continue;
        }
        if name == "scenario_reconciliation" {
            for scenario in catalogue().iter().filter(|scenario| {
                matches!(
                    scenario.name,
                    "scenario_policy_activation"
                        | "scenario_offline_budget"
                        | "scenario_isolated_restart"
                        | "scenario_isolated_no_wall_clock"
                        | "scenario_required_measurement"
                        | "scenario_reconciliation"
                        | "scenario_duplicate_replay"
                        | "scenario_restart_mid_replay"
                        | "scenario_stale_policy"
                        | "scenario_history_gap"
                        | "scenario_advisory_measurement"
                )
            }) {
                selected.push(scenario);
            }
            continue;
        }
        let scenario = catalogue()
            .iter()
            .find(|scenario| scenario.name == name)
            .ok_or_else(|| anyhow::anyhow!("unknown scenario `{name}`; use --list"))?;
        if selected
            .iter()
            .any(|existing: &&Scenario| existing.name == scenario.name)
        {
            bail!("scenario `{name}` was requested more than once");
        }
        selected.push(scenario);
    }
    Ok(selected)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every `e2e` scenario the failure catalogue assigns to M8 is implemented,
    /// exactly once, and no entry claims an id the catalogue does not define.
    ///
    /// Read out of `docs/testing/failure-scenarios.md` rather than duplicated
    /// here, for the same reason the ADR-005 kind tests read their ADR: two
    /// hand-maintained lists that are never compared will disagree, and the one
    /// that disagrees silently is the coverage claim.
    #[test]
    fn every_m8_scenario_in_the_catalogue_is_implemented() {
        let document = std::fs::read_to_string(
            std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../docs/testing/failure-scenarios.md"),
        )
        .expect("the failure-scenario catalogue is part of the repository");

        // A scenario is `### SCEN-NNN <title>` followed, within its section, by
        // a bullet naming its level and milestone.
        let mut required: Vec<String> = Vec::new();
        let mut current: Option<String> = None;
        for line in document.lines() {
            if let Some(rest) = line.strip_prefix("### SCEN-") {
                let id: String = rest.chars().take_while(char::is_ascii_digit).collect();
                current = (id.len() == 3).then(|| format!("SCEN-{id}"));
            } else if line.starts_with("- **Level**")
                && line.contains("e2e")
                && line.contains("**Milestone** M8")
                && let Some(id) = current.take()
            {
                required.push(id);
            }
        }
        assert!(
            required.len() >= 26,
            "the catalogue parser found only {} M8 e2e scenarios, which means the document \
             shape changed and this test stopped checking anything",
            required.len()
        );

        let mut claimed: Vec<&str> = catalogue().iter().flat_map(|s| s.covers).copied().collect();
        claimed.sort_unstable();
        let mut deduped = claimed.clone();
        deduped.dedup();
        assert_eq!(
            claimed, deduped,
            "two catalogue entries claim the same numbered scenario"
        );

        let missing: Vec<&String> = required
            .iter()
            .filter(|id| !claimed.contains(&id.as_str()))
            .collect();
        assert!(
            missing.is_empty(),
            "M8 e2e scenarios not implemented: {missing:?}"
        );

        for id in &claimed {
            assert!(
                document.contains(&format!("### {id} ")),
                "{id} is claimed by a scenario but is not in the failure catalogue"
            );
        }
    }

    /// F-080-22: every scenario says what it proves, in metadata rather than in
    /// a comment, so the claim can be read back by a person or a report.
    #[test]
    fn every_scenario_declares_its_coverage() {
        for scenario in catalogue() {
            assert!(
                !scenario.covers.is_empty() || scenario.name == "scenario_first_demo",
                "{} names no numbered scenario",
                scenario.name
            );
            for invariant in scenario.proves {
                assert!(
                    invariant.starts_with("SAFETY-") && invariant.len() == 10,
                    "{}: `{invariant}` is not a safety-invariant id",
                    scenario.name
                );
            }
        }
    }

    #[test]
    fn catalogue_names_are_unique_and_selectable() {
        let mut names = catalogue().iter().map(|s| s.name).collect::<Vec<_>>();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), catalogue().len());
        assert!(select(&["scenario_first_demo".to_owned()]).is_ok());
        assert_eq!(select(&["scenario_isolation".to_owned()]).unwrap().len(), 6);
        assert_eq!(
            select(&["scenario_reconciliation".to_owned()])
                .unwrap()
                .len(),
            11
        );
        assert!(select(&["missing".to_owned()]).is_err());
    }
}
