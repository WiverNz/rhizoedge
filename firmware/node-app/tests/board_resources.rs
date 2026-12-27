//! Every real board's resource table, checked on the host (ADR-031 §2,
//! PRD 200 F-200-05): the pump shares nothing, and the five example
//! configurations come out as the hardware analysis says.
#![allow(clippy::unwrap_used, missing_docs)]

use rhizo_node_app::resources::{BoardResources, CameraKind, Conflict, Unit, Wanted, allocate};

use rhizo_node_app::resources::boards::devkitm1;
use rhizo_node_app::resources::boards::firebeetle2_esp32s3;
use rhizo_node_app::resources::boards::xiao_esp32s3_sense;

/// Every board of the shared table, in its order, with the camera each one
/// is expected to take, written out here (MOD-07): a board added to
/// `boards::ALL` without an expectation fails, and no board is checked twice.
fn boards() -> Vec<(&'static BoardResources, Option<CameraKind>)> {
    let cameras = [
        ("devkitm1", Some(CameraKind::ArducamMega)),
        ("firebeetle2-esp32c6", Some(CameraKind::ArducamMega)),
        ("xiao-esp32c6", Some(CameraKind::ArducamMega)),
        ("olimex-esp32c6-devkit-lipo", Some(CameraKind::ArducamMega)),
        ("xiao-esp32s3", None),
        ("xiao-esp32s3-sense", Some(CameraKind::Dvp)),
        ("firebeetle2-esp32s3", Some(CameraKind::Dvp)),
        ("pico2w", Some(CameraKind::ArducamMega)),
    ];
    assert_eq!(
        rhizo_node_app::resources::boards::ALL.len(),
        cameras.len(),
        "every board needs its expected camera here"
    );
    rhizo_node_app::resources::boards::ALL
        .iter()
        .map(|b| {
            let (_, cam) = cameras
                .iter()
                .find(|(id, _)| *id == b.id)
                .unwrap_or_else(|| panic!("{}: no expected camera", b.id));
            (b.resources, *cam)
        })
        .collect()
}

#[test]
fn the_pump_pin_belongs_to_the_pump_alone() {
    for (b, _) in boards() {
        let pump = b.always.iter().find(|g| g.name == "pump").unwrap();
        let Unit::Pin(pin) = pump.units[0] else {
            panic!("{}: pump first", b.board)
        };
        for g in b
            .always
            .iter()
            .chain(b.optional)
            .filter(|g| g.name != "pump")
        {
            assert!(
                !g.units.contains(&Unit::Pin(pin)),
                "{}: {} uses the pump pin",
                b.board,
                g.name
            );
        }
    }
}

fn minimal() -> Wanted {
    Wanted {
        rs485: true,
        ..Wanted::default()
    }
}
fn watering() -> Wanted {
    Wanted {
        tank: true,
        leak: true,
        ..minimal()
    }
}
fn indoor(camera: Option<CameraKind>) -> Wanted {
    Wanted {
        lights: vec![1, 2],
        i2c: vec![("veml7700".into(), 0x10)],
        camera: camera.or(Some(CameraKind::ArducamMega)),
        ..watering()
    }
}
fn outdoor() -> Wanted {
    Wanted {
        i2c: vec![
            ("sen0575".into(), 0x1D),
            ("sht45".into(), 0x44),
            ("veml7700".into(), 0x10),
        ],
        ..watering()
    }
}
fn full(camera: Option<CameraKind>) -> Wanted {
    Wanted {
        tank_high: true,
        i2c: vec![
            ("sen0575".into(), 0x1D),
            ("sht45".into(), 0x44),
            ("veml7700".into(), 0x10),
            ("ina260".into(), 0x40),
            ("oled".into(), 0x3C),
        ],
        ..indoor(camera)
    }
}

fn verdict(b: &BoardResources, w: &Wanted) -> String {
    match allocate(b, w) {
        Ok(_) => "ok".into(),
        Err(Conflict::Missing { group, .. }) => format!("no {group}"),
        Err(c) => format!("refused {}", c.refused()),
    }
}

/// The examples in docs/hardware/esp32-s3-universal-node.md §7, per board.
#[test]
fn the_five_examples_on_every_board() {
    let expected: [(&str, [&str; 5]); 8] = [
        (
            "devkitm1",
            [
                "ok",
                "ok",
                "refused arducam-mega",
                "ok",
                "no contact.tank_high",
            ],
        ),
        (
            "firebeetle2-esp32c6",
            [
                "ok",
                "ok",
                "refused arducam-mega",
                "ok",
                "refused arducam-mega",
            ],
        ),
        (
            "xiao-esp32c6",
            ["ok", "ok", "no camera.spi", "ok", "no camera.spi"],
        ),
        (
            "olimex-esp32c6-devkit-lipo",
            ["ok", "ok", "no camera.spi", "ok", "no camera.spi"],
        ),
        (
            "xiao-esp32s3",
            ["ok", "ok", "no camera.spi", "ok", "no camera.spi"],
        ),
        ("xiao-esp32s3-sense", ["ok", "ok", "ok", "ok", "ok"]),
        (
            "firebeetle2-esp32s3",
            ["ok", "ok", "ok", "ok", "refused oled"],
        ),
        ("board-pico2w", ["ok", "ok", "ok", "ok", "ok"]),
    ];
    for ((b, cam), (name, want)) in boards().into_iter().zip(expected) {
        assert_eq!(b.board, name);
        let got = [
            verdict(b, &minimal()),
            verdict(b, &watering()),
            verdict(b, &indoor(cam)),
            verdict(b, &outdoor()),
            verdict(b, &full(cam)),
        ];
        assert_eq!(got, want.map(String::from), "{name}");
    }
}

/// Safety contacts are never dropped to make room: the camera or the card is
/// refused instead.
#[test]
fn a_card_or_camera_never_pushes_out_a_safety_contact() {
    let sense = &xiao_esp32s3_sense::RESOURCES;
    let mut w = full(Some(CameraKind::Dvp));
    w.i2c.retain(|(n, _)| *n != "oled");
    assert!(allocate(sense, &w).is_ok());
    // The XIAO's camera runs on its own SCCB bus, so its OLED is fine; on the
    // FireBeetle the camera shares the sensors' bus and the OLED's 0x3C.
    assert!(allocate(sense, &full(Some(CameraKind::Dvp))).is_ok());
    let leak_only = Wanted {
        leak: true,
        ..Wanted::default()
    };
    // An SD group exists on these boards; claiming it with the contacts fails.
    for b in [sense, &firebeetle2_esp32s3::RESOURCES] {
        let sd = b.optional.iter().find(|g| g.name == "sd").unwrap();
        let leak = b
            .optional
            .iter()
            .find(|g| g.name == "contact.leak")
            .unwrap();
        let tank_high = b
            .optional
            .iter()
            .find(|g| g.name == "contact.tank_high")
            .unwrap();
        let overlaps =
            |g: &rhizo_node_app::resources::Group| g.units.iter().any(|u| sd.units.contains(u));
        assert!(
            overlaps(leak) || overlaps(tank_high),
            "{}: the card's pins",
            b.board
        );
        assert!(allocate(b, &leak_only).is_ok());
    }
}

/// M11-019: the DFR0457 in the pump supply takes the light 2 pin on the
/// DevKitM-1, before any light or camera, and exists on no other board yet.
#[test]
fn the_pump_supply_switch_takes_light_two_and_only_on_the_devkitm1() {
    let switched = Wanted {
        pump_switch: true,
        ..watering()
    };
    let allocation = allocate(&devkitm1::RESOURCES, &switched).unwrap();
    assert!(allocation.has("pump.switch"));

    // Light 1 still fits; light 2 and the SPI camera share its pin.
    let light_one = Wanted {
        lights: vec![1],
        ..switched.clone()
    };
    assert!(allocate(&devkitm1::RESOURCES, &light_one).is_ok());
    for refused in [
        Wanted {
            lights: vec![1, 2],
            ..switched.clone()
        },
        Wanted {
            camera: Some(CameraKind::ArducamMega),
            ..switched.clone()
        },
    ] {
        match allocate(&devkitm1::RESOURCES, &refused) {
            Err(Conflict::Shared { first, .. }) => assert_eq!(first, "pump supply switch"),
            other => panic!("expected the switch to keep its pin, got {other:?}"),
        }
    }

    // The switch's pin is not the pump pin.
    let pins = |name: &str| {
        devkitm1::RESOURCES
            .always
            .iter()
            .chain(devkitm1::RESOURCES.optional.iter())
            .find(|g| g.name == name)
            .map(|g| g.units.to_vec())
            .unwrap()
    };
    assert!(
        pins("pump.switch")
            .iter()
            .all(|u| !pins("pump").contains(u))
    );

    for (b, _) in boards().into_iter().skip(1) {
        assert!(
            matches!(
                allocate(b, &switched),
                Err(Conflict::Missing {
                    group: "pump.switch",
                    ..
                })
            ),
            "{} offers no pump.switch yet",
            b.board
        );
    }
}

/// The shared model table that the Hub and the simulator check plans with
/// uses the addresses of the drivers.
#[test]
fn the_shared_model_table_has_the_driver_addresses() {
    use rhizo_node_app::resources::models::{Need, spec};
    let at = |m: &str| match spec(m).unwrap().need {
        Need::I2c { default, .. } => default,
        other => panic!("{m}: {other:?}"),
    };
    assert_eq!(at("sht45"), rhizo_node_app::env::sht45::ADDRESS);
    assert_eq!(at("veml7700"), rhizo_node_app::env::veml7700::ADDRESS);
    assert_eq!(at("husb238"), rhizo_node_app::env::husb238::ADDRESS);
    assert_eq!(at("sen0575"), rhizo_node_app::rain::sen0575::ADDRESS);
}

/// The gauge table the Hub and the simulator read has the drivers'
/// addresses, and the simulator declares what the firmware publishes.
#[test]
fn gauges_have_driver_addresses_and_the_simulator_declares_the_same_kinds() {
    use rhizo_node_app::gauge::{GAUGES, bq27441, dfr0528, kinds, max17043};
    for g in GAUGES {
        let address = match g.driver {
            "max17043" => max17043::ADDRESS,
            "bq27441" => bq27441::ADDRESS,
            "dfr0528" => dfr0528::ADDRESS,
            other => panic!("no driver for {other}"),
        };
        assert_eq!(g.address, address, "{}", g.key);
        assert!(
            rhizo_mqtt_contract::payload::GaugeDriver::parse(g.driver).is_some(),
            "{} has a wire name",
            g.key
        );
        assert_eq!(
            kinds(g.key),
            node_simulator::capabilities::gauge_kinds(g.key),
            "{}",
            g.key
        );
    }
}
