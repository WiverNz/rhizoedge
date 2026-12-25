//! Re-exports the ESP-IDF build environment to cargo.
//!
//! `embuild` writes the include paths, link flags, and `cfg`s that
//! `esp-idf-sys` produced while building ESP-IDF itself. Without this the crate
//! compiles against no framework at all and fails at link time with missing
//! symbols rather than with anything that names the cause.
//!
//! It also checks that `MCU` matches the Rust target and exposes the chip as
//! `cfg(rhizo_mcu = "...")`, so a board profile can refuse the wrong chip.

/// Supported chips: `MCU` value and the Rust target it requires.
const CHIPS: &[(&str, &str)] = &[
    ("esp32c3", "riscv32imc-esp-espidf"),
    ("esp32c6", "riscv32imac-esp-espidf"),
    // Prepared (ADR-031): every ESP32-S3 profile is reserved until an Xtensa
    // Rust release meets MSRV 1.101.0.
    ("esp32s3", "xtensa-esp32s3-espidf"),
];

fn main() {
    println!("cargo::rerun-if-env-changed=MCU");
    println!(
        "cargo::rustc-check-cfg=cfg(rhizo_mcu, values(\"esp32c3\", \"esp32c6\", \"esp32s3\"))"
    );
    let mcu = std::env::var("MCU").unwrap_or_default();
    let target = std::env::var("TARGET").unwrap_or_default();
    match CHIPS.iter().find(|(chip, _)| *chip == mcu) {
        Some((_, required)) if *required == target => {
            println!("cargo::rustc-cfg=rhizo_mcu=\"{mcu}\"");
        }
        Some((_, required)) => {
            panic!("MCU={mcu} needs --target {required}, but the target is {target}");
        }
        None => panic!("MCU={mcu:?} is not a supported chip; use esp32c3, esp32c6 or esp32s3"),
    }

    embuild::espidf::sysenv::output();
    let Some(cfg) = embuild::espidf::sysenv::cfg_args() else {
        panic!("ESP-IDF configuration is required");
    };
    assert!(
        cfg.get("esp_idf_esp_task_wdt_panic").is_some(),
        "watchdog must reset on timeout; check sdkconfig.defaults"
    );
    assert!(
        cfg.get("esp_idf_esp_task_wdt_init").is_some(),
        "task watchdog must be initialized"
    );
    assert!(
        cfg.get("esp_idf_bootloader_app_rollback_enable").is_some(),
        "the bootloader must be able to roll back; check sdkconfig.defaults"
    );
}
