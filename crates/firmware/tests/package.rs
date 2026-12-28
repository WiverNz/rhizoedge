//! A package built by `scripts/firmware/firmware-release.py`, checked with the keys
//! compiled into every image: `RHIZO_FIRMWARE_PACKAGE=local/firmware/<file>`.
//! Without the variable there is nothing to check and the test passes.
#![allow(clippy::unwrap_used, clippy::expect_used)]

#[test]
fn a_local_package_verifies_with_the_built_in_keys() {
    let Ok(path) = std::env::var("RHIZO_FIRMWARE_PACKAGE") else {
        return;
    };
    let bytes = std::fs::read(&path).expect("package readable");
    let package = rhizo_firmware::Package::parse(&bytes).expect("a package");
    let trust = rhizo_firmware::TrustStore::built_in();
    let started = std::time::Instant::now();
    let manifest = rhizo_firmware::verify(package.signed, &trust).expect("signatures verify");
    println!(
        "verified in {:?}: {} release {}",
        started.elapsed(),
        manifest.version,
        manifest.release
    );
    rhizo_firmware::check_image(&manifest, package.image).expect("image matches");
    let mut tampered = package.image.to_vec();
    tampered[1000] ^= 1;
    assert!(rhizo_firmware::check_image(&manifest, &tampered).is_err());
}
