//! Configuration-selected soil adapters and the SEN0601 read-only RTU subset.
//!
//! Every adapter is one entry in [`ADAPTERS`]. Validation, construction,
//! capability declarations, health and fault samples are all derived from that
//! entry, so supporting another soil probe is a new entry plus its decoder.
use crate::ports::{SensorError, SoilReading, SoilSensor};
#[allow(unused_imports)]
use crate::prelude::*;
use alloc::rc::Rc;
use core::cell::RefCell;
use rhizo_mqtt_contract::payload::{Evidence, MeasurementKind, Unit};
use serde::{Deserialize, Serialize};

/// One bounded RTU transaction. The transport returns the actual response length.
pub type Exchange = dyn FnMut(&[u8; 8], &mut [u8; 11]) -> Result<usize, SensorError>;

/// The serial bus shared by every sensor on it: the soil adapters and, where
/// provisioned, the SEN0641 PAR sensor.
pub type SharedBus = Rc<RefCell<Box<Exchange>>>;

/// Wraps a board exchange so several adapters can share it.
#[must_use]
pub fn share(bus: Box<Exchange>) -> SharedBus {
    Rc::new(RefCell::new(bus))
}

/// What an adapter needs from the board before it can be constructed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SoilTransport {
    /// No board peripheral.
    None,
    /// The board's soil serial bus.
    SerialBus,
}

/// How one adapter builds a sensor for one configured address.
enum Build {
    /// Declares and samples nothing.
    Nothing,
    /// Needs no board transport.
    Standalone(fn(u8) -> Box<dyn SoilSensor>),
    /// Shares the board serial bus. The text is the error when the bus is missing.
    OnBus(fn(u8, SharedBus) -> Box<dyn SoilSensor>, &'static str),
}

/// One supported soil adapter, keyed by its persisted configuration name.
struct AdapterSpec {
    /// Stable configuration name. Persisted in NVS, so never renamed.
    key: &'static str,
    build: Build,
    /// Declared channels in sample order. The first is the primary reading;
    /// the rest are companions that fail together with it.
    channels: &'static [(MeasurementKind, Unit)],
    /// Whether two-point moisture calibration is accepted.
    calibration: bool,
    /// Whether a successful read proves a physical sensor is present.
    reports_presence: bool,
}
impl AdapterSpec {
    fn transport(&self) -> SoilTransport {
        match self.build {
            Build::OnBus(..) => SoilTransport::SerialBus,
            Build::Nothing | Build::Standalone(_) => SoilTransport::None,
        }
    }
}

/// Every supported soil adapter. Keys must stay unique and stable.
static ADAPTERS: &[AdapterSpec] = &[
    AdapterSpec {
        key: "none",
        build: Build::Nothing,
        channels: &[],
        calibration: false,
        reports_presence: false,
    },
    AdapterSpec {
        key: "fake",
        build: Build::Standalone(|_| Box::new(crate::fakes::FakeSoil::reading(32.5))),
        channels: &[(MeasurementKind::SoilMoisture, Unit::VwcPercent)],
        // A calibrated fake would look like trusted soil data.
        calibration: false,
        reports_presence: false,
    },
    AdapterSpec {
        key: "sen0601",
        build: Build::OnBus(
            |address, bus| {
                Box::new(Sen0601 {
                    address,
                    bus,
                    counters: rhizo_mqtt_contract::payload::BusCounters::default(),
                })
            },
            "SEN0601 requires a board UART",
        ),
        channels: &[
            (MeasurementKind::SoilMoisture, Unit::VwcPercent),
            (MeasurementKind::SoilTemperature, Unit::Celsius),
            (MeasurementKind::SoilEc, Unit::UsCm),
        ],
        calibration: true,
        reports_presence: true,
    },
];

/// Console error texts, kept byte-for-byte. A test checks that every key they
/// name is in the table and that the calibration text names exactly the
/// calibratable adapters.
const UNKNOWN_ADAPTER: &str = "unknown soil adapter: use none, fake, or sen0601";
const NOT_CALIBRATABLE: &str = "only sen0601 can be calibrated";

fn find(table: &'static [AdapterSpec], key: &str) -> Result<&'static AdapterSpec, &'static str> {
    table.iter().find(|a| a.key == key).ok_or(UNKNOWN_ADAPTER)
}

/// Local hardware configuration, persisted by the existing provisioning console.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoilConfig {
    /// `none`, `fake`, or `sen0601`. Unknown values fail boot validation.
    pub kind: String,
    /// One to three unique Node addresses (SEN0601 supports 1..=254).
    pub addresses: Vec<u8>,
    /// Two-point moisture calibrations, at most one per address.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub calibrations: Vec<SoilCalibration>,
}

/// A linear moisture calibration between two soils of known water content.
///
/// All values are tenths of a percent, the sensor's own resolution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SoilCalibration {
    /// Which sensor it belongs to.
    pub address: u8,
    /// Sensor reading in the drier soil.
    pub raw_low: u16,
    /// Known water content of the drier soil.
    pub vwc_low: u16,
    /// Sensor reading in the wetter soil.
    pub raw_high: u16,
    /// Known water content of the wetter soil.
    pub vwc_high: u16,
}
impl SoilCalibration {
    /// Two points closer than this (5 %) say more about noise than about soil.
    const MIN_SPAN: u16 = 50;

    fn validate(self) -> Result<(), &'static str> {
        if self.raw_high > 1000
            || self.vwc_high > 1000
            || self.raw_high < self.raw_low.saturating_add(Self::MIN_SPAN)
            || self.vwc_high < self.vwc_low.saturating_add(Self::MIN_SPAN)
        {
            return Err("soil-cal needs two points at least 5% apart, low then high, in 0..=100");
        }
        Ok(())
    }

    /// Maps a raw percentage. `false` means outside the calibrated range, where
    /// the value is held at the nearest point instead of extrapolated.
    #[must_use]
    pub fn apply(self, raw_percent: f64) -> (f64, bool) {
        let (raw_low, raw_high) = (f64::from(self.raw_low), f64::from(self.raw_high));
        let (vwc_low, vwc_high) = (f64::from(self.vwc_low), f64::from(self.vwc_high));
        let raw = round(raw_percent * 10.0);
        let held = raw.clamp(raw_low, raw_high);
        let vwc = vwc_low + (held - raw_low) / (raw_high - raw_low) * (vwc_high - vwc_low);
        (vwc / 10.0, raw == held)
    }

    /// The provenance sent with every calibrated sample: the points themselves.
    #[must_use]
    pub fn reference(self) -> String {
        format!(
            "2pt-{}-{}-{}-{}",
            self.raw_low, self.vwc_low, self.raw_high, self.vwc_high
        )
    }
}
impl Default for SoilConfig {
    fn default() -> Self {
        Self {
            kind: "none".into(),
            addresses: vec![1],
            calibrations: Vec::new(),
        }
    }
}
impl SoilConfig {
    /// Reject unsupported adapters and ambiguous bus configurations.
    pub fn validate(&self) -> Result<(), &'static str> {
        self.validate_with(ADAPTERS).map(|_| ())
    }

    /// The board transport the selected adapter needs.
    ///
    /// # Errors
    /// If the configuration is invalid.
    pub fn transport(&self) -> Result<SoilTransport, &'static str> {
        Ok(self.validate_with(ADAPTERS)?.transport())
    }

    fn validate_with(
        &self,
        table: &'static [AdapterSpec],
    ) -> Result<&'static AdapterSpec, &'static str> {
        let adapter = find(table, &self.kind)?;
        if self.addresses.is_empty()
            || self.addresses.len() > 3
            || self
                .addresses
                .iter()
                .enumerate()
                .any(|(i, a)| *a == 0 || *a == 255 || self.addresses[..i].contains(a))
        {
            return Err("soil requires 1-3 unique addresses in 1..=254");
        }
        if !self.calibrations.is_empty() && !adapter.calibration {
            return Err(NOT_CALIBRATABLE);
        }
        for (i, calibration) in self.calibrations.iter().enumerate() {
            calibration.validate()?;
            if !self.addresses.contains(&calibration.address)
                || self.calibrations[..i]
                    .iter()
                    .any(|c| c.address == calibration.address)
            {
                return Err("soil-cal needs one configured sensor address");
            }
        }
        Ok(adapter)
    }

    /// This configuration with one calibration set or cleared, from console
    /// arguments: `<address> <raw_low> <vwc_low> <raw_high> <vwc_high>` in
    /// percent, or `<address> clear`.
    ///
    /// # Errors
    /// If the arguments or the resulting configuration are unusable.
    pub fn calibrated(&self, args: &[&str]) -> Result<Self, &'static str> {
        const USAGE: &str = "soil-cal <address> <raw_low> <vwc_low> <raw_high> <vwc_high> | clear";
        let tenths = |text: &str| {
            text.parse::<f32>()
                .ok()
                .filter(|v| (0.0..=100.0).contains(v))
                .map(|v| round(f64::from(v * 10.0)) as u16)
                .ok_or(USAGE)
        };
        let address = args
            .first()
            .and_then(|a| a.parse::<u8>().ok())
            .ok_or(USAGE)?;
        let mut next = self.clone();
        next.calibrations.retain(|c| c.address != address);
        match args[1..] {
            ["clear"] => {}
            [raw_low, vwc_low, raw_high, vwc_high] => next.calibrations.push(SoilCalibration {
                address,
                raw_low: tenths(raw_low)?,
                vwc_low: tenths(vwc_low)?,
                raw_high: tenths(raw_high)?,
                vwc_high: tenths(vwc_high)?,
            }),
            _ => return Err(USAGE),
        }
        next.validate()?;
        Ok(next)
    }
}

/// `f64::round` (half away from zero) without `std`, which `core` lacks.
///
/// Exact: for |x| < 2^52, `x - trunc(x)` is representable, and larger values,
/// infinities and NaN are returned unchanged, as `round` does.
fn round(x: f64) -> f64 {
    const LIMIT: f64 = 4_503_599_627_370_496.0; // 2^52
    if x.is_nan() || !(-LIMIT..LIMIT).contains(&x) {
        return x;
    }
    let whole = x as i64 as f64;
    let fraction = x - whole;
    if fraction >= 0.5 {
        whole + 1.0
    } else if fraction <= -0.5 {
        whole - 1.0
    } else if whole == 0.0 && x.is_sign_negative() {
        -0.0
    } else {
        whole
    }
}

/// Modbus CRC-16, transmitted low byte first.
#[must_use]
pub fn crc16(bytes: &[u8]) -> u16 {
    let mut crc = 0xffffu16;
    for byte in bytes {
        crc ^= u16::from(*byte);
        for _ in 0..8 {
            crc = if crc & 1 != 0 {
                (crc >> 1) ^ 0xa001
            } else {
                crc >> 1
            };
        }
    }
    crc
}

/// Read moisture, signed temperature and EC at 0x0000..=0x0002.
#[must_use]
pub fn request(address: u8) -> [u8; 8] {
    let mut frame = [address, 3, 0, 0, 0, 3, 0, 0];
    let crc = crc16(&frame[..6]).to_le_bytes();
    frame[6..].copy_from_slice(&crc);
    frame
}

/// What an exchange ended in, for the bus counters (M13-057).
#[must_use]
pub fn classify(address: u8, frame: &[u8]) -> Outcome {
    if frame.is_empty() {
        Outcome::NoAnswer
    } else if frame.len() >= 3
        && crc16(&frame[..frame.len() - 2])
            != u16::from_le_bytes([frame[frame.len() - 2], frame[frame.len() - 1]])
    {
        Outcome::Crc
    } else if decode(address, frame).is_ok() {
        Outcome::Ok
    } else {
        Outcome::Frame
    }
}

/// The end of one Modbus exchange.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    /// A valid answer.
    Ok,
    /// Nothing in time.
    NoAnswer,
    /// A wrong checksum.
    Crc,
    /// Wrong address, function, length or range.
    Frame,
}

impl Outcome {
    /// Counts it.
    pub fn count(self, c: &mut rhizo_mqtt_contract::payload::BusCounters) {
        let n = match self {
            Self::Ok => &mut c.ok,
            Self::NoAnswer => &mut c.no_answer,
            Self::Crc => &mut c.crc,
            Self::Frame => &mut c.frame,
        };
        *n = n.saturating_add(1);
    }
}

/// Validate the entire response before exposing any measurement.
pub fn decode(address: u8, frame: &[u8]) -> Result<SoilReading, SensorError> {
    if frame.len() != 11
        || frame[0] != address
        || frame[1] != 3
        || frame[2] != 6
        || crc16(&frame[..9]) != u16::from_le_bytes([frame[9], frame[10]])
    {
        return Err(SensorError::ReadFailed);
    }
    let moisture = u16::from_be_bytes([frame[3], frame[4]]);
    let temperature = i16::from_be_bytes([frame[5], frame[6]]);
    if moisture > 1000 || !(-400..=800).contains(&temperature) {
        return Err(SensorError::ReadFailed);
    }
    Ok(SoilReading {
        vwc_percent: f32::from(moisture) / 10.0,
        temperature_c: Some(f32::from(temperature) / 10.0),
        ec_us_cm: Some(f32::from(u16::from_be_bytes([frame[7], frame[8]]))),
    })
}

struct Sen0601 {
    address: u8,
    bus: Rc<RefCell<Box<Exchange>>>,
    counters: rhizo_mqtt_contract::payload::BusCounters,
}
impl SoilSensor for Sen0601 {
    fn read(&mut self) -> Result<SoilReading, SensorError> {
        let mut response = [0; 11];
        let len = match (self.bus.borrow_mut())(&request(self.address), &mut response) {
            Ok(len) => len,
            Err(e) => {
                Outcome::NoAnswer.count(&mut self.counters);
                return Err(e);
            }
        };
        let frame = response.get(..len).ok_or(SensorError::ReadFailed)?;
        classify(self.address, frame).count(&mut self.counters);
        decode(self.address, frame)
    }
    fn counters(&self) -> Option<rhizo_mqtt_contract::payload::BusCounters> {
        Some(self.counters)
    }
}

/// Selected adapters, sharing a single serial bus and the existing telemetry path.
pub struct SoilAdapters {
    config: SoilConfig,
    adapter: &'static AdapterSpec,
    sensors: Vec<Box<dyn SoilSensor>>,
    capabilities: Vec<rhizo_mqtt_contract::payload::SensorCapability>,
}
impl SoilAdapters {
    /// Construct once at boot. Fake/absent modes never require a bus.
    pub fn new(config: SoilConfig, bus: Option<Box<Exchange>>) -> Result<Self, &'static str> {
        Self::with_table(config, bus.map(share), ADAPTERS)
    }

    /// Like [`Self::new`], over a bus other sensors also use.
    pub fn new_shared(config: SoilConfig, bus: Option<SharedBus>) -> Result<Self, &'static str> {
        Self::with_table(config, bus, ADAPTERS)
    }

    fn with_table(
        config: SoilConfig,
        bus: Option<SharedBus>,
        table: &'static [AdapterSpec],
    ) -> Result<Self, &'static str> {
        let adapter = config.validate_with(table)?;
        let sensors: Vec<Box<dyn SoilSensor>> = match adapter.build {
            Build::Nothing => Vec::new(),
            Build::Standalone(build) => config.addresses.iter().map(|a| build(*a)).collect(),
            Build::OnBus(build, missing) => {
                let bus: SharedBus = bus.ok_or(missing)?;
                config
                    .addresses
                    .iter()
                    .map(|a| build(*a, bus.clone()))
                    .collect()
            }
        };
        use rhizo_mqtt_contract::payload::{MeasurementPoint, SensorCapability, SensorId};
        let capabilities = config
            .addresses
            .iter()
            .take(sensors.len())
            .map(|address| {
                let id = format!("soil-{address}");
                SensorCapability {
                    sensor_id: SensorId::parse(&id)
                        .unwrap_or_else(|_| unreachable!("valid sensor id")),
                    point: MeasurementPoint::parse(&id)
                        .unwrap_or_else(|_| unreachable!("valid point")),
                    kinds: adapter.channels.iter().map(|(k, _)| k.clone()).collect(),
                    present: false,
                    healthy: false,
                    errors: 0,
                    calibrated: Some(config.calibrations.iter().any(|c| c.address == *address)),
                    hardware: rhizo_mqtt_contract::payload::ComponentHardware::new(
                        adapter.key,
                        match adapter.transport() {
                            SoilTransport::SerialBus => "rs485_modbus",
                            SoilTransport::None => "simulated",
                        },
                        Evidence::Configured,
                    ),
                }
            })
            .collect();
        Ok(Self {
            config,
            adapter,
            sensors,
            capabilities,
        })
    }

    /// Status declarations use the same IDs as the emitted samples.
    #[must_use]
    pub fn capabilities(&self) -> Vec<rhizo_mqtt_contract::payload::SensorCapability> {
        self.capabilities.clone()
    }

    /// The bus counters of each probe that keeps them, by its sensor id.
    #[must_use]
    pub fn counters(&self) -> Vec<(String, rhizo_mqtt_contract::payload::BusCounters)> {
        self.capabilities
            .iter()
            .zip(&self.sensors)
            .filter_map(|(c, s)| Some((c.sensor_id.as_str().to_owned(), s.counters()?)))
            .collect()
    }

    /// Append soil samples to a regular batch; failures keep null/fault semantics.
    pub fn sample(
        &mut self,
        batch: &mut rhizo_mqtt_contract::payload::TelemetryBatch,
    ) -> crate::telemetry::SensorErrors {
        use rhizo_mqtt_contract::payload::{CalibrationRef, MeasurementValue, Quality};
        let mut errors = crate::telemetry::SensorErrors::default();
        for ((capability, soil), address) in self
            .capabilities
            .iter_mut()
            .zip(&mut self.sensors)
            .zip(&self.config.addresses)
        {
            let calibration = self
                .config
                .calibrations
                .iter()
                .find(|c| c.address == *address);
            let mut sensors = crate::telemetry::Sensors {
                soil: Some(soil.as_mut()),
                tank: None,
                leak: None,
                scale: None,
                battery: None,
            };
            let (mut readings, current) =
                crate::telemetry::sample(batch.batch_id, &mut sensors, None);
            errors.read_failures += current.read_failures;
            errors.not_present += current.not_present;
            errors.warmup_incomplete += current.warmup_incomplete;
            capability.present = self.adapter.reports_presence && current.total() == 0;
            capability.healthy = capability.present;
            capability.hardware.evidence = Some(if !self.adapter.reports_presence {
                Evidence::NotVerifiable
            } else if capability.present {
                Evidence::Responding
            } else {
                Evidence::Configured
            });
            capability.errors = capability.errors.saturating_add(current.total());
            if let (true, Some(primary)) = (current.total() > 0, readings.samples.first().cloned())
            {
                // The whole read failed, including its declared companion channels.
                for (kind, unit) in self.adapter.channels.iter().skip(1) {
                    let mut failed = primary.clone();
                    failed.kind = kind.clone();
                    failed.unit = *unit;
                    readings.samples.push(failed);
                }
            }
            for sample in &mut readings.samples {
                // Address-based points stay stable when sensors are reordered or removed.
                sample.point = capability.point.clone();
                sample.sensor_id = Some(capability.sensor_id.clone());
                // Manufacturer scaling is not a soil-specific VWC calibration.
                if sample.quality == Quality::Ok {
                    sample.quality = Quality::Uncalibrated;
                    if let (
                        Some(calibration),
                        MeasurementKind::SoilMoisture,
                        Some(MeasurementValue::Scalar(raw)),
                    ) = (calibration, &sample.kind, &mut sample.value)
                    {
                        let (vwc, in_range) = calibration.apply(*raw);
                        *raw = vwc;
                        sample.quality = if in_range {
                            Quality::Ok
                        } else {
                            Quality::Suspect
                        };
                        sample.calibration_ref =
                            CalibrationRef::parse(&calibration.reference()).ok();
                    }
                }
            }
            batch.samples.extend(readings.samples);
        }
        errors
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;
    use rhizo_mqtt_contract::payload::{MeasurementValue, Quality, TelemetryBatch};
    fn response(address: u8, moisture: u16, temperature: i16, ec: u16) -> Vec<u8> {
        let mut frame = vec![address, 3, 6];
        frame.extend(moisture.to_be_bytes());
        frame.extend(temperature.to_be_bytes());
        frame.extend(ec.to_be_bytes());
        frame.extend(crc16(&frame).to_le_bytes());
        frame
    }
    fn config(kind: &str, addresses: &[u8]) -> SoilConfig {
        SoilConfig {
            kind: kind.into(),
            addresses: addresses.into(),
            calibrations: Vec::new(),
        }
    }
    fn batch() -> TelemetryBatch {
        TelemetryBatch {
            age_ms: None,
            batch_id: uuid::Uuid::nil(),
            samples: vec![],
        }
    }
    #[test]
    fn register_scaling_and_signed_temperature() {
        assert_eq!(request(1), [1, 3, 0, 0, 0, 3, 5, 0xcb]);
        assert_eq!(
            decode(1, &response(1, 456, -123, 2345)).unwrap(),
            SoilReading {
                vwc_percent: 45.6,
                temperature_c: Some(-12.3),
                ec_us_cm: Some(2345.0)
            }
        );
        assert_eq!(
            decode(1, &response(1, 0, -400, 0)).unwrap().temperature_c,
            Some(-40.0)
        );
        assert_eq!(
            decode(1, &response(1, 1000, 800, 65535)).unwrap().ec_us_cm,
            Some(65535.0)
        );
        assert!(decode(1, &response(1, 1001, 100, 0)).is_err());
        assert!(decode(1, &response(1, 0, 801, 0)).is_err());
    }
    #[test]
    fn only_a_calibrated_in_range_moisture_reading_is_trusted() {
        // Raw 15.0 % is 10 % water, raw 35.0 % is 30 %.
        let soil = config("sen0601", &[1])
            .calibrated(&["1", "15", "10", "35", "30"])
            .unwrap();
        let read = |soil: &SoilConfig, raw: u16| {
            let frame = response(1, raw, 198, 136);
            let bus: Box<Exchange> = Box::new(move |_, out| {
                out.copy_from_slice(&frame);
                Ok(11)
            });
            let mut out = batch();
            SoilAdapters::new(soil.clone(), Some(bus))
                .unwrap()
                .sample(&mut out);
            assert!(out.validate().is_ok());
            assert_eq!(out.samples[1].quality, Quality::Uncalibrated);
            assert_eq!(out.samples[2].quality, Quality::Uncalibrated);
            out.samples.remove(0)
        };
        let middle = read(&soil, 250);
        assert_eq!(middle.value, Some(MeasurementValue::Scalar(20.0)));
        assert_eq!(middle.quality, Quality::Ok);
        assert_eq!(
            middle.calibration_ref.unwrap().as_str(),
            "2pt-150-100-350-300"
        );
        for (raw, held) in [(100, 10.0), (500, 30.0)] {
            let outside = read(&soil, raw);
            assert_eq!(outside.value, Some(MeasurementValue::Scalar(held)));
            assert_eq!(outside.quality, Quality::Suspect);
        }
        let cleared = soil.calibrated(&["1", "clear"]).unwrap();
        assert_eq!(read(&cleared, 250).quality, Quality::Uncalibrated);
        assert!(
            config("fake", &[1])
                .calibrated(&["1", "15", "10", "35", "30"])
                .is_err()
        );
    }
    #[test]
    fn exchanges_are_counted_by_how_they_ended() {
        let mut good = vec![1, 3, 6, 0, 200, 0, 220, 0, 50];
        good.extend(crc16(&good).to_le_bytes());
        assert_eq!(classify(1, &good), Outcome::Ok);
        assert_eq!(classify(1, &[]), Outcome::NoAnswer);
        let mut bad = good.clone();
        bad[4] ^= 1;
        assert_eq!(classify(1, &bad), Outcome::Crc);
        assert_eq!(classify(2, &good), Outcome::Frame);
        let mut c = rhizo_mqtt_contract::payload::BusCounters::default();
        Outcome::Crc.count(&mut c);
        assert_eq!(c.crc, 1);
    }

    #[test]
    fn rejects_crc_address_function_length_and_exception_errors() {
        let frame = response(1, 300, 220, 100);
        for len in 0..frame.len() {
            assert!(decode(1, &frame[..len]).is_err());
        }
        let mut extra = frame.clone();
        extra.push(0);
        assert!(decode(1, &extra).is_err());
        for index in 0..frame.len() {
            let mut corrupt = frame.clone();
            corrupt[index] ^= 1;
            assert!(decode(1, &corrupt).is_err());
        }
        assert!(decode(2, &frame).is_err());
        for (index, value) in [(1, 4), (2, 4)] {
            let mut wrong = frame.clone();
            wrong[index] = value;
            let crc = crc16(&wrong[..9]).to_le_bytes();
            wrong[9..].copy_from_slice(&crc);
            assert!(decode(1, &wrong).is_err());
        }
        let mut exception = vec![1, 0x83, 2];
        exception.extend(crc16(&exception).to_le_bytes());
        assert!(decode(1, &exception).is_err());
    }
    #[test]
    fn selection_preserves_offline_fakes_and_rejects_invalid_configuration() {
        let mut absent = SoilAdapters::new(SoilConfig::default(), None).unwrap();
        let mut readings = batch();
        absent.sample(&mut readings);
        assert!(readings.samples.is_empty());
        let mut fake = SoilAdapters::new(config("fake", &[1]), None).unwrap();
        fake.sample(&mut readings);
        assert_eq!(
            readings.samples[0].value,
            Some(MeasurementValue::Scalar(32.5))
        );
        assert_eq!(readings.samples[0].quality, Quality::Uncalibrated);
        assert!(SoilAdapters::new(config("sen0601", &[1]), None).is_err());
        for cfg in [
            config("typo", &[1]),
            config("sen0601", &[]),
            config("sen0601", &[0]),
            config("sen0601", &[255]),
            config("sen0601", &[1, 1]),
            config("sen0601", &[1, 2, 3, 4]),
        ] {
            assert!(SoilAdapters::new(cfg, None).is_err());
        }
        assert!(config("sen0601", &[254]).validate().is_ok());
    }
    #[test]
    fn three_addresses_use_existing_telemetry_and_read_failure_is_not_stale_data() {
        let calls = Rc::new(RefCell::new(Vec::new()));
        let recorded = calls.clone();
        let exchange: Box<Exchange> = Box::new(move |request, output| {
            recorded.borrow_mut().push(request[0]);
            if request[0] == 2 {
                return Err(SensorError::ReadFailed);
            }
            output.copy_from_slice(&response(request[0], 420, -50, 1500));
            Ok(11)
        });
        let mut soil = SoilAdapters::new(config("sen0601", &[3, 2, 1]), Some(exchange)).unwrap();
        let mut readings = batch();
        assert_eq!(soil.sample(&mut readings).read_failures, 1);
        assert_eq!(*calls.borrow(), vec![3, 2, 1]);
        assert!(readings.validate().is_ok());
        assert!(
            readings
                .samples
                .iter()
                .all(|s| s.sensor_id.as_ref().unwrap().as_str() == s.point.as_str())
        );
        assert_eq!(soil.capabilities()[1].errors, 1);
        assert!(!soil.capabilities()[1].healthy);
        assert!(soil.capabilities()[0].healthy);
        assert_eq!(
            readings
                .samples
                .iter()
                .filter(|s| s.point.as_str() == "soil-2" && s.quality == Quality::Fault)
                .count(),
            3
        );
        let wire = serde_json::to_vec(&readings).unwrap();
        assert!(
            serde_json::from_slice::<TelemetryBatch>(&wire)
                .unwrap()
                .validate()
                .is_ok()
        );
        assert_eq!(
            readings.samples[1].value,
            Some(MeasurementValue::Scalar(-5.0))
        );
        let failed = readings
            .samples
            .iter()
            .find(|s| s.point.as_str() == "soil-2")
            .unwrap();
        assert_eq!((failed.value, failed.quality), (None, Quality::Fault));
        assert_eq!(readings.samples.last().unwrap().point.as_str(), "soil-1");
    }
    #[test]
    fn provisioning_round_trip_and_old_nvs_default() {
        use crate::{
            persist::{PersistedState, Provisioning},
            provision::{Console, ConsoleResponse},
        };
        assert_eq!(
            serde_json::from_str::<Provisioning>("{}").unwrap().soil,
            SoilConfig::default()
        );
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        console.handle("provision soil sen0601 1 2 3", &mut state);
        assert_eq!(state.provisioning.soil.kind, "none");
        console.handle("provision commit", &mut state);
        assert_eq!(state.provisioning.soil, config("sen0601", &[1, 2, 3]));
        let saved = serde_json::to_string(&state.provisioning).unwrap();
        assert_eq!(
            serde_json::from_str::<Provisioning>(&saved).unwrap(),
            state.provisioning
        );
        assert!(console.redacted().contains("soil sen0601 [1, 2, 3]"));
        assert!(matches!(
            console.handle("provision soil invalid", &mut state),
            ConsoleResponse::Unknown(_)
        ));
        console.handle("provision commit", &mut state);
        assert_eq!(state.provisioning.soil, config("sen0601", &[1, 2, 3]));
        console.handle("provision soil sen0601", &mut state);
        console.handle("provision commit", &mut state);
        assert_eq!(state.provisioning.soil.addresses, vec![1]);
    }
    #[test]
    fn round_matches_std() {
        let mut values = vec![
            0.0,
            -0.0,
            0.5,
            -0.5,
            1.5,
            2.5,
            -2.5,
            0.499_999_999_999_999_94,
            -0.499_999_999_999_999_94,
            4_503_599_627_370_495.5,
            4_503_599_627_370_496.0,
            1e300,
            f64::INFINITY,
            f64::NEG_INFINITY,
            f64::MIN_POSITIVE,
        ];
        values.extend((0..=100_000).map(|i| f64::from(i) * 0.01 - 500.0));
        values.extend((0..=1000).map(|i| f64::from(i as f32 * 0.1_f32 * 10.0)));
        for x in values {
            assert_eq!(round(x).to_bits(), x.round().to_bits(), "{x}");
        }
        assert!(round(f64::NAN).is_nan());
    }
    #[test]
    fn adapter_keys_are_unique_and_error_texts_match_the_table() {
        for (i, adapter) in ADAPTERS.iter().enumerate() {
            assert!(
                ADAPTERS[..i].iter().all(|a| a.key != adapter.key),
                "duplicate adapter key {}",
                adapter.key
            );
        }
        assert!(find(ADAPTERS, &SoilConfig::default().kind).is_ok());
        let named = UNKNOWN_ADAPTER
            .strip_prefix("unknown soil adapter: use ")
            .unwrap()
            .split(", ")
            .map(|w| w.trim_start_matches("or "));
        for key in named {
            assert!(find(ADAPTERS, key).is_ok(), "{key} is not an adapter");
        }
        let calibratable: Vec<_> = ADAPTERS
            .iter()
            .filter(|a| a.calibration)
            .map(|a| a.key)
            .collect();
        assert_eq!(calibratable, ["sen0601"], "update NOT_CALIBRATABLE");
        assert!(NOT_CALIBRATABLE.contains(calibratable[0]));
    }
    #[test]
    fn unknown_selector_and_missing_bus_are_rejected() {
        assert_eq!(config("typo", &[1]).validate(), Err(UNKNOWN_ADAPTER));
        assert_eq!(config("typo", &[1]).transport(), Err(UNKNOWN_ADAPTER));
        assert_eq!(
            SoilAdapters::new(config("typo", &[1]), None).err(),
            Some(UNKNOWN_ADAPTER)
        );
        assert_eq!(
            config("sen0601", &[1]).transport(),
            Ok(SoilTransport::SerialBus)
        );
        for kind in ["none", "fake"] {
            assert_eq!(config(kind, &[1]).transport(), Ok(SoilTransport::None));
        }
        assert_eq!(
            SoilAdapters::new(config("sen0601", &[1]), None).err(),
            Some("SEN0601 requires a board UART")
        );
    }

    struct Probe(u8);
    impl SoilSensor for Probe {
        fn read(&mut self) -> Result<SoilReading, SensorError> {
            if self.0 == 2 {
                return Err(SensorError::ReadFailed);
            }
            Ok(SoilReading {
                vwc_percent: 40.0,
                temperature_c: Some(20.0),
                ec_us_cm: None,
            })
        }
    }
    /// A second probe exactly as a contributor would add it: one table entry.
    static WITH_PROBE: &[AdapterSpec] = &[AdapterSpec {
        key: "probe-x",
        build: Build::OnBus(
            |address, _bus| Box::new(Probe(address)),
            "probe-x needs a bus",
        ),
        channels: &[
            (MeasurementKind::SoilMoisture, Unit::VwcPercent),
            (MeasurementKind::SoilTemperature, Unit::Celsius),
        ],
        calibration: false,
        reports_presence: true,
    }];
    #[test]
    fn a_new_table_entry_needs_no_other_edit() {
        let probe = config("probe-x", &[1, 2]);
        let adapter = probe.validate_with(WITH_PROBE).unwrap();
        assert_eq!(adapter.transport(), SoilTransport::SerialBus);
        assert_eq!(
            SoilAdapters::with_table(probe.clone(), None, WITH_PROBE).err(),
            Some("probe-x needs a bus")
        );
        let mut calibrated = probe.clone();
        calibrated.calibrations.push(SoilCalibration {
            address: 1,
            raw_low: 100,
            vwc_low: 100,
            raw_high: 300,
            vwc_high: 300,
        });
        assert_eq!(
            calibrated.validate_with(WITH_PROBE).err(),
            Some(NOT_CALIBRATABLE)
        );

        let bus: Box<Exchange> = Box::new(|_, _| Err(SensorError::ReadFailed));
        let mut soil = SoilAdapters::with_table(probe, Some(share(bus)), WITH_PROBE).unwrap();
        let declared = soil.capabilities();
        assert_eq!(declared.len(), 2);
        assert_eq!(
            declared[0].kinds,
            [
                MeasurementKind::SoilMoisture,
                MeasurementKind::SoilTemperature
            ]
        );
        let mut readings = batch();
        soil.sample(&mut readings);
        assert!(readings.validate().is_ok());
        let health = soil.capabilities();
        assert!(health[0].present && health[0].healthy);
        assert!(!health[1].present && health[1].errors == 1);
        let failed: Vec<_> = readings
            .samples
            .iter()
            .filter(|s| s.point.as_str() == "soil-2")
            .map(|s| (s.kind.clone(), s.quality))
            .collect();
        assert_eq!(
            failed,
            [
                (MeasurementKind::SoilMoisture, Quality::Fault),
                (MeasurementKind::SoilTemperature, Quality::Fault)
            ]
        );
    }

    #[test]
    fn every_adapter_is_in_the_hardware_catalog() {
        let catalog: serde_json::Value =
            serde_json::from_str(include_str!("../../../docs/hardware/catalog.json")).unwrap();
        let parts = catalog["components"].as_array().unwrap();
        for adapter in ADAPTERS.iter().filter(|a| a.key != "none") {
            let part = parts.iter().find(|p| p["model"] == adapter.key).unwrap();
            let kinds: Vec<_> = adapter.channels.iter().map(|(k, _)| k.as_str()).collect();
            assert_eq!(part["kinds"], serde_json::json!(kinds), "{}", adapter.key);
        }
        for model in [
            "sht45", "veml7700", "ina260", "sen0641", "dfr0523", "sh1106",
        ] {
            assert!(parts.iter().any(|p| p["model"] == model), "{model}");
        }
    }
}
