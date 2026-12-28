#!/usr/bin/env python3
"""Brings the running bench up to date with this working tree.

    python scripts/bench/bench-deploy.py check            which images are older than the source
    python scripts/bench/bench-deploy.py deploy [NAME..]  rebuild and restart those (default: the stale ones)

Images: hub, cloud-api (deploy/docker-compose.yml + bench file) and dashboard
(deploy/docker-compose.telemetry.yml, the interface on 127.0.0.1:18081). A
change to the interface is on the bench only after the dashboard image is
rebuilt: the Hub image does not contain it.

Each image has a fingerprint: a hash of the contents of the files its Docker
build reads, committed or not. The fingerprint of the last deploy is stored in
local/bench/deployed.json (ignored by Git). Before a restart the running image
is tagged `before-deploy`, to go back with `docker tag NAME:before-deploy
NAME:latest` and `up -d --no-build`. The Hub database is a volume and stays;
a schema change still follows docs/operations/local-bench.md (backup, addobjects).
Docker runs inside WSL2; from Windows the script calls it through `wsl`.

On Windows `check` also reports the P 4390 multimeter bridge, and `deploy`
starts it (scripts/bench/bench-dmm.py start, a no-op while it runs) when the meter's
USB cable is plugged in; `--no-dmm` leaves it alone. The bridge is never
counted as stale and never fails a check.
"""
import argparse
import hashlib
import json
import os
import pathlib
import platform
import subprocess
import sys

ROOT = pathlib.Path(__file__).resolve().parents[2]
STAMP = ROOT / 'local' / 'bench' / 'deployed.json'
BENCH = 'docker compose -f deploy/docker-compose.yml -f deploy/docker-compose.bench.yml'
TELEMETRY = 'docker compose -f deploy/docker-compose.telemetry.yml'
WIRING = 'docker compose -f deploy/docker-compose.wiring.yml'
# Files every workspace image reads besides the crates of its binary.
WORKSPACE = ['Cargo.toml', 'Cargo.lock', 'rust-toolchain.toml', '.sqlx', 'migrations', 'docs/hardware/catalog.json']
# What each build reads (the .dockerignore lists), and how it is started. `package`
# adds the directories of that crate and of every workspace crate it builds with.
IMAGES = {
    'hub': {'image': 'rhizo-edge-hub', 'compose': BENCH, 'package': 'rhizo-hub',
            'paths': WORKSPACE + ['deploy/hub.Dockerfile', 'deploy/hub']},
    'cloud-api': {'image': 'rhizo-edge-cloud-api', 'compose': BENCH, 'package': 'cloud-api',
                  'paths': WORKSPACE + ['deploy/cloud-api.Dockerfile']},
    'dashboard': {'image': 'rhizo-telemetry-dashboard', 'compose': TELEMETRY,
                  'paths': ['Cargo.toml', 'crates/build-info', 'docs/licensing/assets.json', 'ui/rhizo-ui/Cargo.toml',
                            'ui/rhizo-ui/Cargo.lock', 'ui/rhizo-ui/Trunk.toml', 'ui/rhizo-ui/build.rs',
                            'ui/rhizo-ui/src', 'ui/rhizo-ui/plants', 'ui/rhizo-ui/src-tauri/icons',
                            'ui/rhizo-ui/index.html', 'ui/rhizo-ui/style.css', 'ui/rhizo-ui/Caddyfile',
                            'ui/rhizo-ui/Dockerfile']},
    # The Bench Wiring bridge (crates/wiring): drawings and walkthrough history.
    'wiring-sync': {'image': 'rhizo-wiring-sync', 'compose': WIRING, 'service': 'sync', 'package': 'rhizo-wiring',
                    'paths': WORKSPACE + ['deploy/wiring-sync.Dockerfile', 'deploy/docker-compose.wiring.yml']},
}


def crate_dirs(package):
    """Directories of a workspace crate and of the workspace crates it builds with."""
    meta = json.loads(subprocess.run(['cargo', 'metadata', '--format-version', '1', '--no-deps'], cwd=ROOT,
                                     capture_output=True, text=True, check=True).stdout)
    by_name = {p['name']: p for p in meta['packages']}
    seen, todo = set(), [package]
    while todo:
        name = todo.pop()
        if name in seen or name not in by_name:
            continue
        seen.add(name)
        # Dev dependencies are not compiled into the image.
        todo += [d['name'] for d in by_name[name]['dependencies'] if d.get('path') and d.get('kind') != 'dev']
    return [pathlib.Path(by_name[n]['manifest_path']).parent.relative_to(ROOT).as_posix() for n in sorted(seen)]


def fingerprint(paths):
    """Hash of the names and contents of the tracked and untracked, not ignored, files."""
    listed = subprocess.run(['git', 'ls-files', '-co', '--exclude-standard', '-z', '--', *paths],
                            cwd=ROOT, capture_output=True, check=True).stdout.split(b'\0')
    digest = hashlib.sha256()
    for name in sorted(n for n in listed if n):
        path = ROOT / name.decode()
        if path.is_file():
            digest.update(name + b'\0' + hashlib.sha256(path.read_bytes()).digest())
    return digest.hexdigest()[:16]


def docker(command):
    """Runs a shell command in the repository, in WSL2 when on Windows."""
    if platform.system() == 'Windows':
        script = f'cd "$(wslpath \'{ROOT}\')" && {command}'
        return subprocess.run(['wsl', '-e', 'bash', '-lc', script]).returncode
    return subprocess.run(['bash', '-lc', command], cwd=ROOT).returncode


def stale():
    deployed = json.loads(STAMP.read_text()) if STAMP.exists() else {}
    out = {}
    for name, spec in IMAGES.items():
        now = fingerprint(spec['paths'] + (crate_dirs(spec['package']) if 'package' in spec else []))
        out[name] = (now, deployed.get(name, {}).get('fingerprint'))
    return out


def dmm(command):
    """Runs scripts/bench/bench-dmm.py on Windows; None elsewhere."""
    if platform.system() != 'Windows':
        return None
    return subprocess.run([sys.executable, str(ROOT / 'scripts/bench/bench-dmm.py'), *command], cwd=ROOT,
                          capture_output=True, text=True, check=False)


def meter_cable_present():
    """The P 4390 cable is listed by bench-dmm (CP210x with its USB serial); no port is opened."""
    exe = ROOT / 'local' / 'bin' / 'bench-dmm.exe'
    if not exe.exists():
        return False
    out = subprocess.run([str(exe), 'ports'], capture_output=True, text=True, check=False).stdout
    try:
        return any(p.get('candidate') for p in json.loads(out))
    except ValueError:
        return False


def main():
    parser = argparse.ArgumentParser(description=__doc__.split('\n')[0])
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('check')
    deploy = sub.add_parser('deploy')
    deploy.add_argument('names', nargs='*', metavar='NAME', help=', '.join(IMAGES))
    deploy.add_argument('--all', action='store_true', help='rebuild every image')
    deploy.add_argument('--no-dmm', action='store_true', help='do not start the multimeter bridge')
    args = parser.parse_args()
    state = stale()
    if args.command == 'check':
        old = [n for n, (now, then) in state.items() if now != then]
        for name, (now, then) in state.items():
            print(f'{name:10} source {now}  deployed {then or "unknown"}  {"STALE" if now != then else "ok"}')
        st = dmm(['status'])
        if st is not None:
            lines = st.stdout.strip().splitlines()
            print('p4390 bridge ' + ('; '.join(line.split(':', 1)[1].strip() for line in lines if ':' in line)))
        if old:
            print(f'run: python scripts/bench/bench-deploy.py deploy {" ".join(old)}')
        return 1 if old else 0
    unknown = [n for n in getattr(args, 'names', []) if n not in IMAGES]
    if unknown:
        parser.error(f'unknown image {", ".join(unknown)}; known: {", ".join(IMAGES)}')
    names = list(IMAGES) if args.all else (args.names or [n for n, (now, then) in state.items() if now != then])
    if not args.no_dmm and meter_cable_present():
        started = dmm(['start', '--no-build'])
        if started is not None:
            print('p4390 bridge: ' + (started.stdout.strip() or started.stderr.strip()))
    if not names:
        print('the bench runs this source')
        return 0
    os.environ.setdefault('RHIZO_BUILD_VERSION', subprocess.run(
        ['cargo', 'run', '--quiet', '--locked', '--package', 'rhizo-build-info', '--bin', 'rhizo-version'],
        cwd=ROOT, capture_output=True, text=True, check=True).stdout.strip())
    version = os.environ['RHIZO_BUILD_VERSION']
    deployed = json.loads(STAMP.read_text()) if STAMP.exists() else {}
    # Every rollback tag first: `up` of one service also recreates the
    # services it depends on (the Hub brings up the Cloud API), so a tag taken
    # just before a later service's own step could already name a new image.
    # The tag names the image of the service's container, also a stopped one,
    # not :latest, which an earlier build may have replaced.
    for name in names:
        spec = IMAGES[name]
        service = spec.get('service', name)
        tag = (f'cid=$({spec["compose"]} ps -a -q {service}); '
               f'old=$(if [ -n "$cid" ]; then docker inspect -f "{{{{.Image}}}}" "$cid"; '
               f'else docker image inspect -f "{{{{.Id}}}}" {spec["image"]}:latest 2>/dev/null; fi); '
               f'if [ -n "$old" ]; then docker tag "$old" {spec["image"]}:before-deploy; fi; '
               f'echo "{name}: before-deploy ${{old:-none}}"')
        if docker(tag) != 0:
            print(f'{name}: could not tag the image to go back to; nothing deployed')
            return 1
    for name in names:
        spec = IMAGES[name]
        service = spec.get('service', name)
        print(f'== {name}: build and restart')
        steps = (f'RHIZO_BUILD_VERSION={version} {spec["compose"]} build {service} && '
                 f'{spec["compose"]} up -d --no-build {service} && '
                 f'echo "{name}: now $(docker inspect -f "{{{{.Image}}}}" $({spec["compose"]} ps -q {service}))"')
        if docker(steps) != 0:
            print(f'{name}: failed; the running container is unchanged or was restarted from the old image')
            return 1
        deployed[name] = {'fingerprint': state[name][0], 'version': version}
        STAMP.parent.mkdir(parents=True, exist_ok=True)
        STAMP.write_text(json.dumps(deployed, indent=2) + '\n', newline='\n')
    print('deployed: ' + ', '.join(names))
    return 0


if __name__ == '__main__':
    sys.exit(main())
