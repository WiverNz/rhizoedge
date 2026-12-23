#!/usr/bin/env python3
"""What builds and tests of this project occupy, with limits. Windows and WSL.

    python scripts/disk.py           report, with a warning above the limits
    python scripts/disk.py --auto    trim only what is above a limit (check.py, daily)
    python scripts/disk.py --clean   also drop incremental data and old images

Each OS counts its own build folders: Windows the folders in the checkout and
the ESP32 one (D:\\rzt-fw), WSL ~/.cache/rhizo-target and the ESP32 folder in
the checkout. The Docker build cache lives in WSL and is counted from both.
A build folder above its limit loses the units of abandoned build
configurations (an old compiler, profile or flags), oldest first, then
incremental data not touched for two days, until it is under 3/4 of the limit.
What the next build reuses stays, so it is not a cold build; if that alone is
above the limit, a warning says so. Volumes, databases, local/ and
other projects are never touched. Limits: RHIZO_TARGET_GB and RHIZO_CACHE_GB,
30 each.
"""
import argparse
import json
import os
import shutil
import subprocess
import sys
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
WINDOWS = os.name == 'nt'
TARGET_GB = int(os.environ.get('RHIZO_TARGET_GB', 30))
CACHE_GB = int(os.environ.get('RHIZO_CACHE_GB', 30))
PROJECTS = ('rhizo-edge', 'rhizo-e2e', 'rhizo-telemetry', 'rhizo-wiring')
GB = 1 << 30


def targets() -> list[Path]:
    if WINDOWS:
        sys.path.insert(0, str(ROOT / 'scripts'))
        esp = Path(os.environ.get('RHIZO_ESP_TARGET') or Path(ROOT.drive + '\\') / 'rzt-fw')
        found = [ROOT / 'target', ROOT / 'ui/rhizo-ui/target', ROOT / 'ui/rhizo-ui/src-tauri/target',
                 ROOT / 'firmware/node-app/target', ROOT / 'firmware/rp2350-node/target', esp]
    else:
        found = [Path.home() / '.cache/rhizo-target', ROOT / 'firmware/esp32-node/target']
    return [p for p in found if p.is_dir()]


def size(path: Path, budget: float = 60.0) -> int | None:
    """Bytes below `path`, or None if counting takes longer than `budget`."""
    total, todo, end = 0, [path], time.monotonic() + budget
    while todo:
        if time.monotonic() > end:
            return None
        try:
            with os.scandir(todo.pop()) as entries:
                for entry in entries:
                    if entry.is_dir(follow_symlinks=False):
                        todo.append(entry.path)
                    elif entry.is_file(follow_symlinks=False):
                        total += entry.stat(follow_symlinks=False).st_size
        except OSError:
            pass
    return total


def docker(*args, check=False) -> subprocess.CompletedProcess | None:
    program = shutil.which('docker')  # on Windows a .cmd wrapper, so the full path
    if not program:
        return None
    result = subprocess.run([program, *args], capture_output=True, text=True)
    return result if result.returncode == 0 or not check else None


def build_cache_gb() -> float | None:
    result = docker('system', 'df', '--format', '{{.Type}} {{.Size}}')
    if not result or result.returncode:
        return None
    for line in result.stdout.splitlines():
        if line.startswith('Build Cache'):
            value = line.split()[-1]
            for unit, factor in (('TB', 1000), ('GB', 1), ('MB', 1e-3), ('kB', 1e-6), ('B', 0)):
                if value.endswith(unit):
                    return float(value[:-len(unit)]) * factor
    return None


def building() -> bool:
    names = ('cargo', 'rustc', 'trunk')
    if WINDOWS:
        out = subprocess.run(['tasklist', '/FO', 'CSV', '/NH'], capture_output=True, text=True).stdout
        return any(f'"{n}.exe"' in out.lower() for n in names)
    return subprocess.run(['pgrep', '-x', '|'.join(names)], capture_output=True).returncode == 0


def report() -> list[Path]:
    """Prints sizes; returns the build folders above the limit."""
    # The checkout's drive, and in WSL also its own disk, where the builds go.
    places = {}
    for place in (ROOT, Path.home()):
        places.setdefault(os.stat(place).st_dev, place)
    for place in places.values():
        usage = shutil.disk_usage(place)
        print(f'{place}: {usage.free / GB:.0f} GB free of {usage.total / GB:.0f} GB')
    over = []
    for target in targets():
        bytes_ = size(target)
        shown = 'over a minute to count, so probably large' if bytes_ is None else f'{bytes_ / GB:.1f} GB'
        print(f'{target}: {shown}')
        if bytes_ is None or bytes_ > TARGET_GB * GB:
            print(f'warning: {target} is above {TARGET_GB} GB')
            over.append(target)
    cache = build_cache_gb()
    if cache is not None:
        print(f'Docker build cache: {cache:.1f} GB (BuildKit keeps it under 30 GB itself)')
        if cache > CACHE_GB:
            print(f'warning: the build cache has {cache:.0f} GB, limit {CACHE_GB}')
    return over


def tree(path: Path) -> tuple[int, float]:
    """Bytes below `path` and the newest modification time in it."""
    total, newest = 0, 0.0
    for folder, _, files in os.walk(path):
        for name in files:
            try:
                st = os.lstat(os.path.join(folder, name))
            except OSError:
                continue
            total += st.st_size
            newest = max(newest, st.st_mtime)
    return total, newest or os.stat(path).st_mtime


def kind(fingerprint: Path, *outputs: Path) -> tuple[tuple, tuple | None]:
    """What a unit is, and how it was built.

    What: its target (lib, test, bin, build script), features, source (which
    also tells versions apart) and whether it is only checked (clippy) or
    built. How: compiler, profile, flags and Cargo configuration, or None
    without a fingerprint, which Cargo cannot reuse."""
    what, how = [], []
    try:
        for name in sorted(os.listdir(fingerprint)):
            if name.endswith('.json'):
                with open(fingerprint / name, encoding='utf-8') as f:
                    data = json.load(f)
                what.append((name, data.get('features'), data.get('target'), data.get('path'),
                             str(data.get('compile_kind'))))
                how.append((data.get('rustc'), data.get('profile'), str(data.get('rustflags')),
                            data.get('config')))
    except (OSError, ValueError):
        pass
    names = []
    for out in outputs:
        names += os.listdir(out) if out.is_dir() else [out.name]
    # `cargo check` and clippy leave metadata only; a build leaves code (a
    # Linux executable has no extension).
    built = any(not n.endswith(('.rmeta', '.d')) for n in names)
    return (tuple(what), built), (tuple(how) if how else None)


def pieces(profile: Path) -> list[tuple[bool, float, int, list[Path]]]:
    """What a profile folder (`debug`, `release`) can lose, one entry per unit
    or incremental folder: (current, modified, bytes, paths).

    A unit is one crate built one way. Cargo keeps every variant it ever built:
    after a change of compiler, profile or flags the old variants stay next to
    the new ones, and that is most of what fills a target folder. A unit is not
    current when the same crate target (same features and source) has a newer
    build made another way, and that way is the newest for no crate at all.
    Variants made the same way stay, even several: a crate built against two
    variants of a dependency is used twice. Incremental
    data of a crate is not current when it is six hours older than that crate's
    newest. Cargo since 1.9x keeps a unit in build/<package>/<hash>/; the older
    layout (.fingerprint, deps) is read too."""
    units = []  # (what, how, modified, bytes, paths)
    build = profile / 'build'
    old = profile / '.fingerprint'
    if old.is_dir():
        deps = list(os.scandir(profile / 'deps')) if (profile / 'deps').is_dir() else []
        builds = list(os.scandir(build)) if build.is_dir() else []
        for unit in os.scandir(old):
            package, _, digest = unit.name.rpartition('-')
            paths = [Path(unit.path)] + [Path(e.path) for e in deps + builds if digest in e.name]
            sizes = [tree(p) if p.is_dir() else (p.stat().st_size, p.stat().st_mtime) for p in paths]
            what, how = kind(Path(unit.path), *[p for p in paths if p.parent.name == 'deps'])
            units.append(((package, what), how, max(m for _, m in sizes), sum(b for b, _ in sizes), paths))
    elif build.is_dir():
        for package in os.scandir(build):
            for unit in os.scandir(package.path):
                size_, modified = tree(Path(unit.path))
                what, how = kind(Path(unit.path) / 'fingerprint', Path(unit.path) / 'out')
                units.append(((package.name, what), how, modified, size_, [Path(unit.path)]))
    newest = {}  # what -> (modified, how)
    for what, how, modified, _, _ in units:
        if how is not None and modified > newest.get(what, (0.0, None))[0]:
            newest[what] = (modified, how)
    # A way of building that is newest for no crate at all belongs to an
    # abandoned configuration. One that still wins somewhere (build scripts and
    # proc macros are built another way than the rest) stays.
    live = {how for _, how in newest.values()}
    found = [(how is not None and (how == newest[what][1] or how in live), modified, size_, paths)
             for what, how, modified, size_, paths in units]
    incremental = profile / 'incremental'
    if incremental.is_dir():
        crates = []
        for crate in os.scandir(incremental):
            size_, modified = tree(Path(crate.path))
            crates.append((crate.name.rpartition('-')[0], modified, size_, [Path(crate.path)]))
        latest = {}
        for name, modified, _, _ in crates:
            latest[name] = max(latest.get(name, 0.0), modified)
        found += [(modified > latest[name] - 6 * 3600, modified, size_, paths)
                  for name, modified, size_, paths in crates]
    return found


def trim_target(target: Path) -> None:
    """Brings `target` under 3/4 of its limit: first units of abandoned build
    configurations, oldest first, then incremental data not touched for two
    days. A current unit is never removed: a dependency is built once and
    looks old for ever, yet the next build needs it."""
    profiles = [p for p in [target / 'debug', target / 'release', *target.glob('*/debug'),
                            *target.glob('*/release')] if p.is_dir()]
    total = size(target, budget=600) or 0
    goal = TARGET_GB * GB * 3 // 4
    stale = time.time() - 2 * 86400
    candidates = [c for p in profiles for c in pieces(p)]
    order = sorted((c for c in candidates if not c[0]), key=lambda c: c[1])
    order += sorted((c for c in candidates if c[0] and c[1] < stale
                     and c[3][0].parent.name == 'incremental'), key=lambda c: c[1])
    freed = 0
    for _, _, bytes_, paths in order:
        if total - freed <= goal:
            break
        for path in paths:
            if path.is_dir():
                shutil.rmtree(path, ignore_errors=True)
            else:
                path.unlink(missing_ok=True)
        freed += bytes_
    print(f'{target}: freed {freed / GB:.1f} GB of abandoned and stale build output')
    if total - freed > goal:
        print(f'warning: {target} still has {(total - freed) / GB:.0f} GB in use; '
              'scripts/disk.py --clean also drops incremental data (the next build '
              'recompiles the workspace crates, not the dependencies)')


def trim(over: list[Path], deep: bool) -> None:
    if building():
        print('A build is running. Try again later.', file=sys.stderr)
        sys.exit(1)
    for target in over:
        trim_target(target)
    cache = build_cache_gb()
    if cache is not None and (deep or cache > CACHE_GB):
        result = docker('builder', 'prune', '-a', '-f', '--max-used-space', f'{CACHE_GB}GB')
        if result:
            print(result.stdout.strip().splitlines()[-1:] or 'build cache trimmed')
    if deep:
        for target in targets():
            for incremental in target.glob('**/incremental'):
                if incremental.parent.name in ('debug', 'release'):
                    shutil.rmtree(incremental, ignore_errors=True)
        for project in PROJECTS:
            docker('image', 'prune', '-f', '--filter', f'label=com.docker.compose.project={project}')


def main() -> int:
    args = argparse.ArgumentParser(description=__doc__.split('\n\n')[0])
    mode = args.add_mutually_exclusive_group()
    mode.add_argument('--auto', action='store_true')
    mode.add_argument('--clean', action='store_true')
    a = args.parse_args()
    over = report()
    if a.auto or a.clean:
        trim(over, deep=a.clean)
        if over or a.clean:
            report()
    return 0


if __name__ == '__main__':
    sys.exit(main())
