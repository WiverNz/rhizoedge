//! Serial provisioning (M9-006, ADR-012).
//!
//! One firmware image serves every Node, and no binary contains a secret.
//!
//! Two properties are security properties rather than conveniences:
//!
//! * **`show` redacts.** The whole point of serial provisioning is that
//!   credentials never appear in a binary or a log, and a console that prints
//!   them back undoes that.
//! * **The console is closed once the network is up.** A serial console
//!   reachable at runtime is a credential-disclosure path on a Node somebody
//!   might place in a shared space, so provisioning is available only in the
//!   pre-network window or behind an explicit unlock.
#[allow(unused_imports)]
use crate::prelude::*;

use crate::persist::PersistedState;

/// What the console will accept right now.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum ConsoleState {
    /// Before network initialisation: provisioning commands are accepted.
    #[default]
    Open,
    /// After network initialisation: refused unless explicitly unlocked.
    Closed,
    /// Explicitly unlocked at runtime by an operator with serial access.
    Unlocked,
}

impl ConsoleState {
    /// Whether a provisioning command may run.
    #[must_use]
    pub const fn accepts_commands(self) -> bool {
        matches!(self, Self::Open | Self::Unlocked)
    }
}

/// The outcome of one console line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsoleResponse {
    /// A value was staged; `commit` will persist it.
    Staged(String),
    /// The staged values were persisted.
    Committed,
    /// A redacted view of the staged and stored settings.
    Shown(String),
    /// The line was not understood.
    Unknown(String),
    /// The console is closed.
    Refused,
}

/// The provisioning console.
#[derive(Clone, Debug, Default)]
pub struct Console {
    state: ConsoleState,
    staged: crate::persist::Provisioning,
    /// The board's resource table, when the firmware gives one: every
    /// peripheral change is then checked against it before it is staged.
    board: Option<&'static crate::resources::BoardResources>,
}

impl Console {
    /// Handles a line, committing provisioning changes before reporting success.
    ///
    /// # Errors
    /// Returns a storage error and restores the live credentials on failure.
    pub fn handle_durable(
        &mut self,
        line: &str,
        state: &mut PersistedState,
        store: &mut impl crate::ports::NvsStore,
    ) -> Result<ConsoleResponse, crate::ports::NvsError> {
        let previous = state.provisioning.clone();
        let response = self.handle(line, state);
        if response != ConsoleResponse::Committed {
            return Ok(response);
        }
        if let Err(error) = store.store(state) {
            state.provisioning = previous;
            return Err(error);
        }
        Ok(response)
    }
    /// A console open for provisioning, as at the top of `main`.
    #[must_use]
    pub fn open(existing: &PersistedState) -> Self {
        Self {
            state: ConsoleState::Open,
            staged: existing.provisioning.clone(),
            board: None,
        }
    }

    /// Checks every staged peripheral change against this board's resources.
    #[must_use]
    pub fn with_board(mut self, board: &'static crate::resources::BoardResources) -> Self {
        self.board = Some(board);
        self
    }

    /// The allocator's verdict on a staged configuration.
    fn fits(
        &self,
        p: &crate::env::Peripherals,
        inputs: &crate::inputs::WaterInputs,
    ) -> Result<(), String> {
        let Some(board) = self.board else {
            return Ok(());
        };
        let rs485 = self.staged.soil.kind == "sen0601";
        let wanted = crate::resources::wanted(p, rs485, *inputs);
        crate::resources::allocate(board, &wanted)
            .map(|_| ())
            .map_err(|c| c.describe())
    }

    /// Closes the console, as the network comes up.
    pub fn close(&mut self) {
        self.state = ConsoleState::Closed;
    }

    /// Unlocks a closed console.
    pub fn unlock(&mut self) {
        self.state = ConsoleState::Unlocked;
    }

    /// The current console state.
    #[must_use]
    pub const fn state(&self) -> ConsoleState {
        self.state
    }

    /// Handles one console line.
    pub fn handle(&mut self, line: &str, state: &mut PersistedState) -> ConsoleResponse {
        let trimmed = line.trim();
        if trimmed == "provision unlock" {
            self.unlock();
            return ConsoleResponse::Staged("unlocked".into());
        }
        if !self.state.accepts_commands() {
            return ConsoleResponse::Refused;
        }
        let mut parts = trimmed.split_whitespace();
        if parts.next() != Some("provision") {
            return ConsoleResponse::Unknown(trimmed.to_owned());
        }
        match parts.next() {
            Some("wifi") => match (parts.next(), parts.next()) {
                (Some(ssid), Some(psk)) => {
                    self.staged.wifi_ssid = Some(ssid.to_owned());
                    self.staged.wifi_psk = Some(psk.to_owned());
                    ConsoleResponse::Staged("wifi".into())
                }
                _ => ConsoleResponse::Unknown(trimmed.to_owned()),
            },
            Some("mqtt") => match (parts.next(), parts.next(), parts.next()) {
                (Some(host), Some(user), Some(pass)) => {
                    self.staged.mqtt_host = Some(host.to_owned());
                    self.staged.mqtt_user = Some(user.to_owned());
                    self.staged.mqtt_pass = Some(pass.to_owned());
                    ConsoleResponse::Staged("mqtt".into())
                }
                _ => ConsoleResponse::Unknown(trimmed.to_owned()),
            },
            Some("node-id") => match parts.next() {
                Some(id) => {
                    self.staged.node_id = Some(id.to_owned());
                    ConsoleResponse::Staged("node-id".into())
                }
                None => ConsoleResponse::Unknown(trimmed.to_owned()),
            },
            Some("soil") => {
                let kind = parts.next().unwrap_or("");
                let addresses = parts.map(str::parse::<u8>).collect::<Result<Vec<_>, _>>();
                let Ok(mut addresses) = addresses else {
                    return ConsoleResponse::Unknown(
                        "soil addresses must be integers in 1..=254".into(),
                    );
                };
                if addresses.is_empty() {
                    addresses.push(1);
                }
                let config = crate::sensors::SoilConfig {
                    kind: kind.into(),
                    addresses,
                    calibrations: Vec::new(),
                };
                if let Err(error) = config.validate() {
                    return ConsoleResponse::Unknown(error.into());
                }
                self.staged.soil = config; // a new adapter selection drops its calibrations
                ConsoleResponse::Staged("soil (takes effect on reboot)".into())
            }
            // provision soil-cal <address> <raw_low> <vwc_low> <raw_high> <vwc_high>
            // provision soil-cal <address> clear
            Some("soil-cal") => {
                let args: Vec<&str> = parts.collect();
                match self.staged.soil.calibrated(&args) {
                    Ok(soil) => {
                        self.staged.soil = soil;
                        ConsoleResponse::Staged("soil-cal (takes effect on reboot)".into())
                    }
                    Err(error) => ConsoleResponse::Unknown(error.into()),
                }
            }
            // provision tank|leak fitted|none
            Some(input @ ("tank" | "leak")) => {
                let fitted = match parts.next() {
                    Some("fitted") => true,
                    Some("none") => false,
                    _ => return ConsoleResponse::Unknown(trimmed.to_owned()),
                };
                if input == "tank" {
                    self.staged.water_inputs.tank = fitted;
                } else {
                    self.staged.water_inputs.leak = fitted;
                }
                ConsoleResponse::Staged(format!("{input} input (takes effect on reboot)"))
            }
            // provision pump-switch dfr0457|none
            Some("pump-switch") => {
                let fitted = match parts.next() {
                    Some("dfr0457") => true,
                    Some("none") => false,
                    _ => return ConsoleResponse::Unknown("pump-switch dfr0457|none".into()),
                };
                let mut next = self.staged.water_inputs;
                next.pump_switch = fitted;
                if let Err(error) = self.fits(&self.staged.peripherals, &next) {
                    return ConsoleResponse::Unknown(error);
                }
                self.staged.water_inputs = next;
                ConsoleResponse::Staged("pump-switch (takes effect on reboot)".into())
            }
            // provision pump-rate <min ml/min> <max ml/min>|none
            Some("pump-rate") => {
                let args: Vec<&str> = parts.collect();
                self.staged.pump_rate = if args == ["none"] {
                    None
                } else {
                    match crate::inputs::PumpRate::parse(&args) {
                        Ok(range) => Some(range),
                        Err(usage) => return ConsoleResponse::Unknown(usage.into()),
                    }
                };
                ConsoleResponse::Staged("pump-rate".into())
            }
            // provision power continuous
            // provision power deep-sleep <seconds>
            Some("power") => {
                let args: Vec<&str> = parts.collect();
                match power(&args) {
                    Ok(power) => {
                        self.staged.power = Some(power);
                        ConsoleResponse::Staged("power (until the Hub sends a newer config)".into())
                    }
                    Err(usage) => ConsoleResponse::Unknown(usage.into()),
                }
            }
            // provision indicator off|quiet|normal|debug [brightness <1-255>]
            Some("indicator") => {
                let args: Vec<&str> = parts.collect();
                match indicator(&args) {
                    Ok(config) => {
                        self.staged.indicator = Some(config);
                        ConsoleResponse::Staged("indicator (takes effect on reboot)".into())
                    }
                    Err(usage) => ConsoleResponse::Unknown(usage.into()),
                }
            }
            // provision service-window on|off
            Some("service-window") => {
                self.staged.no_service_window = match parts.next() {
                    Some("on") => false,
                    Some("off") => true,
                    _ => return ConsoleResponse::Unknown("service-window on|off".into()),
                };
                ConsoleResponse::Staged("service-window".into())
            }
            // provision sht45|veml7700|husb238 on|off
            // provision ina260 <hex address> <point>|clear
            // provision par <modbus address>|off
            // provision light <channel> on|off [dim]
            // provision tank-high fitted|none
            // provision invert tank|leak|tank-high on|off
            // provision rain on [tip <mm>] [defer-offline on|off] [pause <minutes>]|off
            // provision camera arducam-mega|arducam-mini-2mp-plus|dvp [flip v|h|vh]|off
            // provision scale on [low-power] [channel-b]|off
            // provision kit0176 <hex address>...|off
            // provision gauge max17043|bq27441|dfr0528 [chem <0x0128|0x0312>]
            //   [capacity <mAh>] [energy <mWh>] [terminate <mV>] [taper <rate>]
            //   [low-power]|off
            // Normal set-up is remote, from the Hub; these stay for
            // diagnosis and recovery.
            Some(
                item @ ("sht45" | "veml7700" | "husb238" | "ina260" | "par" | "light" | "tank-high"
                | "invert" | "oled" | "rain" | "camera" | "scale" | "kit0176" | "gauge"),
            ) => {
                let args: Vec<&str> = parts.collect();
                let mut next = self.staged.peripherals.clone();
                if let Err(usage) = peripheral(&mut next, item, &args) {
                    return ConsoleResponse::Unknown(usage.into());
                }
                let soil: &[u8] = if self.staged.soil.kind == "sen0601" {
                    &self.staged.soil.addresses
                } else {
                    &[]
                };
                if let Err(error) = next.validate(soil, crate::env::Peripherals::MAX_LIGHTS) {
                    return ConsoleResponse::Unknown(error.into());
                }
                if let Err(error) = self.fits(&next, &self.staged.water_inputs) {
                    return ConsoleResponse::Unknown(error);
                }
                self.staged.peripherals = next;
                ConsoleResponse::Staged(format!("{item} (takes effect on reboot)"))
            }
            Some("show") => ConsoleResponse::Shown(self.redacted()),
            Some("commit") => {
                state.provisioning = self.staged.clone();
                ConsoleResponse::Committed
            }
            _ => ConsoleResponse::Unknown(trimmed.to_owned()),
        }
    }

    /// The peripherals line of [`Self::redacted`].
    fn peripherals_shown(&self) -> String {
        let p = &self.staged.peripherals;
        let onoff = |b: bool| if b { "on" } else { "off" };
        format!(
            "\nsht45 {}\nveml7700 {}\nhusb238 {}\nina260 {}\npar {}\nlights {}\ntank-high {}\ninvert tank {} leak {} tank-high {}\noled {}\nrain {}\nscale {}\nkit0176 {}\ngauge {}{}",
            onoff(p.sht45),
            onoff(p.veml7700),
            onoff(p.husb238),
            p.ina260
                .iter()
                .map(|m| format!("{:#04x}:{}", m.address, m.point))
                .collect::<Vec<_>>()
                .join(","),
            p.par.map_or("off".into(), |a| a.to_string()),
            p.lights
                .iter()
                .map(|l| {
                    let mut text = format!("{}{}", l.channel, if l.dimming { ":dim" } else { "" });
                    for (name, value) in [
                        ("max-on", l.max_on_minutes),
                        ("max-day", l.max_day_minutes),
                        ("min-dark", l.min_dark_minutes),
                        ("min-switch", l.min_switch_seconds),
                    ] {
                        if let Some(v) = value {
                            text.push_str(&format!(":{name}={v}"));
                        }
                    }
                    text
                })
                .collect::<Vec<_>>()
                .join(","),
            if p.tank_high { "fitted" } else { "none" },
            onoff(p.invert_tank),
            onoff(p.invert_leak),
            onoff(p.invert_tank_high),
            p.oled.map_or("off".into(), |a| format!("{a:#04x}")),
            p.rain.map_or("off".into(), |r| format!(
                "on tip={} defer-offline={} pause={}",
                r.tip_raw.map_or("gauge".into(), |t| format!(
                    "{:.4}mm",
                    f32::from(t) / 10_000.0
                )),
                onoff(r.defer_offline),
                r.pause_minutes
                    .unwrap_or(crate::rain::RainConfig::PAUSE_MINUTES),
            )),
            p.scale.as_ref().map_or("off".into(), |sc| {
                let s = sc.settings();
                format!(
                    "on{}{} gain={} rate={} ldo={}mV",
                    if sc.low_power { " low-power" } else { "" },
                    if sc.channel_b.is_some() {
                        " channel-b"
                    } else {
                        ""
                    },
                    s.gain,
                    s.rate,
                    s.ldo_mv
                )
            }),
            if p.kit0176.is_empty() {
                "off".to_owned()
            } else {
                p.kit0176
                    .iter()
                    .map(|k| format!("0x{:02x}", k.address))
                    .collect::<Vec<_>>()
                    .join(" ")
            },
            p.gauge.map_or("off".into(), |g| format!(
                "{} chem={:#06x} capacity={} energy={} terminate={} taper={}{}",
                g.driver.as_str(),
                g.chem_id,
                g.design_capacity_mah,
                g.design_energy_mwh,
                g.terminate_mv,
                g.taper_rate,
                if g.low_power { " low-power" } else { "" }
            )),
            camera_shown(p),
        )
    }

    /// A redacted view. Secrets are never echoed, only their presence.
    #[must_use]
    pub fn redacted(&self) -> String {
        fn shown(value: Option<&String>) -> &str {
            value.map_or("<unset>", |value| value.as_str())
        }
        fn hidden(value: Option<&String>) -> &'static str {
            if value.is_some() { "<set>" } else { "<unset>" }
        }
        let mut shown = format!(
            "node-id {}\nwifi_ssid {}\nwifi_psk {}\nmqtt_host {}\nmqtt_user {}\nmqtt_pass {}\nsoil {} {:?}{}\ntank {}\nleak {}",
            shown(self.staged.node_id.as_ref()),
            shown(self.staged.wifi_ssid.as_ref()),
            hidden(self.staged.wifi_psk.as_ref()),
            shown(self.staged.mqtt_host.as_ref()),
            shown(self.staged.mqtt_user.as_ref()),
            hidden(self.staged.mqtt_pass.as_ref()),
            self.staged.soil.kind,
            self.staged.soil.addresses,
            self.staged
                .soil
                .calibrations
                .iter()
                .map(|c| format!(" cal {}:{}", c.address, c.reference()))
                .collect::<String>(),
            if self.staged.water_inputs.tank {
                "fitted"
            } else {
                "none"
            },
            if self.staged.water_inputs.leak {
                "fitted"
            } else {
                "none"
            },
        );
        shown.push_str(if self.staged.water_inputs.pump_switch {
            "\npump-switch dfr0457"
        } else {
            "\npump-switch none"
        });
        shown.push_str(&self.staged.pump_rate.map_or_else(
            || "\npump-rate <unset>, the pump cannot run".to_owned(),
            |r| {
                format!(
                    "\npump-rate {}-{} ml/min",
                    r.min_ml_per_min, r.max_ml_per_min
                )
            },
        ));
        shown.push_str(&self.peripherals_shown());
        shown.push_str(&match self.staged.power {
            None => "\npower <set by Hub>".to_owned(),
            Some(power) => match power.wake_interval_seconds {
                Some(seconds) => format!("\npower deep-sleep {seconds}s"),
                None => "\npower continuous".to_owned(),
            },
        });
        if self.staged.no_service_window {
            shown.push_str("\nservice-window off");
        }
        if let Some(led) = self.staged.indicator {
            shown.push_str(&format!(
                "\nindicator {} brightness {}",
                led.mode.as_str(),
                led.brightness
            ));
        }
        shown
    }
}

/// Bounded serial line framing. An oversized line is discarded through its
/// terminator so its suffix can never become a second provisioning command.
#[derive(Default)]
pub struct LineBuffer {
    bytes: Vec<u8>,
    overflow: bool,
}

impl LineBuffer {
    /// Feeds one byte. Invalid UTF-8 and oversized lines return an empty line;
    /// no rejected input is echoed (it may contain credentials).
    pub fn push(&mut self, byte: u8) -> Option<String> {
        if byte == b'\n' || byte == b'\r' {
            let bytes = core::mem::take(&mut self.bytes);
            let overflow = core::mem::replace(&mut self.overflow, false);
            return Some(if overflow {
                String::new()
            } else {
                String::from_utf8(bytes).unwrap_or_default()
            });
        }
        if self.bytes.len() >= 512 {
            self.overflow = true;
        } else if !self.overflow {
            self.bytes.push(byte);
        }
        None
    }
}

/// `off|quiet|normal|debug [brightness <1-255>]`.
fn indicator(args: &[&str]) -> Result<crate::indicator::IndicatorConfig, &'static str> {
    const USAGE: &str = "indicator off|quiet|normal|debug [brightness <1-255>]";
    let mut config = crate::indicator::IndicatorConfig::default();
    let mut words = args.iter();
    config.mode = words
        .next()
        .and_then(|w| crate::indicator::Mode::parse(w))
        .ok_or(USAGE)?;
    match (words.next(), words.next(), words.next()) {
        (None, _, _) => {}
        (Some(&"brightness"), Some(level), None) => {
            config.brightness = level.parse::<u8>().ok().filter(|b| *b > 0).ok_or(USAGE)?;
        }
        _ => return Err(USAGE),
    }
    Ok(config)
}

/// Parses `power continuous|deep-sleep <seconds>`.
fn power(args: &[&str]) -> Result<rhizo_mqtt_contract::payload::PowerConfig, &'static str> {
    use rhizo_mqtt_contract::payload::{
        PowerConfig, PowerMode, SLEEP_WAKE_INTERVAL_MAX_SECONDS, SLEEP_WAKE_INTERVAL_MIN_SECONDS,
    };
    match args {
        ["continuous"] => Ok(PowerConfig::default()),
        ["deep-sleep", seconds] => seconds
            .parse::<u32>()
            .ok()
            .filter(|s| {
                (SLEEP_WAKE_INTERVAL_MIN_SECONDS..=SLEEP_WAKE_INTERVAL_MAX_SECONDS).contains(s)
            })
            .map(|seconds| PowerConfig {
                mode: PowerMode::Battery,
                wake_interval_seconds: Some(seconds),
                ..PowerConfig::default()
            })
            .ok_or("deep-sleep takes 30 to 86400 seconds"),
        _ => Err("power continuous|deep-sleep <seconds>"),
    }
}

/// Applies one peripheral console command to a copy of the configuration.
fn peripheral(
    p: &mut crate::env::Peripherals,
    item: &str,
    args: &[&str],
) -> Result<(), &'static str> {
    let flag = |text: Option<&&str>, usage| match text.copied() {
        Some("on" | "fitted") => Ok(true),
        Some("off" | "none") => Ok(false),
        _ => Err(usage),
    };
    match item {
        "sht45" => p.sht45 = flag(args.first(), "sht45 on|off")?,
        "veml7700" => p.veml7700 = flag(args.first(), "veml7700 on|off")?,
        "husb238" => p.husb238 = flag(args.first(), "husb238 on|off")?,
        "tank-high" => p.tank_high = flag(args.first(), "tank-high fitted|none")?,
        "invert" => {
            const USAGE: &str = "invert tank|leak|tank-high on|off";
            let on = flag(args.get(1), USAGE)?;
            match args.first().copied() {
                Some("tank") => p.invert_tank = on,
                Some("leak") => p.invert_leak = on,
                Some("tank-high") => p.invert_tank_high = on,
                _ => return Err(USAGE),
            }
        }
        "oled" => {
            const USAGE: &str = "oled <0x3c|0x3d>|off";
            p.oled = match args.first().copied() {
                Some("off") => None,
                Some(a) => {
                    Some(u8::from_str_radix(a.trim_start_matches("0x"), 16).map_err(|_| USAGE)?)
                }
                None => return Err(USAGE),
            };
        }
        "scale" => {
            const USAGE: &str = "scale on [low-power] [channel-b]|off";
            p.scale = match args {
                ["off"] => None,
                ["on", rest @ ..] => {
                    let mut sc = p
                        .scale
                        .clone()
                        .unwrap_or_else(|| crate::env::ScaleConfig::new("scale"));
                    sc.low_power = false;
                    sc.channel_b = None;
                    for word in rest {
                        match *word {
                            "low-power" => sc.low_power = true,
                            "channel-b" => sc.channel_b = Some("scale-b".into()),
                            _ => return Err(USAGE),
                        }
                    }
                    Some(sc)
                }
                _ => return Err(USAGE),
            };
        }
        "gauge" => {
            const USAGE: &str = "gauge max17043|bq27441|dfr0528 [chem <hex>] [capacity <mAh>] [energy <mWh>] [terminate <mV>] [taper <rate>] [low-power]|off";
            use rhizo_mqtt_contract::payload::{GaugeConfig, GaugeDriver};
            let Some((first, rest)) = args.split_first() else {
                return Err(USAGE);
            };
            if *first == "off" {
                p.gauge = None;
                return Ok(());
            }
            let driver = GaugeDriver::parse(first)
                .filter(|d| *d != GaugeDriver::None)
                .ok_or(USAGE)?;
            let mut g = GaugeConfig {
                driver,
                ..GaugeConfig::default()
            };
            let mut words = rest.iter();
            while let Some(word) = words.next() {
                if *word == "low-power" {
                    g.low_power = true;
                    continue;
                }
                let value = words.next().ok_or(USAGE)?;
                let number = |v: &str| {
                    v.strip_prefix("0x")
                        .map_or_else(|| v.parse::<u16>(), |h| u16::from_str_radix(h, 16))
                        .map_err(|_| USAGE)
                };
                match *word {
                    "chem" => g.chem_id = number(value)?,
                    "capacity" => g.design_capacity_mah = number(value)?,
                    "energy" => g.design_energy_mwh = number(value)?,
                    "terminate" => g.terminate_mv = number(value)?,
                    "taper" => g.taper_rate = number(value)?,
                    _ => return Err(USAGE),
                }
            }
            p.gauge = Some(g);
        }
        "kit0176" => {
            const USAGE: &str = "kit0176 <0x64..0x67>...|off";
            p.kit0176 = match args {
                ["off"] => Vec::new(),
                [] => return Err(USAGE),
                list => list
                    .iter()
                    .map(|a| {
                        u8::from_str_radix(a.trim_start_matches("0x"), 16)
                            .map(|address| crate::env::Kit0176Config {
                                address,
                                point: format!("scale-{address:02x}"),
                            })
                            .map_err(|_| USAGE)
                    })
                    .collect::<Result<_, _>>()?,
            };
        }
        "rain" => {
            const USAGE: &str =
                "rain on [tip <0.1..1.0 mm>] [defer-offline on|off] [pause <minutes>]|off";
            match args.first().copied() {
                Some("off") => p.rain = None,
                Some("on") => {
                    let mut rain = p.rain.unwrap_or_default();
                    let mut rest = args[1..].chunks(2);
                    for pair in &mut rest {
                        match pair {
                            ["tip", mm] => {
                                let mm = mm.parse::<f32>().map_err(|_| USAGE)?;
                                rain.tip_raw =
                                    Some(crate::rain::sen0575::tip_register(mm).ok_or(USAGE)?);
                            }
                            ["defer-offline", on] => {
                                rain.defer_offline = flag(Some(on), USAGE)?;
                            }
                            ["pause", m] => {
                                rain.pause_minutes = Some(m.parse().map_err(|_| USAGE)?);
                            }
                            _ => return Err(USAGE),
                        }
                    }
                    p.rain = Some(rain);
                }
                _ => return Err(USAGE),
            }
        }
        #[cfg(not(feature = "camera"))]
        "camera" => return Err("this image has no camera support"),
        #[cfg(feature = "camera")]
        "camera" => {
            const USAGE: &str = "camera arducam-mega|arducam-mini-2mp-plus|dvp [flip v|h|vh]|off";
            match args {
                ["off"] => p.camera = None,
                [kind, rest @ ..] => {
                    let kind = crate::resources::CameraKind::parse(kind).ok_or(USAGE)?;
                    let (vflip, hmirror) = match rest {
                        [] => (false, false),
                        ["flip", "v"] => (true, false),
                        ["flip", "h"] => (false, true),
                        ["flip", "vh"] => (true, true),
                        _ => return Err(USAGE),
                    };
                    p.camera = Some(crate::camera::CameraProvision {
                        kind,
                        vflip,
                        hmirror,
                    });
                }
                [] => return Err(USAGE),
            }
        }
        "par" => {
            p.par = match args.first().copied() {
                Some("off") => None,
                Some(a) => Some(a.parse::<u8>().map_err(|_| "par <address 1..=254>|off")?),
                None => return Err("par <address 1..=254>|off"),
            };
        }
        "ina260" => {
            const USAGE: &str = "ina260 <0x40..0x4f> <point>|clear";
            let address = args
                .first()
                .and_then(|a| u8::from_str_radix(a.trim_start_matches("0x"), 16).ok())
                .ok_or(USAGE)?;
            p.ina260.retain(|m| m.address != address);
            match args.get(1).copied() {
                Some("clear") => {}
                Some(point) => p.ina260.push(crate::env::PowerMonitor {
                    address,
                    point: point.to_owned(),
                }),
                None => return Err(USAGE),
            }
        }
        "light" => {
            const USAGE: &str = "light <channel> on|off [dim] [max-on <min>] [max-day <min>] [min-dark <min>] [min-switch <s>]";
            let channel = args
                .first()
                .and_then(|c| c.parse::<u8>().ok())
                .ok_or(USAGE)?;
            if flag(args.get(1), USAGE)? {
                let mut light = crate::env::LightChannel {
                    channel,
                    ..crate::env::LightChannel::default()
                };
                let mut rest = args.iter().skip(2).copied();
                while let Some(word) = rest.next() {
                    if word == "dim" {
                        light.dimming = true;
                        continue;
                    }
                    let value = rest
                        .next()
                        .and_then(|v| v.parse::<u16>().ok())
                        .ok_or(USAGE)?;
                    match word {
                        "max-on" if (1..=1440).contains(&value) => {
                            light.max_on_minutes = Some(value)
                        }
                        "max-day" if (1..=1440).contains(&value) => {
                            light.max_day_minutes = Some(value)
                        }
                        "min-dark" if value <= 1440 => light.min_dark_minutes = Some(value),
                        "min-switch" => light.min_switch_seconds = Some(value),
                        _ => return Err(USAGE),
                    }
                }
                p.lights.retain(|l| l.channel != channel);
                p.lights.push(light);
                p.lights.sort_by_key(|l| l.channel);
            } else {
                p.lights.retain(|l| l.channel != channel);
            }
        }
        _ => return Err("unknown peripheral"),
    }
    Ok(())
}

/// The camera line of `show`, in images that have cameras.
fn camera_shown(p: &crate::env::Peripherals) -> String {
    #[cfg(feature = "camera")]
    {
        format!(
            "\ncamera {}",
            p.camera.map_or("off".into(), |c| format!(
                "{}{}{}",
                c.kind.as_str(),
                if c.vflip { " vflip" } else { "" },
                if c.hmirror { " hmirror" } else { "" }
            ))
        )
    }
    #[cfg(not(feature = "camera"))]
    {
        let _ = p;
        String::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_oversized_serial_line_cannot_execute_its_suffix() {
        let mut buffer = LineBuffer::default();
        for byte in [b'x'; 513]
            .into_iter()
            .chain(b"provision commit".iter().copied())
        {
            assert!(buffer.push(byte).is_none());
        }
        assert_eq!(buffer.push(b'\n'), Some(String::new()));
        for byte in b"provision show" {
            buffer.push(*byte);
        }
        assert_eq!(buffer.push(b'\r').as_deref(), Some("provision show"));
    }

    #[test]
    fn the_indicator_is_set_over_serial_and_refuses_bad_words() {
        use crate::indicator::{IndicatorConfig, Mode};
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        for bad in [
            "provision indicator",
            "provision indicator loud",
            "provision indicator normal brightness",
            "provision indicator normal brightness 0",
            "provision indicator normal brightness 256",
            "provision indicator normal dim 3",
        ] {
            assert!(
                matches!(console.handle(bad, &mut state), ConsoleResponse::Unknown(_)),
                "{bad}"
            );
        }
        console.handle("provision indicator quiet brightness 40", &mut state);
        assert_eq!(state.provisioning.indicator, None, "not committed");
        console.handle("provision commit", &mut state);
        assert_eq!(
            state.provisioning.indicator,
            Some(IndicatorConfig {
                mode: Mode::Quiet,
                brightness: 40
            })
        );
    }

    #[test]
    fn deep_sleep_is_set_over_serial_and_refuses_a_bad_interval() {
        use crate::config::{power_mode, wake_interval_seconds};
        use rhizo_mqtt_contract::payload::PowerMode;
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        for bad in [
            "provision power",
            "provision power deep-sleep",
            "provision power deep-sleep 29",
            "provision power deep-sleep 86401",
            "provision power deep-sleep 30 1",
            "provision power solar",
        ] {
            assert!(
                matches!(console.handle(bad, &mut state), ConsoleResponse::Unknown(_)),
                "{bad}"
            );
        }
        console.handle("provision power deep-sleep 30", &mut state);
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn, "not committed");
        console.handle("provision commit", &mut state);
        assert_eq!(power_mode(&state), PowerMode::Battery);
        assert_eq!(wake_interval_seconds(&state), 30);
        assert!(console.redacted().contains("power deep-sleep 30s"));

        console.handle("provision power continuous", &mut state);
        console.handle("provision commit", &mut state);
        assert_eq!(power_mode(&state), PowerMode::AlwaysOn);
    }

    #[test]
    fn a_failed_durable_commit_keeps_the_previous_credentials() {
        use crate::ports::NvsStore;
        let mut state = PersistedState::default();
        state.provisioning.node_id = Some("original-node".into());
        let mut store = crate::fakes::FakeNvs::default();
        store.store(&state).expect("initial write");
        let mut console = Console::open(&state);
        console.handle("provision node-id replacement-node", &mut state);
        store.fail_writes(true);
        assert!(
            console
                .handle_durable("provision commit", &mut state, &mut store)
                .is_err()
        );
        assert_eq!(state.provisioning.node_id.as_deref(), Some("original-node"));
        assert_eq!(
            store.load().expect("old state").provisioning,
            state.provisioning
        );
    }

    #[test]
    fn provisioning_commands_stage_and_commit_to_storage() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        console.handle("provision wifi homenet hunter2", &mut state);
        console.handle("provision mqtt broker.local node secret", &mut state);
        console.handle("provision node-id balcony-basil", &mut state);
        assert_eq!(
            state.provisioning.wifi_ssid, None,
            "nothing is persisted before commit"
        );
        assert_eq!(
            console.handle("provision commit", &mut state),
            ConsoleResponse::Committed
        );
        assert_eq!(state.provisioning.wifi_ssid.as_deref(), Some("homenet"));
        assert_eq!(state.provisioning.mqtt_pass.as_deref(), Some("secret"));
        assert_eq!(state.provisioning.node_id.as_deref(), Some("balcony-basil"));
    }

    /// A board with the DevKitM-1's shape: light 2 and the switch share a pin.
    const SWITCHED: crate::resources::BoardResources = crate::resources::BoardResources {
        board: "switched",
        always: &[crate::resources::Group {
            name: "pump",
            units: &[crate::resources::Unit::Pin(5)],
            i2c_addresses: &[],
        }],
        optional: &[
            crate::resources::Group {
                name: "light.1",
                units: &[crate::resources::Unit::Pin(10)],
                i2c_addresses: &[],
            },
            crate::resources::Group {
                name: "light.2",
                units: &[crate::resources::Unit::Pin(4)],
                i2c_addresses: &[],
            },
            crate::resources::Group {
                name: "pump.switch",
                units: &[crate::resources::Unit::Pin(4)],
                i2c_addresses: &[],
            },
        ],
        psram_kib: 0,
    };
    /// The same board without a switch pin.
    const UNSWITCHED: crate::resources::BoardResources = crate::resources::BoardResources {
        board: "unswitched",
        always: SWITCHED.always,
        optional: &[],
        psram_kib: 0,
    };

    #[test]
    fn the_pump_switch_is_staged_shown_and_keeps_light_two_off_its_pin() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state).with_board(&SWITCHED);
        assert!(matches!(
            console.handle("provision pump-switch dfr0457", &mut state),
            ConsoleResponse::Staged(_)
        ));
        assert!(matches!(
            console.handle("provision pump-switch maybe", &mut state),
            ConsoleResponse::Unknown(_)
        ));
        assert!(matches!(
            console.handle("provision light 2 on", &mut state),
            ConsoleResponse::Unknown(_)
        ));
        assert!(matches!(
            console.handle("provision light 1 on", &mut state),
            ConsoleResponse::Staged(_)
        ));
        let ConsoleResponse::Shown(shown) = console.handle("provision show", &mut state) else {
            panic!("show answers");
        };
        assert!(shown.contains("pump-switch dfr0457"));
        console.handle("provision commit", &mut state);
        let back: PersistedState =
            serde_json::from_str(&serde_json::to_string(&state).unwrap()).unwrap();
        assert!(back.provisioning.water_inputs.pump_switch);

        // A board without the group refuses it, and nothing is staged.
        let mut other = PersistedState::default();
        let mut console = Console::open(&other).with_board(&UNSWITCHED);
        assert!(matches!(
            console.handle("provision pump-switch dfr0457", &mut other),
            ConsoleResponse::Unknown(_)
        ));
        console.handle("provision commit", &mut other);
        assert!(!other.provisioning.water_inputs.pump_switch);
    }

    #[test]
    fn an_old_record_has_no_pump_switch() {
        let old: crate::inputs::WaterInputs =
            serde_json::from_str(r#"{"tank":true,"leak":true}"#).unwrap();
        assert!(!old.pump_switch);
        assert_eq!(
            serde_json::to_string(&old).unwrap(),
            r#"{"tank":true,"leak":true}"#,
            "an unswitched record is written as before"
        );
    }

    #[test]
    fn soil_calibration_and_water_inputs_are_staged_and_survive_storage() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        for line in [
            "provision soil sen0601 1",
            "provision soil-cal 1 4.5 5 31.2 30",
            "provision tank fitted",
            "provision leak fitted",
        ] {
            assert!(matches!(
                console.handle(line, &mut state),
                ConsoleResponse::Staged(_)
            ));
        }
        for bad in [
            "provision soil-cal 2 4.5 5 31.2 30",
            "provision soil-cal 1 10 5 12 30",
            "provision soil-cal 1 4.5 30 31.2 5",
            "provision soil-cal 1 nan 5 31.2 30",
            "provision soil-cal 1 4.5 5",
            "provision tank maybe",
        ] {
            assert!(matches!(
                console.handle(bad, &mut state),
                ConsoleResponse::Unknown(_)
            ));
        }
        console.handle("provision commit", &mut state);
        let json = serde_json::to_string(&state).unwrap();
        let back: PersistedState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provisioning, state.provisioning);
        assert_eq!(back.provisioning.soil.calibrations.len(), 1);
        assert!(back.provisioning.water_inputs.tank && back.provisioning.water_inputs.leak);
    }

    #[test]
    fn show_redacts_every_secret() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        console.handle("provision wifi homenet hunter2", &mut state);
        console.handle("provision mqtt broker.local node s3cr3t", &mut state);
        let ConsoleResponse::Shown(view) = console.handle("provision show", &mut state) else {
            panic!("show returns a view");
        };
        assert!(view.contains("homenet"), "non-secret fields are shown");
        assert!(!view.contains("hunter2"), "the PSK is never echoed");
        assert!(
            !view.contains("s3cr3t"),
            "the broker password is never echoed"
        );
        assert!(view.contains("wifi_psk <set>"));
    }

    #[test]
    fn a_closed_console_refuses_until_it_is_explicitly_unlocked() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        console.close();
        assert_eq!(
            console.handle("provision wifi other pass", &mut state),
            ConsoleResponse::Refused
        );
        console.handle("provision unlock", &mut state);
        assert_eq!(console.state(), ConsoleState::Unlocked);
        assert!(matches!(
            console.handle("provision wifi other pass", &mut state),
            ConsoleResponse::Staged(_)
        ));
    }

    #[test]
    fn one_image_serves_several_nodes() {
        let mut first = PersistedState::default();
        let mut second = PersistedState::default();
        let mut console = Console::open(&first);
        console.handle("provision node-id node-alpha", &mut first);
        console.handle("provision commit", &mut first);

        let mut other = Console::open(&second);
        other.handle("provision node-id node-beta", &mut second);
        other.handle("provision commit", &mut second);

        assert_eq!(first.provisioning.node_id.as_deref(), Some("node-alpha"));
        assert_eq!(second.provisioning.node_id.as_deref(), Some("node-beta"));
    }

    #[test]
    fn a_malformed_line_is_reported_rather_than_partially_applied() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        assert!(matches!(
            console.handle("provision wifi only-ssid", &mut state),
            ConsoleResponse::Unknown(_)
        ));
        console.handle("provision commit", &mut state);
        assert_eq!(state.provisioning.wifi_ssid, None);
    }

    #[test]
    fn a_rain_gauge_is_provisioned_with_a_checked_calibration() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        for bad in [
            "provision rain on tip 0",
            "provision rain on tip 0.0",
            "provision rain on tip 7",
            "provision rain on pause 5",
            "provision rain on defer-offline maybe",
            "provision rain maybe",
        ] {
            assert!(
                matches!(console.handle(bad, &mut state), ConsoleResponse::Unknown(_)),
                "{bad}"
            );
        }
        assert!(matches!(
            console.handle(
                "provision rain on tip 0.2794 defer-offline on pause 90",
                &mut state
            ),
            ConsoleResponse::Staged(_)
        ));
        let ConsoleResponse::Shown(shown) = console.handle("provision show", &mut state) else {
            panic!("show");
        };
        assert!(
            shown.contains("rain on tip=0.2794mm defer-offline=on pause=90"),
            "{shown}"
        );
        console.handle("provision commit", &mut state);
        let rain = state.provisioning.peripherals.rain.expect("rain");
        assert_eq!((rain.tip_raw, rain.defer_offline), (Some(2794), true));
        assert!(state.provisioning.peripherals.needs_i2c());
    }

    #[test]
    fn peripherals_are_staged_validated_and_survive_storage() {
        let mut state = PersistedState::default();
        let mut console = Console::open(&state);
        for line in [
            "provision soil sen0601 1 2",
            "provision sht45 on",
            "provision veml7700 on",
            "provision ina260 0x40 light-1",
            "provision ina260 41 light-2",
            "provision par 10",
            "provision light 1 on",
            "provision light 2 on dim max-on 720 max-day 960 min-dark 480",
            "provision tank-high fitted",
            "provision invert tank-high on",
            "provision oled 0x3c",
        ] {
            assert!(
                matches!(console.handle(line, &mut state), ConsoleResponse::Staged(_)),
                "{line}"
            );
        }
        for bad in [
            "provision ina260 0x44 light-3", // the sht45 address
            "provision ina260 0x41 light-3", // already used? replaced, so allowed below
            "provision par 2",               // a soil sensor's address
            "provision light 5 on",          // no such channel
            "provision light 1 maybe",
            "provision light 1 on max-on 0",
            "provision light 1 on max-day",
            "provision light 1 on bright 5",
            "provision invert pump on",
            "provision sht45",
            "provision oled 0x44",
        ] {
            let response = console.handle(bad, &mut state);
            if bad.contains("0x41") {
                assert!(matches!(response, ConsoleResponse::Staged(_)), "{bad}");
                console.handle("provision ina260 0x41 light-2", &mut state);
            } else {
                assert!(matches!(response, ConsoleResponse::Unknown(_)), "{bad}");
            }
        }
        let shown = console.redacted();
        assert!(
            shown.contains("par 10")
                && shown.contains("lights 1,2:dim:max-on=720:max-day=960:min-dark=480"),
            "{shown}"
        );
        console.handle("provision commit", &mut state);
        let p = &state.provisioning.peripherals;
        assert!(p.sht45 && p.veml7700 && p.tank_high && p.invert_tank_high && !p.invert_tank);
        assert_eq!(p.par, Some(10));
        assert_eq!(p.oled, Some(0x3C));
        assert!(shown.contains("oled 0x3c"), "{shown}");
        assert_eq!(p.ina260.len(), 2);
        assert_eq!(
            p.lights
                .iter()
                .map(|l| (l.channel, l.dimming))
                .collect::<Vec<_>>(),
            [(1, false), (2, true)]
        );
        let json = serde_json::to_string(&state).unwrap();
        let back: PersistedState = serde_json::from_str(&json).unwrap();
        assert_eq!(back.provisioning, state.provisioning);
        // An NVS record from before peripherals existed has none of them.
        let old: crate::persist::Provisioning = serde_json::from_str("{}").unwrap();
        assert_eq!(old.peripherals, crate::env::Peripherals::default());
        console.handle("provision light 2 off", &mut state);
        console.handle("provision par off", &mut state);
        console.handle("provision commit", &mut state);
        assert_eq!(state.provisioning.peripherals.lights.len(), 1);
        assert_eq!(state.provisioning.peripherals.par, None);
    }
}
