//! Local operator REST API.
pub mod activity;
pub mod annotations;
pub mod audit;
pub mod bindings;
pub mod cameras;
pub mod catalog;
pub mod components;
pub mod custom;
pub mod energy;
pub mod firmware;
pub mod grow_lights;
pub mod hardware;
pub mod health;
pub mod intents;
pub mod lights;
pub mod measurement_policies;
pub mod moisture_reference;
pub mod names;
pub mod node_config;
pub mod nodes;
pub mod offline_policy;
pub mod overview;
#[cfg(test)]
mod owner_tests;
pub mod photos;
pub mod plants;
pub mod presets;
pub mod profiles;
pub mod rain;
pub mod recommendation;
pub mod scales;
#[cfg(test)]
mod scales_tests;
pub mod series;
pub mod server;
pub mod setup;
#[cfg(test)]
mod setup_tests;
pub mod storage;
pub mod support;
pub mod sync;
#[cfg(test)]
pub mod testsupport;
pub mod watering;
pub mod wiring;

use crate::metrics::Metrics;
use std::sync::Arc;

/// Shared handler state.
#[derive(Clone)]
pub struct ApiState {
    /// Authoritative registry database.
    pub db: rhizo_storage::HubDb,
    /// Process metrics and MQTT lifecycle.
    pub metrics: Metrics,
    /// The Hub clock. Injected rather than read directly, so a test can put a
    /// plant three hours in the past without waiting three hours (ADR-013).
    pub clock: Arc<dyn rhizo_domain::Clock>,
    /// The one path from a decision to the wire.
    ///
    /// Held by the API so `POST /water` runs the *same* gate and the *same*
    /// persist-before-publish order as the control loop. An HTTP handler with
    /// its own MQTT client would be a second actuation path, and SAFETY-003 and
    /// SAFETY-004 would hold only for one of them.
    pub commander: crate::control::command::Commander,
    /// Stable Hub identity reported by the composite overview.
    pub hub_id: String,
    /// Logical seconds per real second, shared with the simulator in M8.
    pub time_scale: f64,
    /// Whether the watering detector runs, for the timeline to report.
    pub detect_watering: bool,
    /// Configured telemetry retention, for diagnostics.
    pub retention: crate::config::RetentionConfig,
}
