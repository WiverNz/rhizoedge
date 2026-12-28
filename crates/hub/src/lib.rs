//! Rhizo Edge control plane.
//!
//! A library alongside the binary so its internals are reachable from
//! integration tests - ADR-001's boundary rule 4 makes integration tests the
//! one thing allowed to depend on `rhizo-hub`.
//!
//! # Status
//!
//! M0 delivered [`config`], M3 MQTT ingestion, M4 the Node registry, M5 plants
//! and recommendations, and M6 irrigation control: the gate, the machine, the
//! command lifecycle, offline reconciliation, and durable command intents.
//!
//! **Every path from a decision to the wire goes through
//! [`control::command::Commander`]**, which persists before it publishes and
//! never mints a second `command_id` for one dose. An HTTP handler or a control
//! pass with its own MQTT client would be a second actuation path, and the
//! safety invariants would then hold for only one of them.

#![forbid(unsafe_code)]
// Tests may `unwrap()`: a panic in a test is a failed assertion, not an
// unhandled failure (workspace lint policy, root Cargo.toml).
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used))]

pub mod api;
pub mod camera;
pub mod clock;
pub mod cloud;
pub mod config;
pub mod control;
pub mod energy;
pub mod error;
pub mod event_types;
pub mod faults;
pub mod firmware;
pub mod grow_lights;
pub mod hardware;
pub mod ingest;
#[cfg(test)]
mod ingest_tests;
pub mod lighting;
pub mod metrics;
pub mod mqtt;
pub mod node;
pub mod notify;
pub mod pipeline;
pub mod plant;
pub mod rain;
pub mod retention;
pub mod scale;
pub mod state;
pub mod supervisor;
pub mod vision;
pub mod watering_detector;

#[cfg(test)]
mod extension_tests;
