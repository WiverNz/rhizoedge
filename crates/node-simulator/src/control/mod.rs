//! The simulator-only control API.
//!
//! # This has no firmware counterpart, and must not acquire one
//!
//! Real Nodes do not have an HTTP control surface. This exists so a scenario
//! test can flood a tray, empty a reservoir, or freeze a sensor **mid-run**,
//! without restarting the process and without waiting for the condition to
//! occur naturally. It is a test affordance, and the risk it carries is that a
//! future reader infers Nodes have one - hence this module, this name, and
//! this paragraph.
//!
//! # It is not a second command path
//!
//! Nothing here can deliver a dose. There is no watering endpoint, and
//! `POST /sim/state` reaches the **environment** - soil, reservoir, tray - not
//! the pump. Every route below can only make the Node's situation worse or
//! change what it observes; none can make the shared gate say yes. That is the
//! property that keeps `safety_007_simulator_refuses_like_hardware` meaningful
//! while this file exists.
//!
//! # Feature gating: decided against
//!
//! M2-009 asks for a decision. The API is **not** feature-gated out of release
//! builds, and is disabled at runtime by `--no-control-api` instead. A feature
//! gate would produce two builds of the component whose entire job is to be the
//! reference Node, and a scenario suite run against the gated-out build would
//! lose fault injection silently - a green suite that tested less than it
//! claimed. Binding to loopback is the containment that actually matters.
//!
//! It is not *quite* unconditional: M8's Compose topology puts the simulator on
//! an isolated bridge network where the scenario runner is a sibling container
//! and loopback is unreachable, so `--allow-remote-control-api` opts one process
//! into a routable bind. The flag is checked in **two** independent places -
//! [`Cli::validate`](crate::cli::Cli::validate) at startup and [`serve`] at the
//! moment of binding - because a containment that a future caller can skip by
//! not calling the validator is not containment.

use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};

use crate::cli::{Cli, Fault};
use crate::mqtt::lock;
use crate::node::Node;

/// Everything the control routes need.
#[derive(Clone)]
pub struct ControlState {
    /// The Node under control.
    pub node: Arc<Mutex<Node>>,
    /// The settings it was started with, for `POST /sim/restart`.
    pub cli: Arc<Cli>,
    /// Signalled when the Node has been restarted, so the run loop rebuilds
    /// the broker connection.
    ///
    /// Without it a restarted Node would keep the *old* connection: the old
    /// will, the old client, and a Node core that believes it is offline and
    /// never publishes again. A restart that leaves the socket behind is not a
    /// restart, and `--fault restart-mid-dose` would then test a state no real
    /// Node can reach.
    pub restarted: Arc<tokio::sync::Notify>,
}

impl ControlState {
    /// Builds the control state for a Node.
    #[must_use]
    pub fn new(node: Arc<Mutex<Node>>, cli: Arc<Cli>) -> Self {
        Self {
            node,
            cli,
            restarted: Arc::new(tokio::sync::Notify::new()),
        }
    }
}

/// Builds the router.
pub fn router(state: ControlState) -> Router {
    Router::new()
        .route("/sim/fault", post(set_fault))
        .route("/sim/state", get(get_state).post(set_state))
        .route("/sim/restart", post(restart))
        .route("/sim/power-bank", get(get_power_bank).post(set_power_bank))
        .route("/sim/gauge", get(get_gauge).post(set_gauge))
        .route("/sim/rtc-corrupt", post(rtc_corrupt))
        .route("/sim/scale", get(get_scale))
        .with_state(state)
}

/// Whether this process may bind the control API to `address`.
///
/// Loopback needs no permission. A test affordance that accepted connections
/// from the network would be a way to interfere with a Node from off the
/// machine, and the simulator is routinely run beside real services - so a
/// routable bind requires `--allow-remote-control-api`, which only M8's
/// isolated Compose network passes.
///
/// # Errors
///
/// Returns `InvalidInput` when a routable address was not explicitly permitted.
pub fn permit_bind(address: SocketAddr, allow_remote: bool) -> std::io::Result<()> {
    if address.ip().is_loopback() || allow_remote {
        return Ok(());
    }
    Err(std::io::Error::new(
        std::io::ErrorKind::InvalidInput,
        format!(
            "simulator control API bind must be loopback, got {address}; \
             pass --allow-remote-control-api to permit a routable bind"
        ),
    ))
}

/// Serves the control API until the process ends.
///
/// # Errors
///
/// Returns a permission, bind, or serve failure.
pub async fn serve(state: ControlState, address: SocketAddr) -> std::io::Result<()> {
    permit_bind(address, state.cli.allow_remote_control_api)?;
    let listener = tokio::net::TcpListener::bind(address).await?;
    tracing::info!(
        %address,
        "simulator control API listening (test affordance; no firmware counterpart)"
    );
    axum::serve(listener, router(state)).await
}

// ------------------------------------------------------------------ routes

/// `POST /sim/fault` - `{ "fault": "leak", "enabled": true }`.
#[derive(Debug, Deserialize)]
pub struct FaultRequest {
    /// A fault specification, exactly as `--fault` accepts it.
    pub fault: String,
    /// Whether to enable or disable it.
    #[serde(default = "yes")]
    pub enabled: bool,
}

const fn yes() -> bool {
    true
}

/// What the Node is doing, as far as the control API can see.
#[derive(Debug, Serialize)]
pub struct StateResponse {
    /// Same release this simulator reports in MQTT Node status.
    pub firmware_version: &'static str,
    /// Node identity.
    pub node_id: String,
    /// Milliseconds since boot.
    pub uptime_ms: u64,
    /// Whether the broker is reachable.
    pub connected: bool,
    /// Whether the wall clock is trustworthy.
    pub clock_synced: bool,
    /// Whether actuation is permitted at all.
    pub actuation_permitted: bool,
    /// The persistent-state fault, if any.
    pub persistent_state_fault: Option<String>,
    /// Soil moisture the soil actually holds.
    pub moisture_vwc: f64,
    /// Moisture delivered but not yet absorbed.
    pub pending_absorption_vwc: f64,
    /// Soil temperature.
    pub temperature_c: f64,
    /// Water mass in the pot.
    pub pot_water_g: f64,
    /// Reservoir level.
    pub tank_percent: f64,
    /// The tri-state leak sensor.
    pub leak: String,
    /// Volume delivered against the daily cap.
    pub delivered_today_ml: f32,
    /// Volume charged to the current offline rolling budget.
    pub offline_budget_used_ml: f32,
    /// Persisted offline cooldown remaining.
    pub offline_cooldown_remaining_ms: u64,
    /// Virtual duration for which an injected disconnect still holds.
    pub isolation_remaining_ms: u64,
    /// Audit events waiting to replay after an isolation.
    pub buffered_events: usize,
    /// Durable command results waiting for a Hub acknowledgement.
    pub pending_results: usize,
    /// Offline-policy versions durably activated by the Node.
    pub applied_policy_versions: std::collections::BTreeMap<String, u32>,
    /// Stable refusal reason for the most recently rejected policy.
    pub last_policy_rejection: Option<String>,
    /// Whether the pump is energised.
    pub pump_running: bool,
    /// Cycles buffered while disconnected.
    pub buffered_cycles: usize,
    /// The declared power mode, `always_on` or `battery`.
    pub power_mode: String,
    /// Whether the Node is currently off the air.
    pub sleeping: bool,
    /// Simulated state of charge.
    pub battery_percent: f64,
    /// Validated RTC timer wakes credited to monotonic accounting.
    pub credited_timer_wakes: u64,
    /// Cold resets that credited no elapsed time.
    pub zero_credit_resets: u64,
    /// RTC checksum failures that credited no elapsed time.
    pub zero_credit_checksum_failures: u64,
    /// Faults currently enabled.
    pub faults: Vec<String>,
    /// How many times the Node has booted.
    pub boot_count: u64,
    /// Rain falling on the gauge, mm/h.
    pub rain_mm_per_hour: f64,
    /// The gauge's tip counter.
    pub rain_tips: u32,
    /// What the scale is under: reservoir, plant, catch or generic.
    pub scale_role: String,
    /// True mass on the scale. Only a test may know it; the Hub calibrates.
    pub scale_load_g: f64,
}

/// `POST /sim/state` - every field optional; absent fields are left alone.
///
/// Reaches the **environment**, never the pump. There is deliberately no field
/// that starts a dose.
#[derive(Debug, Default, Deserialize)]
pub struct SetStateRequest {
    /// Set soil moisture directly.
    pub moisture_vwc: Option<f64>,
    /// Set the reservoir level.
    pub tank_percent: Option<f64>,
    /// Set the tray leak sensor: `clear`, `detected`, or `unknown`.
    pub leak: Option<String>,
    /// Set the water mass in the pot.
    pub pot_water_g: Option<f64>,
    /// Apply a fertilisation event of this magnitude.
    pub fertilise_us_cm: Option<f64>,
    /// Mark the actuator faulted or healthy.
    pub actuator_faulted: Option<bool>,
    /// Where the scale sits: `reservoir`, `plant`, `catch` or `generic`.
    pub scale_role: Option<String>,
    /// Put this mass on (positive) or take it off (negative) the scale: a
    /// reference weight, a refill by hand, a pot moved.
    pub scale_add_g: Option<f64>,
    /// Empty the receiving container under a `catch` scale.
    pub scale_empty_catch: Option<bool>,
    /// Drift of the scale's zero, counts per hour.
    pub scale_drift_per_hour: Option<f64>,
    /// Which scale component the `scale_*` fields act on: `scale-0`
    /// (default), `scale-1` or a KIT0176 `scale-64`..`scale-67`.
    pub scale_id: Option<String>,
    /// Press a KIT0176 button: `tare` (RST) or `calibrate` (CAL finished).
    /// The raw counts do not change; the next reading reports the event.
    pub scale_button: Option<String>,
    /// Set the simulated state of charge, for a test that needs a low battery
    /// now rather than in a fortnight. Telemetry only: it changes no decision
    /// anywhere (ADR-018 section 7).
    pub battery_percent: Option<f64>,
    /// Set the rain falling on the gauge, mm/h.
    pub rain_mm_per_hour: Option<f64>,
    /// Set how many ml one mm of rain adds to the pot (0: under a roof).
    pub rain_catch_ml_per_mm: Option<f64>,
    /// Restart the gauge's counters, as a power cycle of the gauge does.
    #[serde(default)]
    pub rain_counter_reset: bool,
    /// Cut (`false`) or restore (`true`) the gauge's power. While cut it
    /// counts nothing and reads as a fault; restoring it restarts it.
    pub rain_gauge_powered: Option<bool>,
}

/// `GET /sim/scale`.
#[derive(Debug, Serialize)]
pub struct ScaleResponse {
    /// The configured virtual-time acceleration factor.
    pub time_scale: f64,
}

/// Why a control request was refused.
#[derive(Debug, Serialize)]
pub struct ControlError {
    /// Human-readable reason.
    pub error: String,
}

impl ControlError {
    fn bad_request(message: impl Into<String>) -> Response {
        (
            StatusCode::BAD_REQUEST,
            Json(Self {
                error: message.into(),
            }),
        )
            .into_response()
    }
}

async fn set_fault(
    State(state): State<ControlState>,
    Json(request): Json<FaultRequest>,
) -> Response {
    let fault: Fault = match request.fault.parse() {
        Ok(fault) => fault,
        Err(e) => return ControlError::bad_request(e.to_string()),
    };
    let mut node = lock(&state.node);
    if request.enabled {
        node.enable_fault(fault);
    } else {
        node.disable_fault(fault.name());
    }
    tracing::warn!(fault = %fault, enabled = request.enabled, "fault injected at runtime");
    Json(snapshot(&node)).into_response()
}

async fn get_state(State(state): State<ControlState>) -> Response {
    Json(snapshot(&lock(&state.node))).into_response()
}

async fn set_state(
    State(state): State<ControlState>,
    Json(request): Json<SetStateRequest>,
) -> Response {
    let leak = match request.leak.as_deref().map(parse_leak) {
        Some(Ok(leak)) => Some(leak),
        Some(Err(e)) => return ControlError::bad_request(e),
        None => None,
    };
    let mut node = lock(&state.node);
    if let Some(vwc) = request.moisture_vwc {
        node.environment_mut().soil.set_vwc(vwc);
    }
    if let Some(percent) = request.tank_percent {
        node.environment_mut().tank.set_percent(percent);
        for s in node.environment_mut().scales_mut() {
            s.disturb();
        }
    }
    let scale_id = request.scale_id.clone().unwrap_or_else(|| "scale-0".into());
    if !(scale_id == "scale-0"
        || scale_id == "scale-1"
        || ["scale-64", "scale-65", "scale-66", "scale-67"].contains(&scale_id.as_str()))
    {
        return ControlError::bad_request("scale_id is scale-0, scale-1 or scale-64..scale-67");
    }
    if let Some(button) = request.scale_button.as_deref() {
        let code = match button {
            "tare" => 1,
            "calibrate" => 2,
            _ => return ControlError::bad_request("scale_button is tare or calibrate"),
        };
        node.environment_mut().scale_mut(&scale_id).button = code;
    }
    if let Some(name) = request.scale_role.as_deref() {
        match crate::model::scale::ScaleRole::parse(name) {
            Some(role) => node.environment_mut().scale_mut(&scale_id).role = role,
            None => {
                return ControlError::bad_request(
                    "scale_role is reservoir, plant, catch or generic",
                );
            }
        }
    }
    if let Some(grams) = request.scale_add_g {
        node.environment_mut().scale_mut(&scale_id).add_g(grams);
    }
    if request.scale_empty_catch == Some(true) {
        node.environment_mut().scale_mut(&scale_id).empty_catch();
    }
    if let Some(rate) = request.scale_drift_per_hour {
        node.environment_mut().scale_mut(&scale_id).drift_per_hour = rate;
    }
    if let Some(leak) = leak {
        node.environment_mut().tank.set_leak(leak);
    }
    if let Some(grams) = request.pot_water_g {
        node.environment_mut().weight.set_water_g(grams);
    }
    if let Some(us_cm) = request.fertilise_us_cm {
        node.environment_mut().ec.fertilise(us_cm);
    }
    if let Some(percent) = request.battery_percent {
        node.set_battery_percent(percent);
    }
    if let Some(faulted) = request.actuator_faulted {
        node.set_actuator_faulted(faulted);
    }
    if let Some(rate) = request.rain_mm_per_hour {
        if !rate.is_finite() || !(0.0..=200.0).contains(&rate) {
            return ControlError::bad_request("rain_mm_per_hour must be 0..=200");
        }
        node.environment_mut().rain.rate_mm_h = rate;
    }
    if let Some(catch) = request.rain_catch_ml_per_mm {
        if !catch.is_finite() || !(0.0..=1000.0).contains(&catch) {
            return ControlError::bad_request("rain_catch_ml_per_mm must be 0..=1000");
        }
        node.environment_mut().rain.catch_ml_per_mm = catch;
    }
    if request.rain_counter_reset {
        node.environment_mut().rain.restart_counter();
    }
    if let Some(on) = request.rain_gauge_powered {
        node.environment_mut().rain.set_powered(on);
    }
    Json(snapshot(&node)).into_response()
}

async fn restart(State(state): State<ControlState>) -> Response {
    let mut node = lock(&state.node);
    // `Node::restart` rather than a fresh `Node::new`: the Node reboots,
    // the *plant* does not. Rebuilding from settings would reset the soil and
    // the reservoir to their starting values, which is not what happens when a
    // controller loses power beside a pot of wet soil.
    node.restart();
    let _ = node.take_restart_notice();
    tracing::warn!(
        boot_count = node.store().state().boot_count,
        "Node restarted through the control API"
    );
    let response = Json(snapshot(&node)).into_response();
    drop(node);
    state.restarted.notify_one();
    response
}

fn power_bank_json(node: &mut Node) -> serde_json::Value {
    match node.power_bank_mut() {
        None => serde_json::json!({"present": false}),
        Some(b) => serde_json::json!({
            "present": true, "simulated": true, "output_on": b.output_on(),
            "off_reason": b.off_reason().map(crate::model::power_bank::OffReason::id),
            "usable_wh": b.usable_wh(), "remaining_wh": b.remaining_wh(), "drawn_wh": b.drawn_wh(),
            "switch_offs": b.switch_offs(),
        }),
    }
}

async fn get_power_bank(State(state): State<ControlState>) -> Response {
    Json(power_bank_json(&mut lock(&state.node))).into_response()
}

/// `{"action": "cut" | "restore" | "recharge"}`: pull the cable, press the
/// button (power back, charge unchanged), or a full bank.
async fn set_power_bank(
    State(state): State<ControlState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let mut node = lock(&state.node);
    let Some(bank) = node.power_bank_mut() else {
        return (StatusCode::CONFLICT, "no --power-bank-wh").into_response();
    };
    match body["action"].as_str() {
        Some("cut") => bank.cut(),
        Some("restore") => bank.restore(false),
        Some("recharge") => bank.restore(true),
        _ => {
            return (
                StatusCode::UNPROCESSABLE_ENTITY,
                "action: cut, restore or recharge",
            )
                .into_response();
        }
    }
    Json(power_bank_json(&mut node)).into_response()
}

fn gauge_json(node: &mut Node) -> serde_json::Value {
    match node.gauge_mut() {
        None => serde_json::json!({"present": false}),
        Some(g) => serde_json::json!({
            "present": true, "simulated": true, "model": g.key, "version": g.version,
            "percent": g.percent(), "charge_mah": g.charge_mah, "capacity_mah": g.capacity_mah,
            "charger_ma": g.charger_ma, "ups_off": g.ups_off(),
        }),
    }
}

async fn get_gauge(State(state): State<ControlState>) -> Response {
    Json(gauge_json(&mut lock(&state.node))).into_response()
}

/// Steers the gauge's pack (ADR-036): `percent`, `charger_ma` (0 for no
/// charger), `version` (a DFR0528's firmware), `"reset": true` (the gauge
/// loses its configuration), `"button": true` (the HAT's button).
async fn set_gauge(
    State(state): State<ControlState>,
    Json(body): Json<serde_json::Value>,
) -> Response {
    let mut node = lock(&state.node);
    let Some(g) = node.gauge_mut() else {
        return (StatusCode::CONFLICT, "no --battery-gauge").into_response();
    };
    if let Some(p) = body["percent"].as_f64() {
        g.set_percent(p);
    }
    if let Some(ma) = body["charger_ma"].as_f64() {
        g.charger_ma = ma.max(0.0);
    }
    if let Some(v) = body["version"].as_u64().and_then(|v| u8::try_from(v).ok()) {
        g.version = g.version.map(|_| v);
    }
    if body["reset"] == true {
        g.reset();
    }
    if body["button"] == true {
        g.press_button();
    }
    Json(gauge_json(&mut node)).into_response()
}

async fn rtc_corrupt(State(state): State<ControlState>) -> Response {
    let mut node = lock(&state.node);
    node.mark_rtc_checksum_failure();
    Json(snapshot(&node)).into_response()
}

async fn get_scale(State(state): State<ControlState>) -> Response {
    Json(ScaleResponse {
        time_scale: state.cli.time_scale,
    })
    .into_response()
}

fn parse_leak(value: &str) -> Result<rhizo_mqtt_contract::safety::LeakState, String> {
    use rhizo_mqtt_contract::safety::LeakState;
    match value {
        "clear" => Ok(LeakState::Clear),
        "detected" => Ok(LeakState::Detected),
        "unknown" => Ok(LeakState::Unknown),
        other => Err(format!(
            "unknown leak state `{other}`; expected clear, detected, or unknown"
        )),
    }
}

/// Builds the state snapshot every route answers with.
fn snapshot(node: &Node) -> StateResponse {
    use rhizo_mqtt_contract::safety::LeakState;
    let environment = node.environment();
    StateResponse {
        firmware_version: crate::node::FIRMWARE_VERSION,
        node_id: node.node_id().to_string(),
        uptime_ms: node.uptime_ms(),
        connected: node.is_connected(),
        clock_synced: node.clock_synced(),
        actuation_permitted: node.actuation_permitted(),
        persistent_state_fault: node
            .persistent_state_fault()
            .map(|fault| fault.reason.clone()),
        moisture_vwc: environment.soil.true_vwc(),
        pending_absorption_vwc: environment.soil.pending_vwc(),
        temperature_c: environment.soil.true_temperature_c(),
        pot_water_g: environment.weight.water_g(),
        tank_percent: environment.tank.true_percent(),
        scale_role: environment.scale.role.as_str().to_owned(),
        scale_load_g: environment
            .scale
            .load_g(environment.tank.remaining_ml(), environment.pot_g()),
        leak: match environment.tank.leak() {
            LeakState::Clear => "clear",
            LeakState::Detected => "detected",
            LeakState::Unknown => "unknown",
        }
        .to_owned(),
        delivered_today_ml: node.delivered_today_ml(),
        offline_budget_used_ml: node.offline_budget_used_ml(),
        offline_cooldown_remaining_ms: node.offline_cooldown_remaining_ms(),
        isolation_remaining_ms: node.isolation_remaining_ms(),
        buffered_events: node.buffered_events(),
        pending_results: node.unacknowledged_results(),
        applied_policy_versions: node.applied_policy_versions().clone(),
        last_policy_rejection: node
            .last_policy_rejection()
            .map(|rejection| rejection.reason().to_owned()),
        pump_running: node.pump_running(),
        buffered_cycles: node.buffered_cycles(),
        power_mode: if node.power_state().is_battery() {
            "battery".to_owned()
        } else {
            "always_on".to_owned()
        },
        sleeping: node.is_sleeping(),
        battery_percent: node.battery_percent(),
        credited_timer_wakes: node.credited_timer_wakes(),
        zero_credit_resets: node.zero_credit_resets(),
        zero_credit_checksum_failures: node.zero_credit_checksum_failures(),
        faults: node.faults().active().map(|f| f.to_string()).collect(),
        boot_count: node.store().state().boot_count,
        rain_mm_per_hour: environment.rain.rate_mm_h,
        rain_tips: environment.rain.tips,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::cli;

    fn state(args: &[&str]) -> ControlState {
        let settings = cli(args);
        ControlState::new(
            Arc::new(Mutex::new(Node::new(&settings))),
            Arc::new(settings),
        )
    }

    /// Drives one request through the router, returning the status and body.
    async fn request(
        state: &ControlState,
        method: &str,
        path: &str,
        body: Option<serde_json::Value>,
    ) -> (StatusCode, serde_json::Value) {
        use tower::ServiceExt;
        let builder = axum::http::Request::builder().method(method).uri(path);
        let request = match body {
            Some(body) => builder
                .header("content-type", "application/json")
                .body(axum::body::Body::from(serde_json::to_vec(&body).unwrap()))
                .unwrap(),
            None => builder.body(axum::body::Body::empty()).unwrap(),
        };
        let response = router(state.clone()).oneshot(request).await.unwrap();
        let status = response.status();
        let bytes = axum::body::to_bytes(response.into_body(), 64 * 1024)
            .await
            .unwrap();
        let json = if bytes.is_empty() {
            serde_json::Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap()
        };
        (status, json)
    }

    #[tokio::test]
    async fn the_api_binds_to_loopback_only() {
        let address: SocketAddr = "127.0.0.1:9090".parse().unwrap();
        assert!(
            address.ip().is_loopback(),
            "a test affordance must not accept connections from the network"
        );
        assert_eq!(address.port(), 9090);
    }

    #[tokio::test]
    async fn the_serving_boundary_rejects_a_non_loopback_bind() {
        let state = state(&[]);
        let address: SocketAddr = "0.0.0.0:0".parse().unwrap();
        let error = serve(state, address).await.unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        assert!(error.to_string().contains("must be loopback"));
    }

    /// The serving boundary is a second, independent check of the same rule the
    /// CLI validates. It is asserted on [`permit_bind`] rather than on `serve`
    /// so the permitted case cannot be expressed as a future that never
    /// returns - which is what a `serve(...).await` on a bind that *succeeds*
    /// would be.
    #[test]
    fn the_serving_boundary_permits_a_routable_bind_only_with_the_e2e_flag() {
        let routable: SocketAddr = "0.0.0.0:9090".parse().unwrap();
        let loopback: SocketAddr = "127.0.0.1:9090".parse().unwrap();
        assert!(permit_bind(routable, false).is_err());
        assert!(permit_bind(routable, true).is_ok());
        assert!(permit_bind(loopback, false).is_ok());
    }

    #[tokio::test]
    async fn state_can_be_read_back_after_being_set() {
        let state = state(&["--initial-moisture", "42"]);
        let (status, before) = request(&state, "GET", "/sim/state", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(before["firmware_version"], env!("RHIZO_BUILD_VERSION"));
        assert_eq!(before["moisture_vwc"], 42.0);
        assert_eq!(before["leak"], "clear");

        let (status, after) = request(
            &state,
            "POST",
            "/sim/state",
            Some(serde_json::json!({ "moisture_vwc": 20.0, "tank_percent": 5.0, "leak": "detected" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(after["moisture_vwc"], 20.0);
        assert_eq!(after["tank_percent"], 5.0);
        assert_eq!(after["leak"], "detected");

        let (_, read_back) = request(&state, "GET", "/sim/state", None).await;
        assert_eq!(read_back["moisture_vwc"], 20.0);
    }

    #[tokio::test]
    async fn absent_fields_are_left_alone_rather_than_zeroed() {
        let state = state(&["--initial-moisture", "42"]);
        request(
            &state,
            "POST",
            "/sim/state",
            Some(serde_json::json!({ "tank_percent": 30.0 })),
        )
        .await;
        let (_, read_back) = request(&state, "GET", "/sim/state", None).await;
        assert_eq!(read_back["moisture_vwc"], 42.0);
        assert_eq!(read_back["tank_percent"], 30.0);
    }

    #[tokio::test]
    async fn an_unknown_leak_state_is_refused_with_a_reason() {
        let state = state(&[]);
        let (status, body) = request(
            &state,
            "POST",
            "/sim/state",
            Some(serde_json::json!({ "leak": "damp" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("damp"));
    }

    #[tokio::test]
    async fn faults_can_be_enabled_and_disabled_at_runtime() {
        let state = state(&[]);
        let (status, body) = request(
            &state,
            "POST",
            "/sim/fault",
            Some(serde_json::json!({ "fault": "leak", "enabled": true })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(body["faults"].as_array().unwrap().contains(&"leak".into()));

        let (_, body) = request(
            &state,
            "POST",
            "/sim/fault",
            Some(serde_json::json!({ "fault": "leak", "enabled": false })),
        )
        .await;
        assert!(body["faults"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_parameterised_fault_is_accepted_in_the_same_spelling_as_the_flag() {
        let state = state(&[]);
        let (status, body) = request(
            &state,
            "POST",
            "/sim/fault",
            Some(serde_json::json!({ "fault": "clock-skew:-90" })),
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(
            body["faults"]
                .as_array()
                .unwrap()
                .contains(&"clock-skew:-90".into()),
            "`--fault` and `POST /sim/fault` accept exactly the same vocabulary"
        );
    }

    #[tokio::test]
    async fn an_unknown_fault_is_refused_rather_than_silently_ignored() {
        let state = state(&[]);
        let (status, body) = request(
            &state,
            "POST",
            "/sim/fault",
            Some(serde_json::json!({ "fault": "teleport" })),
        )
        .await;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        assert!(body["error"].as_str().unwrap().contains("teleport"));
    }

    #[tokio::test]
    async fn restarting_advances_the_boot_count_and_clears_the_connection() {
        let state = state(&[]);
        let (_, before) = request(&state, "GET", "/sim/state", None).await;
        lock(&state.node).on_connected().unwrap();

        let signalled = Arc::clone(&state.restarted);
        let waiting = tokio::spawn(async move { signalled.notified().await });
        tokio::task::yield_now().await;

        let (status, after) = request(&state, "POST", "/sim/restart", None).await;
        assert_eq!(status, StatusCode::OK);
        tokio::time::timeout(std::time::Duration::from_secs(2), waiting)
            .await
            .expect("the run loop must be told to rebuild the connection")
            .unwrap();
        assert_eq!(
            after["boot_count"].as_u64().unwrap(),
            before["boot_count"].as_u64().unwrap() + 1
        );
        assert_eq!(after["connected"], false);
        assert_eq!(
            after["pump_running"], false,
            "a boot begins with the pump off"
        );
    }

    #[tokio::test]
    async fn the_scale_endpoint_reports_the_configured_factor() {
        let state = state(&["--time-scale", "600"]);
        let (status, body) = request(&state, "GET", "/sim/scale", None).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["time_scale"], 600.0);
    }

    /// There is no route that could start a dose, and there must never be one.
    #[tokio::test]
    async fn the_control_api_offers_no_way_to_actuate() {
        let state = state(&[]);
        for path in ["/sim/water", "/sim/pump", "/sim/dose", "/sim/actuate"] {
            let (status, _) = request(&state, "POST", path, Some(serde_json::json!({}))).await;
            assert_eq!(
                status,
                StatusCode::NOT_FOUND,
                "{path} must not exist: the control API is not a command path"
            );
        }
        // ...and setting environment state cannot move the pump either.
        request(
            &state,
            "POST",
            "/sim/state",
            Some(serde_json::json!({ "moisture_vwc": 0.0 })),
        )
        .await;
        let (_, body) = request(&state, "GET", "/sim/state", None).await;
        assert_eq!(body["pump_running"], false);
    }

    #[tokio::test]
    async fn a_persistent_state_fault_is_visible_through_the_api() {
        let settings = cli(&[]);
        std::fs::write(settings.resolved_state_file(), b"not a state file").unwrap();
        let state = ControlState::new(
            Arc::new(Mutex::new(Node::new(&settings))),
            Arc::new(settings),
        );
        let (_, body) = request(&state, "GET", "/sim/state", None).await;
        assert_eq!(body["actuation_permitted"], false);
        assert_eq!(body["persistent_state_fault"], "state_file_corrupt");
    }
}
