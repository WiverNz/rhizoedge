#!/usr/bin/env python3
"""Shared release workflow for Windows and Ubuntu."""
import argparse
import os
from pathlib import Path
import re
import subprocess
import sys
import urllib.request

if sys.version_info < (3, 11):
    sys.exit("Release requires Python 3.11 or newer")
import tomllib

ROOT = Path(__file__).resolve().parents[2]
# Every Cargo workspace of the repository. Update this list when a new
# workspace is created (its own `[workspace]` table, as firmware/ and ui/ have),
# and teach this script any file outside Cargo.toml/Cargo.lock that must carry
# the release number. A new member of an existing workspace needs nothing here
# if it writes `version.workspace = true`. scripts/tests/test_release.py checks both.
WORKSPACES = [Path(p) for p in (
    ".", "firmware/node-app", "firmware/esp32-node", "firmware/rp2350-node", "firmware/rp2350-boot",
    "ui/rhizo-ui", "ui/rhizo-ui/src-tauri"
)]


def numbers(version):
    if not re.fullmatch(r"(?:0|[1-9][0-9]*)(?:\.(?:0|[1-9][0-9]*)){2}", version):
        raise ValueError(f"Expected X.Y.Z, got {version!r}")
    return tuple(map(int, version.split(".")))


def next_version(current, bump):
    major, minor, patch = numbers(current)
    version = {
        "patch": f"{major}.{minor}.{patch + 1}",
        "minor": f"{major}.{minor + 1}.0",
        "major": f"{major + 1}.0.0",
    }.get(bump, bump)
    if numbers(version) <= numbers(current):
        raise ValueError("Version must increase")
    return version


def metadata(current, target):
    """Validate first, preserving Cargo formatting and all external dependencies."""
    changes = {}
    required = {}
    before = f'version = "{current}"'
    after = f'version = "{target}"'
    pattern = re.compile(f"^{re.escape(before)}$", re.MULTILINE)
    for folder in WORKSPACES:
        path = folder / "Cargo.toml"
        text = path.read_text(encoding="utf-8")
        data = tomllib.loads(text)
        if folder == Path("."):
            package = data["workspace"]["package"]
            required[folder] = set()
            for member in data["workspace"]["members"]:
                manifest = Path(member) / "Cargo.toml"
                entry = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
                if entry["version"] != {"workspace": True}:
                    raise ValueError(f"{manifest} must inherit the workspace version")
                required[folder].add(entry["name"])
        else:
            package = data["package"]
            required[folder] = {package["name"]}
        if package["version"] != current or text.splitlines().count(before) != 1:
            raise ValueError(f"{path} expected one package version {current}")
        changes[path] = pattern.sub(after, text)

    local = set.union(*required.values())
    # Third-party crates vendored with a fix (firmware/vendor/, see their
    # VENDORED.md) are path packages in a lock too; they keep their own
    # version and are never bumped. Matched by name and exact version.
    vendored = set()
    for manifest in sorted((ROOT / "firmware/vendor").glob("*/Cargo.toml")):
        entry = tomllib.loads(manifest.read_text(encoding="utf-8"))["package"]
        vendored.add((entry["name"], entry["version"]))
    for folder in WORKSPACES:
        path = folder / "Cargo.lock"
        text = path.read_text(encoding="utf-8")
        blocks = text.split("[[package]]")
        packages = tomllib.loads(text)["package"]
        if len(blocks) != len(packages) + 1:
            raise ValueError(f"Unexpected lock format in {path}")
        names = set()
        for index, package in enumerate(packages, 1):
            if "source" in package:
                continue
            name = package["name"]
            if (name, package["version"]) in vendored:
                continue
            if name not in local or package["version"] != current or name in names:
                raise ValueError(f"Unexpected local package in {path}: {name} {package['version']}")
            names.add(name)
            blocks[index], count = pattern.subn(after, blocks[index])
            if count != 1:
                raise ValueError(f"Unexpected version format in {path} for {name}")
        if missing := required[folder] - names:
            raise ValueError(f"Missing packages in {path}: {missing}")
        changes[path] = "[[package]]".join(blocks)
    return changes


def git(*args):
    return subprocess.check_output(["git", *args], text=True, encoding="utf-8").strip()


def check_origin(branch, tag, start, push):
    """A release must not reuse a tag on origin or leave out commits already there."""
    try:
        remote = git("ls-remote", "origin", f"refs/heads/{branch}", f"refs/tags/{tag}")
    except subprocess.CalledProcessError:
        if push:
            raise ValueError("cannot reach origin") from None
        print("Warning: cannot reach origin; its tags and branch were not checked.")
        return
    for line in remote.splitlines():
        sha, ref = line.split()
        if ref == f"refs/tags/{tag}":
            raise ValueError(f"{tag} already exists on origin")
        try:
            git("merge-base", "--is-ancestor", sha, start)
        except subprocess.CalledProcessError:
            raise ValueError(f"origin/{branch} has commits that are missing here. Pull first") from None


FIRMWARE_KEYS = ("ed25519.pem", "slh-dsa-sha2-128s.pem")


def hub_url():
    return os.environ.get("RHIZO_HUB_URL", "http://127.0.0.1:8089").rstrip("/")


def firmware_preflight():
    """What would stop --firmware, found before anything is written."""
    problems = []
    keys = ROOT / "local" / "secrets" / "firmware"
    missing = [name for name in FIRMWARE_KEYS if not (keys / name).exists()]
    if missing:
        problems.append(f"signing keys missing in local/secrets/firmware ({', '.join(missing)}); "
                        "make them with scripts/firmware/firmware-release.py keygen")
    try:
        with urllib.request.urlopen(f"{hub_url()}/api/v1/firmware", timeout=5):
            pass
    except OSError as error:
        problems.append(f"the Hub at {hub_url()} does not answer ({error}); start the bench or set RHIZO_HUB_URL")
    return problems


# Every board whose Nodes take updates over Wi-Fi: ESP32-C3-DevKitM-1 since
# 2026-12-24, Pico 2 W since 2026-12-27. A board is added here when its
# updates are verified (docs/operations/firmware-updates.md).
FIRMWARE_BOARDS = ("devkitm1", "pico2w")


class FirmwareFailed(Exception):
    """Some boards' firmware was not published; the others were."""

    def __init__(self, boards):
        super().__init__(", ".join(boards))
        self.boards = boards


def firmware_command(tag, board):
    return [sys.executable, str(ROOT / "scripts/firmware/firmware-release.py"), "release",
            "--board", board, "--notes", f"Rhizo Edge {tag}", "--hub", hub_url()]


def build_version():
    return subprocess.run(["cargo", "run", "--quiet", "--locked", "--package", "rhizo-build-info",
                           "--bin", "rhizo-version"], cwd=ROOT, capture_output=True, text=True,
                          check=True).stdout.strip()


def publish_firmware(target, tag):
    """Builds, signs and imports the image of every board in FIRMWARE_BOARDS.

    Runs on the tag commit with a clean tree, so each image reports the clean
    version. The release itself is already done when this runs. A board that
    fails does not stop the next one; the failed ones are raised at the end."""
    version = build_version()
    if version != target:
        raise ValueError(f"the checkout builds as {version}, not {target}")
    failed = []
    for board in FIRMWARE_BOARDS:
        print(f"Building, signing and publishing the {tag} firmware for {board} to {hub_url()}")
        try:
            subprocess.run(firmware_command(tag, board), cwd=ROOT, check=True)
        except (OSError, subprocess.CalledProcessError) as error:
            print(f"{board}: not published ({error})")
            failed.append(board)
    if failed:
        raise FirmwareFailed(failed)


def main():
    parser = argparse.ArgumentParser(description="Prepare a local release commit and annotated tag.",
                                     allow_abbrev=False)
    parser.add_argument("bump", nargs="?", help="patch (default), minor, major or X.Y.Z")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--check", action="store_true", help="only validate version consistency")
    mode.add_argument("--dry-run", action="store_true", help="preview without writing anything")
    parser.add_argument("--yes", action="store_true", help="skip confirmation")
    parser.add_argument("--push", action="store_true", help="atomically push branch and tag to origin")
    parser.add_argument("--firmware", action="store_true",
                        help="after the tag, build, sign and publish the firmware of every board with "
                             "updates over Wi-Fi (" + ", ".join(FIRMWARE_BOARDS) + ") to the bench Hub")
    args = parser.parse_args()
    os.chdir(ROOT)
    os.environ["GIT_OPTIONAL_LOCKS"] = "0"
    current = tomllib.loads(Path("Cargo.toml").read_text(encoding="utf-8"))["workspace"]["package"]["version"]
    numbers(current)
    if args.check:
        if args.bump or args.push or args.yes or args.firmware:
            parser.error("--check runs alone")
        metadata(current, current)
        print(f"Rhizo Edge {current} across {len(WORKSPACES)} workspaces")
        return
    target = next_version(current, args.bump or "patch")
    changes = metadata(current, target)
    tag = f"v{target}"
    try:
        branch = git("symbolic-ref", "--short", "HEAD")
    except subprocess.CalledProcessError:
        raise ValueError("no branch is checked out") from None
    start = git("rev-parse", "HEAD")
    if git("rev-parse", "--show-prefix"):
        raise ValueError("Expected repository root")
    for state in ("MERGE_HEAD", "CHERRY_PICK_HEAD", "REVERT_HEAD", "rebase-merge", "rebase-apply"):
        if Path(git("rev-parse", "--git-path", state)).exists():
            raise ValueError(f"Git operation in progress: {state}")
    if git("for-each-ref", "--format=%(refname)", f"refs/tags/{tag}"):
        raise ValueError(f"{tag} already exists")
    check_origin(branch, tag, start, args.push)
    print(f"Rhizo Edge {current} -> {target} on {branch}, tag {tag}")
    print("Atomic push to origin" if args.push else "Local release only")
    problems = firmware_preflight() if args.firmware else []
    if args.firmware:
        print(f"Then firmware rhizo-node-{target} for {', '.join(FIRMWARE_BOARDS)}, published to {hub_url()}")
    print(*changes, sep="\n")
    dirty = git("status", "--porcelain", "--untracked-files=all")
    if args.dry_run:
        if dirty:
            print("Working tree is dirty. A real release requires a clean checkout.")
        for problem in problems:
            print(f"--firmware would fail: {problem}")
        print("Dry run complete. Nothing changed.")
        return
    if dirty:
        raise ValueError("Working tree and index must be clean")
    if problems:
        raise ValueError("--firmware cannot run: " + "; ".join(problems))
    if not args.yes and input("Proceed with this release? [y/N] ").lower() != "y":
        raise ValueError("Cancelled")
    if (git("rev-parse", "HEAD") != start or git("symbolic-ref", "--short", "HEAD") != branch
            or git("status", "--porcelain", "--untracked-files=all")):
        raise ValueError("Checkout changed during preflight")
    for path, content in changes.items():
        path.write_text(content, encoding="utf-8", newline="\n")
    metadata(target, target)
    subprocess.run([sys.executable, str(Path(__file__).resolve().parents[1] / "ui/assets.py")], check=True)
    git("diff", "--check")
    if set(git("diff", "--name-only", "HEAD").splitlines()) != {p.as_posix() for p in changes}:
        raise ValueError("Unexpected changed paths, commit skipped")
    git("commit", "--only", "-m", f"Release {tag}", "--", *changes)
    commit = git("rev-parse", "HEAD")
    if (git("rev-parse", "HEAD^") != start or git("symbolic-ref", "--short", "HEAD") != branch
            or git("status", "--porcelain") or
            set(git("diff", "--name-only", start, commit).splitlines()) != {p.as_posix() for p in changes}
            or any(p.read_bytes() != content.encode() for p, content in changes.items())):
        raise ValueError("Unexpected release commit or checkout changes, tag skipped")
    git("tag", "-a", tag, "-m", f"Rhizo Edge {tag}", commit)
    print(f"Created {tag} locally.")
    if args.push:
        git("push", "--atomic", "origin", f"{commit}:refs/heads/{branch}", f"refs/tags/{tag}")
        print(f"Pushed {branch} and {tag}.")
    if args.firmware:
        try:
            publish_firmware(target, tag)
        except (FirmwareFailed, ValueError, OSError, subprocess.CalledProcessError) as error:
            boards = error.boards if isinstance(error, FirmwareFailed) else FIRMWARE_BOARDS
            retry = "\n".join("  python " + " ".join(firmware_command(tag, b)[1:]) for b in boards)
            sys.exit(f"{tag} is released, but the firmware of {', '.join(boards)} was not published: "
                     f"{error}. Retry from the tag with a clean tree:\n{retry}")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, OSError, EOFError, subprocess.CalledProcessError) as error:
        sys.exit(f"Release aborted: {error}. Inspect git status and history before retrying.")
