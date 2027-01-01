//! The ESP32 Node's application logic, host-testable with fake adapters.
//!
//! # Why this is a crate and not a module
//!
//! [ADR-007](../../../docs/adr/007-esp32-rust-framework-and-toolchain.md)
//! requires that the application layer contain **no `esp_idf_*` import**, so
//! that SAFETY-002, -007, -011, and -013…-021 are covered by `cargo test` with
//! no board attached. Its illustrative layout puts that layer in
//! `firmware/esp32-node/src/app/` and enforces the rule with a grep. This crate
//! achieves the same isolation structurally instead: it does not depend on
//! `esp-idf-sys` at all, so an ESP-IDF symbol here does not compile. The ADR
//! states plainly that "a cleaner separation that achieves the same isolation is
//! acceptable, and the isolation is the requirement".
//!
//! Two things fall out of that choice and both are improvements:
//!
//! * these tests run on the **host toolchain pin** (1.101.0), so the safety
//!   logic is compiled by the same compiler as the rest of the project rather
//!   than by the nightly `riscv32imc-esp-espidf` needs (M9-001);
//! * `cargo test` here needs no target flag, no `build-std`, and no ESP-IDF
//!   installation, so a contributor with none of that can still run the safety
//!   suite.
//!
//! `firmware/esp32-node` depends on this crate by path and supplies the ESP-IDF
//! implementations of [`ports`].
//!
//! # What lives where
//!
//! | Concern | Module |
//! |---|---|
//! | hardware abstraction and its fakes | [`ports`], [`fakes`] |
//! | boot ordering (SAFETY-011) | [`boot`] |
//! | persistent state and checksums | [`persist`] |
//! | identity and boot identity | [`identity`] |
//! | the one actuation path | [`command`] |
//! | pending-result ledger (F-090-17…19) | [`ledger`] |
//! | command dedup ring (SAFETY-001) | [`dedup`] |
//! | interrupted dose (SAFETY-011) | [`recovery`] |
//! | configuration (§5.7) | [`config`] |
//! | policy store and activation (SAFETY-019) | [`policy`] |
//! | the one offline evaluator call site | [`offline`] |
//! | monotonic budget and cooldown (SAFETY-015) | [`budget`] |
//! | event buffer and gaps (SAFETY-016, -020) | [`buffer`] |
//! | limits on what the Hub can ask (M14-016) | [`hub_limits`] |
//! | power mode and the wake cycle (ADR-018) | [`power`], [`awake_hold`], [`wake`] |
//! | rails and warm-up | [`sampling`] |
//! | telemetry and status | [`telemetry`] |
//! | serial provisioning | [`provision`] |
//!
//! # The two rules this crate exists to keep
//!
//! **One actuation gate.** `rhizo_mqtt_contract::validate_water_command` is
//! called from exactly one place ([`command::authorise`]) and the pump is
//! driven from exactly one place ([`command::execute_authorised`]).
//!
//! **One offline evaluator.** `rhizo_policy::evaluate_offline` is called from
//! exactly one place ([`offline::evaluate_and_act`]).
//!
//! `tests/single_actuation_path.rs` checks both against the source text, the
//! same way the simulator's does.

#![no_std]
#![forbid(unsafe_code)]
#![warn(missing_docs)]
// Tests may `unwrap()`: a panic in a test is a failed assertion, not an
// unhandled failure (workspace lint policy, root Cargo.toml).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

// `no_std` with `alloc`, so the same logic serves boards without an ESP-IDF
// `std` environment. The default `std` feature only enables `std` in the
// dependencies; tests always have `std`.
extern crate alloc;
#[cfg(any(feature = "std", test))]
extern crate std;

/// The `alloc` names the `std` prelude would otherwise provide.
mod prelude {
    #[allow(unused_imports)]
    pub(crate) use alloc::{
        borrow::ToOwned,
        boxed::Box,
        format,
        string::{String, ToString},
        vec,
        vec::Vec,
    };
}

#[allow(unused_imports)]
use prelude::*;

pub mod awake_hold;
pub mod boot;
pub mod budget;
pub mod buffer;
#[cfg(feature = "camera")]
pub mod camera;
#[cfg(all(feature = "camera", feature = "std"))]
pub mod camera_link;
#[cfg(feature = "camera")]
pub mod camera_task;
pub mod clock;
pub mod command;
pub mod config;
pub mod dedup;
pub mod display;
pub mod drivers;
pub mod env;
pub mod fakes;
pub mod flash_store;
pub mod gauge;
#[cfg(feature = "camera")]
pub mod http;
pub mod hub_limits;
pub mod identity;
pub mod indicator;
pub mod inputs;
pub mod isolation;
pub mod ledger;
pub mod lights;
pub mod offline;
pub mod persist;
pub mod policy;
pub mod ports;
pub mod power;
pub mod provision;
pub mod pump_run;
pub mod rain;
pub mod recovery;
pub mod remote;
pub mod resources;
pub mod sampling;
pub mod scale;
pub mod sensors;
#[cfg(feature = "camera")]
pub mod sha256;
pub mod stepped;
pub mod telemetry;
pub mod telemetry_journal;
pub mod wake;
pub mod will;

/// The firmware version reported in `node.status`.
pub const FIRMWARE_VERSION: &str = concat!("rhizo-node-", env!("RHIZO_BUILD_VERSION"));

/// The board as this image knows it. Boards cannot report their own revision.
///
/// `memory` is the flash size and the heap size, as far as the platform can
/// read them. `sleep` is `Some` for an image that can sleep.
#[must_use]
pub fn hardware_info(
    board: &str,
    chip: &str,
    chip_revision: Option<String>,
    [flash_bytes, heap_bytes]: [Option<u32>; 2],
    sleep: Option<&persist::PersistedState>,
) -> alloc::boxed::Box<rhizo_mqtt_contract::payload::HardwareInfo> {
    alloc::boxed::Box::new(rhizo_mqtt_contract::payload::HardwareInfo {
        manifest_version: rhizo_mqtt_contract::payload::MANIFEST_VERSION,
        board: board.into(),
        board_revision: None,
        chip: chip.into(),
        chip_revision,
        power_modes: Some({
            use rhizo_mqtt_contract::payload::PowerMode;
            let mut modes = vec![PowerMode::AlwaysOn];
            if sleep.is_some() {
                modes.push(PowerMode::Battery);
            }
            modes
        }),
        flash_bytes,
        heap_bytes,
        sleep_limits: sleep.and_then(hub_limits::reported),
        simulated: false,
    })
}

/// Why this Node would refuse a dose now, for the status. `None` without a pump.
///
/// Only a report: [`command::authorise`] checks everything again for each dose.
#[must_use]
pub fn pump_blocks(
    state: &persist::PersistedState,
    gate: &command::GateInputs,
    actuators: &[rhizo_mqtt_contract::payload::ActuatorCapability],
) -> Option<Vec<String>> {
    use rhizo_mqtt_contract::{payload::ActuatorKind, safety::LeakState};
    if !actuators
        .iter()
        .any(|a| a.kind == ActuatorKind::IrrigationPump)
    {
        return None;
    }
    let tank = gate.tank_percent.filter(|t| t.is_finite());
    let rate_ok = gate.pump_ml_per_second.is_finite() && gate.pump_ml_per_second > 0.0;
    let left =
        rhizo_mqtt_contract::safety::FIRMWARE_MAX_DAILY_ML - state.daily_usage.delivered_ml();
    let reasons = [
        (!gate.clock_synced, "clock_unsynced"),
        (gate.leak == LeakState::Detected, "leak_detected"),
        (gate.leak == LeakState::Unknown, "leak_unknown"),
        (tank.is_none(), "tank_unknown"),
        (tank.is_some_and(|t| t <= gate.tank_min_percent), "tank_low"),
        (gate.pump_faulted, "pump_fault"),
        (!gate.pump_enabled, "pump_disabled"),
        (state.provisioning.pump_rate.is_none(), "pump_rate_unset"),
        (
            state.provisioning.pump_rate.is_some() && !rate_ok,
            "pump_rate_outside",
        ),
        (left <= 0.0, "node_daily_limit"),
        (config::pause_remaining_ms(state) > 0, "pump_pause"),
    ];
    Some(
        reasons
            .into_iter()
            .filter(|(blocks, _)| *blocks)
            .map(|(_, code)| code.to_owned())
            .collect(),
    )
}

/// The commands worth offering: only those with a Component behind them. A Node
/// still refuses each one for itself.
#[must_use]
pub fn accepted_commands(
    actuators: &[rhizo_mqtt_contract::payload::ActuatorCapability],
) -> Vec<String> {
    use rhizo_mqtt_contract::payload::ActuatorKind;
    let has = |kind| actuators.iter().any(|a| a.kind == kind);
    let mut commands = Vec::new();
    if has(ActuatorKind::IrrigationPump) {
        commands.push("water".into());
        commands.push("calibrate".into());
    }
    if has(ActuatorKind::GrowLight) {
        commands.push("light".into());
    }
    commands
}

/// The Node's own daily limit, for a Node that has a pump to limit.
#[must_use]
pub fn water_usage(
    state: &persist::PersistedState,
    actuators: &[rhizo_mqtt_contract::payload::ActuatorCapability],
) -> Option<rhizo_mqtt_contract::payload::WaterUsage> {
    use rhizo_mqtt_contract::payload::{ActuatorKind, WaterUsage};
    actuators
        .iter()
        .any(|a| a.kind == ActuatorKind::IrrigationPump)
        .then(|| {
            let delivered = state.daily_usage.delivered_ml();
            WaterUsage {
                delivered_24h_ml: delivered,
                remaining_ml: (rhizo_mqtt_contract::safety::FIRMWARE_MAX_DAILY_ML - delivered)
                    .max(0.0),
                pump_rate_ml_per_min: state
                    .provisioning
                    .pump_rate
                    .map(|r| [r.min_ml_per_min, r.max_ml_per_min]),
            }
        })
}

/// The compile-time limits reported read-only in `node.status`.
///
/// Read from the shared contract crate, never from configuration: no message
/// can change them (ADR-011, SAFETY-007).
#[must_use]
pub fn reported_limits() -> rhizo_mqtt_contract::payload::ReportedLimits {
    rhizo_mqtt_contract::payload::ReportedLimits {
        max_run_seconds: rhizo_mqtt_contract::safety::FIRMWARE_MAX_RUN_SECONDS,
        max_ml_per_run: rhizo_mqtt_contract::safety::FIRMWARE_MAX_ML_PER_RUN,
        max_daily_ml: rhizo_mqtt_contract::safety::FIRMWARE_MAX_DAILY_ML,
    }
}
