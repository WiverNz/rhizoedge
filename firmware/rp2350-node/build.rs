//! Links `memory.x` and turns the CYW43439 NVRAM text into the blob the radio
//! loads: NUL-terminated `key=value` entries and a final NUL.

use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap_or_default());
    let memory = fs::read("memory.x").unwrap_or_else(|e| panic!("memory.x: {e}"));
    fs::write(out.join("memory.x"), memory).unwrap_or_else(|e| panic!("memory.x: {e}"));
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=memory.x");

    let text = fs::read_to_string("cyw43/nvram_pico_w.txt")
        .unwrap_or_else(|e| panic!("cyw43/nvram_pico_w.txt: {e}"));
    let mut blob: Vec<u8> = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with('#'))
        .flat_map(|l| l.bytes().chain(core::iter::once(0)))
        .collect();
    blob.extend_from_slice(&[0]);
    let padded = blob.len().div_ceil(4) * 4;
    blob.resize(padded, 0);
    fs::write(out.join("nvram.bin"), blob).unwrap_or_else(|e| panic!("nvram.bin: {e}"));
    println!("cargo:rerun-if-changed=cyw43/nvram_pico_w.txt");
}
