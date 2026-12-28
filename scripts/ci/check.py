#!/usr/bin/env python3
"""Checks at four levels, for the components a change touches. Windows and WSL.

    python scripts/ci/check.py quick      while working: tests of the changed packages and their users
    python scripts/ci/check.py standard   before a commit: also clippy, all features, doc tests, images
    python scripts/ci/check.py full       before a release: everything CI and Docker run
    python scripts/ci/check.py hardware   the board's status and the Hub page checks

    --base REF   also count what changed since REF (default: uncommitted changes)
    --changed P  check as if only these paths changed
    --all        every component, whatever changed
    --dry-run    print the plan only
    -j N         at most N groups at once (default: all)

What changed comes from Git: a stylesheet does not build firmware, a firmware
edit does not build Tauri. Groups that use different build folders run in
parallel; inside a group the steps run in order. A missing tool is reported as
SKIP, never as a pass. Nothing here flashes a board or powers a pump.
"""
from __future__ import annotations

import argparse
import concurrent.futures
import json
import os
import shutil
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
WINDOWS = os.name == 'nt'
PY = sys.executable
LEVELS = ('quick', 'standard', 'full', 'hardware')

# Root files whose change can affect every host package.
HOST_WIDE = ('Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', 'clippy.toml',
             'rustfmt.toml', '.cargo/', '.sqlx/', '.config/nextest.toml')
# Files outside crates/ that a host package embeds or reads in its tests.
# scripts/tests/test_check.py fails when a crate reads a file that is not listed.
EMBEDDED = {
    'migrations/': ('rhizo-storage', 'cloud-api'),
    'test/fixtures/': ('rhizo-mqtt-contract', 'node-simulator', 'rhizo-hub', 'rhizo-storage'),
    'docs/hardware/catalog.json': ('rhizo-hub', 'rhizo-wiring'),
    'docs/hardware/inventory.md': ('rhizo-hub',),
    'docs/adr/005-cloud-event-model-and-idempotency.md': ('cloud-api', 'rhizo-storage'),
    'docs/testing/failure-scenarios.md': ('rhizo-scenarios',),
    'deploy/': ('rhizo-hub',),
    'ui/rhizo-ui/src/locales': ('rhizo-hub',),
    'ui/rhizo-ui/src/features/': ('rhizo-hub', 'rhizo-domain'),
    'docs/protocol/mqtt-v1.md': ('rhizo-mqtt-contract',),
}
# The other workspaces, which build host packages by path (see `path_uses`).
NODE_APP, ESP32, RP2350, UI = ('firmware/node-app', 'firmware/esp32-node',
                               'firmware/rp2350-node', 'ui/rhizo-ui')


def git_changes(base: str | None) -> list[str]:
    """Changed, staged and untracked paths, plus those since `base`."""
    out = subprocess.run(['git', '--no-optional-locks', 'status', '--porcelain', '-z',
                          '--untracked-files=all'], cwd=ROOT, capture_output=True,
                         check=True).stdout.decode()
    paths = porcelain(out)
    if base:
        out = subprocess.run(['git', 'diff', '--name-only', f'{base}...HEAD'], cwd=ROOT,
                             capture_output=True, text=True, check=True).stdout
        paths.update(p for p in out.splitlines() if p)
    return sorted(p.replace('\\', '/') for p in paths)


def porcelain(out: str) -> set[str]:
    """Paths of `git status --porcelain -z`: staged, unstaged, untracked and
    deleted, and both sides of a rename or copy, since the old place lost a file."""
    paths, items = set(), out.split('\0')
    i = 0
    while i < len(items):
        item = items[i]
        if len(item) > 3:
            paths.add(item[3:])
            if item[0] in 'RC' and i + 1 < len(items):  # the old path follows
                i += 1
                paths.add(items[i])
        i += 1
    return paths


def path_uses(folder: str, dirs: dict[str, str], dev: bool = True) -> set[str]:
    """Host packages that the workspace in `folder` names by path, in any
    dependency table (normal, build, per target, and dev unless `dev` is off)."""
    import tomllib
    data = tomllib.loads((ROOT / folder / 'Cargo.toml').read_text(encoding='utf-8'))
    tables = [data]
    tables += list(data.get('target', {}).values())
    by_dir = {d: name for name, d in dirs.items()}
    found = set()
    for table in tables:
        kinds = ('dependencies', 'build-dependencies') + (('dev-dependencies',) if dev else ())
        for kind in kinds:
            for spec in table.get(kind, {}).values():
                if isinstance(spec, dict) and 'path' in spec:
                    rel = (ROOT / folder / spec['path']).resolve()
                    try:
                        key = rel.relative_to(ROOT).as_posix() + '/'
                    except ValueError:
                        continue
                    if key in by_dir:
                        found.add(by_dir[key])
    return found


def workspace() -> tuple[dict[str, str], dict[str, set[str]]]:
    """Package directories and reverse dependencies of the host workspace."""
    meta = json.loads(subprocess.run(
        ['cargo', 'metadata', '--no-deps', '--format-version', '1', '--offline'],
        cwd=ROOT, capture_output=True, check=True).stdout)
    dirs, users = {}, {}
    for package in meta['packages']:
        rel = Path(package['manifest_path']).parent.resolve().relative_to(ROOT).as_posix()
        dirs[package['name']] = rel + '/'
        for dep in package['dependencies']:
            if dep.get('path') and dep['name'] != package['name']:
                users.setdefault(dep['name'], set()).add(package['name'])
    return dirs, users


def closure(names, users) -> set[str]:
    seen, todo = set(), list(names)
    while todo:
        name = todo.pop()
        if name not in seen:
            seen.add(name)
            todo.extend(users.get(name, ()))
    return seen


class Plan:
    """Steps by group. A group is one build folder, so its steps run in order."""

    def __init__(self):
        self.groups: dict[str, list[tuple[str, list[str], Path, str | None]]] = {}

    def add(self, group, name, cmd, cwd=ROOT, needs=None):
        """`needs`: a program that must exist, or the step is skipped."""
        self.groups.setdefault(group, []).append((name, cmd, cwd, needs))


def have(program: str) -> bool:
    if program == 'cargo-nextest':
        return subprocess.run(['cargo', 'nextest', '--version'], capture_output=True).returncode == 0
    if program == 'docker':
        docker = shutil.which('docker')
        return docker is not None and subprocess.run(
            [docker, 'info'], capture_output=True).returncode == 0
    if program == 'playwright':
        return subprocess.run([PY, '-c', 'import playwright'], capture_output=True).returncode == 0
    return shutil.which(program) is not None


def host_steps(plan, level, packages, everything, docs):
    """The root workspace: one target folder, so one group."""
    if not (packages or everything or docs):
        return
    # nextest runs every test as its own process, all at once: the workspace in
    # 11 s instead of 29. For one or two packages the processes cost more than
    # they save (domain 2.2 s against 1.3), so cargo test runs those.
    nextest = (everything or len(packages) >= 3) and have('cargo-nextest')
    if packages or everything:
        sel = ['--workspace'] if everything else [a for p in sorted(packages) for a in ('-p', p)]
        plan.add('host', 'cargo fmt', ['cargo', 'fmt', '--all', '--check'])
        features = [] if level == 'quick' else ['--all-features']
        if level != 'quick':
            plan.add('host', 'cargo clippy', ['cargo', 'clippy', *sel, '--all-targets', *features,
                                              '--', '-D', 'warnings'])
        if nextest:
            plan.add('host', 'tests (nextest)', ['cargo', 'nextest', 'run', *sel, *features,
                                                 '--no-fail-fast', '--status-level', 'fail',
                                                 '--final-status-level', 'slow'])
        else:
            plan.add('host', 'tests', ['cargo', 'test', *sel, *features, '--lib', '--bins',
                                       '--tests', '-q'])
        if level != 'quick':
            plan.add('host', 'doc tests', ['cargo', 'test', *sel, *features, '--doc', '-q'])
    if docs:
        plan.add('host', 'docscheck', ['cargo', 'run', '-q', '-p', 'rhizo-docscheck'])


def build_plan(level, changed, everything) -> tuple[Plan, list[str]]:
    plan, notes = Plan(), []
    dirs, users = workspace()
    touched = lambda prefix: everything or any(p.startswith(prefix) for p in changed)
    host_wide = everything or any(p.startswith(HOST_WIDE) or p in HOST_WIDE for p in changed)

    direct = {name for name, d in dirs.items() if touched(d)}
    for prefix, names in EMBEDDED.items():
        if touched(prefix):
            direct.update(names)
    affected = closure(direct, users)
    # Every level tests what depends on a change, not only the changed package:
    # a domain edit runs the Hub's tests too. Quick leaves out clippy, all
    # features and doc tests, not components.
    host_pkgs = set() if host_wide else affected
    docs = touched('docs/') or any(p.endswith('.md') for p in changed)
    host_steps(plan, level, host_pkgs, host_wide, docs)

    if level == 'hardware':
        plan.groups.clear()
        status = (['pwsh', '-NoProfile', '-File', 'scripts/firmware/esp-status.ps1', '-Json'] if WINDOWS
                  else ['./scripts/firmware/esp-status.sh', '--json'])
        plan.add('board', 'board status (read only)', status,
                 needs='pwsh' if WINDOWS else None)
        hw = ([PY, 'scripts/dev/wsl.py', 'ui/rhizo-ui/tests/hardware.sh'] if WINDOWS
              else ['ui/rhizo-ui/tests/hardware.sh'])
        plan.add('hub', 'Hub pages, real Hub and simulated Nodes (hardware.sh)', hw,
                 needs='docker')
        notes.append('Flashing, restore and pump checks stay manual: firmware/README.md.')
        return plan, notes

    full = level == 'full'
    uses = lambda folder: bool(path_uses(folder, dirs) & affected) or host_wide

    # firmware/node-app: its own workspace and target.
    if touched('firmware/node-app/') or uses(NODE_APP) or full:
        na = ROOT / 'firmware/node-app'
        if level != 'quick':
            plan.add('node-app', 'node-app fmt', ['cargo', 'fmt', '--all', '--check'], na)
            plan.add('node-app', 'node-app clippy', ['cargo', 'clippy', '--all-targets',
                                                     '--all-features', '--', '-D', 'warnings'], na)
        plan.add('node-app', 'node-app tests', ['cargo', 'test', '--all-features', '-q'], na)
        if level != 'quick':
            plan.add('node-app', 'node-app no_std', ['cargo', 'build', '-q', '--lib',
                                                     '--no-default-features', '--target',
                                                     'thumbv8m.main-none-eabihf'], na)

    # Firmware images: only when they or what they build from changed, or full.
    # Quick builds an image only when its own folder changed: a shared crate
    # is tested on the host (node-app above), and the image builds at standard.
    # node-app is part of both images, so what it builds from is too (not its
    # dev dependencies: the simulator is only in its tests).
    node_app = touched('firmware/node-app/') or bool(path_uses(NODE_APP, dirs, dev=False) & affected) \
        or host_wide
    esp_inputs = node_app or uses(ESP32)
    # The RP2350 image also builds the vendored crates it patches in.
    rp_inputs = node_app or uses(RP2350) or touched('firmware/vendor/')
    if touched('firmware/esp32-node/') or (esp_inputs and level == 'standard') or full:
        if level != 'quick' or touched('firmware/esp32-node/'):
            plan.add('esp32', 'ESP32-C3 image', [PY, 'scripts/firmware/esp-flash.py', 'build'])
    elif esp_inputs and level == 'quick':
        notes.append('ESP32-C3 image: its inputs changed; it builds at standard.')
    if touched('firmware/rp2350-node/') or (rp_inputs and level == 'standard') or full:
        if level != 'quick' or touched('firmware/rp2350-node/'):
            plan.add('rp2350', 'RP2350 image', ['cargo', 'build', '-q', '--locked', '--release',
                                                '--features', 'board-pico2w'],
                     ROOT / 'firmware/rp2350-node')
    elif rp_inputs and level == 'quick':
        notes.append('RP2350 image: its inputs changed; it builds at standard.')

    # Interface: a stylesheet or a translation needs Trunk, not firmware or Tauri.
    ui = ROOT / 'ui/rhizo-ui'
    ui_rust = any(p.startswith('ui/rhizo-ui/') and (p.endswith('.rs') or p.endswith('.toml')
                  or p.endswith('Cargo.lock')) and not p.startswith('ui/rhizo-ui/src-tauri/')
                  for p in changed) or uses(UI) or everything
    ui_any = touched('ui/rhizo-ui/') and not all(
        p.startswith('ui/rhizo-ui/src-tauri/') or p.startswith('ui/rhizo-ui/tests/')
        for p in changed if p.startswith('ui/rhizo-ui/')) or ui_rust or touched(
        'docs/licensing/assets.json')
    if ui_rust:
        plan.add('ui', 'interface tests', ['cargo', 'test', '-q'], ui)
    if ui_any or full:
        plan.add('ui', 'interface build (Trunk)', ['trunk', 'build', *(['--release'] if full else [])],
                 ui, needs='trunk')
    if full or (level == 'standard' and touched('ui/rhizo-ui/tests/')):
        browser = ROOT / 'ui/rhizo-ui/tests'
        for script in ('windows_interaction.py', 'windows_languages.py', 'windows_offline.py'):
            plan.add('ui', f'browser: {script}', [PY, '-X', 'utf8', str(ROOT / 'scripts/ui/serve_dist.py'),
                                                  '--', PY, '-X', 'utf8', str(browser / script)],
                     ROOT, needs='playwright')
    if touched('ui/rhizo-ui/src-tauri/') or full:
        plan.add('tauri', 'Tauri app', ['cargo', 'build', '-q', '--locked', '--manifest-path',
                                        'ui/rhizo-ui/src-tauri/Cargo.toml', '--features',
                                        'custom-protocol'])

    # Scripts, pictures, CI and Compose.
    scripts = [p for p in changed if p.startswith('scripts/') and p.endswith('.py')]
    test_dir = ROOT / 'scripts/tests'
    tests = sorted(test_dir.glob('test_*.py'))
    if (level != 'quick' and (scripts or full)) or 'scripts/tests/script_test.py' in scripts:
        chosen = tests
    else:
        chosen = [t for t in tests if any(Path(s).stem.replace('-', '_') in t.stem or
                                          Path(s).name == t.name for s in scripts)]
    # The dashboard's route exposure follows the Hub's routes and the proxy (MOD-08).
    exposure = test_dir / 'test_dashboard_exposure.py'
    if (touched('ui/rhizo-ui/Caddyfile') or touched('crates/hub/src/')) and exposure not in chosen:
        chosen = [*chosen, exposure]
    # Release boards follow the shared board table and the firmware manifests (MOD-18).
    boards = test_dir / 'test_firmware_boards.py'
    if (touched('crates/board-resources/src/boards/') or touched('firmware/esp32-node/Cargo.toml')
            or touched('firmware/rp2350-node/Cargo.toml') or touched('firmware/rp2350-node/.cargo/config.toml')
            or touched('.github/workflows/ci.yml')) and boards not in chosen:
        chosen = [*chosen, boards]
    # Walkthroughs follow the hardware catalog (MOD-18).
    wiring = test_dir / 'test_wiring_catalog.py'
    if (touched('docs/wiring/') or touched('docs/hardware/catalog.json')) and wiring not in chosen:
        chosen = [*chosen, wiring]
    # The browser tests' catalog helper follows the dashboard's catalogs (MOD-09).
    ui_catalog = test_dir / 'test_ui_catalog.py'
    if (touched('ui/rhizo-ui/src/locales') or touched('ui/rhizo-ui/src/features/')
            or touched('ui/rhizo-ui/build.rs') or touched('ui/rhizo-ui/tests/catalog.py')) \
            and ui_catalog not in chosen:
        chosen = [*chosen, ui_catalog]
    for test in chosen:
        plan.add(f'py:{test.stem}', test.name, [PY, str(test)])
    # Run the native shell's offline tests. CI covers both platforms.
    ext = '.ps1' if WINDOWS else '.sh'
    if full or (level == 'standard' and any(
            p.startswith('scripts/') and p.endswith((ext, '.cs')) for p in changed)):
        runner = ['powershell.exe', '-NoProfile', '-ExecutionPolicy', 'Bypass', '-File'] if WINDOWS else ['bash']
        for test in sorted(test_dir.glob(f'test-*{ext}')):
            plan.add('shell-tests', test.name, [*runner, str(test)])
    # CI fails a push whose scripts lack the executable bit; check the index before that.
    if full or any(p.startswith('scripts/') and p.endswith(('.sh', '.py', '.ps1')) for p in changed):
        plan.add('git', 'scripts are 100755 in Git', [PY, 'scripts/ci/exec-bit.py'])
        hooks = subprocess.run(['git', 'config', '--get', 'core.hooksPath'], cwd=ROOT,
                               capture_output=True, text=True).stdout.strip()
        if hooks != '.githooks':
            notes.append('pre-commit hook off, so new scripts reach Git as 100644: '
                         'git config core.hooksPath .githooks')
    if touched('docs/licensing/') or touched('ui/rhizo-ui/plants/') or full:
        plan.add('assets', 'picture and font licences', [PY, 'scripts/ui/assets.py'])
    shell = [p for p in changed if p.endswith('.sh')]
    if level != 'quick' and (shell or full):
        files = shell if not full else [p.relative_to(ROOT).as_posix()
                                        for p in ROOT.glob('scripts/**/*.sh')]
        files = [f for f in files if (ROOT / f).exists()]
        if files:
            plan.add('shellcheck', 'shellcheck', ['shellcheck', '-S', 'warning', *files],
                     needs='shellcheck')
    if level != 'quick' and (touched('.github/') or full):
        plan.add('actionlint', 'actionlint', ['actionlint'], needs='actionlint')
    if level != 'quick' and (touched('deploy/') or full):
        plan.add('docker', 'compose config', ['docker', 'compose', '-f', 'deploy/docker-compose.yml',
                                              'config', '-q'], needs='docker')
    if full:
        # Three topologies at once: 4 minutes instead of 11. The longest
        # scenario (SCEN-115, 3.5 min of virtual-time sleep cycles) sets the floor.
        suite = ['env', 'RHIZO_SCENARIO_SHARDS=3', './scripts/ci/run-scenarios.sh']
        run = [PY, 'scripts/dev/wsl.py', *suite] if WINDOWS else suite
        plan.add('docker', 'Docker scenario suite (3 shards)', run, needs='docker')
        plan.add('disk', 'disk report', [PY, 'scripts/dev/disk.py'])
    return plan, notes


def run_group(name, steps, logs, lock, results):
    for step, cmd, cwd, needs in steps:
        if needs and not have(needs):
            with lock:
                results.append(('SKIP', 0.0, step, f'{needs} not available'))
                print(f'SKIP          {step}: {needs} not available', flush=True)
            continue
        with lock:
            log = logs / f'{len(os.listdir(logs)):03d}-{name.replace(":", "-")}.log'
            log.touch()
        start = time.monotonic()
        # The full path: on Windows `docker` is a .cmd wrapper.
        cmd = [shutil.which(cmd[0]) or cmd[0], *cmd[1:]]
        with open(log, 'wb') as out:
            code = subprocess.run(cmd, cwd=cwd, stdout=out, stderr=subprocess.STDOUT).returncode
        took = time.monotonic() - start
        state = 'ok' if code == 0 else 'FAIL'
        with lock:
            results.append((state, took, step, str(log)))
            print(f'{state:<5} {took:6.1f}s  {step}', flush=True)
        if code:
            tail = log.read_bytes().decode(errors='replace').splitlines()[-25:]
            with lock:
                print('\n'.join('      | ' + line for line in tail), flush=True)
            return  # later steps of this group build on this one


def main() -> int:
    # Logs of cargo and Python hold characters a Windows console cannot show.
    sys.stdout.reconfigure(errors='replace')
    args = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    args.add_argument('level', choices=LEVELS)
    args.add_argument('--base')
    args.add_argument('--changed', nargs='+', metavar='PATH')
    args.add_argument('--all', action='store_true')
    args.add_argument('--dry-run', action='store_true')
    args.add_argument('-j', type=int, default=0)
    a = args.parse_args()

    changed = (sorted(p.replace('\\', '/') for p in a.changed) if a.changed
               else git_changes(a.base))
    everything = a.all or a.level == 'full'
    plan, notes = build_plan(a.level, changed, everything)
    print(f'{a.level}: {len(changed)} changed file(s)'
          + ('' if not everything else ', all components'))
    if not plan.groups:
        print('Nothing to check for these changes.')
        return 0
    for group, steps in plan.groups.items():
        print(f'  [{group}] ' + ' -> '.join(s[0] for s in steps))
    for note in notes:
        print('  note: ' + note)
    if a.dry_run:
        return 0

    logs = Path(tempfile.mkdtemp(prefix='rhizo-check-'))
    lock, results = threading.Lock(), []
    start = time.monotonic()
    workers = a.j or len(plan.groups)
    with concurrent.futures.ThreadPoolExecutor(workers) as pool:
        for future in [pool.submit(run_group, g, s, logs, lock, results)
                       for g, s in plan.groups.items()]:
            future.result()
    # Once a day: trim build folders and the Docker cache above their limits.
    stamp = Path.home() / '.cache' / 'rhizo-disk-check'
    if not stamp.exists() or time.time() - stamp.stat().st_mtime > 86400:
        stamp.parent.mkdir(parents=True, exist_ok=True)
        stamp.touch()
        print('daily disk check (scripts/dev/disk.py --auto):', flush=True)
        subprocess.run([PY, str(ROOT / 'scripts/dev/disk.py'), '--auto'], cwd=ROOT)
    failed = [r for r in results if r[0] == 'FAIL']
    skipped = [r for r in results if r[0] == 'SKIP']
    planned = sum(len(s) for s in plan.groups.values())
    bad = bool(failed) or len(results) < planned
    if not bad:
        shutil.rmtree(logs, ignore_errors=True)  # logs are kept only for a failure
    print(f'{a.level}: {len(results) - len(failed) - len(skipped)} ok, {len(failed)} failed, '
          f'{len(skipped)} skipped, {planned - len(results)} not run after a failure, '
          f'{time.monotonic() - start:.1f}s' + (f'; logs in {logs}' if bad else ''))
    return 1 if bad else 0


if __name__ == '__main__':
    sys.exit(main())
