//! Deterministic scenario catalogue.

use crate::harness::Harness;
use anyhow::{Context, Result, bail, ensure};
use reqwest::Method;
use serde_json::{Value, json};
use std::time::Duration;
use std::{future::Future, pin::Pin};

// Scenario families, one module each (MOD-18). The catalogue below keeps
// the one execution order; the families only own the implementations.
mod battery;
mod cloud;
mod demo;
mod isolation;
mod reconciliation;
mod restart;
mod telemetry;
mod watering;
use battery::*;
use cloud::*;
use demo::*;
use isolation::*;
use reconciliation::*;
use restart::*;
use telemetry::*;
use watering::*;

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

fn demo_step(number: u8, message: &str) {
    println!("[{number:02}/18] {message}");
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
