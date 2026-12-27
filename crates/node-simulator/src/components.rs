//! What a `node.config` peripherals block does to the simulated hardware, in
//! one place (MOD-12): the actual application and the preview the refusal
//! check runs both go through [`apply_to`], and the monitoring groups a block
//! switches by one Boolean are one [`SWITCHED`] row each. The physical models
//! stay in [`crate::model`]; this module only says which parts exist.
use crate::capabilities::Capabilities;
use crate::cli::SensorGroup;
use rhizo_mqtt_contract::payload::PeripheralConfig;

/// A sensor group a block switches with one Boolean field.
pub struct Switched {
    /// The simulated group.
    pub group: SensorGroup,
    /// The block's field for it; `None` keeps what the Node has.
    pub field: fn(&PeripheralConfig) -> Option<bool>,
    /// Model id in the shared model table.
    pub model: &'static str,
    /// Its id in the resource check.
    pub use_id: &'static str,
    /// Its role in the resource check, where the model has more than one.
    pub role: Option<&'static str>,
}

/// Every group switched by one Boolean, in the order the resource check adds
/// them.
pub const SWITCHED: &[Switched] = &[
    Switched {
        group: SensorGroup::Tank,
        field: |p| p.tank,
        model: "ls03",
        use_id: "tank",
        role: None,
    },
    Switched {
        group: SensorGroup::Leak,
        field: |p| p.leak,
        model: "sen0454",
        use_id: "leak",
        role: None,
    },
    Switched {
        group: SensorGroup::TankHigh,
        field: |p| p.tank_high,
        model: "sen0368",
        use_id: "tank-high",
        role: Some("tank_high"),
    },
    Switched {
        group: SensorGroup::Rain,
        field: |p| p.rain,
        model: "sen0575",
        use_id: "rain",
        role: None,
    },
    // Channel B is the same chip at the same address: one use.
    Switched {
        group: SensorGroup::Scale,
        field: |p| p.scale,
        model: "nau7802",
        use_id: "scale",
        role: None,
    },
    Switched {
        group: SensorGroup::Air,
        field: |p| p.sht45,
        model: "sht45",
        use_id: "air",
        role: None,
    },
    Switched {
        group: SensorGroup::Lux,
        field: |p| p.veml7700,
        model: "veml7700",
        use_id: "lux",
        role: None,
    },
];

/// The row of a group, if a Boolean switches it.
#[must_use]
pub fn switched(group: SensorGroup) -> Option<&'static Switched> {
    SWITCHED.iter().find(|s| s.group == group)
}

/// The I2C address a part of this group answers at on the simulated bus: its
/// model's default in the shared table. `None` for a part not on I2C.
#[must_use]
pub fn i2c_address(group: SensorGroup) -> Option<u8> {
    use rhizo_board_resources::models::{Need, spec};
    match spec(switched(group)?.model)?.need {
        Need::I2c { default, .. } => Some(default),
        _ => None,
    }
}

/// Channel B goes with the chip: off when the scale is switched off.
const fn scale_b(p: PeripheralConfig) -> Option<bool> {
    match (p.scale, p.scale_channel_b) {
        (Some(false), _) => Some(false),
        (_, b) => b,
    }
}

/// Applies a block to declared hardware. An absent field keeps what is
/// there; the display is declared, not simulated. Returns whether anything
/// the Node declares changed. The battery gauge is the environment's and is
/// applied by the caller.
pub fn apply_to(caps: &mut Capabilities, p: PeripheralConfig) -> bool {
    let before = caps.clone();
    let soil = p.soil.map(|a| a.iter().filter(|a| **a != 0).count());
    for row in SWITCHED {
        if let Some(on) = (row.field)(&p) {
            caps.set_group(row.group, on);
        }
    }
    for (group, on) in [
        (SensorGroup::Par, p.par.map(|a| a != 0)),
        (SensorGroup::ScaleB, scale_b(p)),
        // One simulated probe per address, the first two.
        (SensorGroup::Soil, soil.map(|n| n > 0)),
        (SensorGroup::Soil2, soil.map(|n| n > 1)),
    ] {
        if let Some(on) = on {
            caps.set_group(group, on);
        }
    }
    if let Some(mask) = p.lights {
        caps.set_lights(mask);
    }
    if let Some(kits) = p.kit0176 {
        caps.set_kit0176(kits);
    }
    if let Some(address) = p.par.filter(|a| *a != 0) {
        caps.set_par_address(address);
    }
    if let Some(address) = p.oled {
        caps.set_display(address);
    }
    if let Some(on) = p.pump_switch {
        caps.set_pump_switch(on);
    }
    if p.pump_rate == Some([0, 0]) {
        caps.remove_pump();
    }
    *caps != before
}

#[cfg(test)]
mod tests {
    use super::*;
    use rhizo_board_resources::models::spec;

    /// Each row names a model of the shared table, groups are unique, and
    /// the I2C addresses are the datasheet ones, written here.
    #[test]
    fn rows_agree_with_the_model_table() {
        for row in SWITCHED {
            assert!(spec(row.model).is_some(), "{}", row.model);
            assert_eq!(SWITCHED.iter().filter(|o| o.group == row.group).count(), 1);
        }
        let expected = [
            (SensorGroup::Air, Some(0x44)),
            (SensorGroup::Lux, Some(0x10)),
            (SensorGroup::Rain, Some(0x1D)),
            (SensorGroup::Scale, Some(0x2A)),
            (SensorGroup::Tank, None),
            (SensorGroup::Leak, None),
            (SensorGroup::TankHigh, None),
            (SensorGroup::Par, None),
        ];
        for (group, address) in expected {
            assert_eq!(i2c_address(group), address, "{group}");
        }
    }
}
