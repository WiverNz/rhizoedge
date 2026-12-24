//! Board resources and the allocator (ADR-031 §2, PRD 200 F-200-05).
//!
//! A board profile publishes a [`BoardResources`] table: named **groups** of
//! hardware units (pins, timers, buses, the camera interface). Each
//! provisioned Component **claims** groups. Two claimed groups that share a
//! unit conflict, and the configuration is refused with both claimants named.
//! An absent Component claims nothing, so its pins stay as the board left them.
//!
//! The pin numbers live in the board's own table, next to its profile; this
//! module only sees opaque [`Unit`]s. The pump is in `always`: it is claimed by
//! every configuration and no group may share its pin, so no provisioning can
//! put anything on the pump output. Leak and tank contacts are never dropped
//! to make room: a camera or card that needs their pins is refused instead.
#[allow(unused_imports)]
use crate::prelude::*;

/// One hardware unit that only one group may own.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Unit {
    /// A GPIO, by the board's own number.
    Pin(u8),
    /// An LED PWM timer.
    LedcTimer(u8),
    /// An LED PWM channel.
    LedcChannel(u8),
    /// A PWM slice (RP2350).
    PwmSlice(u8),
    /// A UART port.
    Uart(u8),
    /// An I2C port.
    I2c(u8),
    /// An SPI host.
    Spi(u8),
    /// The chip's parallel camera interface.
    CameraInterface,
}

/// A named set of units a Component needs together.
#[derive(Clone, Copy, Debug)]
pub struct Group {
    /// Stable name, also used in refusals: `pump`, `light.1`, `i2c`, ...
    pub name: &'static str,
    /// Units it owns.
    pub units: &'static [Unit],
    /// I2C addresses this group itself occupies on the shared I2C bus, for a
    /// camera whose control bus is that bus.
    pub i2c_addresses: &'static [u8],
}

/// What a board offers.
#[derive(Clone, Copy, Debug)]
pub struct BoardResources {
    /// Profile name.
    pub board: &'static str,
    /// Claimed by every configuration (the pump).
    pub always: &'static [Group],
    /// Claimed only by a provisioned Component.
    pub optional: &'static [Group],
    /// PSRAM in KiB, 0 for none.
    pub psram_kib: u32,
}

/// The kinds of camera a Node can be provisioned with. A transport and a
/// protocol, not a board.
#[derive(Clone, Copy, Debug, Eq, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CameraKind {
    /// Arducam Mega 3MP or 5MP (B0400, B0401): SPI only.
    ArducamMega,
    /// Arducam Mini 2MP Plus (B0067): SPI frame memory plus SCCB on I2C.
    ArducamMini2mpPlus,
    /// A parallel camera on the chip's camera interface (ESP32-S3).
    Dvp,
}

impl CameraKind {
    /// Parses the provisioning word.
    pub fn parse(word: &str) -> Option<Self> {
        match word {
            "arducam-mega" => Some(Self::ArducamMega),
            "arducam-mini-2mp-plus" => Some(Self::ArducamMini2mpPlus),
            "dvp" => Some(Self::Dvp),
            _ => None,
        }
    }
    /// The provisioning word.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ArducamMega => "arducam-mega",
            Self::ArducamMini2mpPlus => "arducam-mini-2mp-plus",
            Self::Dvp => "dvp",
        }
    }
    /// The group it claims.
    pub const fn group(self) -> &'static str {
        match self {
            Self::ArducamMega | Self::ArducamMini2mpPlus => "camera.spi",
            Self::Dvp => "camera.dvp",
        }
    }
    /// Whether it also needs the shared I2C bus, and at which address.
    pub const fn i2c_address(self) -> Option<u8> {
        match self {
            // OV2640 SCCB, 7-bit.
            Self::ArducamMini2mpPlus => Some(0x30),
            Self::ArducamMega | Self::Dvp => None,
        }
    }
}

/// One Component's claim.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Claim {
    /// Who claims, for the refusal text.
    pub component: String,
    /// Group name.
    pub group: &'static str,
}

/// Everything the allocator needs to know about a configuration.
#[derive(Clone, Debug, Default)]
pub struct Wanted {
    /// Soil probes on RS485.
    pub rs485: bool,
    /// Tank minimum contact fitted.
    pub tank: bool,
    /// Leak contact fitted.
    pub leak: bool,
    /// Pump driver supply switch fitted (M11-019).
    pub pump_switch: bool,
    /// Tank high contact fitted.
    pub tank_high: bool,
    /// Light channels provisioned, 1-based.
    pub lights: Vec<u8>,
    /// I2C devices and their addresses.
    pub i2c: Vec<(&'static str, u8)>,
    /// The camera, if any.
    pub camera: Option<CameraKind>,
}

/// What the allocator decided.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Allocation {
    /// Claimed groups, always ones first.
    pub groups: Vec<&'static str>,
}

impl Allocation {
    /// Whether a group was claimed.
    pub fn has(&self, group: &str) -> bool {
        self.groups.contains(&group)
    }
}

/// Builds the claims of a configuration, in a fixed order: safety contacts
/// before lights, lights before monitoring, the camera last. When two claims
/// conflict, the later one is the one refused (at boot: disabled).
pub fn claims(wanted: &Wanted) -> Vec<Claim> {
    let mut out = Vec::new();
    let mut add = |component: &str, group: &'static str| {
        out.push(Claim {
            component: component.into(),
            group,
        });
    };
    if wanted.tank {
        add("tank contact", "contact.tank");
    }
    if wanted.leak {
        add("leak contact", "contact.leak");
    }
    // Before every light and the camera: a light may never take the pin that
    // powers the pump driver.
    if wanted.pump_switch {
        add("pump supply switch", "pump.switch");
    }
    if wanted.tank_high {
        add("tank-high contact", "contact.tank_high");
    }
    if wanted.rs485 {
        add("RS485 sensors", "rs485");
    }
    for channel in &wanted.lights {
        let group = match channel {
            1 => "light.1",
            2 => "light.2",
            3 => "light.3",
            _ => "light.4",
        };
        add(&format!("light {channel}"), group);
    }
    for (name, _) in &wanted.i2c {
        add(name, "i2c");
    }
    if let Some(kind) = wanted.camera {
        if kind.i2c_address().is_some() {
            add(kind.as_str(), "i2c");
        }
        add(kind.as_str(), kind.group());
    }
    out
}

/// Why an allocation failed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Conflict {
    /// The board has no such group.
    Missing {
        /// Claimant.
        component: String,
        /// Group.
        group: &'static str,
    },
    /// Two claims need the same unit.
    Shared {
        /// The earlier claimant, which keeps the unit.
        first: String,
        /// The later claimant, which is refused.
        second: String,
    },
    /// Two devices answer at one I2C address.
    Address {
        /// The earlier device.
        first: String,
        /// The later device.
        second: String,
        /// The address.
        address: u8,
    },
}

impl Conflict {
    /// The refused component.
    pub fn refused(&self) -> &str {
        match self {
            Self::Missing { component, .. } => component,
            Self::Shared { second, .. } | Self::Address { second, .. } => second,
        }
    }
    /// One line for the console or the status.
    pub fn describe(&self) -> String {
        match self {
            Self::Missing { component, group } => {
                format!("{component}: this board has no {group}")
            }
            Self::Shared { first, second } => {
                format!("{second} needs pins or units already used by {first}")
            }
            Self::Address {
                first,
                second,
                address,
            } => format!("{second} and {first} both answer at {address:#04x}"),
        }
    }
}

fn find<'a>(board: &'a BoardResources, name: &str) -> Option<&'a Group> {
    board
        .always
        .iter()
        .chain(board.optional.iter())
        .find(|g| g.name == name)
}

/// Checks a configuration against a board. Returns the first conflict.
pub fn allocate(board: &BoardResources, wanted: &Wanted) -> Result<Allocation, Conflict> {
    let mut allocation = Allocation::default();
    let mut owners: Vec<(Unit, String)> = Vec::new();
    let take = |group: &Group, who: &str, owners: &mut Vec<(Unit, String)>| {
        for unit in group.units {
            if let Some((_, first)) = owners.iter().find(|(u, _)| u == unit) {
                if first != who {
                    return Err(Conflict::Shared {
                        first: first.clone(),
                        second: who.into(),
                    });
                }
            } else {
                owners.push((*unit, who.into()));
            }
        }
        Ok(())
    };
    for group in board.always {
        take(group, group.name, &mut owners)?;
        allocation.groups.push(group.name);
    }
    for claim in claims(wanted) {
        if allocation.has(claim.group) {
            continue; // shared groups: i2c, rs485
        }
        let Some(group) = find(board, claim.group) else {
            return Err(Conflict::Missing {
                component: claim.component,
                group: claim.group,
            });
        };
        // A shared bus is owned by its group, not by its first user.
        let owner = if matches!(claim.group, "i2c" | "rs485") {
            claim.group.to_string()
        } else {
            claim.component.clone()
        };
        take(group, &owner, &mut owners)?;
        allocation.groups.push(claim.group);
    }
    // I2C addresses: devices, the camera's own control address, and anything
    // a claimed group occupies on the shared bus (a DVP camera's SCCB on a
    // board that shares it). Checked before any camera is initialised.
    let mut seen: Vec<(u8, String)> = Vec::new();
    let place = |address: u8, who: String, seen: &mut Vec<(u8, String)>| {
        if let Some((_, first)) = seen.iter().find(|(a, _)| *a == address) {
            return Err(Conflict::Address {
                first: first.clone(),
                second: who,
                address,
            });
        }
        seen.push((address, who));
        Ok(())
    };
    for name in &allocation.groups {
        if let Some(group) = find(board, name) {
            for address in group.i2c_addresses {
                place(*address, (*name).to_string(), &mut seen)?;
            }
        }
    }
    for (name, address) in &wanted.i2c {
        place(*address, (*name).to_string(), &mut seen)?;
    }
    if let Some(kind) = wanted.camera
        && let Some(address) = kind.i2c_address()
    {
        place(address, kind.as_str().to_string(), &mut seen)?;
    }
    Ok(allocation)
}

/// The configuration a [`crate::env::Peripherals`] and the contact settings
/// describe.
pub fn wanted(
    p: &crate::env::Peripherals,
    rs485_soil: bool,
    inputs: crate::inputs::WaterInputs,
) -> Wanted {
    let mut i2c: Vec<(&'static str, u8)> = Vec::new();
    if p.sht45 {
        i2c.push(("sht45", crate::env::sht45::ADDRESS));
    }
    if p.veml7700 {
        i2c.push(("veml7700", crate::env::veml7700::ADDRESS));
    }
    for m in &p.ina260 {
        i2c.push(("ina260", m.address));
    }
    if p.husb238 {
        i2c.push(("husb238", crate::env::husb238::ADDRESS));
    }
    if let Some(address) = p.oled {
        i2c.push(("oled", address));
    }
    if p.rain.is_some() {
        i2c.push(("sen0575", crate::rain::sen0575::ADDRESS));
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

#[cfg(test)]
mod tests {
    use super::*;

    const fn g(name: &'static str, units: &'static [Unit]) -> Group {
        Group {
            name,
            units,
            i2c_addresses: &[],
        }
    }

    /// A board where the camera can only replace the two lights.
    const SMALL: BoardResources = BoardResources {
        board: "small",
        always: &[g("pump", &[Unit::Pin(5), Unit::LedcTimer(0)])],
        optional: &[
            g("light.1", &[Unit::Pin(10), Unit::LedcChannel(1)]),
            g("light.2", &[Unit::Pin(4), Unit::LedcChannel(2)]),
            g("contact.tank", &[Unit::Pin(1)]),
            g("contact.leak", &[Unit::Pin(0)]),
            g("i2c", &[Unit::Pin(2), Unit::Pin(3), Unit::I2c(0)]),
            g("rs485", &[Unit::Pin(18), Unit::Pin(19), Unit::Uart(1)]),
            g(
                "camera.spi",
                &[
                    Unit::Pin(4),
                    Unit::Pin(10),
                    Unit::Pin(8),
                    Unit::Pin(9),
                    Unit::Spi(2),
                ],
            ),
        ],
        psram_kib: 0,
    };

    fn base() -> Wanted {
        Wanted {
            rs485: true,
            tank: true,
            leak: true,
            ..Wanted::default()
        }
    }

    #[test]
    fn an_absent_component_claims_nothing() {
        let a = allocate(&SMALL, &Wanted::default()).unwrap();
        assert_eq!(a.groups, ["pump"]);
    }

    #[test]
    fn the_camera_and_the_lights_refuse_each_other_by_name() {
        let mut w = base();
        w.lights = vec![1, 2];
        w.camera = Some(CameraKind::ArducamMega);
        let e = allocate(&SMALL, &w).unwrap_err();
        assert_eq!(e.refused(), "arducam-mega");
        assert!(e.describe().contains("light"), "{}", e.describe());
        w.lights.clear();
        let a = allocate(&SMALL, &w).unwrap();
        assert!(a.has("camera.spi") && a.has("contact.leak"));
    }

    #[test]
    fn a_missing_group_is_refused_not_ignored() {
        let mut w = base();
        w.tank_high = true;
        let e = allocate(&SMALL, &w).unwrap_err();
        assert_eq!(
            e,
            Conflict::Missing {
                component: "tank-high contact".into(),
                group: "contact.tank_high"
            }
        );
    }

    #[test]
    fn the_pump_pin_can_never_be_claimed() {
        const BAD: BoardResources = BoardResources {
            board: "bad",
            always: &[g("pump", &[Unit::Pin(5)])],
            optional: &[g("contact.tank", &[Unit::Pin(5)])],
            psram_kib: 0,
        };
        let w = Wanted {
            tank: true,
            ..Wanted::default()
        };
        assert!(matches!(
            allocate(&BAD, &w),
            Err(Conflict::Shared { ref first, .. }) if first == "pump"
        ));
    }

    #[test]
    fn i2c_addresses_are_checked_before_any_camera_starts() {
        let mut w = base();
        w.i2c = vec![("oled", 0x3C)];
        w.camera = Some(CameraKind::ArducamMini2mpPlus);
        assert!(allocate(&SMALL, &w).is_ok());
        w.i2c.push(("other", 0x30));
        assert!(matches!(
            allocate(&SMALL, &w),
            Err(Conflict::Address { address: 0x30, .. })
        ));
        // A DVP camera whose SCCB shares the bus occupies its address too.
        const SHARED: BoardResources = BoardResources {
            board: "shared",
            always: &[g("pump", &[Unit::Pin(12)])],
            optional: &[
                g("i2c", &[Unit::Pin(1), Unit::Pin(2), Unit::I2c(0)]),
                Group {
                    name: "camera.dvp",
                    units: &[Unit::CameraInterface, Unit::Pin(45)],
                    i2c_addresses: &[0x3C],
                },
            ],
            psram_kib: 8192,
        };
        let w = Wanted {
            i2c: vec![("oled", 0x3C)],
            camera: Some(CameraKind::Dvp),
            ..Wanted::default()
        };
        assert!(matches!(
            allocate(&SHARED, &w),
            Err(Conflict::Address { address: 0x3C, .. })
        ));
    }
}
