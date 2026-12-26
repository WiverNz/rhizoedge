// This board's resource table lives in the shared crate
// `crates/board-resources/src/boards/firebeetle2_esp32s3.rs`, so the Hub and the simulator
// check a plan against the same table the image checks at boot (M13-057).
pub use rhizo_node_app::resources::boards::firebeetle2_esp32s3::RESOURCES;
