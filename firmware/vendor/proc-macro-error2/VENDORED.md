# proc-macro-error2 2.0.1, vendored with one change

The RP2350 image reaches this crate through `embassy-rp` 0.10, `pio` 0.3 and
`pio-proc` 0.3. Version 2.0.1 re-exports the private `extern crate proc_macro`,
which Rust warns will become a hard error (E0365, rust-lang/rust#127909), and
every release build printed that warning. No fixed release exists: the upstream
repository (<https://github.com/GnomedDev/proc-macro-error-2>) is archived, and
the fix is the unmerged pull request #14 (commit 53ff94b).

The only change against the crates.io 2.0.1 source is in `src/lib.rs`: the
`extern crate proc_macro;` is `#[doc(hidden)] pub extern crate proc_macro;`,
the change of that pull request. The crate's own tests are not copied, and the
`[[test]]` and dev-dependency sections of its `Cargo.toml` are removed.
`firmware/rp2350-node/Cargo.toml` uses it through `[patch.crates-io]`.

Drop this directory and the patch entry when `embassy-rp` moves to `pio` 0.4,
whose `pio-proc` 0.4 no longer depends on this crate. Licence: MIT or
Apache-2.0, as upstream (`LICENSE-MIT`, `LICENSE-APACHE`).
