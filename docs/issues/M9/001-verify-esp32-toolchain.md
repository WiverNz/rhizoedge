# Issue M9-001 - Verify and correct the ESP32 toolchain documentation

**Milestone:** M9 · **PRD:** [PRD 090](../../prd/090-esp32-rust-firmware.md) · **Depends on:** M8-018

## Context

ADR-007 records toolchain commands verified against upstream documentation in
August 2026, with an explicit note to re-verify at the start of M9. Anything
that fails on first contact is a bug in the ADR, not in the developer.

## Goal

Execute every documented command on a real machine and correct ADR-007.

## Scope

- Run `espup install`, source the export script, add the target
- Build the `esp-idf-template` hello-world for ESP32-C3
- Record the exact Windows procedure including the PowerShell export script path
- Record exact `esp-idf-svc`/`esp-idf-hal`/`esp-idf-sys` versions that build
- **Determine whether stock Rust 1.98.0 builds `riscv32imc-esp-espidf`**, or whether the espup channel / `-Z build-std` is required; pin the answer in `firmware/esp32-node/rust-toolchain.toml`
- Correct ADR-007's toolchain section from what actually happened

## Non-goals

- Writing firmware (M9-003 onward).

## Dependencies

- M8-018

## Implementation notes

The Windows path is the risk: the primary machine is Windows and ESP-IDF is
better exercised on Linux. If it proves painful, the documented fallback is
building in a Linux container and flashing from the host - cover that in M9-002
rather than fighting it here.

Record versions that actually build, not the ones the ADR guessed. Pin them.

## Acceptance criteria

- [x] Every command in ADR-007 has been executed.
- [x] ADR-007 is corrected to match reality, including on Windows.
- [x] A hello-world builds for `riscv32imc-esp-espidf`.
- [x] Exact crate versions are recorded and pinned.
- [x] The firmware Rust version is resolved: either `1.98.0` or a named
      ESP-specific channel, pinned in the firmware workspace and recorded in
      ADR-007's embedded-exception section.
- [ ] The host workspace toolchain is **unchanged** at 1.98.0.
- [x] Build time from cold is measured and noted.
- [x] The re-verify note in ADR-007's Status is updated with the date.

## Verification

```bash
espup install
cargo build --release --target riscv32imc-esp-espidf
```

## Tests required

- Manual execution; the ADR is the artefact.

## Documentation impact

- ADR-007 corrected.

## Files likely affected

```text
docs/adr/007-esp32-rust-framework-and-toolchain.md
```

Frozen classification and exact remaining evidence: [M9 acceptance inventory](../../reports/M9-acceptance-freeze.md).

## Rust 1.101.0 and the ESP nightly (2026-12-26)

Follow-up after the move to Rust 1.101.0 (commit 748d2ef). The criteria above
record M9-001 as delivered; this section tracks when the firmware nightly can
move forward.

**Current pin:** `nightly-2026-10-19` (rustc 1.101.0-nightly, b6eeb93c9) in
`firmware/esp32-node/rust-toolchain.toml`, with ESP-IDF v5.5.1, `embuild`
0.33.7 and `esp-idf-sys` 0.37.2. Cargo accepts it for the shared crates'
`rust-version = "1.101.0"`; no `--ignore-rust-version` is used.

Checks done on 2026-12-25:

- `cargo build --locked --release` and `cargo clippy ... -- -D warnings` pass for
  `board-devkitm1` (ESP32-C3) and `board-firebeetle2-esp32c6` (ESP32-C6).
- `scripts/firmware/firmware-size.py`: C3 image 13.5 % of its slot free, C6 image 10.1 %.
- Real ESP32-C3 board #1 (bench Node), flashed with `scripts/firmware/esp-flash.py flash`
  after a full backup: stored settings unchanged; the Node came back online as
  `rhizo-node-0.1.10-dev.748d2ef3145c`, config v3 applied, soil-1 (SEN0601,
  RS485) healthy with 0 errors, no restart over 260 s beyond those caused by USB
  operations. No pump was connected; pump output was not checked.
- The C6 images were only built; no C6 board is on hand.

**Blocker:** later nightlies cannot build `std` for ESP-IDF. Status on 2026-12-26:

- rust-lang/rust#164555 (`st_*time` missing for `*-espidf`): open.
- rust-lang/rust#168029 (libc 0.2.192 in `std`): open, not merged.
- `esp-idf-sys`: the missing-`flock` fix landed in esp-rs/esp-idf 896f0d2
  (2026-12-21, esp-idf#673 closed), but no release has it; the newest
  `esp-idf-sys` is 0.39.0 (2026-11-23).

Conditions for moving the nightly:

- [ ] rust-lang/rust#168029 is merged and rust-lang/rust#164555 is closed.
- [ ] An `esp-idf-sys` release with the esp-idf#673 fix is published; the
      `esp-idf-*` pins move together only if the new nightly needs it.
- [ ] A dated nightly that contains both is pinned; the ESP32-C3 and ESP32-C6
      images build and pass Clippy with `-D warnings`, without
      `--ignore-rust-version`.
- [ ] Image sizes are rechecked, and the C3 board is flashed and checked as above.
- [ ] ADR-007, `firmware/README.md` and the toolchain file comment name the new pin.
