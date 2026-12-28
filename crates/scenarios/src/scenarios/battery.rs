//! Battery Nodes: sleep, wakes and their safety refusals.
#![allow(clippy::wildcard_imports)]
use super::*;

pub(super) fn sleeping_manual_water<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        h.clear_mqtt().await;
        let held = request_battery_water(h, 30.0).await?;
        let intent = held["intent_id"].as_str().context("intent_id")?;
        ensure!(held["expected_delivery_after"].as_str().is_some());
        ensure!(held["intent_expires_at"].as_str().is_some());
        // Stop the accelerated Hub clock immediately: waiting through a
        // graceful container timeout would itself consume hours of virtual
        // intent lifetime and turn this crash-recovery case into an expiry
        // case. The sleeping simulator remains alive and wakes normally.
        h.kill_service("hub")?;
        // Check the durable boundary with the Hub stopped. A wake can race
        // readiness after restart, so keep the entire capture from the POST.
        let pending: bool = sqlx::query_scalar(
            "SELECT state='pending_for_node_wake' AND command_id IS NULL FROM command_intents WHERE intent_id=?",
        )
        .bind(intent)
        .fetch_one(&h.sqlite)
        .await?;
        ensure!(pending, "intent {intent} was not pending at the crash");
        ensure!(
            h.mqtt().await.iter().all(|m| !is_hub_command(&m.topic)),
            "a command was published while the battery Node slept"
        );
        h.start_service("hub")?;
        wait_hub_ready(h).await?;
        let command = wait_mqtt_until(h, Duration::from_secs(20), "the held water command", |m| {
            m.topic == "rhizo/v1/nodes/battery-node-01/commands/water"
        })
        .await?;
        let envelope: Value = serde_json::from_slice(&command.payload)?;
        let id = envelope["data"]["command_id"]
            .as_str()
            .context("command_id")?;
        for _ in 0..800 {
            let (rows, matched): (i64, i64) = sqlx::query_as(
                "SELECT count(*), count(i.intent_id) FROM watering_events w \
                 LEFT JOIN command_intents i ON i.command_id=w.command_id AND i.intent_id=? AND i.command_id=? \
                 WHERE w.plant_id='battery-plant'",
            )
            .bind(intent)
            .bind(id)
            .fetch_one(&h.sqlite)
            .await?;
            ensure!(rows <= 1, "intent {intent} produced {rows} watering events");
            if matched == 1 {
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
        bail!("no watering event for intent {intent} and command {id}")
    })
}

pub(super) fn sleeping_safety_refusal<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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
            h.clear_mqtt().await;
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

pub(super) fn sleeping_intent_expiry<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
    Box::pin(async move {
        setup_battery_plant(h).await?;
        wait_battery_sleep(h).await?;
        h.clear_mqtt().await;
        let held = request_battery_water(h, 30.0).await?;
        let intent = held["intent_id"].as_str().context("intent_id")?;
        h.stop_service("battery-simulator")?;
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
        h.clear_mqtt().await;
        request_battery_water(h, 30.0).await?;
        let command = wait_mqtt(
            h,
            |m| m.topic == "rhizo/v1/nodes/battery-node-01/commands/water",
            800,
        )
        .await?;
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
            .position(|m| m.topic == "rhizo/v1/nodes/battery-node-01/time")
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

pub(super) fn battery_awake_cycle<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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

pub(super) fn sleep_budget_cooldown<'a>(h: &'a Harness) -> ScenarioFuture<'a> {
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
