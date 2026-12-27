//! The hardware of a Node set through the Hub (PRD 132, M13-057).
//!
//! The `peripherals` block of `node.config` names fitted parts as typed
//! fields, never console lines. This module turns it into the provisioning the
//! Node would have, with the checks of `provision`: the same validators for
//! soil, calibrations and peripherals, and the board's own resource table.
//! What it returns is complete or nothing: the caller stores it whole and
//! restarts, or keeps what it has.
//!
//! Three rules go beyond `provision`:
//! - **Never while a dose is open.** The block is refused with `watering`.
//! - **The pump range can only shrink.** A narrower range inside the present
//!   one, or none; a new or wider one is `pump_limit` (SAFETY-007).
//! - **No inversion.** An inverted contact reads a broken wire as safe, so the
//!   block has no field for it.
#[allow(unused_imports)]
use crate::prelude::*;

use crate::env::{LightChannel, Peripherals, PowerMonitor};
use crate::inputs::{PumpRate, WaterInputs};
use crate::persist::Provisioning;
use crate::sensors::{SoilCalibration, SoilConfig};
use rhizo_mqtt_contract::payload::PeripheralConfig;

/// The hardware part of a provisioning.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hardware {
    /// Soil probes.
    pub soil: SoilConfig,
    /// Tank, leak and pump supply switch.
    pub water_inputs: WaterInputs,
    /// The range of the fitted pump.
    pub pump_rate: Option<PumpRate>,
    /// Everything else.
    pub peripherals: Peripherals,
}

impl Hardware {
    /// What a provisioning has now.
    #[must_use]
    pub fn of(p: &Provisioning) -> Self {
        Self {
            soil: p.soil.clone(),
            water_inputs: p.water_inputs,
            pump_rate: p.pump_rate,
            peripherals: p.peripherals.clone(),
        }
    }

    /// Writes it into a provisioning.
    pub fn store(self, p: &mut Provisioning) {
        p.soil = self.soil;
        p.water_inputs = self.water_inputs;
        p.pump_rate = self.pump_rate;
        p.peripherals = self.peripherals;
    }
}

/// Why a block is refused; [`Refusal::reason`] is the code of the status.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Refusal {
    /// A value or combination `provision` refuses too.
    Invalid(&'static str),
    /// The board has no free pins or units for it.
    Resources(String),
    /// It would create or widen the pump range.
    PumpLimit,
    /// A dose is open.
    Watering,
}

impl Refusal {
    /// The `config_rejected.reason` (mqtt-v1 §5.5).
    #[must_use]
    pub const fn reason(&self) -> &'static str {
        match self {
            Self::Invalid(_) => "peripherals",
            Self::Resources(_) => "resources",
            Self::PumpLimit => "pump_limit",
            Self::Watering => "watering",
        }
    }
}

/// The hardware after `remote`, checked as `provision` checks it, or why not.
/// `dose_open` is whether a dose is recorded as in flight.
///
/// # Errors
/// The first [`Refusal`]; nothing has changed then.
pub fn next(
    current: &Provisioning,
    remote: &PeripheralConfig,
    board: Option<&'static crate::resources::BoardResources>,
    dose_open: bool,
) -> Result<Hardware, Refusal> {
    let before = Hardware::of(current);
    let mut hw = before.clone();
    let p = &mut hw.peripherals;
    if let Some(on) = remote.sht45 {
        p.sht45 = on;
    }
    if let Some(on) = remote.veml7700 {
        p.veml7700 = on;
    }
    if let Some(address) = remote.par {
        p.par = (address != 0).then_some(address);
    }
    if let Some(address) = remote.oled {
        p.oled = (address != 0).then_some(address);
    }
    if let Some(on) = remote.tank_high {
        p.tank_high = on;
    }
    if let Some(on) = remote.husb238 {
        p.husb238 = on;
    }
    if let Some(g) = remote.battery_gauge {
        p.gauge = (g.driver != rhizo_mqtt_contract::payload::GaugeDriver::None).then_some(g);
    }
    if let Some(on) = remote.rain {
        p.rain = match (on, p.rain) {
            (true, Some(kept)) => Some(kept),
            (true, None) => Some(crate::rain::RainConfig::default()),
            (false, _) => None,
        };
    }
    if let Some(mask) = remote.lights {
        let mut lights: Vec<LightChannel> = Vec::new();
        for channel in 1..=Peripherals::MAX_LIGHTS {
            if mask & (1 << (channel - 1)) == 0 {
                continue;
            }
            // A kept channel keeps its own limits; a new one starts with the
            // compiled ones and on/off only.
            lights.push(
                p.lights
                    .iter()
                    .copied()
                    .find(|l| l.channel == channel)
                    .unwrap_or(LightChannel {
                        channel,
                        ..LightChannel::default()
                    }),
            );
        }
        p.lights = lights;
    }
    // The scales (M16): NAU7802 with its settings and channel B, KIT0176
    // kits by address. Checked below with everything else.
    p.apply_scales(remote);
    if let Some(monitors) = remote.ina260 {
        p.ina260 = monitors
            .iter()
            .filter(|m| m.address != 0)
            .map(|m| PowerMonitor {
                address: m.address,
                point: m.point.as_str().into(),
            })
            .collect();
    }
    if let Some(on) = remote.tank {
        hw.water_inputs.tank = on;
    }
    if let Some(on) = remote.leak {
        hw.water_inputs.leak = on;
    }
    if let Some(on) = remote.pump_switch {
        hw.water_inputs.pump_switch = on;
    }
    if let Some(addresses) = remote.soil {
        let wanted: Vec<u8> = addresses.iter().copied().filter(|a| *a != 0).collect();
        hw.soil = if wanted.is_empty() {
            SoilConfig::default()
        } else {
            let kept = hw
                .soil
                .calibrations
                .iter()
                .copied()
                .filter(|c| wanted.contains(&c.address))
                .collect();
            SoilConfig {
                kind: "sen0601".into(),
                addresses: wanted,
                calibrations: kept,
            }
        };
    }
    if let Some(list) = remote.soil_cal {
        hw.soil.calibrations = list
            .iter()
            .filter(|c| c.address != 0)
            .map(|c| SoilCalibration {
                address: c.address,
                raw_low: c.raw_low,
                vwc_low: c.vwc_low,
                raw_high: c.raw_high,
                vwc_high: c.vwc_high,
            })
            .collect();
    }
    if let Some([lo, hi]) = remote.pump_rate {
        hw.pump_rate = if lo == 0 && hi == 0 {
            None
        } else {
            match before.pump_rate {
                Some(now) if now.min_ml_per_min <= lo && hi <= now.max_ml_per_min && lo <= hi => {
                    Some(PumpRate {
                        min_ml_per_min: lo,
                        max_ml_per_min: hi,
                    })
                }
                _ => return Err(Refusal::PumpLimit),
            }
        };
    }
    if hw == before {
        return Ok(hw);
    }
    if dose_open {
        return Err(Refusal::Watering);
    }
    hw.soil.validate().map_err(Refusal::Invalid)?;
    let soil: &[u8] = if hw.soil.kind == "sen0601" {
        &hw.soil.addresses
    } else {
        &[]
    };
    hw.peripherals
        .validate(soil, Peripherals::MAX_LIGHTS)
        .map_err(Refusal::Invalid)?;
    if let Some(board) = board {
        let wanted =
            crate::resources::wanted(&hw.peripherals, hw.soil.kind == "sen0601", hw.water_inputs);
        crate::resources::allocate(board, &wanted).map_err(|c| Refusal::Resources(c.describe()))?;
    }
    Ok(hw)
}

#[cfg(test)]
#[allow(clippy::unwrap_used)]
mod tests {
    use super::*;
    use rhizo_mqtt_contract::payload::{PowerMonitorConfig, PowerPoint, SoilCalibrationConfig};

    fn board() -> Option<&'static crate::resources::BoardResources> {
        Some(&crate::resources::boards::devkitm1::RESOURCES)
    }

    #[test]
    fn soil_contacts_lights_and_monitors_are_set_like_provision_sets_them() {
        let p = Provisioning::default();
        let remote = PeripheralConfig {
            soil: Some([1, 2, 0]),
            soil_cal: Some([
                SoilCalibrationConfig {
                    address: 2,
                    raw_low: 100,
                    vwc_low: 50,
                    raw_high: 400,
                    vwc_high: 350,
                },
                SoilCalibrationConfig::default(),
                SoilCalibrationConfig::default(),
            ]),
            tank: Some(true),
            leak: Some(true),
            lights: Some(0b01),
            ina260: Some([
                PowerMonitorConfig {
                    address: 0x40,
                    point: PowerPoint::Light1,
                },
                PowerMonitorConfig::default(),
                PowerMonitorConfig::default(),
                PowerMonitorConfig::default(),
            ]),
            ..PeripheralConfig::default()
        };
        let hw = next(&p, &remote, board(), false).unwrap();
        assert_eq!(hw.soil.kind, "sen0601");
        assert_eq!(hw.soil.addresses, [1, 2]);
        assert_eq!(hw.soil.calibrations[0].address, 2);
        assert!(hw.water_inputs.tank && hw.water_inputs.leak);
        assert_eq!(hw.peripherals.lights[0].channel, 1);
        assert!(
            !hw.peripherals.lights[0].dimming,
            "a new light is on/off only"
        );
        assert_eq!(hw.peripherals.ina260[0].point, "light-1");
        assert_eq!(hw.pump_rate, None, "no field makes a pump");
    }

    #[test]
    fn nothing_changes_while_a_dose_is_open_but_a_repeat_is_harmless() {
        let p = Provisioning::default();
        let remote = PeripheralConfig {
            sht45: Some(true),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &remote, board(), true), Err(Refusal::Watering));
        // The same hardware again changes nothing, so a dose does not matter.
        let same = PeripheralConfig {
            sht45: Some(false),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &same, board(), true).unwrap(), Hardware::of(&p));
    }

    #[test]
    fn the_pump_range_can_only_shrink_or_go() {
        let mut p = Provisioning::default();
        let create = PeripheralConfig {
            pump_rate: Some([45, 85]),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &create, board(), false), Err(Refusal::PumpLimit));
        p.pump_rate = Some(PumpRate {
            min_ml_per_min: 45,
            max_ml_per_min: 85,
        });
        let wider = PeripheralConfig {
            pump_rate: Some([40, 85]),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &wider, board(), false), Err(Refusal::PumpLimit));
        let narrower = PeripheralConfig {
            pump_rate: Some([50, 80]),
            ..PeripheralConfig::default()
        };
        assert_eq!(
            next(&p, &narrower, board(), false).unwrap().pump_rate,
            Some(PumpRate {
                min_ml_per_min: 50,
                max_ml_per_min: 80
            })
        );
        let gone = PeripheralConfig {
            pump_rate: Some([0, 0]),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &gone, board(), false).unwrap().pump_rate, None);
    }

    #[test]
    fn the_board_table_refuses_what_has_no_pins() {
        let p = Provisioning::default();
        // The DevKitM-1 has no full-tank contact.
        let high = PeripheralConfig {
            tank_high: Some(true),
            ..PeripheralConfig::default()
        };
        assert!(matches!(
            next(&p, &high, board(), false),
            Err(Refusal::Resources(_))
        ));
        // The pump switch takes light 2.
        let both = PeripheralConfig {
            pump_switch: Some(true),
            lights: Some(0b10),
            ..PeripheralConfig::default()
        };
        let refused = next(&p, &both, board(), false).unwrap_err();
        assert_eq!(refused.reason(), "resources");
        // A PAR probe on a soil probe's address is refused as provision does.
        let par = PeripheralConfig {
            soil: Some([1, 0, 0]),
            par: Some(1),
            ..PeripheralConfig::default()
        };
        assert_eq!(
            next(&p, &par, board(), false).unwrap_err().reason(),
            "peripherals"
        );
    }

    #[test]
    fn removing_soil_drops_its_calibrations() {
        let p = Provisioning {
            soil: SoilConfig {
                kind: "sen0601".into(),
                addresses: vec![1, 2],
                calibrations: vec![SoilCalibration {
                    address: 2,
                    raw_low: 100,
                    vwc_low: 50,
                    raw_high: 400,
                    vwc_high: 350,
                }],
            },
            ..Provisioning::default()
        };
        let keep_one = PeripheralConfig {
            soil: Some([1, 0, 0]),
            ..PeripheralConfig::default()
        };
        let hw = next(&p, &keep_one, board(), false).unwrap();
        assert_eq!(hw.soil.addresses, [1]);
        assert!(hw.soil.calibrations.is_empty());
        let none = PeripheralConfig {
            soil: Some([0, 0, 0]),
            ..PeripheralConfig::default()
        };
        assert_eq!(next(&p, &none, board(), false).unwrap().soil.kind, "none");
    }
}
