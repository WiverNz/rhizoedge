//! Power profiles, power sources, energy accounting and runtime estimates
//! (PRD 210, ADR-035).
//!
//! # One power mechanism, described at a higher level
//!
//! A profile is not a second way to make a Node sleep. It is a named set of
//! settings that [`wire`] turns into the existing `node.config` fields
//! (`telemetry_interval_seconds` and the ADR-018 `power` block), so the Node,
//! its wake machine and its limits (M14-016) are exactly what they were.
//!
//! # Wh, ranges, and saying where a number came from
//!
//! Every energy figure here is in watt-hours and carries a [`Quality`]. An
//! estimate is a range, never a single number, and an unknown stays unknown:
//! nothing in this module turns a missing measurement into zero, or an
//! assumed capacity into a state of charge. A USB power bank's regulated
//! output says nothing about its remaining charge, so no function here reads
//! a voltage as a percentage.
//!
//! # Power is never a control input
//!
//! Nothing here reaches `IrrigationInputs` (ADR-018 §7). An energy state can
//! lengthen a monitoring interval inside bounds the owner set; it can never
//! permit, shorten or skip anything a pump or light does.
#![allow(clippy::module_name_repetitions)]

use rhizo_mqtt_contract::payload::{
    AWAKE_BUDGET_MAX_SECONDS, AWAKE_BUDGET_MIN_SECONDS, PowerConfig, PowerMode,
    SENSOR_WARMUP_MAX_MS, SLEEP_WAKE_INTERVAL_MIN_SECONDS,
};
use serde::{Deserialize, Serialize};

/// Shortest measurement interval any profile may set (the contract's floor).
pub const MIN_INTERVAL_SECONDS: u32 = 10;
/// Longest measurement interval (the contract's ceiling, and M14-016's
/// longest sleep a message may set).
pub const MAX_INTERVAL_SECONDS: u32 = 3_600;
/// The monitoring intervals the interface offers first. Any value in range
/// is accepted for a custom profile.
pub const SUGGESTED_INTERVALS: [u32; 6] = [10, 60, 300, 900, 1_800, 3_600];

/// One named power profile: its stored id and its built-in settings (`None`
/// for the owner's own). A new preset is one row of [`PRESETS`] (MOD-06):
/// the id, its settings, and its labels in the interface's catalog; the
/// schema stores any id and the API admits only these.
#[derive(Clone, Copy, Debug)]
pub struct Preset {
    /// The stored name, also the wire and label key.
    pub id: &'static str,
    /// The settings it stands for; `None` for [`Profile::Custom`].
    pub settings: Option<Settings>,
}

const fn always_on(interval: u32) -> Option<Settings> {
    Some(Settings {
        measure_interval_seconds: interval,
        transmit_interval_seconds: interval,
        sleep: SleepKind::None,
        awake_budget_seconds: 30,
        sensor_warmup_ms: 0,
        actuators_allowed: true,
        adaptive: None,
    })
}

const fn deep(interval: u32, budget: u32, adaptive: Option<AdaptiveBounds>) -> Option<Settings> {
    Some(Settings {
        measure_interval_seconds: interval,
        transmit_interval_seconds: interval,
        sleep: SleepKind::Deep,
        awake_budget_seconds: budget,
        sensor_warmup_ms: 2_000,
        actuators_allowed: false,
        adaptive,
    })
}

/// Every profile, in the order the interface lists them.
pub const PRESETS: &[Preset] = &[
    // Always connected, a reading every 10 s. Development and diagnosis.
    Preset {
        id: "performance",
        settings: always_on(10),
    },
    // Always connected, a reading every minute.
    Preset {
        id: "balanced",
        settings: always_on(60),
    },
    // Deep sleep, a wake every 15 minutes.
    Preset {
        id: "eco",
        settings: deep(900, 30, None),
    },
    // Deep sleep, a wake every hour.
    Preset {
        id: "ultra_low_power",
        settings: deep(3_600, 20, None),
    },
    // Deep sleep, the interval set by the energy state inside owner bounds.
    Preset {
        id: "adaptive",
        settings: deep(
            900,
            30,
            Some(AdaptiveBounds {
                min_interval_seconds: 300,
                max_interval_seconds: 3_600,
            }),
        ),
    },
    // The owner's own settings.
    Preset {
        id: "custom",
        settings: None,
    },
];

/// A named power profile: the row of [`PRESETS`] with this id. Identified by
/// the id, never by its place in the table (sixth review P2-02), so a preset
/// inserted anywhere changes no other profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash)]
pub struct Profile(&'static str);

#[allow(non_upper_case_globals, reason = "read like the profiles they name")]
impl Profile {
    /// `performance`.
    pub const Performance: Self = Self("performance");
    /// `balanced`.
    pub const Balanced: Self = Self("balanced");
    /// `eco`.
    pub const Eco: Self = Self("eco");
    /// `ultra_low_power`.
    pub const UltraLowPower: Self = Self("ultra_low_power");
    /// `adaptive`.
    pub const Adaptive: Self = Self("adaptive");
    /// `custom`: the owner's own settings.
    pub const Custom: Self = Self("custom");
}

/// Every profile, in the order the interface lists them.
pub const PROFILES: [Profile; PRESETS.len()] = {
    let mut all = [Profile(""); PRESETS.len()];
    let mut i = 0;
    while i < all.len() {
        all[i] = Profile(PRESETS[i].id);
        i += 1;
    }
    all
};

impl Profile {
    fn row(self) -> Option<&'static Preset> {
        PRESETS.iter().find(|p| p.id == self.0)
    }

    /// The stored name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        self.0
    }

    /// The profile a stored name names, if any.
    #[must_use]
    pub fn parse(raw: &str) -> Option<Self> {
        PROFILES.into_iter().find(|p| p.id() == raw)
    }

    /// The built-in settings. `None` for [`Profile::Custom`] (and for a
    /// named profile without its row, which a test rules out).
    #[must_use]
    pub fn preset(self) -> Option<Settings> {
        self.row().and_then(|p| p.settings)
    }
}

impl Serialize for Profile {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.id())
    }
}

impl<'de> Deserialize<'de> for Profile {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(d)?;
        Self::parse(&raw)
            .ok_or_else(|| serde::de::Error::custom(format!("unknown power profile `{raw}`")))
    }
}

/// How a Node spends the time between readings.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SleepKind {
    /// Awake and connected; Wi-Fi uses the SDK's default modem sleep.
    None,
    /// CPU light sleep with the radio associated. No firmware implements it.
    Light,
    /// Deep sleep with a timer wake (ADR-018).
    Deep,
}

/// What an adaptive profile may move between.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct AdaptiveBounds {
    /// Shortest interval it may choose.
    pub min_interval_seconds: u32,
    /// Longest interval it may choose.
    pub max_interval_seconds: u32,
}

/// The settings a profile stands for.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    /// How often the Node measures.
    pub measure_interval_seconds: u32,
    /// How often it sends. Equal to the measurement interval until a firmware
    /// batches readings across sleep (see [`NodeFacts::batched_telemetry`]).
    pub transmit_interval_seconds: u32,
    /// What happens between readings.
    pub sleep: SleepKind,
    /// How long an idle wake may last, the network window.
    pub awake_budget_seconds: u32,
    /// Time the sensors get after their rails come on.
    pub sensor_warmup_ms: u32,
    /// Whether the profile may run with a pump or lights.
    pub actuators_allowed: bool,
    /// Bounds for an adaptive profile.
    #[serde(default)]
    pub adaptive: Option<AdaptiveBounds>,
}

/// What the profile becomes on the wire: the telemetry interval and the
/// ADR-018 power block. Always-on sends no power block, as today.
#[must_use]
pub fn wire(settings: &Settings) -> (u32, Option<PowerConfig>) {
    let interval = settings
        .measure_interval_seconds
        .clamp(MIN_INTERVAL_SECONDS, MAX_INTERVAL_SECONDS);
    match settings.sleep {
        SleepKind::Deep => (
            interval,
            Some(PowerConfig {
                mode: PowerMode::Battery,
                wake_interval_seconds: Some(interval.max(SLEEP_WAKE_INTERVAL_MIN_SECONDS)),
                sensor_warmup_ms: Some(settings.sensor_warmup_ms.min(SENSOR_WARMUP_MAX_MS)),
                awake_budget_seconds: Some(
                    settings
                        .awake_budget_seconds
                        .clamp(AWAKE_BUDGET_MIN_SECONDS, AWAKE_BUDGET_MAX_SECONDS),
                ),
            }),
        ),
        // Light sleep is refused by `check`; should it ever reach here it
        // resolves to the reachable branch, never to a sleeping one.
        SleepKind::None | SleepKind::Light => (interval, None),
    }
}

/// What a Node and its configuration allow, from its manifest and setup.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct NodeFacts {
    /// The image declares battery mode.
    pub battery_mode: bool,
    /// The longest sleep the Node lets a message set (M14-016). `None` when
    /// it declares no limits; the Hub then cannot put it to sleep.
    pub max_sleep_seconds: Option<u32>,
    /// Awake time the Node keeps for itself in every 24 hours.
    pub min_awake_seconds_per_day: u32,
    /// A pump is configured.
    pub pump: bool,
    /// Grow lights are configured.
    pub lights: bool,
    /// The firmware stores readings across sleep and sends them in a batch.
    /// No firmware does today.
    pub batched_telemetry: bool,
    /// The firmware implements light sleep. None does today.
    pub light_sleep: bool,
}

/// How seriously a finding stands against a profile.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Severity {
    /// The profile is refused.
    Refuse,
    /// The profile may be chosen once the owner accepts the warning.
    Warn,
}

/// One reason against a profile, with a suggestion where there is one.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub struct Finding {
    /// Stable code, translated by the interface.
    pub code: &'static str,
    /// Refusal or warning.
    pub severity: Severity,
    /// A profile that avoids it.
    pub suggest: Option<Profile>,
}

impl Finding {
    const fn refuse(code: &'static str, suggest: Option<Profile>) -> Self {
        Self {
            code,
            severity: Severity::Refuse,
            suggest,
        }
    }
    const fn warn(code: &'static str, suggest: Option<Profile>) -> Self {
        Self {
            code,
            severity: Severity::Warn,
            suggest,
        }
    }
}

/// Checks settings against the Node, its actuators and its power source.
///
/// Refusals cover what the firmware cannot do and what safety does not
/// allow; warnings cover what only a measurement can settle, such as a power
/// bank that may switch off under a sleeping Node.
#[must_use]
pub fn check(settings: &Settings, facts: &NodeFacts, source: Option<&Source>) -> Vec<Finding> {
    let mut out = Vec::new();
    let interval = settings.measure_interval_seconds;
    if !(MIN_INTERVAL_SECONDS..=MAX_INTERVAL_SECONDS).contains(&interval) {
        out.push(Finding::refuse("interval_out_of_range", None));
    }
    if settings.transmit_interval_seconds != interval && !facts.batched_telemetry {
        out.push(Finding::refuse("batched_telemetry_unsupported", None));
    }
    if settings.transmit_interval_seconds < interval {
        out.push(Finding::refuse("transmit_before_measure", None));
    }
    if let Some(b) = settings.adaptive
        && (b.min_interval_seconds > b.max_interval_seconds
            || b.min_interval_seconds < MIN_INTERVAL_SECONDS
            || b.max_interval_seconds > MAX_INTERVAL_SECONDS)
    {
        out.push(Finding::refuse("adaptive_bounds_invalid", None));
    }
    match settings.sleep {
        SleepKind::Light if !facts.light_sleep => {
            out.push(Finding::refuse(
                "light_sleep_unsupported",
                Some(Profile::Balanced),
            ));
        }
        SleepKind::Deep => {
            let longest = settings
                .adaptive
                .map_or(interval, |b| b.max_interval_seconds.max(interval));
            if !facts.battery_mode {
                out.push(Finding::refuse(
                    "deep_sleep_unsupported",
                    Some(Profile::Balanced),
                ));
            } else if let Some(max) = facts.max_sleep_seconds {
                if longest > max {
                    out.push(Finding::refuse("sleep_too_long", None));
                }
            } else {
                out.push(Finding::refuse(
                    "sleep_limits_missing",
                    Some(Profile::Balanced),
                ));
            }
            if interval < SLEEP_WAKE_INTERVAL_MIN_SECONDS {
                out.push(Finding::refuse("sleep_interval_too_short", None));
            }
            // ADR-018 lets a battery Node water, but sleep with a pump or
            // lights is not physically verified anywhere: a profile does not
            // take that step on its own (PRD 210 F-210-17).
            if facts.pump {
                out.push(Finding::refuse(
                    "pump_needs_always_on",
                    Some(Profile::Balanced),
                ));
            }
            if facts.lights {
                out.push(Finding::refuse(
                    "lights_need_always_on",
                    Some(Profile::Balanced),
                ));
            }
            if source.is_none() {
                out.push(Finding::warn(
                    "source_not_described",
                    Some(Profile::Balanced),
                ));
            }
            if let Some(src) = source {
                match src.low_load {
                    // Refused once it is known here; reported by a maker or a
                    // third party it is a warning, so the check that settles
                    // it (an Eco run with the meter) stays possible.
                    LowLoad::AutoOff if src.low_load_known_here() => out.push(Finding::refuse(
                        "source_switches_off_when_asleep",
                        Some(Profile::Balanced),
                    )),
                    LowLoad::AutoOff => out.push(Finding::warn(
                        "source_reported_to_switch_off",
                        Some(Profile::Balanced),
                    )),
                    LowLoad::Unknown => out.push(Finding::warn(
                        "source_low_load_unknown",
                        Some(Profile::Balanced),
                    )),
                    LowLoad::LowCurrentMode if !src.low_load_verified => out.push(Finding::warn(
                        "source_low_current_mode_unverified",
                        Some(Profile::Balanced),
                    )),
                    LowLoad::AlwaysOn if !src.low_load_verified => out.push(Finding::warn(
                        "source_always_on_unverified",
                        Some(Profile::Balanced),
                    )),
                    LowLoad::AlwaysOn | LowLoad::LowCurrentMode => {}
                }
            }
        }
        SleepKind::None | SleepKind::Light => {}
    }
    if !settings.actuators_allowed && (facts.pump || facts.lights) {
        out.push(Finding::refuse(
            "actuators_not_allowed",
            Some(Profile::Balanced),
        ));
    }
    if settings.sleep == SleepKind::None
        && let Some(src) = source
        && src.kind.stores_energy()
        && interval <= 10
    {
        out.push(Finding::warn(
            "fast_interval_on_stored_energy",
            Some(Profile::Eco),
        ));
    }
    out
}

/// Whether nothing in `findings` refuses.
#[must_use]
pub fn allowed(findings: &[Finding], accept_warnings: bool) -> bool {
    findings.iter().all(|f| match f.severity {
        Severity::Refuse => false,
        Severity::Warn => accept_warnings,
    })
}

/// What feeds a Node.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceKind {
    /// A mains USB supply.
    UsbSupply,
    /// A USB power bank.
    UsbPowerBank,
    /// USB-C Power Delivery from a charger.
    UsbPd,
    /// A battery without a USB converter.
    Battery,
    /// A mains DC supply.
    ExternalDc,
    /// A panel, a charger and a battery.
    Solar,
    /// More than one of these.
    Hybrid,
    /// Not said.
    #[default]
    Unknown,
}

impl SourceKind {
    /// Whether the source runs down: only then is a runtime meaningful.
    #[must_use]
    pub const fn stores_energy(self) -> bool {
        matches!(
            self,
            Self::UsbPowerBank | Self::Battery | Self::Solar | Self::Hybrid
        )
    }
}

/// What a source does when the load is small, the case that matters for a
/// Node in deep sleep.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LowLoad {
    /// It keeps its output on at any load (mains supplies, some power banks).
    AlwaysOn,
    /// It has a mode for small loads that keeps the output on.
    LowCurrentMode,
    /// It switches its output off below some current.
    AutoOff,
    /// Nobody knows.
    #[default]
    Unknown,
}

/// Where the stated behaviour at small loads comes from.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Basis {
    /// Not said.
    #[default]
    Unknown,
    /// The maker's documents.
    Manufacturer,
    /// Someone else's test or report.
    ThirdParty,
    /// Measured on this bench.
    Measured,
}

/// A power source, as the owner describes it.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Source {
    /// What it is.
    pub kind: SourceKind,
    /// Its name or model, free text.
    pub name: Option<String>,
    /// A shared power system several Nodes hang on, free text.
    pub system: Option<String>,
    /// Rated capacity in mAh, at the cell voltage.
    pub capacity_mah: Option<f64>,
    /// The cell voltage the capacity is rated at; 3.7 V for most Li-ion banks.
    pub cell_voltage: Option<f64>,
    /// Rated energy in Wh. Wins over capacity and cell voltage.
    pub energy_wh: Option<f64>,
    /// Usable energy measured at the output, in Wh. Wins over the rating.
    pub measured_usable_wh: Option<f64>,
    /// Nominal output voltage.
    pub output_voltage: Option<f64>,
    /// Largest output current.
    pub max_current_ma: Option<f64>,
    /// Conversion efficiency from the rating to the output, 0..1.
    pub efficiency: Option<f64>,
    /// What it does at small loads.
    pub low_load: LowLoad,
    /// Whether `low_load` was checked with this Node (bring-up procedure).
    pub low_load_verified: bool,
    /// Where `low_load` and the switch-off figures come from.
    pub low_load_basis: Basis,
    /// Lowest current at which it was seen to switch off, if known; with
    /// `auto_off_below_ma` a range (a third-party test: 30-50 mA).
    pub auto_off_from_ma: Option<f64>,
    /// The current below which it switches off, if known.
    pub auto_off_below_ma: Option<f64>,
    /// How long it waits before switching off, if known.
    pub auto_off_after_seconds: Option<u32>,
    /// Component id of a power monitor (INA260) on this supply.
    pub monitor: Option<String>,
    /// Battery profile, a catalog key (`crate::battery`). Its figures fill
    /// capacity, cell voltage and energy where the owner left them empty.
    pub battery: Option<String>,
    /// Component id of a fuel gauge on this battery (`gauge-0`, ADR-036).
    pub gauge: Option<String>,
    /// When it was last full, Hub milliseconds. Accounting starts here.
    pub full_at_ms: Option<i64>,
    /// Remaining share below which energy is low.
    pub warn_percent: Option<f64>,
    /// Remaining share below which energy is critical.
    pub critical_percent: Option<f64>,
    /// Energy per day above which consumption is unusual.
    pub daily_budget_wh: Option<f64>,
    /// Supply voltage below which a measurement is out of range.
    pub min_voltage: Option<f64>,
    /// Supply voltage above which a measurement is out of range.
    pub max_voltage: Option<f64>,
}

/// Why a source description was refused.
pub type SourceError = &'static str;

impl Source {
    /// Whether the behaviour at small loads was established on this bench.
    #[must_use]
    pub fn low_load_known_here(&self) -> bool {
        self.low_load_verified || self.low_load_basis == Basis::Measured
    }

    /// Checks every number against physical sense, not against a model.
    ///
    /// # Errors
    /// The code of the first field out of range.
    pub fn validate(&self) -> Result<(), SourceError> {
        let positive =
            |v: Option<f64>, max: f64| v.is_none_or(|v| v.is_finite() && v > 0.0 && v <= max);
        if !positive(self.capacity_mah, 1_000_000.0) {
            return Err("capacity_mah");
        }
        if !positive(self.cell_voltage, 60.0) {
            return Err("cell_voltage");
        }
        if !positive(self.energy_wh, 100_000.0) || !positive(self.measured_usable_wh, 100_000.0) {
            return Err("energy_wh");
        }
        if !positive(self.output_voltage, 60.0)
            || !positive(self.min_voltage, 60.0)
            || !positive(self.max_voltage, 60.0)
        {
            return Err("voltage");
        }
        if let (Some(lo), Some(hi)) = (self.min_voltage, self.max_voltage)
            && lo >= hi
        {
            return Err("voltage");
        }
        if !positive(self.max_current_ma, 100_000.0)
            || !positive(self.auto_off_below_ma, 10_000.0)
            || !positive(self.auto_off_from_ma, 10_000.0)
        {
            return Err("current");
        }
        if let (Some(lo), Some(hi)) = (self.auto_off_from_ma, self.auto_off_below_ma)
            && lo > hi
        {
            return Err("current");
        }
        if self
            .efficiency
            .is_some_and(|e| !(e.is_finite() && e > 0.1 && e <= 1.0))
        {
            return Err("efficiency");
        }
        let percent = |v: Option<f64>| v.is_none_or(|v| v.is_finite() && (1.0..=90.0).contains(&v));
        if !percent(self.warn_percent) || !percent(self.critical_percent) {
            return Err("percent");
        }
        if let (Some(w), Some(c)) = (self.warn_percent, self.critical_percent)
            && c >= w
        {
            return Err("percent");
        }
        if !positive(self.daily_budget_wh, 10_000.0) {
            return Err("daily_budget_wh");
        }
        let short = |s: &Option<String>| s.as_ref().is_none_or(|s| s.chars().count() <= 80);
        if !short(&self.name)
            || !short(&self.system)
            || !short(&self.monitor)
            || !short(&self.battery)
            || !short(&self.gauge)
        {
            return Err("text");
        }
        Ok(())
    }

    /// Rated energy before conversion losses, and what it rests on.
    #[must_use]
    pub fn rated_wh(&self) -> Option<(f64, Vec<&'static str>)> {
        if let Some(wh) = self.energy_wh {
            return Some((wh, vec![]));
        }
        let mah = self.capacity_mah?;
        match self.cell_voltage {
            Some(v) => Some((
                mah * v / 1000.0,
                vec!["energy_from_capacity_and_cell_voltage"],
            )),
            None if matches!(self.kind, SourceKind::UsbPowerBank | SourceKind::Battery) => Some((
                mah * 3.7 / 1000.0,
                vec![
                    "energy_from_capacity_and_cell_voltage",
                    "cell_voltage_assumed_3_7",
                ],
            )),
            None => None,
        }
    }

    /// Usable energy at the output as a range, and its quality.
    #[must_use]
    pub fn usable_wh(&self) -> Option<(Range, Quality, Vec<&'static str>)> {
        if let Some(wh) = self.measured_usable_wh {
            return Some((
                Range::exact(wh),
                Quality::Measured,
                vec!["usable_energy_measured"],
            ));
        }
        let (rated, mut why) = self.rated_wh()?;
        let (lo, typ, hi) = match self.efficiency {
            Some(e) => (e, e, e),
            None => {
                why.push("efficiency_assumed_0_75_to_0_90");
                (0.75, 0.85, 0.90)
            }
        };
        Some((
            Range {
                low: rated * lo,
                typical: rated * typ,
                high: rated * hi,
            },
            Quality::Datasheet,
            why,
        ))
    }
}

/// Where a figure came from. Ordered from the best to the worst.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Quality {
    /// Read from an instrument on this hardware.
    Measured,
    /// Reported by a fuel gauge: its own estimate from the voltage it
    /// measures and, where it has a sense resistor, the charge it counts.
    /// Not a measured energy (ADR-036).
    Gauge,
    /// Taken from a manufacturer's document.
    Datasheet,
    /// Reasoned from parts and documents, not measured.
    Estimated,
    /// Produced by the simulator.
    Simulated,
    /// Nobody knows.
    Unknown,
}

/// A low, typical and high value.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Range {
    /// The smallest plausible value.
    pub low: f64,
    /// The value to expect.
    pub typical: f64,
    /// The largest plausible value.
    pub high: f64,
}

impl Range {
    /// One value.
    #[must_use]
    pub const fn exact(v: f64) -> Self {
        Self {
            low: v,
            typical: v,
            high: v,
        }
    }
    fn scale(self, k: f64) -> Self {
        Self {
            low: self.low * k,
            typical: self.typical * k,
            high: self.high * k,
        }
    }
    fn add(self, o: Self) -> Self {
        Self {
            low: self.low + o.low,
            typical: self.typical + o.typical,
            high: self.high + o.high,
        }
    }
}

/// A current at the supply input, with its quality.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Draw {
    /// Current in mA.
    pub ma: Range,
    /// Where it came from.
    pub quality: Quality,
}

/// How a Node draws power, at the supply input.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LoadModel {
    /// Voltage at the point the currents are given for.
    pub supply_voltage: f64,
    /// Current while awake and connected (always-on) or during a wake.
    pub awake: Draw,
    /// Current in deep sleep, for the whole board.
    pub asleep: Draw,
    /// How long one wake lasts, seconds.
    pub awake_seconds_per_wake: Range,
    /// Wake interval; `None` for an always-on Node.
    pub wake_interval_seconds: Option<u32>,
    /// Awake time the Node keeps for itself every day (M14-016).
    pub extra_awake_seconds_per_day: f64,
    /// Peripherals that stay powered, at the same supply voltage.
    pub peripherals: Vec<(String, Draw)>,
}

/// Typical figures for a board, labelled as what they are.
///
/// The chip's deep-sleep current (5 µA for an ESP32-C3) is the chip's, not
/// the board's: a development board keeps its regulator, USB-UART bridge and
/// power LED on. The board figures are estimates until M10-012 measures them.
#[must_use]
pub fn board_model(board: &str, settings: &Settings, sleep_limits: Option<u32>) -> LoadModel {
    let est = |low: f64, typical: f64, high: f64| Draw {
        ma: Range { low, typical, high },
        quality: Quality::Estimated,
    };
    let (awake, asleep) = match board {
        // DevKitM-1: ESP32-C3-MINI-1, SGM2212 LDO, CP2102N, power LED.
        "devkitm1" | "esp32c3" => (est(35.0, 60.0, 110.0), est(1.0, 6.0, 15.0)),
        "pico2w" | "rp2350" => (est(30.0, 50.0, 90.0), est(1.0, 4.0, 12.0)),
        "firebeetle2-esp32c6" | "xiao-esp32c6" | "olimex-esp32c6-devkit-lipo" | "esp32c6" => {
            (est(35.0, 60.0, 110.0), est(0.1, 2.0, 10.0))
        }
        _ => (est(30.0, 70.0, 150.0), est(0.1, 8.0, 25.0)),
    };
    let sleeps = settings.sleep == SleepKind::Deep;
    LoadModel {
        supply_voltage: 5.0,
        awake,
        asleep,
        awake_seconds_per_wake: Range {
            low: 4.0,
            typical: 8.0,
            high: f64::from(settings.awake_budget_seconds.max(30)),
        },
        wake_interval_seconds: sleeps.then_some(settings.measure_interval_seconds),
        extra_awake_seconds_per_day: if sleeps {
            f64::from(sleep_limits.unwrap_or(600))
        } else {
            0.0
        },
        peripherals: vec![],
    }
}

/// Average current below which a power bank's conversion is taken as less
/// efficient than its rating suggests.
pub const SMALL_LOAD_MA: f64 = 50.0;

/// An energy estimate, with what it rests on.
#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Estimate {
    /// Average power at the supply input, W.
    pub average_w: Range,
    /// Energy per day, Wh.
    pub daily_wh: Range,
    /// Share of the day spent awake.
    pub awake_share: Range,
    /// Usable energy of the source, Wh, if it can be known.
    pub usable_wh: Option<Range>,
    /// Runtime from full, hours.
    pub runtime_hours: Option<Range>,
    /// Energy left, Wh, from the energy used since the source was full.
    pub remaining_wh: Option<Range>,
    /// Runtime left, hours.
    pub remaining_hours: Option<Range>,
    /// The worst quality of anything the figures rest on.
    pub confidence: Quality,
    /// Codes of every assumption, translated by the interface.
    pub assumptions: Vec<&'static str>,
    /// The sleep current is below the source's switch-off current, or the
    /// source's behaviour at small loads is unknown.
    pub auto_off_risk: bool,
}

/// Estimates daily energy and runtime.
///
/// `used_since_full_wh` is energy already drawn since the source was full,
/// measured or estimated by the caller; with it the remaining energy is
/// usable minus used, and nothing else. A source without a known energy gives
/// no runtime at all, not a guess.
#[must_use]
pub fn estimate(
    model: &LoadModel,
    source: Option<&Source>,
    used_since_full_wh: Option<f64>,
) -> Estimate {
    let mut assumptions: Vec<&'static str> = Vec::new();
    let mut confidence = model.awake.quality;
    let day = 86_400.0;
    let awake_share = match model.wake_interval_seconds {
        None => Range::exact(1.0),
        Some(interval) => {
            let interval = f64::from(interval.max(1));
            let wakes = day / interval;
            let share = |s: f64| ((wakes * s + model.extra_awake_seconds_per_day) / day).min(1.0);
            confidence = confidence.max(model.asleep.quality);
            assumptions.push("wake_duration_estimated");
            if model.extra_awake_seconds_per_day > 0.0 {
                assumptions.push("daily_awake_window_included");
            }
            Range {
                low: share(model.awake_seconds_per_wake.low),
                typical: share(model.awake_seconds_per_wake.typical),
                high: share(model.awake_seconds_per_wake.high),
            }
        }
    };
    let ma = |pick: fn(&Range) -> f64, share: f64| {
        pick(&model.awake.ma) * share
            + if model.wake_interval_seconds.is_some() {
                pick(&model.asleep.ma) * (1.0 - share)
            } else {
                0.0
            }
    };
    let mut current = Range {
        low: ma(|r| r.low, awake_share.low),
        typical: ma(|r| r.typical, awake_share.typical),
        high: ma(|r| r.high, awake_share.high),
    };
    for (name, draw) in &model.peripherals {
        let _ = name;
        current = current.add(draw.ma);
        confidence = confidence.max(draw.quality);
        if draw.quality == Quality::Unknown {
            assumptions.push("peripheral_draw_unknown");
        }
    }
    if matches!(model.awake.quality, Quality::Estimated) {
        assumptions.push("board_current_estimated");
    }
    if model.wake_interval_seconds.is_some() && matches!(model.asleep.quality, Quality::Estimated) {
        assumptions.push("board_sleep_current_estimated_not_chip");
    }
    let average_w = current.scale(model.supply_voltage / 1000.0);
    let daily_wh = average_w.scale(24.0);
    let mut auto_off_risk = false;
    let (mut usable_wh, mut runtime_hours, mut remaining_wh, mut remaining_hours) =
        (None, None, None, None);
    match source {
        None => assumptions.push("no_source_described"),
        Some(src) => {
            if model.wake_interval_seconds.is_some() {
                auto_off_risk = match src.low_load {
                    LowLoad::AutoOff => true,
                    LowLoad::Unknown => true,
                    LowLoad::AlwaysOn | LowLoad::LowCurrentMode => src
                        .auto_off_below_ma
                        .is_some_and(|t| model.asleep.ma.low < t),
                };
            }
            if !src.kind.stores_energy() {
                assumptions.push("source_does_not_run_down");
            } else if let Some((mut usable, q, mut why)) = src.usable_wh() {
                // A power bank's boost converter is less efficient at a few
                // milliamps than at the currents it is rated for, and its own
                // standby draw counts more: an engineering estimate, said so.
                if src.efficiency.is_none()
                    && src.measured_usable_wh.is_none()
                    && src.kind == SourceKind::UsbPowerBank
                    && current.typical < SMALL_LOAD_MA
                    && let Some((rated, _)) = src.rated_wh()
                {
                    usable = Range {
                        low: rated * 0.60,
                        typical: rated * 0.75,
                        high: rated * 0.85,
                    };
                    why.retain(|w| *w != "efficiency_assumed_0_75_to_0_90");
                    why.push("efficiency_assumed_0_60_to_0_85_at_small_loads");
                }
                assumptions.extend(why);
                confidence = confidence.max(q);
                usable_wh = Some(usable);
                // Longest runtime: most energy over least use; shortest the opposite.
                let hours = |e: f64, d: f64| if d > 0.0 { e / d * 24.0 } else { f64::INFINITY };
                runtime_hours = Some(Range {
                    low: hours(usable.low, daily_wh.high),
                    typical: hours(usable.typical, daily_wh.typical),
                    high: hours(usable.high, daily_wh.low),
                });
                if let Some(used) = used_since_full_wh.filter(|u| u.is_finite() && *u >= 0.0) {
                    let left = Range {
                        low: (usable.low - used).max(0.0),
                        typical: (usable.typical - used).max(0.0),
                        high: (usable.high - used).max(0.0),
                    };
                    remaining_hours = Some(Range {
                        low: hours(left.low, daily_wh.high),
                        typical: hours(left.typical, daily_wh.typical),
                        high: hours(left.high, daily_wh.low),
                    });
                    remaining_wh = Some(left);
                } else {
                    assumptions.push("no_start_of_accounting");
                }
            } else {
                assumptions.push("source_energy_unknown");
                confidence = Quality::Unknown;
            }
            if auto_off_risk {
                assumptions.push("source_may_switch_off_during_sleep");
            }
        }
    }
    Estimate {
        average_w,
        daily_wh,
        awake_share,
        usable_wh,
        runtime_hours,
        remaining_wh,
        remaining_hours,
        confidence,
        assumptions,
        auto_off_risk,
    }
}

/// Energy integrated from power samples.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Integrated {
    /// Energy over the covered time, Wh.
    pub wh: f64,
    /// Time covered by pairs of samples no further apart than the gap limit.
    pub covered_ms: i64,
    /// From the first to the last sample.
    pub span_ms: i64,
    /// Gaps longer than the limit, not integrated.
    pub gaps: u32,
    /// Samples used.
    pub samples: u32,
}

impl Integrated {
    /// Share of the span the samples cover, 0..1. Unknown energy in the
    /// uncovered part is not zero: the caller shows it as missing.
    #[must_use]
    pub fn coverage(&self) -> f64 {
        if self.span_ms <= 0 {
            0.0
        } else {
            self.covered_ms as f64 / self.span_ms as f64
        }
    }
}

/// Integrates `(time_ms, watts)` samples with the shared trapezoid rule
/// ([`crate::environment::energy_wh`]), and adds what a runtime needs: the
/// span, the gaps and the samples used.
///
/// Samples must be in time order; non-finite or negative power and repeated
/// times are skipped. A pair further apart than `max_gap_ms` is a gap: a
/// Node asleep or a monitor that did not answer is not assumed to draw what
/// it drew before or after.
#[must_use]
pub fn integrate(samples: &[(i64, f64)], max_gap_ms: i64) -> Integrated {
    let mut kept: Vec<(i64, f64)> = Vec::with_capacity(samples.len());
    for &(t, w) in samples {
        if w.is_finite() && w >= 0.0 && kept.last().is_none_or(|&(pt, _)| t > pt) {
            kept.push((t, w));
        }
    }
    let sum = crate::environment::energy_wh(&kept, max_gap_ms);
    let gaps = kept
        .windows(2)
        .filter(|w| w[1].0 - w[0].0 > max_gap_ms)
        .count();
    Integrated {
        wh: sum.value_seconds,
        covered_ms: sum.covered_ms,
        span_ms: match (kept.first(), kept.last()) {
            (Some(f), Some(l)) => l.0 - f.0,
            _ => 0,
        },
        gaps: u32::try_from(gaps).unwrap_or(u32::MAX),
        samples: u32::try_from(kept.len()).unwrap_or(u32::MAX),
    }
}

/// The energy state of a Node on stored energy.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnergyState {
    /// No basis for a judgement: no source energy, or no start of accounting.
    #[default]
    Unknown,
    /// Enough energy.
    Normal,
    /// Approaching the warning level.
    EnergySaving,
    /// Below the warning level.
    Low,
    /// Below the critical level.
    Critical,
    /// Back above the warning level after being low; one evaluation long.
    Recovery,
}

impl EnergyState {
    /// The stored name.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::Unknown => "unknown",
            Self::Normal => "normal",
            Self::EnergySaving => "energy_saving",
            Self::Low => "low",
            Self::Critical => "critical",
            Self::Recovery => "recovery",
        }
    }
    /// The state a stored name names; anything else is unknown.
    #[must_use]
    pub fn parse(raw: &str) -> Self {
        match raw {
            "normal" => Self::Normal,
            "energy_saving" => Self::EnergySaving,
            "low" => Self::Low,
            "critical" => Self::Critical,
            "recovery" => Self::Recovery,
            _ => Self::Unknown,
        }
    }
}

/// Points of hysteresis above a threshold before a lower state is left.
pub const HYSTERESIS_PERCENT: f64 = 5.0;
/// The saving state begins this far above the warning level.
pub const SAVING_MARGIN_PERCENT: f64 = 15.0;

/// The next energy state.
///
/// `remaining_percent` is the remaining share of usable energy, from an
/// estimate whose quality is `quality`. Without a remaining share, or from a
/// figure nobody can stand behind, the state is unknown: absence of a
/// measurement is never a low battery and never a full one.
#[must_use]
pub fn next_state(
    prev: EnergyState,
    remaining_percent: Option<f64>,
    quality: Quality,
    warn_percent: f64,
    critical_percent: f64,
) -> EnergyState {
    let Some(p) = remaining_percent.filter(|p| p.is_finite()) else {
        return EnergyState::Unknown;
    };
    if quality == Quality::Unknown {
        return EnergyState::Unknown;
    }
    let saving = warn_percent + SAVING_MARGIN_PERCENT;
    let h = HYSTERESIS_PERCENT;
    let below = |t: f64, state: EnergyState| {
        // Leaving a state needs the threshold plus hysteresis.
        let held = matches!(
            (prev, state),
            (EnergyState::Critical, EnergyState::Critical)
                | (EnergyState::Critical | EnergyState::Low, EnergyState::Low)
                | (
                    EnergyState::Critical | EnergyState::Low | EnergyState::EnergySaving,
                    EnergyState::EnergySaving
                )
        );
        p < t || (held && p < t + h)
    };
    let raw = if below(critical_percent, EnergyState::Critical) {
        EnergyState::Critical
    } else if below(warn_percent, EnergyState::Low) {
        EnergyState::Low
    } else if below(saving, EnergyState::EnergySaving) {
        EnergyState::EnergySaving
    } else {
        EnergyState::Normal
    };
    match (prev, raw) {
        (
            EnergyState::Low | EnergyState::Critical,
            EnergyState::Normal | EnergyState::EnergySaving,
        ) => EnergyState::Recovery,
        _ => raw,
    }
}

/// The measurement interval an adaptive profile uses in a state.
///
/// Longer when energy runs short, never outside the owner's bounds, and
/// unchanged by an unknown state. It never makes readings more frequent
/// than the base interval by itself.
#[must_use]
pub fn adaptive_interval(base_seconds: u32, bounds: AdaptiveBounds, state: EnergyState) -> u32 {
    let factor = match state {
        EnergyState::Unknown | EnergyState::Normal | EnergyState::Recovery => 1,
        EnergyState::EnergySaving => 2,
        EnergyState::Low => 4,
        EnergyState::Critical => 12,
    };
    base_seconds
        .saturating_mul(factor)
        .clamp(bounds.min_interval_seconds, bounds.max_interval_seconds)
}

/// The capabilities of a board family, for the interface's matrix.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct BoardCapabilities {
    /// Board family id.
    pub board: &'static str,
    /// Wi-Fi power saving: what the firmware does.
    pub wifi_power_save: Support,
    /// Light sleep.
    pub light_sleep: Support,
    /// Deep sleep with announced wake windows.
    pub deep_sleep: Support,
    /// Timer wake.
    pub timer_wake: Support,
    /// GPIO wake.
    pub gpio_wake: Support,
    /// Switched sensor and RS485 rails.
    pub power_domains: Support,
    /// INA260 and HUSB238 readings.
    pub energy_monitoring: Support,
    /// Remote configuration.
    pub remote_config: Support,
    /// Maintenance mode (always-on for a bounded time, Hub side).
    pub maintenance: Support,
    /// Signed updates over Wi-Fi.
    pub ota: Support,
}

/// How far a capability has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Support {
    /// Not implemented.
    None,
    /// The SDK's default behaviour, not set by the firmware.
    SdkDefault,
    /// Implemented and covered by host or simulator tests.
    Implemented,
    /// Seen working on a board.
    HardwareVerified,
    /// The image cannot be built (ESP32-S3, M13-046).
    Blocked,
}

/// The capability matrix, from the code and the bring-up records of
/// 2026-12-27. A row changes only with new evidence.
pub const BOARDS: [BoardCapabilities; 4] = {
    use Support::{Blocked, HardwareVerified, Implemented, None, SdkDefault};
    [
        BoardCapabilities {
            board: "esp32c3",
            wifi_power_save: SdkDefault,
            light_sleep: None,
            deep_sleep: Implemented,
            timer_wake: Implemented,
            gpio_wake: None,
            power_domains: Implemented,
            energy_monitoring: Implemented,
            remote_config: HardwareVerified,
            maintenance: Implemented,
            ota: HardwareVerified,
        },
        BoardCapabilities {
            board: "esp32c6",
            wifi_power_save: SdkDefault,
            light_sleep: None,
            deep_sleep: Implemented,
            timer_wake: Implemented,
            gpio_wake: None,
            power_domains: Implemented,
            energy_monitoring: Implemented,
            remote_config: Implemented,
            maintenance: Implemented,
            ota: Implemented,
        },
        BoardCapabilities {
            board: "rp2350",
            wifi_power_save: SdkDefault,
            light_sleep: None,
            deep_sleep: HardwareVerified,
            timer_wake: HardwareVerified,
            gpio_wake: None,
            power_domains: Implemented,
            energy_monitoring: Implemented,
            remote_config: HardwareVerified,
            maintenance: Implemented,
            ota: HardwareVerified,
        },
        BoardCapabilities {
            board: "esp32s3",
            wifi_power_save: Blocked,
            light_sleep: Blocked,
            deep_sleep: Blocked,
            timer_wake: Blocked,
            gpio_wake: Blocked,
            power_domains: Blocked,
            energy_monitoring: Blocked,
            remote_config: Blocked,
            maintenance: Blocked,
            ota: Blocked,
        },
    ]
};

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> NodeFacts {
        NodeFacts {
            battery_mode: true,
            max_sleep_seconds: Some(3_600),
            min_awake_seconds_per_day: 600,
            ..NodeFacts::default()
        }
    }

    fn bank(low_load: LowLoad, verified: bool) -> Source {
        Source {
            kind: SourceKind::UsbPowerBank,
            capacity_mah: Some(10_000.0),
            low_load,
            low_load_verified: verified,
            ..Source::default()
        }
    }

    /// MOD-06: a preset is one row. Its id is unique, round-trips through
    /// serde as the stored name, and has its label in the interface's energy
    /// catalog; the schema stores any id (no list to keep in step).
    #[test]
    fn a_preset_is_one_row_with_its_label() {
        let catalog: serde_json::Value = serde_json::from_str(include_str!(
            "../../../ui/rhizo-ui/src/features/energy/messages.json"
        ))
        .unwrap();
        let mut seen = std::collections::HashSet::new();
        for p in PROFILES {
            assert!(seen.insert(p.id()), "{} twice", p.id());
            let json = serde_json::to_string(&p).unwrap();
            assert_eq!(json, format!("\"{}\"", p.id()));
            assert_eq!(serde_json::from_str::<Profile>(&json).unwrap(), p);
            assert!(
                catalog.get(format!("en_p_{}", p.id())).is_some(),
                "no label for {}",
                p.id()
            );
        }
        assert!(serde_json::from_str::<Profile>("\"turbo\"").is_err());
        assert_eq!(Profile::Custom.preset(), None);
        assert_eq!(PROFILES.len(), PRESETS.len());
        // Every named profile is the row with its id, wherever that row is.
        for (named, id) in [
            (Profile::Performance, "performance"),
            (Profile::Balanced, "balanced"),
            (Profile::Eco, "eco"),
            (Profile::UltraLowPower, "ultra_low_power"),
            (Profile::Adaptive, "adaptive"),
            (Profile::Custom, "custom"),
        ] {
            assert_eq!(named.id(), id);
            assert_eq!(Profile::parse(id), Some(named), "{id} has no row");
        }
    }

    #[test]
    fn every_preset_survives_the_contract() {
        for p in PROFILES {
            let Some(s) = p.preset() else { continue };
            let (interval, power) = wire(&s);
            let config = rhizo_mqtt_contract::payload::NodeConfig {
                config_version: 1,
                telemetry_interval_seconds: interval,
                pump: rhizo_mqtt_contract::payload::PumpConfig {
                    ml_per_second: 1.0,
                    enabled: false,
                    run_limit_seconds: None,
                    cooldown_seconds: None,
                },
                tank: rhizo_mqtt_contract::payload::TankConfig { min_percent: 15.0 },
                sensors: rhizo_mqtt_contract::payload::SensorConfig::default(),
                power,
                peripherals: None,
            };
            assert!(config.validate().is_ok(), "{p:?}");
            assert_eq!(power.is_some(), s.sleep == SleepKind::Deep, "{p:?}");
            assert_eq!(Profile::parse(p.id()), Some(p));
        }
    }

    #[test]
    fn deep_sleep_needs_the_node_to_bound_its_own_sleep() {
        let eco = Profile::Eco.preset().unwrap();
        assert!(
            !allowed(&check(&eco, &facts(), None), false),
            "no source described"
        );
        assert!(allowed(&check(&eco, &facts(), None), true));
        let no_limits = NodeFacts {
            max_sleep_seconds: None,
            ..facts()
        };
        assert!(
            check(&eco, &no_limits, None)
                .iter()
                .any(|f| f.code == "sleep_limits_missing")
        );
        let no_battery = NodeFacts {
            battery_mode: false,
            ..facts()
        };
        assert!(!allowed(&check(&eco, &no_battery, None), true));
        let short_limit = NodeFacts {
            max_sleep_seconds: Some(600),
            ..facts()
        };
        assert!(
            check(&eco, &short_limit, None)
                .iter()
                .any(|f| f.code == "sleep_too_long")
        );
    }

    #[test]
    fn actuators_refuse_every_sleeping_profile() {
        let pump = NodeFacts {
            pump: true,
            ..facts()
        };
        for p in [Profile::Eco, Profile::UltraLowPower, Profile::Adaptive] {
            let found = check(&p.preset().unwrap(), &pump, None);
            assert!(!allowed(&found, true), "{p:?}");
            assert!(found.iter().any(|f| f.code == "pump_needs_always_on"));
        }
        for p in [Profile::Performance, Profile::Balanced] {
            assert!(
                allowed(&check(&p.preset().unwrap(), &pump, None), false),
                "{p:?}"
            );
        }
    }

    #[test]
    fn a_power_bank_that_may_switch_off_is_a_warning_and_one_that_does_a_refusal() {
        let eco = Profile::Eco.preset().unwrap();
        let unknown = check(&eco, &facts(), Some(&bank(LowLoad::Unknown, false)));
        assert!(!allowed(&unknown, false));
        assert!(allowed(&unknown, true));
        assert_eq!(unknown[0].suggest, Some(Profile::Balanced));
        let off = check(&eco, &facts(), Some(&bank(LowLoad::AutoOff, true)));
        assert!(!allowed(&off, true));
        // Reported by someone else (INIU P41, 30-50 mA): a warning until measured.
        let mut reported = bank(LowLoad::AutoOff, false);
        reported.low_load_basis = Basis::ThirdParty;
        let found = check(&eco, &facts(), Some(&reported));
        assert!(
            found
                .iter()
                .any(|f| f.code == "source_reported_to_switch_off")
        );
        assert!(!allowed(&found, false) && allowed(&found, true));
        reported.low_load_basis = Basis::Measured;
        assert!(!allowed(&check(&eco, &facts(), Some(&reported)), true));
        let verified = check(&eco, &facts(), Some(&bank(LowLoad::AlwaysOn, true)));
        assert!(allowed(&verified, false));
        // Always-on never sleeps, so the power bank does not matter.
        let balanced = Profile::Balanced.preset().unwrap();
        assert!(allowed(
            &check(&balanced, &facts(), Some(&bank(LowLoad::AutoOff, true))),
            false
        ));
    }

    #[test]
    fn separate_transmit_and_light_sleep_are_refused_until_a_firmware_does_them() {
        let mut s = Profile::Eco.preset().unwrap();
        s.transmit_interval_seconds = 2_700;
        assert!(
            check(&s, &facts(), None)
                .iter()
                .any(|f| f.code == "batched_telemetry_unsupported")
        );
        let batched = NodeFacts {
            batched_telemetry: true,
            ..facts()
        };
        assert!(allowed(&check(&s, &batched, None), true));
        let mut light = Profile::Balanced.preset().unwrap();
        light.sleep = SleepKind::Light;
        assert!(!allowed(&check(&light, &facts(), None), true));
        assert_eq!(
            wire(&light).1,
            None,
            "light sleep never becomes a sleeping wire config"
        );
    }

    /// PRD 210 worked example: 10 000 mAh at 3.7 V is 37 Wh before losses,
    /// and the runtime is a range.
    #[test]
    fn the_estimate_works_in_wh_and_gives_a_range() {
        let src = bank(LowLoad::AlwaysOn, true);
        let (rated, why) = src.rated_wh().unwrap();
        assert!((rated - 37.0).abs() < 1e-9);
        assert!(why.contains(&"cell_voltage_assumed_3_7"));
        let balanced = Profile::Balanced.preset().unwrap();
        let model = board_model("devkitm1", &balanced, None);
        let e = estimate(&model, Some(&src), None);
        // 60 mA at 5 V for a day is 7.2 Wh.
        assert!((e.daily_wh.typical - 7.2).abs() < 1e-9);
        let r = e.runtime_hours.unwrap();
        assert!(r.low < r.typical && r.typical < r.high);
        assert!((r.typical - 37.0 * 0.85 / 7.2 * 24.0).abs() < 1e-6);
        assert_eq!(e.confidence, Quality::Estimated);
        assert!(
            e.remaining_hours.is_none(),
            "no start of accounting, no remaining time"
        );
        assert!(!e.auto_off_risk);
    }

    #[test]
    fn deep_sleep_includes_the_daily_awake_window_and_the_switch_off_risk() {
        let eco = Profile::Eco.preset().unwrap();
        let model = board_model("devkitm1", &eco, Some(600));
        let e = estimate(&model, Some(&bank(LowLoad::Unknown, false)), Some(10.0));
        let share = e.awake_share.typical;
        assert!((share - (96.0 * 8.0 + 600.0) / 86_400.0).abs() < 1e-9);
        assert!(e.auto_off_risk);
        assert!(
            e.assumptions
                .contains(&"board_sleep_current_estimated_not_chip")
        );
        let left = e.remaining_wh.unwrap();
        assert!(
            (left.typical - (37.0 * 0.75 - 10.0)).abs() < 1e-9,
            "small-load efficiency"
        );
        let continuous = estimate(
            &board_model("devkitm1", &Profile::Balanced.preset().unwrap(), None),
            None,
            None,
        );
        assert!(e.daily_wh.typical < continuous.daily_wh.typical);
    }

    #[test]
    fn a_sleeping_load_on_a_power_bank_assumes_lower_efficiency() {
        let src = bank(LowLoad::AlwaysOn, true);
        let eco = estimate(
            &board_model("devkitm1", &Profile::Eco.preset().unwrap(), Some(600)),
            Some(&src),
            None,
        );
        assert!((eco.usable_wh.unwrap().typical - 37.0 * 0.75).abs() < 1e-9);
        assert!(
            eco.assumptions
                .contains(&"efficiency_assumed_0_60_to_0_85_at_small_loads")
        );
        let on = estimate(
            &board_model("devkitm1", &Profile::Balanced.preset().unwrap(), None),
            Some(&src),
            None,
        );
        assert!(
            (on.usable_wh.unwrap().typical - 37.0 * 0.85).abs() < 1e-9,
            "60 mA is not a small load"
        );
    }

    #[test]
    fn a_source_without_energy_gives_no_runtime() {
        let src = Source {
            kind: SourceKind::UsbPowerBank,
            ..Source::default()
        };
        let e = estimate(
            &board_model("devkitm1", &Profile::Balanced.preset().unwrap(), None),
            Some(&src),
            None,
        );
        assert!(e.runtime_hours.is_none());
        assert_eq!(e.confidence, Quality::Unknown);
        let mains = Source {
            kind: SourceKind::UsbSupply,
            ..Source::default()
        };
        let e = estimate(
            &board_model("devkitm1", &Profile::Balanced.preset().unwrap(), None),
            Some(&mains),
            None,
        );
        assert!(e.runtime_hours.is_none());
        assert!(e.assumptions.contains(&"source_does_not_run_down"));
    }

    #[test]
    fn integration_skips_gaps_and_reports_coverage() {
        // 1 W for an hour in two-minute steps, then a two-hour sleep, then 1 W
        // for another hour.
        let mut samples: Vec<(i64, f64)> = (0..=30).map(|i| (i * 120_000, 1.0)).collect();
        samples.extend((0..=30).map(|i| (3 * 3_600_000 + i * 120_000, 1.0)));
        let total = integrate(&samples, 300_000);
        assert!((total.wh - 2.0).abs() < 1e-9);
        assert_eq!(total.gaps, 1);
        assert!((total.coverage() - 0.5).abs() < 1e-9);
        assert_eq!(integrate(&[], 1).wh, 0.0);
        assert_eq!(integrate(&[(0, f64::NAN), (1, -1.0)], 10).samples, 0);
    }

    #[test]
    fn the_energy_state_has_hysteresis_and_never_guesses() {
        use EnergyState::*;
        let next = |prev, p| next_state(prev, Some(p), Quality::Estimated, 25.0, 10.0);
        assert_eq!(next(Unknown, 80.0), Normal);
        assert_eq!(next(Normal, 39.0), EnergySaving);
        assert_eq!(next(EnergySaving, 41.0), EnergySaving, "hysteresis");
        assert_eq!(next(EnergySaving, 46.0), Normal);
        assert_eq!(next(EnergySaving, 24.0), Low);
        assert_eq!(next(Low, 27.0), Low, "hysteresis");
        assert_eq!(next(Low, 9.0), Critical);
        assert_eq!(next(Critical, 31.0), Recovery);
        assert_eq!(next(Recovery, 31.0), EnergySaving);
        assert_eq!(
            next_state(Low, None, Quality::Estimated, 25.0, 10.0),
            Unknown
        );
        assert_eq!(
            next_state(Normal, Some(5.0), Quality::Unknown, 25.0, 10.0),
            Unknown
        );
    }

    #[test]
    fn the_adaptive_interval_stays_in_bounds() {
        let b = AdaptiveBounds {
            min_interval_seconds: 300,
            max_interval_seconds: 3_600,
        };
        assert_eq!(adaptive_interval(900, b, EnergyState::Normal), 900);
        assert_eq!(adaptive_interval(900, b, EnergyState::Unknown), 900);
        assert_eq!(adaptive_interval(900, b, EnergyState::EnergySaving), 1_800);
        assert_eq!(adaptive_interval(900, b, EnergyState::Critical), 3_600);
        assert_eq!(adaptive_interval(60, b, EnergyState::Normal), 300);
    }

    #[test]
    fn source_validation_refuses_nonsense() {
        assert!(bank(LowLoad::Unknown, false).validate().is_ok());
        let bad = Source {
            efficiency: Some(1.5),
            ..Source::default()
        };
        assert_eq!(bad.validate(), Err("efficiency"));
        let bad = Source {
            warn_percent: Some(10.0),
            critical_percent: Some(20.0),
            ..Source::default()
        };
        assert_eq!(bad.validate(), Err("percent"));
        let bad = Source {
            capacity_mah: Some(-1.0),
            ..Source::default()
        };
        assert_eq!(bad.validate(), Err("capacity_mah"));
    }
}
