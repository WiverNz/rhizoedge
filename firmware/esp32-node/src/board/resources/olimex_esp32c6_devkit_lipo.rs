// This board's resource table lives in the shared crate
// `crates/board-resources/src/boards/olimex_esp32c6_devkit_lipo.rs`, so the Hub and the simulator
// check a plan against the same table the image checks at boot (M13-057).
pub use rhizo_node_app::resources::boards::olimex_esp32c6_devkit_lipo::RESOURCES;
