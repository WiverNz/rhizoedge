//! Typed extensible measurement batches from ADR-017.
use crate::validation::ValidationReport;
use alloc::{
    string::{String, ToString},
    vec::Vec,
};
use serde::{Deserialize, Deserializer, Serialize, de};
use uuid::Uuid;

/// Known measurement kinds plus a preserved forward-compatible value.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum MeasurementKind {
    SoilMoisture,
    SoilTemperature,
    SoilEc,
    SoilPh,
    AmbientTemperature,
    AmbientHumidity,
    Illuminance,
    PotWeight,
    TankLevel,
    LeakState,
    NitrateConcentration,
    /// Supply voltage. Telemetry only: power is never a safety input
    /// ([ADR-018](../../../../docs/adr/018-battery-and-deep-sleep-node-mode.md) section 7).
    BatteryVoltage,
    /// Estimated state of charge. Telemetry only, for the same reason.
    BatteryPercent,
    /** Photosynthetic photon flux density, 400-700 nm (PAR sensor). */
    Ppfd,
    /** Voltage of a monitored load supply (power monitor). */
    LoadVoltage,
    /** Current into a monitored load (power monitor). */
    LoadCurrent,
    /** Power into a monitored load (power monitor). */
    LoadPower,
    /** Reservoir high-level switch reached; `true` means at or above it. */
    TankHigh,
    /** Output level a light channel is driven at, as applied by the Node. */
    LightOutput,
    /** Rainfall a tipping-bucket gauge has counted since its own counter
    started, millimetres. A counter, not a rate: only differences between two
    readings of the same sensor are rain, and a smaller value means the counter
    restarted. Never a soil-water signal (§5.16). */
    RainfallTotal,
    /** Bucket tips the gauge has counted since its counter started. */
    RainTips,
    /** The rain gauge's own working time, minutes, a 16-bit counter that
    restarts with the gauge. Tells a gauge restart from rain (§5.16). */
    RainGaugeUptime,
    /** Voltage of the USB Power Delivery contract a PD sink reports, volts:
    what was agreed, not what was measured. Telemetry only (ADR-018 §7). */
    PdVoltage,
    /** Current limit of that contract, amperes. Telemetry only. */
    PdCurrent,
    /** A load cell's raw ADC reading (NAU7802, 24-bit signed), the mean of
    one short burst. Not a mass: the Hub converts it with the calibration of
    that physical scale and applies its tare. Never a watering input. */
    ScaleRaw,
    /** Spread (max - min) of the same burst, counts: how still the reading
    was. The Hub judges stability in grams after calibration. */
    ScaleSpread,
    /** What a scale module did on its own since the last reading: 0 nothing,
    1 its tare (RST) button, 2 its own calibration (CAL) finished. Only a
    module with buttons reports it (DFRobot KIT0176); the Hub never applies
    the module's tare or calibration, it records them and asks for a check. */
    ScaleEvent,
    /** Battery current a fuel gauge measures, amperes, positive into the
    battery (charging), negative out of it. Telemetry only (ADR-018 §7). */
    BatteryCurrent,
    /** Battery power a fuel gauge reports, watts, same sign as the current. */
    BatteryPower,
    /** Remaining capacity a fuel gauge computes, mAh: its own estimate from
    counted charge and its battery model, not a measured energy. */
    BatteryRemainingCapacity,
    /** Capacity of a full battery as the fuel gauge has learnt it, mAh. */
    BatteryFullCapacity,
    /** Temperature the fuel gauge works with, °C: its own die unless a cell
    thermistor is configured, so not necessarily the cell. */
    BatteryTemperature,
    /** State of health a fuel gauge reports, percent of design capacity. */
    BatteryHealth,
    /** What a fuel gauge did or is in (ADR-036): 0 nothing, 1 configuration
    restored after the gauge lost it, 2 configuration written, 3 sealed with
    a key the Node does not have, 4 another chemistry variant than
    configured, 5 configuration update given up, 6 low-charge alert flag seen
    and cleared, 7 still initialising. 1, 2 and 6 are reported once; 3, 4, 5
    and 7 at every reading while they last. */
    BatteryGaugeEvent,
    Unknown(String),
}
impl Serialize for MeasurementKind {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(self.as_str())
    }
}
impl MeasurementKind {
    /** Wire name. */
    pub fn as_str(&self) -> &str {
        match self {
            Self::SoilMoisture => "soil_moisture",
            Self::SoilTemperature => "soil_temperature",
            Self::SoilEc => "soil_ec",
            Self::SoilPh => "soil_ph",
            Self::AmbientTemperature => "ambient_temperature",
            Self::AmbientHumidity => "ambient_humidity",
            Self::Illuminance => "illuminance",
            Self::PotWeight => "pot_weight",
            Self::TankLevel => "tank_level",
            Self::LeakState => "leak_state",
            Self::NitrateConcentration => "nitrate_concentration",
            Self::BatteryVoltage => "battery_voltage",
            Self::BatteryPercent => "battery_percent",
            Self::Ppfd => "ppfd",
            Self::LoadVoltage => "load_voltage",
            Self::LoadCurrent => "load_current",
            Self::LoadPower => "load_power",
            Self::TankHigh => "tank_high",
            Self::LightOutput => "light_output",
            Self::RainfallTotal => "rainfall_total",
            Self::RainTips => "rain_tips",
            Self::RainGaugeUptime => "rain_gauge_uptime",
            Self::PdVoltage => "pd_voltage",
            Self::PdCurrent => "pd_current",
            Self::ScaleRaw => "scale_raw",
            Self::ScaleSpread => "scale_spread",
            Self::ScaleEvent => "scale_event",
            Self::BatteryCurrent => "battery_current",
            Self::BatteryPower => "battery_power",
            Self::BatteryRemainingCapacity => "battery_remaining_capacity",
            Self::BatteryFullCapacity => "battery_full_capacity",
            Self::BatteryTemperature => "battery_temperature",
            Self::BatteryHealth => "battery_health",
            Self::BatteryGaugeEvent => "battery_gauge_event",
            Self::Unknown(v) => v,
        }
    }
    /** Compile-time spec for known values; unknown values are advisory. */
    pub const fn spec(&self) -> Option<KindSpec> {
        match self {
            Self::SoilMoisture => Some(KindSpec::scalar(Unit::VwcPercent, 0.0, 100.0)),
            Self::SoilTemperature => Some(KindSpec::scalar(Unit::Celsius, -20.0, 80.0)),
            Self::SoilEc => Some(KindSpec::scalar(Unit::UsCm, 0.0, 20_000.0)),
            Self::SoilPh => Some(KindSpec::scalar(Unit::Ph, 0.0, 14.0)),
            Self::AmbientTemperature => Some(KindSpec::scalar(Unit::Celsius, -40.0, 85.0)),
            Self::AmbientHumidity => Some(KindSpec::scalar(Unit::PercentRh, 0.0, 100.0)),
            Self::Illuminance => Some(KindSpec::scalar(Unit::Lux, 0.0, 200_000.0)),
            Self::PotWeight => Some(KindSpec::scalar(Unit::Gram, 0.0, 100_000.0)),
            Self::TankLevel => Some(KindSpec::scalar(Unit::Percent, 0.0, 100.0)),
            Self::LeakState => Some(KindSpec {
                unit: Unit::Boolean,
                class: MeasurementClass::Boolean,
                min: 0.0,
                max: 1.0,
            }),
            Self::NitrateConcentration => Some(KindSpec::scalar(Unit::MgL, 0.0, 5000.0)),
            // The range mqtt-v1.md section 5.1 states: a single lithium cell
            // through a 24 V bank, which is every supply ADR-018 contemplates.
            Self::BatteryVoltage => Some(KindSpec::scalar(Unit::Volt, 0.0, 30.0)),
            Self::BatteryPercent => Some(KindSpec::scalar(Unit::Percent, 0.0, 100.0)),
            // SEN0641 measures 0-2500; sunlight peaks near 2200.
            Self::Ppfd => Some(KindSpec::scalar(Unit::UmolM2S, 0.0, 3000.0)),
            // INA260: bus 0-36 V, current +/-15 A, power up to 36 V x 15 A.
            Self::LoadVoltage => Some(KindSpec::scalar(Unit::Volt, 0.0, 36.0)),
            Self::LoadCurrent => Some(KindSpec::scalar(Unit::Ampere, -15.0, 15.0)),
            Self::LoadPower => Some(KindSpec::scalar(Unit::Watt, 0.0, 540.0)),
            Self::TankHigh => Some(KindSpec {
                unit: Unit::Boolean,
                class: MeasurementClass::Boolean,
                min: 0.0,
                max: 1.0,
            }),
            Self::LightOutput => Some(KindSpec::scalar(Unit::Percent, 0.0, 100.0)),
            // SEN0575: a u32 of 1/10000 mm and a u32 tip counter.
            Self::RainfallTotal => Some(KindSpec::scalar(Unit::Millimetre, 0.0, 429_497.0)),
            Self::RainTips => Some(KindSpec::scalar(Unit::Count, 0.0, 4_294_967_295.0)),
            Self::RainGaugeUptime => Some(KindSpec::scalar(Unit::Minute, 0.0, 65_535.0)),
            // HUSB238: fixed PDOs 5-20 V, contract current 0.5-5 A.
            Self::PdVoltage => Some(KindSpec::scalar(Unit::Volt, 0.0, 20.0)),
            Self::PdCurrent => Some(KindSpec::scalar(Unit::Ampere, 0.0, 5.0)),
            Self::ScaleRaw => Some(KindSpec::scalar(Unit::Count, -8_388_608.0, 8_388_607.0)),
            Self::ScaleSpread => Some(KindSpec::scalar(Unit::Count, 0.0, 16_777_215.0)),
            Self::ScaleEvent => Some(KindSpec::scalar(Unit::Count, 0.0, 255.0)),
            // BQ27441: signed 16-bit mA and mW; capacities up to 32767 mAh;
            // temperature in 0.1 K. A single cell, so a few amperes at most.
            Self::BatteryCurrent => Some(KindSpec::scalar(Unit::Ampere, -32.768, 32.767)),
            Self::BatteryPower => Some(KindSpec::scalar(Unit::Watt, -32.768, 32.767)),
            Self::BatteryRemainingCapacity | Self::BatteryFullCapacity => {
                Some(KindSpec::scalar(Unit::MilliampereHour, 0.0, 65_535.0))
            }
            Self::BatteryTemperature => Some(KindSpec::scalar(Unit::Celsius, -40.0, 125.0)),
            Self::BatteryHealth => Some(KindSpec::scalar(Unit::Percent, 0.0, 100.0)),
            Self::BatteryGaugeEvent => Some(KindSpec::scalar(Unit::Count, 0.0, 255.0)),
            Self::Unknown(_) => None,
        }
    }
    /** Whether this contract version recognises the kind. An unrecognised kind
    is stored but never gates actuation (§5.1, SAFETY-012). */
    pub const fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown(_))
    }
    /** Whether the kind may be a policy's **primary control measurement**.
    Requires a recognised *scalar* kind: `trigger_below` / `resume_above`
    hysteresis and "continuous time below trigger" have no meaning for a boolean
    kind (§5.11, ADR-015 §4). A boolean safety input such as `leak_state`
    remains an independent hard veto - gate step 3 - and is never the control
    measurement. */
    pub const fn control_eligible(&self) -> bool {
        matches!(self.control_role(), ControlRole::Control)
            && matches!(
                self.spec(),
                Some(KindSpec {
                    class: MeasurementClass::Scalar,
                    ..
                })
            )
    }
    /** The authority a reading of this kind may have over irrigation.

    Every known kind is classified here explicitly, without a wildcard arm, so
    a new kind does not compile until someone decides its role. An unknown
    kind is advisory. */
    pub const fn control_role(&self) -> ControlRole {
        match self {
            // Soil and plant signals a policy may be built on.
            Self::SoilMoisture
            | Self::SoilTemperature
            | Self::SoilEc
            | Self::SoilPh
            | Self::AmbientTemperature
            | Self::AmbientHumidity
            | Self::PotWeight
            | Self::TankLevel
            | Self::NitrateConcentration => ControlRole::Control,
            // Boolean hard vetoes (gate step 3): they refuse, never request.
            Self::LeakState | Self::TankHigh => ControlRole::SafetyInput,
            // Power is never a safety input (ADR-018 section 7): telemetry,
            // chartable and alertable, granting and refusing nothing.
            Self::BatteryVoltage
            | Self::BatteryPercent
            | Self::LoadVoltage
            | Self::LoadCurrent
            | Self::LoadPower
            | Self::PdVoltage
            | Self::PdCurrent
            | Self::BatteryCurrent
            | Self::BatteryPower
            | Self::BatteryRemainingCapacity
            | Self::BatteryFullCapacity
            | Self::BatteryTemperature
            | Self::BatteryHealth
            | Self::BatteryGaugeEvent
            // Light is not a soil-water signal, and a light's own output
            // level is an actuator echo.
            | Self::Ppfd
            | Self::Illuminance
            | Self::LightOutput
            // Rain in a gauge is not water in a pot (§5.16): it may defer an
            // automatic dose, never request one.
            | Self::RainfallTotal
            | Self::RainTips
            | Self::RainGaugeUptime
            // Raw load cell counts, their spread and the module's button
            // events are diagnostics (ADR-020 amendments): only `pot_weight`,
            // a calibrated mass, may reach a watering decision.
            | Self::ScaleRaw
            | Self::ScaleSpread
            | Self::ScaleEvent
            | Self::Unknown(_) => ControlRole::Advisory,
        }
    }
    /** Whether the kind describes the Node's own supply rather than the
    plant. Such a reading may be recorded, charted, and alerted on, and may never
    reach an irrigation decision. */
    pub const fn is_power_telemetry(&self) -> bool {
        matches!(
            self,
            Self::BatteryVoltage
                | Self::BatteryPercent
                | Self::LoadVoltage
                | Self::LoadCurrent
                | Self::LoadPower
                | Self::PdVoltage
                | Self::PdCurrent
                | Self::BatteryCurrent
                | Self::BatteryPower
                | Self::BatteryRemainingCapacity
                | Self::BatteryFullCapacity
                | Self::BatteryTemperature
                | Self::BatteryHealth
                | Self::BatteryGaugeEvent
        )
    }
}
/// The authority a measurement kind may have over irrigation. Internal to the
/// contract crate's consumers; never on the wire.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ControlRole {
    /// Recorded, charted and alerted on; never a policy's control measurement.
    Advisory,
    /// May be a policy's primary control measurement.
    Control,
    /// A hard veto in the actuation gate; never the control measurement.
    SafetyInput,
}
/// Every kind this contract version recognises, once (MOD-05). Decoding
/// looks a wire name up here, and the Hub projects it for the UI, so a new
/// kind is added to the enum, [`MeasurementKind::as_str`],
/// [`MeasurementKind::spec`], [`MeasurementKind::control_role`] and this
/// table; a kind missing here decodes as unknown, which the contract tests
/// catch.
pub static KNOWN_KINDS: [MeasurementKind; 34] = [
    MeasurementKind::SoilMoisture,
    MeasurementKind::SoilTemperature,
    MeasurementKind::SoilEc,
    MeasurementKind::SoilPh,
    MeasurementKind::AmbientTemperature,
    MeasurementKind::AmbientHumidity,
    MeasurementKind::Illuminance,
    MeasurementKind::PotWeight,
    MeasurementKind::TankLevel,
    MeasurementKind::LeakState,
    MeasurementKind::NitrateConcentration,
    MeasurementKind::BatteryVoltage,
    MeasurementKind::BatteryPercent,
    MeasurementKind::Ppfd,
    MeasurementKind::LoadVoltage,
    MeasurementKind::LoadCurrent,
    MeasurementKind::LoadPower,
    MeasurementKind::TankHigh,
    MeasurementKind::LightOutput,
    MeasurementKind::RainfallTotal,
    MeasurementKind::RainTips,
    MeasurementKind::RainGaugeUptime,
    MeasurementKind::PdVoltage,
    MeasurementKind::PdCurrent,
    MeasurementKind::ScaleRaw,
    MeasurementKind::ScaleSpread,
    MeasurementKind::ScaleEvent,
    MeasurementKind::BatteryCurrent,
    MeasurementKind::BatteryPower,
    MeasurementKind::BatteryRemainingCapacity,
    MeasurementKind::BatteryFullCapacity,
    MeasurementKind::BatteryTemperature,
    MeasurementKind::BatteryHealth,
    MeasurementKind::BatteryGaugeEvent,
];
impl<'de> Deserialize<'de> for MeasurementKind {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let s = String::deserialize(d)?;
        Ok(KNOWN_KINDS
            .iter()
            .find(|k| k.as_str() == s)
            .cloned()
            .unwrap_or(Self::Unknown(s)))
    }
}
/// Canonical measurement unit.
///
/// An unrecognised unit decodes to [`Unit::Unknown`] instead of failing the
/// whole batch. A known kind with that unit then fails sample validation, so
/// only that sample is lost.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    VwcPercent,
    Celsius,
    UsCm,
    Ph,
    PercentRh,
    Lux,
    Gram,
    Percent,
    Boolean,
    MgL,
    Volt,
    /** Micromoles of photons per square metre per second. */
    UmolM2S,
    Ampere,
    Watt,
    /** Millimetres of precipitation. */
    Millimetre,
    /** A dimensionless count, such as bucket tips. */
    Count,
    /** Minutes. */
    Minute,
    /** Milliampere-hours of battery charge. */
    MilliampereHour,
    /** A unit this contract version does not know. Never sent. */
    #[serde(other)]
    Unknown,
}
/// Scalar versus boolean measurement class.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MeasurementClass {
    Scalar,
    Boolean,
}
/// Compile-time kind metadata.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct KindSpec {
    /** Canonical unit. */
    pub unit: Unit,
    /** Value class. */
    pub class: MeasurementClass,
    /** Inclusive scalar minimum. */
    pub min: f64,
    /** Inclusive scalar maximum. */
    pub max: f64,
}
impl KindSpec {
    const fn scalar(unit: Unit, min: f64, max: f64) -> Self {
        Self {
            unit,
            class: MeasurementClass::Scalar,
            min,
            max,
        }
    }
}
/// Typed measurement value. `None` in a sample is a failed read.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MeasurementValue {
    Scalar(f64),
    Boolean(bool),
}
/// Measurement quality.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    Ok,
    Uncalibrated,
    Suspect,
    Fault,
}

macro_rules! validated_string {
    ($name:ident,$label:literal) => {
        #[doc=$label]
        #[derive(Clone, Debug, Eq, PartialEq, Serialize)]
        pub struct $name(String);
        impl $name {
            /** Parses the MQTT-safe local identifier. */
            pub fn parse(s: &str) -> Result<Self, LocalIdError> {
                if s.is_empty()
                    || s.len() > 32
                    || !s.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_'
                    })
                {
                    Err(LocalIdError)
                } else {
                    Ok(Self(s.to_string()))
                }
            }
            /** String value. */
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Self::parse(&s).map_err(|_| de::Error::custom("invalid local identifier"))
            }
        }
    };
}
/// Invalid point/sensor/calibration reference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LocalIdError;
validated_string!(MeasurementPoint, "A measurement location within a Node.");
validated_string!(SensorId, "A stable sensor capability identifier.");
validated_string!(CalibrationRef, "An opaque calibration-record reference.");
fn default_point() -> MeasurementPoint {
    MeasurementPoint("default".to_string())
}
/// One typed sample in a sampling cycle.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct MeasurementSample {
    #[serde(default = "default_point")]
    /** Measurement point. */
    pub point: MeasurementPoint,
    /** Typed kind. */
    pub kind: MeasurementKind,
    /** Value or null on read failure. */
    pub value: Option<MeasurementValue>,
    /** Canonical consistency check. */
    pub unit: Unit,
    /** Sensor quality. */
    pub quality: Quality,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Declared sensor. */
    pub sensor_id: Option<SensorId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Calibration record. */
    pub calibration_ref: Option<CalibrationRef>,
}
impl MeasurementSample {
    /** Validates unit, class, physical bounds, and fault-null semantics. */
    pub fn validate(&self) -> ValidationReport {
        let mut r = ValidationReport::default();
        if let Some(spec) = self.kind.spec() {
            if self.unit != spec.unit {
                r.push("unit");
            }
            match (self.value, spec.class) {
                (Some(MeasurementValue::Scalar(v)), MeasurementClass::Scalar)
                    if v.is_finite() && v >= spec.min && v <= spec.max => {}
                (Some(MeasurementValue::Boolean(_)), MeasurementClass::Boolean) => {}
                (None, _) if self.quality == Quality::Fault => {}
                _ => r.push("value"),
            }
        }
        r
    }
    /** Unrecognised kinds and non-`Ok` quality are always advisory. Advisory
    status tracks *recognition*, not value class: a healthy `leak_state` sample
    is a recognised boolean safety input and gates actuation. */
    pub const fn advisory_only(&self) -> bool {
        !self.kind.is_known() || !matches!(self.quality, Quality::Ok)
    }
}
/// One atomic sampling-cycle batch.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct TelemetryBatch {
    /** Cycle UUID. */
    pub batch_id: Uuid,
    /** One to 64 samples. */
    pub samples: Vec<MeasurementSample>,
    /** Milliseconds on the Node's monotonic clock from taking the readings to
    publishing this message (§5.2). Absent from Nodes built before it. */
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub age_ms: Option<u64>,
}
/// Batch structural validation error.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum BatchError {
    Empty,
    TooMany,
}
impl TelemetryBatch {
    /** Validates only batch cardinality; samples remain partially usable. */
    pub fn validate(&self) -> Result<(), BatchError> {
        match self.samples.len() {
            0 => Err(BatchError::Empty),
            1..=64 => Ok(()),
            _ => Err(BatchError::TooMany),
        }
    }
}
/// Irrigation actuator state.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActuatorState {
    /** Stable actuator id. */
    pub actuator_id: SensorId,
    /** Actuator kind. */
    pub kind: ActuatorKind,
    /** Currently active. */
    pub active: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    /** Previous run duration. */
    pub last_run_ms: Option<u32>,
    /** Volume in rolling Node budget. */
    pub delivered_today_ml: f32,
    /** Hardware fault. */
    pub faulted: bool,
}
/// Declared actuator capability, including reserved expansion points.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActuatorKind {
    IrrigationPump,
    Valve,
    GrowLight,
    Fan,
    Heater,
    Humidifier,
    FertiliserDosingPump,
    #[serde(other)]
    Unknown,
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sample(kind: MeasurementKind, value: MeasurementValue, unit: Unit) -> MeasurementSample {
        MeasurementSample {
            point: default_point(),
            kind,
            value: Some(value),
            unit,
            quality: Quality::Ok,
            sensor_id: None,
            calibration_ref: None,
        }
    }
    #[test]
    fn all_specs_and_boundaries() {
        let cases = [
            (MeasurementKind::SoilMoisture, Unit::VwcPercent, 0., 100.),
            (MeasurementKind::SoilTemperature, Unit::Celsius, -20., 80.),
            (MeasurementKind::SoilEc, Unit::UsCm, 0., 20000.),
            (MeasurementKind::SoilPh, Unit::Ph, 0., 14.),
            (
                MeasurementKind::AmbientTemperature,
                Unit::Celsius,
                -40.,
                85.,
            ),
            (MeasurementKind::AmbientHumidity, Unit::PercentRh, 0., 100.),
            (MeasurementKind::Illuminance, Unit::Lux, 0., 200000.),
            (MeasurementKind::PotWeight, Unit::Gram, 0., 100000.),
            (MeasurementKind::TankLevel, Unit::Percent, 0., 100.),
            (MeasurementKind::NitrateConcentration, Unit::MgL, 0., 5000.),
            (
                MeasurementKind::RainfallTotal,
                Unit::Millimetre,
                0.,
                429_497.,
            ),
        ];
        for (k, u, min, max) in cases {
            assert!(
                sample(k.clone(), MeasurementValue::Scalar(min), u)
                    .validate()
                    .is_valid()
            );
            assert!(
                sample(k.clone(), MeasurementValue::Scalar(max), u)
                    .validate()
                    .is_valid()
            );
            assert!(
                !sample(k, MeasurementValue::Scalar(max + 0.1), u)
                    .validate()
                    .is_valid()
            );
        }
    }
    #[test]
    fn unknown_is_preserved_and_advisory() {
        let s: MeasurementSample = serde_json::from_str(
            r#"{"kind":"future_sensor","value":4.0,"unit":"lux","quality":"ok"}"#,
        )
        .unwrap();
        assert!(matches!(s.kind,MeasurementKind::Unknown(ref v)if v=="future_sensor"));
        assert!(s.advisory_only());
    }
    #[test]
    fn a_future_kind_does_not_open_the_unit_vocabulary() {
        // An unknown unit no longer breaks the batch: it decodes as `unknown`.
        let raw = r#"{"kind":"future_sensor","value":4.0,"unit":"vendor_unit","quality":"ok"}"#;
        let future: MeasurementSample = serde_json::from_str(raw).unwrap();
        assert_eq!(future.unit, Unit::Unknown);
        assert!(future.advisory_only() && future.validate().is_valid());
        // A known kind with an unknown unit is rejected, sample by sample.
        let raw = r#"{"kind":"soil_moisture","value":4.0,"unit":"vendor_unit","quality":"ok"}"#;
        let wrong: MeasurementSample = serde_json::from_str(raw).unwrap();
        assert!(!wrong.validate().is_valid());
    }
    #[test]
    fn light_and_power_kinds_have_units_and_grant_no_control() {
        for (kind, unit, value) in [
            ("ppfd", "umol_m2_s", 410.0),
            ("load_voltage", "volt", 24.1),
            ("load_current", "ampere", 0.78),
            ("load_power", "watt", 18.7),
            ("light_output", "percent", 60.0),
            ("pd_voltage", "volt", 15.0),
            ("pd_current", "ampere", 3.0),
            ("battery_current", "ampere", -0.012),
            ("battery_power", "watt", -0.045),
            ("battery_remaining_capacity", "milliampere_hour", 4210.0),
            ("battery_full_capacity", "milliampere_hour", 4890.0),
            ("battery_temperature", "celsius", 23.4),
            ("battery_health", "percent", 97.0),
            ("battery_gauge_event", "count", 1.0),
        ] {
            let raw = alloc::format!(
                r#"{{"kind":"{kind}","value":{value},"unit":"{unit}","quality":"ok"}}"#
            );
            let s: MeasurementSample = serde_json::from_str(&raw).unwrap();
            assert!(s.kind.is_known() && s.validate().is_valid(), "{kind}");
            assert!(!s.kind.control_eligible(), "{kind} must not drive watering");
            assert_eq!(s.kind.as_str(), kind);
        }
        let high: MeasurementSample = serde_json::from_str(
            r#"{"kind":"tank_high","value":true,"unit":"boolean","quality":"ok"}"#,
        )
        .unwrap();
        assert!(high.validate().is_valid() && !high.kind.control_eligible());
        assert!(MeasurementKind::LoadPower.is_power_telemetry());
        assert!(MeasurementKind::BatteryRemainingCapacity.is_power_telemetry());
        assert!(MeasurementKind::BatteryGaugeEvent.is_power_telemetry());
        assert!(!MeasurementKind::Illuminance.control_eligible());
        assert!(!MeasurementKind::RainfallTotal.control_eligible());
        assert!(!MeasurementKind::RainTips.control_eligible());
        assert!(MeasurementKind::SoilMoisture.control_eligible());
    }
    /// Every known wire name, with its expected control authority written out
    /// independently of `control_role` (MOD-01). The exhaustive match there
    /// forces a decision for a new kind; this table records the reviewed one.
    #[test]
    fn every_known_kind_has_a_reviewed_control_role() {
        use ControlRole::{Advisory, Control, SafetyInput};
        let expected = [
            ("soil_moisture", Control),
            ("soil_temperature", Control),
            ("soil_ec", Control),
            ("soil_ph", Control),
            ("ambient_temperature", Control),
            ("ambient_humidity", Control),
            ("illuminance", Advisory),
            ("pot_weight", Control),
            ("tank_level", Control),
            ("leak_state", SafetyInput),
            ("nitrate_concentration", Control),
            ("battery_voltage", Advisory),
            ("battery_percent", Advisory),
            ("ppfd", Advisory),
            ("load_voltage", Advisory),
            ("load_current", Advisory),
            ("load_power", Advisory),
            ("tank_high", SafetyInput),
            ("light_output", Advisory),
            ("rainfall_total", Advisory),
            ("rain_tips", Advisory),
            ("rain_gauge_uptime", Advisory),
            ("pd_voltage", Advisory),
            ("pd_current", Advisory),
            ("scale_raw", Advisory),
            ("scale_spread", Advisory),
            ("scale_event", Advisory),
            ("battery_current", Advisory),
            ("battery_power", Advisory),
            ("battery_remaining_capacity", Advisory),
            ("battery_full_capacity", Advisory),
            ("battery_temperature", Advisory),
            ("battery_health", Advisory),
            ("battery_gauge_event", Advisory),
        ];
        for (name, role) in expected {
            let kind: MeasurementKind =
                serde_json::from_str(&alloc::format!("\"{name}\"")).unwrap();
            assert!(kind.is_known(), "{name}");
            assert_eq!(kind.as_str(), name);
            assert_eq!(kind.control_role(), role, "{name}");
            assert_eq!(kind.control_eligible(), role == Control, "{name}");
        }
        // The decoding table holds exactly these kinds, each once, with a spec.
        assert_eq!(KNOWN_KINDS.len(), expected.len());
        for k in &KNOWN_KINDS {
            assert!(k.spec().is_some(), "{k:?}");
            assert_eq!(
                expected.iter().filter(|(n, _)| *n == k.as_str()).count(),
                1,
                "{k:?}"
            );
        }
        let future = MeasurementKind::Unknown("future_kind".into());
        assert_eq!(future.control_role(), Advisory);
        assert!(!future.control_eligible());
    }
    /// MOD-18: the normative reference lists every kind this contract knows,
    /// with its canonical unit, in the §5.1 table, and no kind it does not.
    #[test]
    fn the_protocol_reference_lists_every_kind() {
        let doc = include_str!("../../../../docs/protocol/mqtt-v1.md");
        let start = doc.find("### 5.1 Measurement kinds").unwrap();
        let table: Vec<(&str, &str)> = doc[start..]
            .lines()
            .skip_while(|l| !l.starts_with("| `"))
            .take_while(|l| l.starts_with('|'))
            .filter_map(|l| {
                let cells: Vec<&str> = l.split('|').map(str::trim).collect();
                Some((
                    cells.get(1)?.strip_prefix('`')?.strip_suffix('`')?,
                    cells.get(2)?.strip_prefix('`')?.strip_suffix('`')?,
                ))
            })
            .collect();
        for kind in &KNOWN_KINDS {
            let unit = serde_json::to_value(kind.spec().unwrap().unit).unwrap();
            let row = table.iter().find(|(k, _)| *k == kind.as_str());
            assert_eq!(
                row.map(|(_, u)| *u),
                unit.as_str(),
                "{} in mqtt-v1.md §5.1",
                kind.as_str()
            );
        }
        assert_eq!(
            table.len(),
            KNOWN_KINDS.len(),
            "a row names an unknown kind"
        );
    }
    /// Diagnostic scale readings stay valid telemetry; only their authority
    /// over watering is denied.
    #[test]
    fn scale_diagnostics_are_ingested_but_never_control() {
        for (kind, value) in [
            ("scale_raw", -1234.0),
            ("scale_spread", 12.0),
            ("scale_event", 1.0),
        ] {
            let raw = alloc::format!(
                r#"{{"kind":"{kind}","value":{value},"unit":"count","quality":"ok"}}"#
            );
            let s: MeasurementSample = serde_json::from_str(&raw).unwrap();
            assert!(s.validate().is_valid() && !s.advisory_only(), "{kind}");
            assert!(!s.kind.control_eligible(), "{kind}");
        }
        assert!(MeasurementKind::PotWeight.control_eligible());
    }
    /// Advisory status tracks recognition; control eligibility tracks value
    /// class. A healthy `leak_state` sample is a recognised boolean safety input
    /// that gates actuation, yet may never be a policy control measurement.
    #[test]
    fn advisory_and_control_eligibility_are_independent() {
        let leak = sample(
            MeasurementKind::LeakState,
            MeasurementValue::Boolean(true),
            Unit::Boolean,
        );
        assert!(
            !leak.advisory_only(),
            "a healthy leak reading is not advisory"
        );
        assert!(!MeasurementKind::LeakState.control_eligible());
        assert!(MeasurementKind::LeakState.is_known());
        assert!(MeasurementKind::SoilMoisture.control_eligible());
        assert!(!MeasurementKind::Unknown("future".into()).control_eligible());
        assert!(!MeasurementKind::Unknown("future".into()).is_known());
        let mut faulted = leak;
        faulted.quality = Quality::Fault;
        faulted.value = None;
        assert!(faulted.advisory_only(), "non-Ok quality is advisory");
    }

    #[test]
    fn boolean_scalar_and_nonfinite_are_distinct() {
        assert!(
            sample(
                MeasurementKind::LeakState,
                MeasurementValue::Boolean(false),
                Unit::Boolean
            )
            .validate()
            .is_valid()
        );
        assert!(
            !sample(
                MeasurementKind::LeakState,
                MeasurementValue::Scalar(0.),
                Unit::Boolean
            )
            .validate()
            .is_valid()
        );
        assert!(
            !sample(
                MeasurementKind::SoilMoisture,
                MeasurementValue::Scalar(f64::NAN),
                Unit::VwcPercent
            )
            .validate()
            .is_valid()
        );
    }
}
