#!/usr/bin/env python3
"""Exercise the release plan on the real manifests without writing to Git."""
from contextlib import chdir, redirect_stdout
import io
from pathlib import Path
import tempfile
import tomllib
import unittest
from unittest.mock import patch

from script_test import ROOT, load_script

release = load_script('release/release.py')


class ReleaseTests(unittest.TestCase):
    def test_project_release_invokes_the_firmware_tool(self):
        command = release.firmware_command("v1.0.0", "pico2w")
        self.assertEqual(Path(command[1]), ROOT / "scripts/firmware/firmware-release.py")
        self.assertTrue(Path(command[1]).is_file())

    def test_bumps(self):
        for bump, expected in (("patch", "1.2.10"), ("minor", "1.3.0"),
                               ("major", "2.0.0"), ("1.10.0", "1.10.0")):
            self.assertEqual(release.next_version("1.2.9", bump), expected)
        for invalid in ("1.2.9", "1.2.8", "v2.0.0", "2.01.0", "2.0.0-beta", "2.0"):
            with self.assertRaises(ValueError):
                release.next_version("1.2.9", invalid)

    def test_every_cargo_workspace_and_version_file_is_known(self):
        """A new Cargo workspace, or the release number written anywhere but
        Cargo, would be left behind by a release: add it to WORKSPACES (or
        teach release.py the new file) when this fails."""
        skip = {"target", ".git", "local", "node_modules", ".embuild", "dist"}
        found = set()
        for manifest in release.ROOT.rglob("Cargo.toml"):
            parts = manifest.relative_to(release.ROOT).parts
            if skip & set(parts) or any(p.startswith("target") for p in parts):
                continue
            if "workspace" in tomllib.loads(manifest.read_text(encoding="utf-8")):
                found.add(manifest.parent.relative_to(release.ROOT))
        self.assertEqual(found, set(release.WORKSPACES))
        # The release number lives in Cargo files only. Fixtures and docs use
        # other numbers on purpose; a file that must follow the release does not.
        current = tomllib.loads((release.ROOT / "Cargo.toml").read_text(encoding="utf-8"))[
            "workspace"]["package"]["version"]
        tracked = release.git("ls-files").splitlines()
        stray = [f for f in tracked
                 if not f.endswith(("Cargo.toml", "Cargo.lock"))
                 and not f.startswith(("test/fixtures/", "docs/"))
                 and (release.ROOT / f).is_file()
                 and (release.ROOT / f).stat().st_size < 2_000_000
                 and f'"{current}"' in (release.ROOT / f).read_text(encoding="utf-8", errors="ignore")]
        self.assertEqual(stray, [], "these files hold the release number; add them to release.py")

    def test_release_plan(self):
        with tempfile.TemporaryDirectory() as temp, chdir(temp):
            root = tomllib.loads((release.ROOT / "Cargo.toml").read_text(encoding="utf-8"))
            files = [Path(m) / "Cargo.toml" for m in root["workspace"]["members"]]
            files += [w / f for w in release.WORKSPACES for f in ("Cargo.toml", "Cargo.lock")]
            # The vendored crates the locks name, as the repository has them.
            files += [m.relative_to(release.ROOT)
                      for m in (release.ROOT / "firmware/vendor").glob("*/Cargo.toml")]
            for path in files:
                path.parent.mkdir(parents=True, exist_ok=True)
                path.write_bytes((release.ROOT / path).read_bytes())
            current = root["workspace"]["package"]["version"]
            target = release.next_version(current, "minor")
            plan = release.metadata(current, target)
            self.assertEqual(len(plan), 14)
            for path, text in plan.items():
                if path.name == "Cargo.lock":
                    expected = tomllib.loads(path.read_text(encoding="utf-8"))
                    # A vendored crate (firmware/vendor/) keeps its own version.
                    vendored = {tomllib.loads(m.read_text(encoding="utf-8"))["package"]["name"]
                                for m in (release.ROOT / "firmware/vendor").glob("*/Cargo.toml")}
                    for package in expected["package"]:
                        if "source" not in package and package["name"] not in vendored:
                            package["version"] = target
                    self.assertEqual(tomllib.loads(text), expected)

            # Exercise the write path with Git replaced, including the opt-in push.
            def fake_git(*args):
                if args[:2] == ("diff", "--name-only"):
                    return "\n".join(p.as_posix() for p in plan)
                if args[:2] == ("rev-parse", "--git-path"):
                    return args[2]
                if args[0] == "symbolic-ref":
                    return "main"
                if args == ("rev-parse", "HEAD"):
                    return "after" if Path("Cargo.toml").read_text(encoding="utf-8") == plan[Path("Cargo.toml")] else "before"
                if args == ("rev-parse", "HEAD^"):
                    return "before"
                return ""

            order = []
            with (patch.object(release, "git", side_effect=fake_git) as git,
                  patch.object(release, "ROOT", Path.cwd()),
                  patch.object(release, "firmware_preflight", return_value=[]),
                  patch.object(release, "publish_firmware",
                               side_effect=lambda *a: order.append(git.call_args.args[0])) as firmware,
                  patch("sys.argv", ["release", "minor", "--yes", "--push", "--firmware"]),
                  redirect_stdout(io.StringIO())):
                release.main()
            tag = f"v{target}"
            git.assert_any_call("commit", "--only", "-m", f"Release {tag}", "--", *plan)
            git.assert_any_call("tag", "-a", tag, "-m", f"Rhizo Edge {tag}", "after")
            git.assert_called_with("push", "--atomic", "origin", "after:refs/heads/main", f"refs/tags/{tag}")
            # The firmware is built from the tag, after everything else.
            firmware.assert_called_once_with(target, tag)
            self.assertEqual(order, ["push"])
            release.metadata(target, target)
            path = Path("firmware/node-app/Cargo.lock")
            path.write_bytes((release.ROOT / path).read_bytes())
            with self.assertRaisesRegex(ValueError, "Unexpected local package"):
                release.metadata(target, target)


    def test_refusals_happen_before_anything_is_written(self):
        def run(argv, answers):
            calls = []

            def fake_git(*args):
                calls.append(args)
                for prefix, answer in answers.items():
                    if args[:len(prefix)] == prefix:
                        if isinstance(answer, Exception):
                            raise answer
                        return answer
                if args[0] == "symbolic-ref":
                    return "main"
                if args[:2] == ("rev-parse", "--git-path"):
                    return "/nonexistent/" + args[2]
                return "abc" if args == ("rev-parse", "HEAD") else ""

            with (patch.object(release, "git", side_effect=fake_git),
                  patch("sys.argv", ["release", *argv]), redirect_stdout(io.StringIO()) as out):
                try:
                    release.main()
                    error = None
                except ValueError as raised:
                    error = str(raised)
            written = [c for c in calls if c[0] in ("commit", "tag", "push")]
            return error, written, out.getvalue()

        failed = release.subprocess.CalledProcessError(1, "git")
        cases = (
            (["patch", "--yes"], {("status",): " M README.md"}, "must be clean"),
            (["patch"], {("ls-remote",): "f00 refs/tags/v0.1.1"}, "already exists on origin"),
            (["patch", "--dry-run"], {("ls-remote",): "f00 refs/tags/v0.1.1"}, "already exists on origin"),
            (["patch", "--yes"], {("ls-remote",): "f00 refs/heads/main", ("merge-base",): failed}, "Pull first"),
            (["patch", "--push", "--yes"], {("ls-remote",): failed}, "cannot reach origin"),
            (["patch", "--yes"], {("symbolic-ref",): failed}, "no branch"),
        )
        with patch.object(release, "metadata", return_value={}), \
                patch.object(release, "tomllib", wraps=release.tomllib) as toml:
            toml.loads.side_effect = lambda text: {"workspace": {"package": {"version": "0.1.0"}}}
            for argv, answers, message in cases:
                error, written, _ = run(argv, answers)
                self.assertIn(message, error or "", argv)
                self.assertEqual(written, [], argv)
            # Missing keys or an absent Hub stop --firmware before the commit.
            with patch.object(release, "firmware_preflight", return_value=["the Hub does not answer"]):
                error, written, _ = run(["patch", "--yes", "--firmware"], {})
                self.assertIn("--firmware cannot run", error or "")
                self.assertEqual(written, [])
                error, written, out = run(["patch", "--dry-run", "--firmware"], {})
                self.assertIsNone(error)
                self.assertIn("--firmware would fail", out)
            # Offline is a warning for a local release, not a reason to stop.
            error, _, out = run(["patch", "--dry-run"], {("ls-remote",): failed})
            self.assertIsNone(error)
            self.assertIn("cannot reach origin", out)


    def test_firmware_is_published_for_every_board_with_updates_over_wifi(self):
        self.assertEqual(release.FIRMWARE_BOARDS, ("devkitm1", "pico2w"))
        for board in release.FIRMWARE_BOARDS:
            command = release.firmware_command("v9.9.9", board)
            self.assertEqual(command[command.index("--board") + 1], board)
        built = []

        def run(command, **_):
            board = command[command.index("--board") + 1]
            built.append(board)
            if board == "devkitm1":
                raise release.subprocess.CalledProcessError(1, command)

        with (patch.object(release, "build_version", return_value="9.9.9"),
              patch.object(release.subprocess, "run", side_effect=run),
              redirect_stdout(io.StringIO())):
            with self.assertRaises(release.FirmwareFailed) as failed:
                release.publish_firmware("9.9.9", "v9.9.9")
        # A failed board does not stop the next one, and only it is retried.
        self.assertEqual(built, ["devkitm1", "pico2w"])
        self.assertEqual(failed.exception.boards, ["devkitm1"])


if __name__ == "__main__":
    unittest.main()
