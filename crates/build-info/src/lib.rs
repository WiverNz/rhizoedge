//! The build version a binary reports, for build scripts.
//!
//! A clean checkout at the annotated release tag `vX.Y.Z` builds `X.Y.Z`. Any
//! other build is `X.Y.Z-dev.<commit>` with `.dirty` when tracked code differs
//! from that commit, so two builds between releases can be told apart. A debug
//! build only follows the commit and always says `.dirty`, so an edit does not
//! rebuild every binary (see [`emit`]). A Docker
//! build has no `.git`: `scripts/release/version.sh` passes the value as
//! `RHIZO_BUILD_VERSION`, and without it the build says `X.Y.Z-dev.unknown`
//! rather than claim a release.
//!
//! Call [`emit`] from `build.rs`; the crate then reads
//! `env!("RHIZO_BUILD_VERSION")`.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The paths that make up a binary. A change elsewhere, such as in `docs/`,
/// does not mark a build dirty or rebuild anything.
pub const CODE_PATHS: [&str; 7] = [
    "Cargo.toml",
    "Cargo.lock",
    "crates",
    "firmware",
    "ui",
    "migrations",
    "tools",
];

/// Emits `RHIZO_BUILD_VERSION` for the crate being built and the triggers
/// that keep it current.
///
/// # Panics
///
/// If `RHIZO_BUILD_VERSION` is set to a version of another release: an image
/// labelled with a version it was not built from is worse than no label.
pub fn emit() {
    println!("cargo:rerun-if-env-changed=RHIZO_BUILD_VERSION");
    let base = std::env::var("CARGO_PKG_VERSION").unwrap_or_default();
    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap_or_default());
    let version = match std::env::var("RHIZO_BUILD_VERSION") {
        Ok(given) if !given.is_empty() => {
            assert!(
                accepts(&base, &given),
                "RHIZO_BUILD_VERSION={given} does not belong to release {base}"
            );
            given
        }
        // A debug build (`cargo build`, `cargo test`, `cargo run`) follows only the
        // commit. Watching every code file and the Git index rebuilt the Hub, the
        // simulator, the cloud API and the interface after any edit anywhere, even
        // a stylesheet, and after every `git status`. So it does not look at the
        // tree and says `.dirty`: it may differ from the commit. Release builds,
        // which are what gets deployed or flashed, keep the exact label.
        _ if std::env::var("PROFILE").as_deref() == Ok("debug") => {
            from_git(&base, &manifest, Watch::Commit)
                .unwrap_or_else(|| format!("{base}-dev.unknown"))
        }
        _ => {
            from_git(&base, &manifest, Watch::Tree).unwrap_or_else(|| format!("{base}-dev.unknown"))
        }
    };
    println!("cargo:rustc-env=RHIZO_BUILD_VERSION={version}");
}

/// Whether `given` names release `base` or a development build of it.
#[must_use]
pub fn accepts(base: &str, given: &str) -> bool {
    given == base
        || given
            .strip_prefix(base)
            .and_then(|rest| rest.strip_prefix("-dev."))
            .is_some_and(|rest| {
                !rest.is_empty() && rest.chars().all(|c| c.is_ascii_alphanumeric() || c == '.')
            })
}

/// The version the checkout containing `from` builds, as [`emit`] computes it,
/// or `None` outside a Git checkout. `scripts/release/version.sh` prints this.
#[must_use]
pub fn of_checkout(base: &str, from: &Path) -> Option<String> {
    from_git(base, from, Watch::Nothing)
}

/// What a build script tells Cargo to watch.
#[derive(Clone, Copy, PartialEq)]
enum Watch {
    /// Nothing: not a build script.
    Nothing,
    /// The commit and tags only; the tree is not examined and counts as changed.
    Commit,
    /// The commit, tags, the index and every tracked code file.
    Tree,
}

/// The version from the checkout, and for a build script the files whose
/// change alters it.
fn from_git(base: &str, from: &Path, watch: Watch) -> Option<String> {
    let git = |args: &[&str]| -> Option<String> {
        let out = Command::new("git")
            .arg("-C")
            .arg(from)
            .args(args)
            .output()
            .ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).trim().to_owned())
    };
    let root = PathBuf::from(git(&["rev-parse", "--show-toplevel"])?);
    let git_dir = PathBuf::from(git(&["rev-parse", "--absolute-git-dir"])?);
    let commit = git(&["rev-parse", "--verify", "HEAD"])?;
    if watch != Watch::Nothing {
        // Only what exists: Cargo takes a missing file as changed, and a checkout
        // without `packed-refs` then rebuilt every binary on every build.
        for state in ["HEAD", "packed-refs", "refs/tags"] {
            let path = git_dir.join(state);
            if path.exists() {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
        if let Some(branch) = git(&["symbolic-ref", "-q", "HEAD"]) {
            println!("cargo:rerun-if-changed={}", git_dir.join(branch).display());
        }
    }
    if watch == Watch::Commit {
        return Some(release_or_dev(base, &commit, true, false));
    }
    if watch == Watch::Tree {
        println!("cargo:rerun-if-changed={}", git_dir.join("index").display());
        // Folders without build output are watched whole, so a new untracked
        // file there also marks the build dirty (Cargo scans a watched folder).
        // The others (`firmware`, `ui`) hold target folders: each tracked file
        // of theirs is watched instead, and a new file counts once it is added.
        let whole = ["crates", "migrations", "tools"];
        for folder in whole {
            println!("cargo:rerun-if-changed={}", root.join(folder).display());
        }
        let rest = CODE_PATHS.iter().filter(|path| !whole.contains(path));
        let tracked = Command::new("git")
            .current_dir(&root)
            .args(["ls-files", "-z", "--"])
            .args(rest)
            .output()
            .ok()?;
        // And each untracked one: when it is deleted, the missing path makes
        // Cargo ask again, and the build stops saying `.dirty`.
        let untracked = Command::new("git")
            .current_dir(&root)
            .args(["ls-files", "-z", "--others", "--exclude-standard", "--"])
            .args(whole)
            .output()
            .ok()?;
        for file in [tracked.stdout, untracked.stdout]
            .iter()
            .flat_map(|out| out.split(|b| *b == 0))
            .filter(|f| !f.is_empty())
        {
            let file = root.join(String::from_utf8_lossy(file).as_ref());
            println!("cargo:rerun-if-changed={}", file.display());
        }
    }
    let status = Command::new("git")
        .current_dir(&root)
        // Without the option `git status` may rewrite the index, which a release
        // build script watches: every build would then make the next one stale.
        .args([
            "--no-optional-locks",
            "status",
            "--porcelain",
            "--untracked-files=normal",
            "--",
        ])
        .args(CODE_PATHS)
        .output()
        .ok()?;
    let dirty = !status.status.success() || !status.stdout.is_empty();
    let tag = format!("refs/tags/v{base}");
    let tagged = git(&["rev-parse", "-q", "--verify", &format!("{tag}^{{commit}}")]).as_deref()
        == Some(commit.as_str())
        && git(&["cat-file", "-t", &tag]).as_deref() == Some("tag");
    Some(release_or_dev(base, &commit, dirty, tagged))
}

/// `X.Y.Z` for a clean build of its annotated tag, a development version otherwise.
#[must_use]
pub fn release_or_dev(base: &str, commit: &str, dirty: bool, tagged: bool) -> String {
    if tagged && !dirty {
        return base.to_owned();
    }
    let short = commit.get(..12).unwrap_or(commit);
    format!("{base}-dev.{short}{}", if dirty { ".dirty" } else { "" })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_clean_tagged_build_is_a_release() {
        let commit = "3786c2e01565154eeea8f803675fc5a2b245f0da";
        assert_eq!(release_or_dev("0.2.0", commit, false, true), "0.2.0");
        assert_eq!(
            release_or_dev("0.2.0", commit, true, true),
            "0.2.0-dev.3786c2e01565.dirty"
        );
        assert_eq!(
            release_or_dev("0.2.0", commit, false, false),
            "0.2.0-dev.3786c2e01565"
        );
    }

    #[test]
    fn a_given_version_must_belong_to_the_release() {
        assert!(accepts("0.2.0", "0.2.0"));
        assert!(accepts("0.2.0", "0.2.0-dev.3786c2e01565.dirty"));
        for wrong in [
            "0.1.0",
            "0.2.0-dev.",
            "0.2.00",
            "0.2.0-dev.x;rm",
            "0.2.0-beta",
        ] {
            assert!(!accepts("0.2.0", wrong), "{wrong}");
        }
    }
}
