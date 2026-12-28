//! Hub hardware services (MOD-13): a Node's plan as typed data and its
//! storage, history and reconciliation, under the HTTP layer
//! (`api/components`) and beside the configuration lifecycle
//! (`control/config`).

pub mod plan;
pub mod store;
