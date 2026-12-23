#!/usr/bin/env python3
"""What builds and tests of this project occupy, with limits. Windows and WSL.

    python scripts/disk.py           report, with a warning above the limits
    python scripts/disk.py --auto    trim only what is above a limit (check.py, weekly)
    python scripts/disk.py --clean   also drop incremental data and old images

Each OS counts its own build folders: Windows the folders in the checkout and
the ESP32 one (D:\\rzt-fw), WSL ~/.cache/rhizo-target and the ESP32 folder in
the checkout. The Docker build cache lives in WSL and is counted from both.
A build folder above its limit loses its `debug` folder (the next build is a
cold one, about a minute); release folders, volumes, databases, local/ and
other projects are never touched. Limits: RHIZO_TARGET_GB and RHIZO_CACHE_GB,
30 each.
"""
import argparse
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


def trim(over: list[Path], deep: bool) -> None:
    if building():
        print('A build is running. Try again later.', file=sys.stderr)
        sys.exit(1)
    for target in over:
        for debug in [target / 'debug', *target.glob('*/debug')]:
            if debug.is_dir():
                print(f'removing {debug}')
                shutil.rmtree(debug, ignore_errors=True)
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
