//! Watering, its commands and the hard vetoes: leak, tank, no delivery, latches, caps.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn full_watering_cycle<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn duplicate_command<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn queued_command_expiry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn leak<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn tank_empty<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn no_delivery<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

/// SCEN-046: two explicit-clear faults on one plant are two lockouts, and an
/// operator reset lifts exactly the one it names (SAFETY-003, F-060-41).
///
/// `no_delivery_detected` is latched by the real irrigation cycle, then a leak
/// is detected on top of it. Before independent records the leak replaced the
/// first fault in the single column and the leak reset then lifted both; here
/// the leak reset must leave `no_delivery_detected` refusing automatic and
/// manual watering alike, until its own, separate reset.
pub(super) fn concurrent_latches<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn rolling_cap_across_midnight<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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
