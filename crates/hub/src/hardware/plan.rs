//! A Node's hardware plan as the owner wants it (MOD-13): the typed
//! Components, with no HTTP and no SQL. The API reads and writes these as
//! JSON; [`super::store`] keeps them.

use serde::{Deserialize, Serialize};

/// The battery a gauge watches, sent to its Node as BQ27441 parameters; a
/// gauge without parameters (MAX17043, DFR0528) takes only `low_power`.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GaugeWanted {
    /// Battery profile, a catalog part key (`laskakit-lipol-6060100-5000`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<String>,
    /// The owner's capacity, mAh, over the profile's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capacity_mah: Option<f64>,
    /// The charge current the module is set to, mA (Babysitter S2), for the
    /// Taper Rate.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub charge_ma: Option<f64>,
    /// Sleep between readings where the gauge can (MAX17043).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power: Option<bool>,
}

/// Converter settings of a NAU7802 scale, sent to its Node with the plan.
/// Absent fields keep what the Node has. The scale's role and calibration
/// are the Hub's own (`/scales`), never sent; `load_cell` and `bridge_ohm`
/// only feed the excitation check before anything is sent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ScaleWanted {
    /// Low-power mode of the converter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low_power: Option<bool>,
    /// PGA gain.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<u8>,
    /// Samples per second.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rate: Option<u16>,
    /// Excitation LDO voltage, mV.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ldo_mv: Option<u16>,
    /// The load cell on this channel, a catalog key, for the excitation check.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_cell: Option<String>,
    /// The bridge's input resistance (E+ to E-) measured on the bench, ohms,
    /// for a cell whose datasheet gives none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bridge_ohm: Option<f64>,
}

/// One Component as the owner wants it.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Wanted {
    /// The Component id on the Node.
    pub id: String,
    /// The catalog or owner model key.
    pub model: String,
    /// Bus address (I2C or Modbus).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub address: Option<u16>,
    /// GPIO pins.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pins: Vec<u8>,
    /// The measurement point it serves.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub point: Option<String>,
    /// The light channel of a DFR0457, 1-based.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel: Option<u8>,
    /// `pump_switch` for a DFR0457 in the pump supply, `tank_high` for a
    /// full-tank contact.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    /// A NAU7802's converter settings; `channel` 2 is its channel B.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scale: Option<ScaleWanted>,
    /// A fuel gauge's battery (ADR-036).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gauge: Option<GaugeWanted>,
    /// In service (a sensor taken out of service keeps its place).
    #[serde(default = "yes")]
    pub enabled: bool,
}
const fn yes() -> bool {
    true
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
/// A Node's wanted Components.
pub struct Plan {
    /// The Components wanted.
    pub components: Vec<Wanted>,
}

impl Plan {
    /// The plan as stored (`desired_json`, `sent_json` ...).
    #[must_use]
    pub fn text(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{\"components\":[]}".into())
    }
}
