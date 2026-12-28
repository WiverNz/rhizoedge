#!/usr/bin/env python3
"""What check.py selects for a change: no affected component may be left out."""
import os
import re
import subprocess
import tempfile
import unittest
from pathlib import Path

from script_test import ROOT, load_script

check = load_script('ci/check.py')


def plan(level, *changed):
    built, _ = check.build_plan(level, sorted(changed), everything=False)
    return {name: cmd for steps in built.groups.values() for name, cmd, _, _ in steps}, built


def host_packages(level, *changed):
    steps, _ = plan(level, *changed)
    tests = steps.get('tests') or steps.get('tests (nextest)') or []
    if '--workspace' in tests:
        return {'*'}
    return {tests[i + 1] for i, a in enumerate(tests) if a == '-p'}


class Selection(unittest.TestCase):
    def test_scripts_belong_to_a_category(self):
        self.assertEqual(check.ROOT, ROOT)
        scripts = ROOT / 'scripts'
        loose = sorted(p.name for p in scripts.iterdir()
                       if p.is_file() and p.suffix in {'.py', '.sh', '.ps1', '.cs'})
        self.assertEqual(loose, [], 'put tools in the folder for their task')

    def test_nested_tools_reach_the_script_checks(self):
        steps, _ = plan('quick', 'scripts/picoscope/picoscope_cli.py')
        self.assertEqual(Path(steps['test_picoscope_cli.py'][-1]),
                         ROOT / 'scripts/tests/test_picoscope_cli.py')
        steps, _ = plan('standard', 'scripts/tests/script_test.py',
                        'scripts/picoscope/picoscope-status.sh', 'scripts/picoscope/PicoScopeWindows.cs')
        patterns = ('test_*.py', 'test-*.ps1' if check.WINDOWS else 'test-*.sh')
        for pattern in patterns:
            expected = set((ROOT / 'scripts/tests').glob(pattern))
            self.assertTrue(expected)
            for test in expected:
                self.assertEqual(Path(steps[test.name][-1]), test)
        self.assertIn('scripts/picoscope/picoscope-status.sh', steps['shellcheck'])

    def test_a_changed_script_checks_the_executable_bit(self):
        steps, _ = plan('quick', 'scripts/bench/bench-wait.py')
        self.assertIn('scripts are 100755 in Git', steps)
        steps, _ = plan('quick', 'crates/domain/src/lib.rs')
        self.assertNotIn('scripts are 100755 in Git', steps)

    def test_firmware_board_checks_follow_target_and_ci(self):
        for changed in ('firmware/rp2350-node/.cargo/config.toml', '.github/workflows/ci.yml'):
            steps, _ = plan('quick', changed)
            self.assertIn('test_firmware_boards.py', steps, changed)

    def test_quick_tests_the_users_of_a_changed_crate(self):
        packages = host_packages('quick', 'crates/domain/src/lib.rs')
        self.assertIn('rhizo-domain', packages)
        self.assertIn('rhizo-hub', packages)  # through rhizo-storage and others

    def test_a_shared_contract_reaches_node_app_and_both_images(self):
        steps, built = plan('standard', 'crates/mqtt-contract/src/lib.rs')
        self.assertIn('node-app tests', steps)
        self.assertIn('ESP32-C3 image', steps)
        self.assertIn('RP2350 image', steps)
        _, notes = check.build_plan('quick', ['crates/mqtt-contract/src/lib.rs'], False)
        steps, _ = plan('quick', 'crates/mqtt-contract/src/lib.rs')
        self.assertIn('node-app tests', steps)
        self.assertTrue(any('ESP32-C3' in n for n in notes))

    def test_what_node_app_builds_from_reaches_the_images(self):
        steps, _ = plan('standard', 'crates/build-info/src/lib.rs')  # node-app build script
        self.assertIn('ESP32-C3 image', steps)
        self.assertIn('RP2350 image', steps)
        steps, _ = plan('standard', 'crates/node-simulator/src/lib.rs')  # node-app tests only
        self.assertIn('node-app tests', steps)
        self.assertNotIn('ESP32-C3 image', steps)

    def test_a_stylesheet_builds_only_the_interface(self):
        steps, built = plan('standard', 'ui/rhizo-ui/style.css')
        self.assertEqual(set(built.groups), {'ui'})
        self.assertNotIn('interface tests', steps)

    def test_firmware_does_not_build_tauri_or_the_interface(self):
        _, built = plan('standard', 'firmware/esp32-node/src/main.rs')
        self.assertEqual(set(built.groups), {'esp32'})

    def test_root_configuration_selects_the_whole_workspace(self):
        for path in ('Cargo.lock', '.cargo/config.toml', '.config/nextest.toml',
                     'rust-toolchain.toml'):
            self.assertEqual(host_packages('quick', path), {'*'}, path)

    def test_embedded_files_reach_their_crates(self):
        self.assertIn('rhizo-hub', host_packages('quick', 'docs/hardware/catalog.json'))
        self.assertIn('rhizo-storage', host_packages('quick', 'migrations/hub/0001_initial.sql'))

    def test_every_file_a_crate_reads_outside_itself_is_listed(self):
        dirs, _ = check.workspace()
        macro = re.compile(r'include_(?:str|bytes)!\(\s*"([^"]+)"')
        joined = re.compile(r'\.join\(\s*"((?:\.\./)+[^"]+)"')
        missing = []
        for name, folder in dirs.items():
            for source in (ROOT / folder).rglob('*.rs'):
                text = source.read_text(encoding='utf-8')
                found = [(source.parent, m) for m in macro.findall(text)]
                found += [(ROOT / folder, m) for m in joined.findall(text)]
                for base, relative in found:
                    path = Path(os.path.normpath(base / relative)).relative_to(ROOT).as_posix()
                    if path == '.' or path.startswith(tuple(dirs.values())):  # '.': a base folder
                        continue  # inside a package: its own change selects it
                    if not any(path.startswith(p) and name in users
                               for p, users in check.EMBEDDED.items()):
                        missing.append(f'{name}: {path}')
        self.assertEqual(missing, [])


class Ci(unittest.TestCase):
    """CI selects by path in two places; both must see what check.py sees."""

    def test_the_end_to_end_filter_covers_every_image_input(self):
        e2e = (ROOT / '.github/workflows/e2e.yml').read_text(encoding='utf-8')
        listed = set(re.findall(r'^\s+- "([^"]+)"$', e2e, re.M))
        wanted = {'.dockerignore', 'scripts/ci/run-scenarios.sh'}
        for line in (ROOT / '.dockerignore').read_text(encoding='utf-8').splitlines():
            if line.startswith('!'):
                entry = line[1:]
                wanted.add(entry.rstrip('/') + '/**' if entry.endswith('/') else entry)
        # deploy/... files are covered by deploy/**.
        missing = sorted(w for w in wanted if w not in listed and not (
            w.startswith('deploy/') and 'deploy/**' in listed))
        self.assertEqual(missing, [])

    def test_the_firmware_image_filter_covers_its_host_crates(self):
        ci = (ROOT / '.github/workflows/ci.yml').read_text(encoding='utf-8')
        pattern = re.search(r"grep -qE '(\^\(firmware/[^']+)' /tmp/changed", ci).group(1)
        dirs, _ = check.workspace()
        needed = set()
        for folder in (check.NODE_APP, check.ESP32, check.RP2350):
            needed |= check.path_uses(folder, dirs, dev=False)
        # And what those crates build from in turn.
        crates = {n: dirs[n] for n in needed}
        for name, d in list(crates.items()):
            for dep in check.path_uses(d.rstrip('/'), dirs, dev=False):
                crates[dep] = dirs[dep]
        missing = sorted(d for d in crates.values() if not re.match(pattern, d + 'src/lib.rs'))
        self.assertEqual(missing, [])


class Changes(unittest.TestCase):
    def test_porcelain_keeps_both_sides_of_a_rename(self):
        out = 'R  crates/new.rs\0crates/hub/old.rs\0 M a.txt\0?? b/c.txt\0D  gone.rs\0'
        self.assertEqual(check.porcelain(out),
                         {'crates/new.rs', 'crates/hub/old.rs', 'a.txt', 'b/c.txt', 'gone.rs'})

    def test_staged_unstaged_and_untracked_are_all_seen(self):
        with tempfile.TemporaryDirectory() as tmp:
            git = lambda *a: subprocess.run(['git', *a], cwd=tmp, check=True, capture_output=True)
            git('init', '-q')
            (Path(tmp) / 'staged.rs').write_text('a', encoding='utf-8')
            (Path(tmp) / 'both.rs').write_text('a', encoding='utf-8')
            git('add', 'staged.rs', 'both.rs')
            (Path(tmp) / 'both.rs').write_text('b', encoding='utf-8')
            (Path(tmp) / 'dir').mkdir()
            (Path(tmp) / 'dir' / 'new.rs').write_text('a', encoding='utf-8')
            out = subprocess.run(['git', '--no-optional-locks', 'status', '--porcelain', '-z',
                                  '--untracked-files=all'], cwd=tmp, capture_output=True,
                                 check=True).stdout.decode()
            self.assertEqual(check.porcelain(out), {'staged.rs', 'both.rs', 'dir/new.rs'})


if __name__ == '__main__':
    unittest.main()
