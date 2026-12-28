//! Prints the version a build of this checkout reports, for Docker builds,
//! which have no `.git`: `RHIZO_BUILD_VERSION=$(./scripts/release/version.sh)`.

fn main() -> std::process::ExitCode {
    let here = std::env::current_dir().unwrap_or_default();
    match rhizo_build_info::of_checkout(env!("CARGO_PKG_VERSION"), &here) {
        Some(version) => {
            println!("{version}");
            std::process::ExitCode::SUCCESS
        }
        None => {
            eprintln!("not a Git checkout: cannot tell which commit this is");
            std::process::ExitCode::FAILURE
        }
    }
}
