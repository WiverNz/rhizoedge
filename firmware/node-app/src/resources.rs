//! Board resources: the shared allocator and tables live in
//! `rhizo-board-resources`; this module adds how a provisioning claims them.
pub use rhizo_board_resources::*;

#[allow(unused_imports)]
use crate::prelude::*;

/// The configuration a [`crate::env::Peripherals`] and the contact settings
/// describe.
pub fn wanted(
    p: &crate::env::Peripherals,
    rs485_soil: bool,
    inputs: crate::inputs::WaterInputs,
) -> Wanted {
    let mut i2c: Vec<(String, u8)> = Vec::new();
    for d in crate::drivers::FIXED_I2C.iter().filter(|d| (d.enabled)(p)) {
        i2c.push((d.model.into(), d.address));
    }
    if p.veml7700 {
        i2c.push(("veml7700".into(), crate::env::veml7700::ADDRESS));
    }
    for m in &p.ina260 {
        i2c.push(("ina260".into(), m.address));
    }
    if p.husb238 {
        i2c.push(("husb238".into(), crate::env::husb238::ADDRESS));
    }
    if let Some(address) = p.oled {
        i2c.push(("oled".into(), address));
    }
    if p.rain.is_some() {
        i2c.push(("sen0575".into(), crate::rain::sen0575::ADDRESS));
    }
    // One NAU7802 at its fixed address; its channel B is the same chip.
    if p.scale.is_some() {
        i2c.push(("nau7802".into(), crate::scale::nau7802::ADDRESS));
    }
    for k in &p.kit0176 {
        i2c.push(("kit0176".into(), k.address));
    }
    if let Some(g) = &p.gauge
        && let (Some(key), Some(address)) =
            (crate::gauge::expected_key(g), crate::gauge::address(g))
    {
        i2c.push((key.into(), address));
    }
    Wanted {
        rs485: rs485_soil || p.par.is_some(),
        tank: inputs.tank,
        leak: inputs.leak,
        pump_switch: inputs.pump_switch,
        tank_high: p.tank_high,
        lights: p.lights.iter().map(|l| l.channel).collect(),
        i2c,
        #[cfg(feature = "camera")]
        camera: p.camera.map(|c| c.kind),
        #[cfg(not(feature = "camera"))]
        camera: None,
    }
}
