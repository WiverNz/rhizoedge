# Releases and running versions

How a release number is made, and how to see which version each part runs.
Firmware packages for updates over Wi-Fi have their own numbers:
[firmware updates](firmware-updates.md).

## Making a release

The root Cargo workspace owns the release number. The release scripts keep the
host, Node application, ESP32 and RP2350 firmware, RP2350 bootloader, dashboard
and Tauri shell in sync, including local packages in each lockfile. Vendored
third-party crates keep their own versions. MQTT protocol, database schema and
Node configuration versions have separate lifecycles.

Use Git and Python 3.11+ from a checkout with the relevant tags. Preview a
patch, minor, major or explicit higher X.Y.Z release with either command.

```bash
./scripts/release/release.sh minor --dry-run
```

```powershell
.\scripts\release\release.ps1 minor -DryRun
```

Omit the bump for a patch. Use `--check` or `-Check` alone to check consistency
as CI does. Remove the dry-run switch to prepare a release from a clean branch.
After confirmation the script updates metadata, creates a local release commit
and adds an annotated `vX.Y.Z` tag. Use `--yes` or `-Yes` to skip confirmation.
Every run, dry runs included, refuses a tag that already exists on origin and a
branch that is behind origin; unreachable origin only stops `--push`. `--push`
or `-Push` pushes the current branch and tag atomically. It does not create a
GitHub Release or wait for GitHub Actions. Check the branch and tag runs
separately, even when they point to the same commit. A failed workflow leaves
the pushed tag in place. If a step fails, inspect Git status and history
before retrying. Build and deploy from the tag
separately ([local bench](local-bench.md#update)). Existing processes and
flashed Nodes keep their previous versions until updated.

**When to change the release scripts.** `scripts/release/release.py` finds every local
package through the Cargo files of the workspaces in `WORKSPACES`. A new crate
in an existing workspace (such as `crates/board-resources`, 2026-12-26) needs
no change if it writes `version.workspace = true`; its entries in every lockfile
that uses it are bumped with the others. Change `WORKSPACES` when a new Cargo
workspace appears, and teach the script any other file that must carry the
release number. `scripts/tests/test_release.py` fails in both cases.

### Firmware with the release

```powershell
.\scripts\release\release.ps1 minor -Push -Firmware
```

`--firmware` (`-Firmware`) adds one step after the tag (and after `--push`): it
builds the image of every board whose Nodes take updates over Wi-Fi
(`FIRMWARE_BOARDS` in `scripts/release/release.py`: `devkitm1` for the ESP32-C3-DevKitM-1
and `pico2w` for the Pico 2 W) on the tag commit, signs each and imports it into
the bench Hub (`RHIZO_HUB_URL`, default `http://127.0.0.1:8089`). The tree is
clean there, so the images and the Firmware page show the clean version, for
example `rhizo-node-0.1.12`, as ordinary releases that operational and
experimental Nodes may install. Without this step a release adds nothing to the
firmware registry. Before 2026-12-28 the step built only `devkitm1`; a board is
added to the list once its updates are verified.

Before anything is written, the script checks that the signing keys are in
`local/secrets/firmware/` and that the Hub answers; a dry run reports what would
fail. If a board's build or import fails, the next board is still built, the release
stays as it is and the script prints, for each failed board only, the command
that repeats its firmware step, to be run from the tag with a clean tree.
Building needs the ESP toolchain and the RP2350 target of the
[firmware README](../../firmware/README.md); it is checked on Windows.

## Build versions

Every binary reports a build version, computed once by `crates/build-info`:
`X.Y.Z` only for a clean build of the annotated tag `vX.Y.Z`, otherwise
`X.Y.Z-dev.<commit>` with `.dirty` when code (`crates`, `firmware`, `ui`,
`migrations`, `tools`, the root manifests) differs from that commit, a new
untracked file included. Docs-only changes do not count. That holds for release
builds, which are what gets deployed or flashed (checked on 2026-12-23 for a
tag, another tag, a commit, an edit and its undoing, and an untracked file
added and removed). A debug build (`cargo build`, `cargo test`, `cargo run`)
follows only the commit and always says `.dirty`, so an edit does not rebuild
every binary. Docker builds have no `.git`, so pass the version in;
without it they report `X.Y.Z-dev.unknown`, never a release:

```bash
RHIZO_BUILD_VERSION=$(./scripts/release/version.sh) docker compose -f deploy/docker-compose.yml build hub
RHIZO_BUILD_VERSION=$(./scripts/release/version.sh) docker compose -f deploy/docker-compose.telemetry.yml build
```

```powershell
$env:RHIZO_BUILD_VERSION = .\scripts\release\version.ps1
```

A value for another release fails the build. Firmware and local Cargo builds
read Git directly; flashed Nodes report `rhizo-node-<version>`. Firmware
packages built by `scripts/firmware/firmware-release.py` also carry a release number and
`<commit>-dirty.<hash of the changes>` for uncommitted work.

## Which version runs where

- The dashboard shows its own build and the Hub version under **Settings**, and
  each Node's firmware version, release and slot on its Node page.
- Hub and Cloud expose `version` on `/health/live` and `/health/ready`.
  Scrape `/metrics` for `rhizo_build_info{component="rhizo-hub",version="<build version>"} 1`
  or the corresponding `cloud-api` series.
- Check startup logs for the Hub, Cloud, simulator and firmware. Host binaries
  also accept `--version`. The simulator exposes `firmware_version` on
  `GET /sim/state` and in MQTT status.
- `python scripts/bench/bench-deploy.py check` says whether the images on the bench
  were built from the current working tree.
