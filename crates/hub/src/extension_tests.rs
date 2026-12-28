//! MOD-06: what adding a power preset or a load cell touches. A new preset is
//! one `PRESETS` row (`crates/domain/src/energy.rs`) plus its label in
//! `ui/rhizo-ui/src/features/energy/messages.json`; a new load cell is one
//! `LOAD_CELLS` row (`crates/hub/src/scale.rs`) plus its catalog entry in
//! `docs/hardware/catalog.json` (its part entry, or a choice of its kit's
//! `load_cell` parameter). These tests scan every Rust source of the
//! repository, test code left out, and fail if an id is spelled anywhere
//! else, so an extension never needs a second list kept in step. Schema,
//! firmware and interface code take any id.
#![allow(clippy::unwrap_used, clippy::expect_used)]
use std::path::{Path, PathBuf};

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Every `.rs` file under the source roots, with its test code cut off.
fn sources() -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut stack: Vec<PathBuf> = ["crates", "ui/rhizo-ui/src", "firmware"]
        .iter()
        .map(|d| root().join(d))
        .collect();
    while let Some(dir) = stack.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for e in entries.flatten() {
            let path = e.path();
            let name = path.file_name().unwrap().to_string_lossy().to_string();
            if path.is_dir() {
                if !matches!(name.as_str(), "target" | "tests" | "benches" | ".git") {
                    stack.push(path);
                }
                continue;
            }
            if !name.ends_with(".rs") || name.ends_with("_tests.rs") || name == "tests.rs" {
                continue;
            }
            let text = std::fs::read_to_string(&path).unwrap_or_default();
            let code = text.split("\n#[cfg(test)]").next().unwrap_or("").to_owned();
            let rel = path
                .strip_prefix(root())
                .unwrap_or(&path)
                .to_string_lossy()
                .replace('\\', "/");
            let rel = rel.trim_start_matches("./").to_owned();
            out.push((rel, code));
        }
    }
    out
}

fn spelled_in(id: &str, files: &[(String, String)]) -> Vec<String> {
    let quoted = format!("\"{id}\"");
    let mut found: Vec<String> = files
        .iter()
        .filter(|(_, code)| code.contains(&quoted))
        .map(|(f, _)| f.clone())
        .collect();
    found.sort();
    found
}

#[test]
fn a_power_preset_is_spelled_only_in_its_row() {
    let files = sources();
    assert!(files.len() > 100, "the scan found the sources");
    // Known other spellings, each for its own reason.
    let besides = |id: &str| -> Vec<&'static str> {
        match id {
            // The grow lights' own `eco` mode, another word, and the energy
            // calculator's starting choice before the Hub's list arrives.
            "eco" => vec![
                "crates/hub/src/api/grow_lights.rs",
                "ui/rhizo-ui/src/features/energy/view.rs",
                "ui/rhizo-ui/src/grow_view.rs",
            ],
            // A grow light's `adaptive` mode, another word.
            "adaptive" => vec!["crates/hub/src/lighting.rs"],
            _ => vec![],
        }
    };
    // `custom` (the owner's own settings) is no preset row to add: the
    // interface shows its settings form for it by name.
    for p in rhizo_domain::energy::PROFILES
        .into_iter()
        .filter(|p| p.preset().is_some())
    {
        let mut expected = vec!["crates/domain/src/energy.rs".to_owned()];
        expected.extend(besides(p.id()).into_iter().map(str::to_owned));
        expected.sort();
        assert_eq!(spelled_in(p.id(), &files), expected, "preset {}", p.id());
    }
}

#[test]
fn a_load_cell_is_spelled_only_in_its_row_and_the_catalog() {
    let files = sources();
    let catalog = std::fs::read_to_string(root().join("docs/hardware/catalog.json")).unwrap();
    for c in crate::scale::LOAD_CELLS {
        assert_eq!(
            spelled_in(c.key, &files),
            vec!["crates/hub/src/scale.rs".to_owned()],
            "load cell {}",
            c.key
        );
        // Its own part entry, or (a cell sold with its kit) a choice of the
        // kit's `load_cell` parameter.
        assert!(
            catalog.contains(&format!("\"{}\"", c.key)),
            "{} is not in the catalog",
            c.key
        );
    }
}

/// The extension itself, without touching the shipped tables: a preset row
/// added to a copy of `PRESETS` reaches the profile list the Hub serves, with
/// its settings, and those settings make a configuration the contract
/// accepts. Nothing else is edited for it (with its label, the scan above
/// shows that the real row would be the only spelling).
#[test]
fn a_new_preset_row_reaches_the_profile_list_and_the_contract() {
    use rhizo_domain::energy::{PRESETS, Preset, Profile, wire};
    let mut settings = Profile::Eco.preset().unwrap();
    settings.measure_interval_seconds = 1_800;
    settings.transmit_interval_seconds = 1_800;
    let mut table: Vec<Preset> = PRESETS.to_vec();
    table.insert(
        2,
        Preset {
            id: "test_half_hourly",
            settings: Some(settings),
        },
    );
    let list = crate::api::energy::presets_json(&table);
    let row = list
        .iter()
        .find(|p| p["profile"] == "test_half_hourly")
        .expect("listed");
    assert_eq!(row["settings"]["measure_interval_seconds"], 1_800);
    // The shipped rows are unchanged by the insertion (identity by id).
    assert_eq!(
        list.iter()
            .filter(|p| p["profile"] != "test_half_hourly")
            .count(),
        PRESETS.len()
    );
    let (interval, power) = wire(&settings);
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
    assert!(config.validate().is_ok());
}

/// The same for an accessory: a load cell row added to a copy of
/// `LOAD_CELLS` is offered for the module it fits, and only for it, and
/// resolves by its key, through the code setup and calibration use.
#[test]
fn a_new_load_cell_row_is_offered_for_its_module() {
    use crate::scale::{LOAD_CELLS, LoadCell, cells_for, load_cell_in};
    let mut table: Vec<LoadCell> = LOAD_CELLS.to_vec();
    table.push(LoadCell {
        key: "test-cell-2kg",
        rated_g: 2_000.0,
        input_ohm: Some(1_000.0),
        min_excitation_mv: None,
        modules: &["nau7802"],
    });
    let offered: Vec<&str> = cells_for(&table, "nau7802").iter().map(|c| c.key).collect();
    assert!(offered.contains(&"test-cell-2kg"), "{offered:?}");
    assert!(
        !cells_for(&table, "kit0176")
            .iter()
            .any(|c| c.key == "test-cell-2kg")
    );
    assert_eq!(
        load_cell_in(&table, "test-cell-2kg").unwrap().rated_g,
        2_000.0
    );
    // The shipped table still offers what it did.
    assert_eq!(
        cells_for(LOAD_CELLS, "nau7802").len() + 1,
        cells_for(&table, "nau7802").len()
    );
}
