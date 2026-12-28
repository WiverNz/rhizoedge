//! Hub hardware services (MOD-13): a Node's plan as typed data, what each
//! model stands for, what is there, the checks, the diff and the block for
//! the Node, and the plan's storage, history and reconciliation, under the
//! HTTP layer (`api/components`) and beside the configuration lifecycle
//! (`control/config`).

pub mod board;
pub mod catalog;
pub mod checks;
pub mod configuration;
pub mod diff;
pub mod models;
pub mod observed;
pub mod plan;
pub mod service;
pub mod store;
pub mod usb;
