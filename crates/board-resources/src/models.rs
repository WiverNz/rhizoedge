//! What each Component model needs from a board, and the check of a whole
//! planned setup against a board table.
//!
//! The Hub and the simulator check a plan by model; the firmware checks its
//! provisioning by [`crate::Wanted`]. Both end in the same [`crate::allocate`]
//! over the same table, claimed in the firmware's order, so a plan the Hub
//! accepts is a provisioning the Node accepts. Modbus addresses on the shared
//! RS485 bus are the caller's check: the allocator has no unit for them.
use crate::{BoardResources, CameraKind, Conflict, Wanted, allocate};
use alloc::{
    format,
    string::{String, ToString},
    vec::Vec,
};

/// A contact input.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Contact {
    /// Tank minimum.
    Tank,
    /// Tank full.
    TankHigh,
    /// Leak.
    Leak,
}

/// What a model needs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Need {
    /// A place on the RS485 bus, with a Modbus address.
    Rs485,
    /// A place on the I2C bus at one of these addresses.
    I2c {
        /// Addresses the part can be set to.
        allowed: &'static [u8],
        /// The one it has unless set otherwise.
        default: u8,
    },
    /// A light channel, or the pump supply switch for the role `pump_switch`.
    Switch,
    /// The pump output, which every board reserves.
    Pump,
    /// A contact input; `sen0368` is the tank minimum unless its role is
    /// `tank_high`.
    Contact(Contact),
    /// A camera.
    Camera(CameraKind),
    /// Nothing on the board: a lamp behind a switch, a module, the simulator.
    Nothing,
}

/// A model the firmware has a driver or a board path for.
#[derive(Clone, Copy, Debug)]
pub struct ModelSpec {
    /// Catalog key.
    pub key: &'static str,
    /// What it needs.
    pub need: Need,
    /// How many one Node can have.
    pub max_per_node: Option<u8>,
    /// What `node.config` may change of it without USB (mqtt-v1 §5.7), and
    /// which Node feature that takes. The Hub sends a change only to a Node
    /// that lists the feature; the Node checks it again (MOD-07).
    pub remote: Remote,
}

/// What of a model the Hub may set through `node.config`, by the Node
/// feature it takes. One classification instead of lists in each consumer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Remote {
    /// Only over USB (or not configurable at all).
    Local,
    /// The monitoring parts of `config.peripherals` (2026-12-23).
    Peripherals,
    /// The parts `config.hardware` adds (M13-057).
    Hardware,
    /// A battery fuel gauge, with `config.gauge` as well (ADR-036).
    Gauge,
    /// Fitted over USB, removed remotely with `config.hardware`: a pump,
    /// whose range is a Node limit set over USB (SAFETY-007). Its removal only
    /// narrows what the Node may do.
    RemovalOnly,
}

impl Remote {
    /// Whether `node.config` can add it at all.
    #[must_use]
    pub const fn settable(self) -> bool {
        matches!(self, Self::Peripherals | Self::Hardware | Self::Gauge)
    }
}

const fn m(key: &'static str, need: Need, max: Option<u8>, remote: Remote) -> ModelSpec {
    ModelSpec {
        key,
        need,
        max_per_node: max,
        remote,
    }
}

const INA260: &[u8] = &[
    0x40, 0x41, 0x42, 0x43, 0x44, 0x45, 0x46, 0x47, 0x48, 0x49, 0x4A, 0x4B, 0x4C, 0x4D, 0x4E, 0x4F,
];

/// Every model with a firmware path. The addresses are the firmware's
/// constants (`firmware/node-app/src/env.rs`, `rain.rs`, `display.rs`).
pub const MODELS: &[ModelSpec] = &[
    m("sen0601", Need::Rs485, None, Remote::Hardware),
    m("sen0641", Need::Rs485, Some(1), Remote::Peripherals),
    m(
        "sht45",
        Need::I2c {
            allowed: &[0x44],
            default: 0x44,
        },
        Some(1),
        Remote::Peripherals,
    ),
    m(
        "veml7700",
        Need::I2c {
            allowed: &[0x10],
            default: 0x10,
        },
        Some(1),
        Remote::Peripherals,
    ),
    m(
        "ina260",
        Need::I2c {
            allowed: INA260,
            default: 0x40,
        },
        Some(4),
        Remote::Hardware,
    ),
    m(
        "husb238",
        Need::I2c {
            allowed: &[0x08],
            default: 0x08,
        },
        Some(1),
        Remote::Hardware,
    ),
    m(
        "sen0575",
        Need::I2c {
            allowed: &[0x1D],
            default: 0x1D,
        },
        Some(1),
        Remote::Hardware,
    ),
    // One per bus: the NAU7802 has one fixed address. A second load cell
    // goes on its channel B (Adafruit rev C), not on a second chip; more
    // chips need an I2C multiplexer, which a later model can add as a use
    // with its own channel without changing this entry.
    m(
        "nau7802",
        Need::I2c {
            allowed: &[0x2A],
            default: 0x2A,
        },
        Some(1),
        Remote::Hardware,
    ),
    // DFRobot KIT0176: A0/A1 select 0x64-0x67, so four kits per bus.
    m(
        "kit0176",
        Need::I2c {
            allowed: &[0x64, 0x65, 0x66, 0x67],
            default: 0x64,
        },
        Some(4),
        Remote::Hardware,
    ),
    // Battery fuel gauges (ADR-036, `crate::gauges`): one per Node. The
    // DFR0528 leaves the factory on 0x10, the VEML7700's address; its own
    // register 0x00 moves it (1-127, after a power cycle). Of those, the three
    // addresses after 0x10 are offered: free in this catalog and few enough
    // for the setup probe. Moving it is a separate bench procedure, never sent
    // by a Node (docs/hardware/battery-gauges.md).
    m(
        "max17043",
        Need::I2c {
            allowed: &[0x36],
            default: 0x36,
        },
        Some(1),
        Remote::Gauge,
    ),
    m(
        "bq27441-g1a",
        Need::I2c {
            allowed: &[0x55],
            default: 0x55,
        },
        Some(1),
        Remote::Gauge,
    ),
    m(
        "bq27441-g1b",
        Need::I2c {
            allowed: &[0x55],
            default: 0x55,
        },
        Some(1),
        Remote::Gauge,
    ),
    m(
        "dfr0528",
        Need::I2c {
            allowed: &[0x10, 0x11, 0x12, 0x13],
            default: 0x10,
        },
        Some(1),
        Remote::Gauge,
    ),
    m(
        "sh1106",
        Need::I2c {
            allowed: &[0x3C, 0x3D],
            default: 0x3C,
        },
        Some(1),
        Remote::Peripherals,
    ),
    m("dfr0523", Need::Pump, Some(1), Remote::RemovalOnly),
    m("dfr0457", Need::Switch, Some(4), Remote::Hardware),
    m(
        "sen0454",
        Need::Contact(Contact::Leak),
        Some(1),
        Remote::Hardware,
    ),
    m(
        "ls03",
        Need::Contact(Contact::Tank),
        Some(1),
        Remote::Hardware,
    ),
    m(
        "sen0368",
        Need::Contact(Contact::Tank),
        Some(1),
        Remote::Hardware,
    ),
    m(
        "arducam-mega",
        Need::Camera(CameraKind::ArducamMega),
        Some(1),
        Remote::Local,
    ),
    m(
        "arducam-mini-2mp-plus",
        Need::Camera(CameraKind::ArducamMini2mpPlus),
        Some(1),
        Remote::Local,
    ),
    m(
        "xiao-esp32s3-sense-camera",
        Need::Camera(CameraKind::Dvp),
        Some(1),
        Remote::Local,
    ),
    m("cop20fs", Need::Nothing, None, Remote::Local),
    m("dfr0845", Need::Nothing, Some(1), Remote::Local),
    m("fake", Need::Nothing, None, Remote::Local),
];

/// The spec of a model.
#[must_use]
pub fn spec(key: &str) -> Option<&'static ModelSpec> {
    MODELS.iter().find(|s| s.key == key)
}

/// One planned Component.
#[derive(Clone, Copy, Debug, Default)]
pub struct Use<'a> {
    /// Component id.
    pub id: &'a str,
    /// Catalog key.
    pub model: &'a str,
    /// I2C or Modbus address.
    pub address: Option<u8>,
    /// Light channel, 1-based.
    pub channel: Option<u8>,
    /// `pump_switch` for a DFR0457 in the pump supply, `tank_high` for a
    /// full-tank contact.
    pub role: Option<&'a str>,
}

/// Where a Component ends up.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Placement {
    /// Component id.
    pub id: String,
    /// The board group it claims, if any.
    pub group: Option<&'static str>,
    /// Its address, with the default filled in.
    pub address: Option<u8>,
    /// Its light channel.
    pub channel: Option<u8>,
}

/// A problem of a plan.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Found {
    /// The firmware does not know the model.
    UnknownModel {
        /// Component.
        id: String,
    },
    /// The board has no such group.
    Missing {
        /// Component.
        id: String,
        /// Group.
        group: &'static str,
    },
    /// It needs pins or units already taken.
    Shared {
        /// Component refused.
        id: String,
        /// Who has them.
        with: String,
    },
    /// Two parts on one I2C address.
    Address {
        /// Component refused.
        id: String,
        /// Who has the address.
        with: String,
        /// The address.
        address: u8,
    },
    /// An address the part cannot have.
    AddressRange {
        /// Component.
        id: String,
        /// The address.
        address: u8,
    },
    /// More of a model than one Node can drive.
    Limit {
        /// Component refused.
        id: String,
        /// Model.
        model: &'static str,
        /// How many.
        max: u8,
    },
}

/// The result of [`check`].
#[derive(Clone, Debug, Default)]
pub struct Checked {
    /// Every Component that fits, where.
    pub placements: Vec<Placement>,
    /// Every problem, the later claimant refused as at boot.
    pub found: Vec<Found>,
}

/// The order of the firmware's claims: contacts, the pump switch, RS485,
/// lights, I2C, the camera last (`crate::claims`).
fn rank(need: Need, role: Option<&str>) -> u8 {
    match need {
        Need::Pump => 0,
        Need::Contact(_) => 1,
        Need::Switch if role == Some("pump_switch") => 2,
        Need::Rs485 => 3,
        Need::Switch => 4,
        Need::I2c { .. } => 5,
        Need::Camera(_) => 6,
        Need::Nothing => 7,
    }
}

fn contact(spec: &ModelSpec, role: Option<&str>) -> Option<Contact> {
    match spec.need {
        Need::Contact(Contact::Tank) if role == Some("tank_high") => Some(Contact::TankHigh),
        Need::Contact(c) => Some(c),
        _ => None,
    }
}

/// Adds one Component to a configuration; the claimant name it gets.
fn add(w: &mut Wanted, spec: &ModelSpec, u: &Use<'_>, address: u8, channel: u8) -> String {
    match spec.need {
        Need::Rs485 => {
            w.rs485 = true;
            "RS485 sensors".into()
        }
        Need::I2c { .. } => {
            w.i2c.push((u.id.to_string(), address));
            u.id.to_string()
        }
        Need::Switch if u.role == Some("pump_switch") => {
            w.pump_switch = true;
            "pump supply switch".into()
        }
        Need::Switch => {
            w.lights.push(channel);
            format!("light {channel}")
        }
        Need::Contact(_) => match contact(spec, u.role) {
            Some(Contact::Tank) => {
                w.tank = true;
                "tank contact".into()
            }
            Some(Contact::TankHigh) => {
                w.tank_high = true;
                "tank-high contact".into()
            }
            _ => {
                w.leak = true;
                "leak contact".into()
            }
        },
        Need::Camera(kind) => {
            w.camera = Some(kind);
            kind.as_str().into()
        }
        Need::Pump | Need::Nothing => String::new(),
    }
}

fn group_of(spec: &ModelSpec, u: &Use<'_>, channel: u8) -> Option<&'static str> {
    match spec.need {
        Need::Rs485 => Some("rs485"),
        Need::I2c { .. } => Some("i2c"),
        Need::Switch if u.role == Some("pump_switch") => Some("pump.switch"),
        Need::Switch => Some(match channel {
            1 => "light.1",
            2 => "light.2",
            3 => "light.3",
            _ => "light.4",
        }),
        Need::Pump => Some("pump"),
        Need::Contact(_) => match contact(spec, u.role) {
            Some(Contact::Tank) => Some("contact.tank"),
            Some(Contact::TankHigh) => Some("contact.tank_high"),
            _ => Some("contact.leak"),
        },
        Need::Camera(kind) => Some(kind.group()),
        Need::Nothing => None,
    }
}

/// Checks a plan against a board, as the Node would at boot. With `fill`,
/// a light without a channel gets the lowest free one and an I2C part
/// without an address the first free one it allows: the automatic
/// suggestion, which a person may change.
#[must_use]
pub fn check(board: &BoardResources, uses: &[Use<'_>], fill: bool) -> Checked {
    let mut out = Checked::default();
    let mut order: Vec<(u8, usize)> = Vec::new();
    for (i, u) in uses.iter().enumerate() {
        match spec(u.model) {
            Some(s) => order.push((rank(s.need, u.role), i)),
            None => out.found.push(Found::UnknownModel { id: u.id.into() }),
        }
    }
    order.sort_unstable();
    let mut w = Wanted::default();
    // Claimant name -> Component id, to name both sides of a conflict.
    let mut names: Vec<(String, String)> = Vec::new();
    let mut counts: Vec<(&'static str, u8)> = Vec::new();
    let who = |names: &Vec<(String, String)>, n: &str| {
        names
            .iter()
            .find(|(k, _)| k == n)
            .map_or_else(|| n.to_string(), |(_, id)| id.clone())
    };
    for (_, i) in order {
        let u = &uses[i];
        let Some(s) = spec(u.model) else { continue };
        let n = counts.iter_mut().find(|(k, _)| *k == s.key).map(|c| {
            c.1 += 1;
            c.1
        });
        let n = n.unwrap_or_else(|| {
            counts.push((s.key, 1));
            1
        });
        if s.max_per_node.is_some_and(|max| n > max) {
            out.found.push(Found::Limit {
                id: u.id.into(),
                model: s.key,
                max: s.max_per_node.unwrap_or(0),
            });
            continue;
        }
        let mut address = u.address.unwrap_or(0);
        if let Need::I2c { allowed, default } = s.need {
            address = match u.address {
                Some(a) => a,
                None if fill => allowed
                    .iter()
                    .copied()
                    .find(|a| !w.i2c.iter().any(|(_, b)| b == a))
                    .unwrap_or(default),
                None => default,
            };
            if !allowed.contains(&address) {
                out.found.push(Found::AddressRange {
                    id: u.id.into(),
                    address,
                });
                continue;
            }
        }
        let candidates: Vec<u8> = match (s.need, u.channel) {
            (Need::Switch, None) if u.role != Some("pump_switch") && fill => (1..=4).collect(),
            (Need::Switch, None) if u.role != Some("pump_switch") => alloc::vec![1],
            (_, c) => alloc::vec![c.unwrap_or(1)],
        };
        let mut last: Option<Conflict> = None;
        let mut placed = false;
        for channel in candidates {
            let mut next = w.clone();
            let name = add(&mut next, s, u, address, channel);
            match allocate(board, &next) {
                Ok(_) => {
                    w = next;
                    if !name.is_empty() && !names.iter().any(|(k, _)| *k == name) {
                        names.push((name, u.id.into()));
                    }
                    out.placements.push(Placement {
                        id: u.id.into(),
                        group: group_of(s, u, channel),
                        address: matches!(s.need, Need::I2c { .. } | Need::Rs485)
                            .then_some(address)
                            .filter(|a| *a != 0),
                        channel: (matches!(s.need, Need::Switch) && u.role != Some("pump_switch"))
                            .then_some(channel),
                    });
                    placed = true;
                    break;
                }
                Err(c) => last = Some(c),
            }
        }
        if placed {
            continue;
        }
        match last {
            Some(Conflict::Missing { group, .. }) => out.found.push(Found::Missing {
                id: u.id.into(),
                group,
            }),
            Some(Conflict::Shared { first, .. }) => out.found.push(Found::Shared {
                id: u.id.into(),
                with: who(&names, &first),
            }),
            Some(Conflict::Address { first, address, .. }) => out.found.push(Found::Address {
                id: u.id.into(),
                with: who(&names, &first),
                address,
            }),
            None => {}
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]
    use super::*;
    use crate::boards;

    fn u<'a>(id: &'a str, model: &'a str) -> Use<'a> {
        Use {
            id,
            model,
            ..Use::default()
        }
    }

    /// MOD-07: what each model may have set remotely, written out here
    /// independently of the table, so a changed or new row is a reviewed
    /// decision. A pump is fitted over USB and only removed remotely.
    #[test]
    fn every_model_has_a_reviewed_remote_class() {
        use super::Remote::{Gauge, Hardware, Local, Peripherals, RemovalOnly};
        let expected = [
            ("sen0601", Hardware),
            ("sen0641", Peripherals),
            ("sht45", Peripherals),
            ("veml7700", Peripherals),
            ("ina260", Hardware),
            ("husb238", Hardware),
            ("sen0575", Hardware),
            ("nau7802", Hardware),
            ("kit0176", Hardware),
            ("max17043", Gauge),
            ("bq27441-g1a", Gauge),
            ("bq27441-g1b", Gauge),
            ("dfr0528", Gauge),
            ("sh1106", Peripherals),
            ("dfr0523", RemovalOnly),
            ("dfr0457", Hardware),
            ("sen0454", Hardware),
            ("ls03", Hardware),
            ("sen0368", Hardware),
            ("arducam-mega", Local),
            ("arducam-mini-2mp-plus", Local),
            ("xiao-esp32s3-sense-camera", Local),
            ("cop20fs", Local),
            ("dfr0845", Local),
            ("fake", Local),
        ];
        assert_eq!(MODELS.len(), expected.len());
        for (key, class) in expected {
            assert_eq!(spec(key).map(|s| s.remote), Some(class), "{key}");
        }
        // Keys are unique.
        for m in MODELS {
            assert_eq!(
                MODELS.iter().filter(|o| o.key == m.key).count(),
                1,
                "{}",
                m.key
            );
        }
    }

    /// The gauge class and the gauge table name the same models.
    #[test]
    fn gauge_models_and_the_gauge_table_agree() {
        let mut classed: Vec<&str> = MODELS
            .iter()
            .filter(|m| m.remote == super::Remote::Gauge)
            .map(|m| m.key)
            .collect();
        let mut table: Vec<&str> = crate::gauges::GAUGES.iter().map(|g| g.key).collect();
        classed.sort_unstable();
        table.sort_unstable();
        assert_eq!(classed, table);
    }

    #[test]
    fn the_bench_setup_fits_the_devkitm1() {
        let plan = [
            u("soil-1", "sen0601"),
            u("pump-0", "dfr0523"),
            u("leak-1", "sen0454"),
            u("tank-1", "ls03"),
            u("air-1", "sht45"),
            u("oled", "sh1106"),
        ];
        let c = check(&boards::devkitm1::RESOURCES, &plan, false);
        assert!(c.found.is_empty(), "{:?}", c.found);
        let air = c.placements.iter().find(|p| p.id == "air-1").unwrap();
        assert_eq!((air.group, air.address), (Some("i2c"), Some(0x44)));
    }

    #[test]
    fn a_camera_after_two_lights_is_refused_and_names_the_light() {
        let plan = [
            Use {
                channel: Some(1),
                ..u("lamp-1", "dfr0457")
            },
            Use {
                channel: Some(2),
                ..u("lamp-2", "dfr0457")
            },
            u("cam", "arducam-mega"),
        ];
        let c = check(&boards::devkitm1::RESOURCES, &plan, false);
        assert_eq!(c.found.len(), 1);
        assert!(
            matches!(&c.found[0], Found::Shared { id, with } if id == "cam" && with.starts_with("lamp-"))
        );
    }

    #[test]
    fn the_pump_switch_takes_light_two() {
        let plan = [
            Use {
                role: Some("pump_switch"),
                ..u("switch", "dfr0457")
            },
            Use {
                channel: Some(2),
                ..u("lamp-2", "dfr0457")
            },
        ];
        let c = check(&boards::devkitm1::RESOURCES, &plan, false);
        assert!(
            matches!(&c.found[0], Found::Shared { id, with } if id == "lamp-2" && with == "switch")
        );
        // Suggested: the lamp moves to channel 1.
        let plan = [
            Use {
                role: Some("pump_switch"),
                ..u("switch", "dfr0457")
            },
            u("lamp", "dfr0457"),
        ];
        let c = check(&boards::devkitm1::RESOURCES, &plan, true);
        assert!(c.found.is_empty());
        assert_eq!(
            c.placements
                .iter()
                .find(|p| p.id == "lamp")
                .unwrap()
                .channel,
            Some(1)
        );
    }

    #[test]
    fn i2c_addresses_conflict_and_are_suggested() {
        let plan = [u("a", "ina260"), u("b", "ina260")];
        let c = check(&boards::devkitm1::RESOURCES, &plan, false);
        assert!(
            matches!(&c.found[0], Found::Address { id, with, address: 0x40 } if id == "b" && with == "a")
        );
        let c = check(&boards::devkitm1::RESOURCES, &plan, true);
        assert!(c.found.is_empty());
        assert_eq!(c.placements[1].address, Some(0x41));
        let c = check(
            &boards::devkitm1::RESOURCES,
            &[Use {
                address: Some(0x50),
                ..u("a", "ina260")
            }],
            false,
        );
        assert!(matches!(
            c.found[0],
            Found::AddressRange { address: 0x50, .. }
        ));
    }

    #[test]
    fn scales_share_the_bus_by_address() {
        // Four kits and a NAU7802 fit; a fifth kit has no address left.
        let mut plan: Vec<Use<'_>> = ["k1", "k2", "k3", "k4"]
            .iter()
            .map(|id| u(id, "kit0176"))
            .collect();
        plan.push(u("n", "nau7802"));
        let c = check(&boards::devkitm1::RESOURCES, &plan, true);
        assert!(c.found.is_empty(), "{:?}", c.found);
        let mut addresses: Vec<u8> = c.placements.iter().filter_map(|p| p.address).collect();
        addresses.sort_unstable();
        assert_eq!(addresses, [0x2A, 0x64, 0x65, 0x66, 0x67]);
        plan.push(u("k5", "kit0176"));
        assert!(
            !check(&boards::devkitm1::RESOURCES, &plan, true)
                .found
                .is_empty()
        );
        // Two kits asked for the same address conflict; a second NAU7802 too.
        let same = [
            Use {
                address: Some(0x65),
                ..u("a", "kit0176")
            },
            Use {
                address: Some(0x65),
                ..u("b", "kit0176")
            },
        ];
        assert!(
            !check(&boards::devkitm1::RESOURCES, &same, false)
                .found
                .is_empty()
        );
        let two = [u("a", "nau7802"), u("b", "nau7802")];
        assert!(
            !check(&boards::devkitm1::RESOURCES, &two, true)
                .found
                .is_empty()
        );
        let off = [Use {
            address: Some(0x68),
            ..u("a", "kit0176")
        }];
        assert!(
            !check(&boards::devkitm1::RESOURCES, &off, false)
                .found
                .is_empty()
        );
    }

    #[test]
    fn missing_groups_limits_and_unknown_models_are_reported() {
        // The DevKitM-1 has no free pin for a full-tank contact.
        let c = check(
            &boards::devkitm1::RESOURCES,
            &[
                Use {
                    role: Some("tank_high"),
                    ..u("high", "sen0368")
                },
                u("p1", "dfr0523"),
                u("p2", "dfr0523"),
                u("x", "no-such-part"),
            ],
            false,
        );
        assert!(c.found.contains(&Found::Missing {
            id: "high".into(),
            group: "contact.tank_high"
        }));
        assert!(c.found.contains(&Found::Limit {
            id: "p2".into(),
            model: "dfr0523",
            max: 1
        }));
        assert!(c.found.contains(&Found::UnknownModel { id: "x".into() }));
        // The FireBeetle 2 ESP32-C6 has one.
        let c = check(
            &boards::firebeetle2_esp32c6::RESOURCES,
            &[Use {
                role: Some("tank_high"),
                ..u("high", "sen0368")
            }],
            false,
        );
        assert!(c.found.is_empty());
    }
}
