#!/usr/bin/env python3
"""Build, sign and publish Node firmware for updates over the air (M13-025, M13-027).

    firmware-release.py keygen                 signing keys in local/secrets/firmware/,
                                               public halves into crates/firmware/keys/trust.json
    firmware-release.py build [OPTIONS]        build, sign, write local/firmware/<name>.rhzfw
    firmware-release.py publish FILE [--hub URL]
                                               import a package into the Hub
    firmware-release.py release [OPTIONS] [--hub URL]
                                               build and publish in one step
    firmware-release.py show FILE              the manifest of a package

Everyday work with one Node (the Hub API, default the bench at 127.0.0.1:8089):

    firmware-release.py ota NODE [build options] [--release-id ID]
                                               build, publish, update NODE and follow it
    firmware-release.py status NODE            version, slot and the newest update
    firmware-release.py diag NODE [--logs]     ask for diagnostics and print them
    firmware-release.py restart NODE | rollback NODE | cancel NODE
    firmware-release.py log-level NODE LEVEL MINUTES

Build options: --board devkitm1, --notes TEXT, --experimental, --security-epoch N,
and cargo arguments after "--". The Hub defaults to http://127.0.0.1:8089, the bench.

Signing is offline with OpenSSL 3.5 or later: Ed25519 and SLH-DSA-SHA2-128s, both
required (ADR-028), SLH-DSA with the context rhizo-edge/firmware-manifest/v1. The
private keys stay in local/secrets/firmware/ (ignored by Git) and are never printed,
sent to the Hub or put on a Node. Firmware and packages are built on this computer,
not in a Docker image. Images and packages hold no secret: Wi-Fi and MQTT
credentials are in the Node's NVS.

The release number is the build time in minutes since 2026-01-01 UTC, or one more
than the last package of the board in local/firmware/, so every build is newer
than the last one and a Node accepts it (only newer releases are
accepted). The image learns it through RHIZO_FIRMWARE_RELEASE at build time.
"""
import argparse
import datetime as dt
import hashlib
import importlib.util
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import urllib.error
import urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
TRUST = ROOT / 'crates' / 'firmware' / 'keys' / 'trust.json'
KEYS = ROOT / 'local' / 'secrets' / 'firmware'
OUT = ROOT / 'local' / 'firmware'
CONTEXT = 'rhizo-edge/firmware-manifest/v1'
ALGORITHMS = {  # wire name -> (OpenSSL name, key file)
    'ed25519': ('ED25519', 'ed25519.pem'),
    'slh-dsa-sha2-128s': ('SLH-DSA-SHA2-128s', 'slh-dsa-sha2-128s.pem'),
}
# What the firmware reports and the manifest names. Only boards with a pin map build.
BOARDS = {
    'devkitm1': {'chip': 'esp32c3', 'target': 'riscv32imc-esp-espidf', 'features': []},
    'firebeetle2-esp32c6': {'chip': 'esp32c6', 'target': 'riscv32imac-esp-espidf', 'mcu': 'esp32c6',
                            'features': ['--no-default-features', '--features', 'board-firebeetle2-esp32c6']},
    'xiao-esp32c6': {'chip': 'esp32c6', 'target': 'riscv32imac-esp-espidf', 'mcu': 'esp32c6',
                     'features': ['--no-default-features', '--features', 'board-xiao-esp32c6']},
    'olimex-esp32c6-devkit-lipo': {'chip': 'esp32c6', 'target': 'riscv32imac-esp-espidf', 'mcu': 'esp32c6',
                                   'features': ['--no-default-features', '--features',
                                                'board-olimex-esp32c6-devkit-lipo']},
    # Raspberry Pi Pico 2 W (M13-028): the image is the flat binary of the
    # rp2350-boot ACTIVE slot, linked at 0x10012000 (rp2350-node/memory.x).
    'pico2w': {'chip': 'rp2350', 'target': 'thumbv8m.main-none-eabihf', 'family': 'rp2350',
               'features': ['--features', 'board-pico2w']},
}
RP2350_ACTIVE = 0x1001_2000
RP2350_ACTIVE_SIZE = 1536 * 1024
# What a binary is made of: the same list as rhizo-build-info's CODE_PATHS.
CODE_PATHS = ['Cargo.toml', 'Cargo.lock', 'crates', 'firmware', 'ui', 'migrations', 'tools']
LAYOUT_TWO_SLOT = 2
STATE_SCHEMA = 1
HUB_PROTOCOL = 1
MAGIC = b'RHZFW1\n'
EPOCH = dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)


def fail(message, code=1):
    print(message, file=sys.stderr)
    sys.exit(code)


def esp_flash():
    """scripts/firmware/esp-flash.py as a module: its build environment and file rules."""
    spec = importlib.util.spec_from_file_location('esp_flash', ROOT / 'scripts/firmware/esp-flash.py')
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def openssl():
    tool = shutil.which(os.environ.get('OPENSSL', 'openssl')) or fail('openssl not found')
    version = subprocess.run([tool, 'version'], capture_output=True, text=True).stdout
    found = re.search(r'OpenSSL (\d+)\.(\d+)', version)
    if not found or (int(found[1]), int(found[2])) < (3, 5):
        fail(f'OpenSSL 3.5 or later is needed for SLH-DSA: {version.strip()}')
    return tool


def raw_public(tool, key):
    """The raw 32-byte public key: the end of the DER SubjectPublicKeyInfo."""
    der = subprocess.run([tool, 'pkey', '-in', str(key), '-pubout', '-outform', 'DER'],
                         capture_output=True, check=True).stdout
    return der[-32:]


def key_id(public):
    return hashlib.sha256(public).hexdigest()[:16]


def keygen(_args):
    tool = openssl()
    flash = esp_flash()
    existing = [name for _, name in ALGORITHMS.values() if (KEYS / name).exists()]
    if existing:
        fail(f'keys exist in {KEYS.relative_to(ROOT)}: {", ".join(existing)}. Replacing a key '
             'means no Node accepts a release signed by the new one (docs/operations/firmware-updates.md).')
    if subprocess.run(['git', 'check-ignore', '-q', 'local/secrets/firmware/x'], cwd=ROOT).returncode:
        fail('local/secrets/ is not ignored by Git')
    flash.secrets_dir()
    KEYS.mkdir(parents=True, exist_ok=True, mode=0o700)
    flash.restrict(KEYS)
    today = dt.date.today().isoformat()
    keys = []
    for alg, (name, file) in ALGORITHMS.items():
        path = KEYS / file
        os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
        flash.restrict(path)
        subprocess.run([tool, 'genpkey', '-algorithm', name, '-out', str(path)],
                       check=True, capture_output=True)
        public = raw_public(tool, path)
        keys.append({'alg': alg, 'key_id': key_id(public), 'public': public.hex(),
                     'label': f'made {today} with OpenSSL, private key in local/secrets/firmware/{file}'})
    trust = {'required': list(ALGORITHMS), 'keys': keys}
    TRUST.write_bytes((json.dumps(trust, indent=1) + '\n').encode())
    print(f'keys made in {KEYS.relative_to(ROOT)} (private, never printed)')
    print(f'public keys written to {TRUST.relative_to(ROOT)}: commit it; every image built '
          'from now on trusts them')
    for k in keys:
        print(f"  {k['alg']}: {k['key_id']}")


def git_commit():
    """The commit, and for uncommitted code `-dirty.<hash of the changes>`, so two
    builds from different uncommitted states never look alike."""
    git = lambda *a: subprocess.run(['git', *a], cwd=ROOT, capture_output=True).stdout
    commit = git('rev-parse', '--short=12', 'HEAD').decode().strip()
    if not commit:
        return None
    status = git('status', '--porcelain', '--untracked-files=all', '--', *CODE_PATHS).decode()
    if not status.strip():
        return commit
    digest = hashlib.sha256(git('diff', 'HEAD', '--binary', '--', *CODE_PATHS))
    for line in sorted(status.splitlines()):
        if line.startswith('??'):
            path = ROOT / line[3:].strip()
            digest.update(line.encode())
            if path.is_file():
                digest.update(path.read_bytes())
    return f'{commit}-dirty.{digest.hexdigest()[:8]}'



def build_version():
    """What rhizo-build-info gives this checkout, so image and manifest agree."""
    out = subprocess.run(['cargo', 'run', '--quiet', '--locked', '--package', 'rhizo-build-info',
                          '--bin', 'rhizo-version'], cwd=ROOT, capture_output=True, text=True)
    if out.returncode:
        fail(out.stderr.strip() or 'rhizo-version failed')
    return out.stdout.strip()


def app_image(elf, chip):
    """The application image an OTA slot takes, made by the build's own esptool."""
    pythons = []
    homes = [Path.home() / '.espressif', ROOT / 'firmware' / 'esp32-node' / '.embuild' / 'espressif']
    for home in homes:
        pythons += sorted(home.glob('python_env/*/Scripts/python.exe')) + sorted(home.glob('python_env/*/bin/python'))
    if not pythons:
        fail('no esptool found: the firmware build installs it')
    image = Path(tempfile.mkdtemp()) / 'app.bin'
    subprocess.run([str(pythons[0]), '-m', 'esptool', '--chip', chip, 'elf2image', '-fs', '4MB',
                    '--output', str(image), str(elf)], check=True, stdout=subprocess.DEVNULL)
    return image.read_bytes()


def sign(tool, text):
    """Both signatures over the exact manifest bytes."""
    trust = json.loads(TRUST.read_text())
    signatures = []
    with tempfile.TemporaryDirectory() as folder:
        message = Path(folder) / 'manifest.json'
        message.write_bytes(text.encode())
        for alg, (_, file) in ALGORITHMS.items():
            key = KEYS / file
            if not key.is_file():
                fail(f'no signing key {key.relative_to(ROOT)}: run "firmware-release.py keygen" once')
            public = raw_public(tool, key)
            if not any(k['alg'] == alg and k['key_id'] == key_id(public) for k in trust['keys']):
                fail(f'the {alg} key is not in {TRUST.relative_to(ROOT)}: images would refuse it')
            signature = Path(folder) / f'{alg}.sig'
            command = [tool, 'pkeyutl', '-sign', '-inkey', str(key), '-rawin', '-in', str(message),
                       '-out', str(signature)]
            if alg.startswith('slh-dsa'):
                command += ['-pkeyopt', f'context-string:{CONTEXT}']
            subprocess.run(command, check=True, capture_output=True)
            signatures.append({'alg': alg, 'key_id': key_id(public), 'value': signature.read_bytes().hex()})
    return signatures


def rp2350_image(elf):
    """The ACTIVE slot's bytes: every loaded segment from 0x10012000 on, gaps 0xff."""
    import struct
    data = elf.read_bytes()
    if data[:4] != b'\x7fELF' or data[4] != 1:
        fail(f'{elf}: not a 32-bit ELF')
    phoff, = struct.unpack_from('<I', data, 28)
    phsize, phnum = struct.unpack_from('<HH', data, 42)
    parts = []
    for i in range(phnum):
        kind, offset, _vaddr, paddr, filesz, _memsz, _flags, _align = struct.unpack_from('<8I', data, phoff + i * phsize)
        if kind == 1 and filesz and 0x1000_0000 <= paddr < 0x1100_0000:
            if paddr < RP2350_ACTIVE:
                fail(f'{elf}: a segment at {paddr:#x} lies below ACTIVE; build the two-slot image')
            parts.append((paddr, data[offset:offset + filesz]))
    if not parts:
        fail(f'{elf}: no flash segment')
    end = max(a + len(b) for a, b in parts)
    image = bytearray(b'\xff' * (end - RP2350_ACTIVE))
    for a, b in parts:
        image[a - RP2350_ACTIVE:a - RP2350_ACTIVE + len(b)] = b
    if len(image) > RP2350_ACTIVE_SIZE:
        fail(f'{elf}: {len(image)} bytes do not fit ACTIVE ({RP2350_ACTIVE_SIZE})')
    return bytes(image)


def build(args):
    board = BOARDS.get(args.board) or fail(f'unknown board {args.board}; known: {", ".join(BOARDS)}')
    tool = openssl()
    if board.get('family') == 'rp2350':
        return build_rp2350(args, board, tool)
    flash = esp_flash()
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    release = int((now - EPOCH).total_seconds() // 60)
    # Two builds in one minute: the second takes the next number.
    built = [int(f.stem.rsplit('-r', 1)[1]) for f in OUT.glob(f'{args.board}-r*.rhzfw')
             if f.stem.rsplit('-r', 1)[1].isdigit()]
    release = max([release, *(r + 1 for r in built)])
    version = build_version()
    env = flash.build_env()
    env['RHIZO_FIRMWARE_RELEASE'] = str(release)
    if board.get('mcu'):
        env['MCU'] = board['mcu']
    env['RHIZO_BUILD_VERSION'] = version
    commit = git_commit()
    if commit:
        env['RHIZO_FIRMWARE_COMMIT'] = commit
    env['RHIZO_FIRMWARE_BUILT_AT'] = now.isoformat().replace('+00:00', 'Z')
    features = list(board['features'])
    if args.features:
        features += ['--features', ','.join(args.features)]
    print(f'building {args.board} release {release} ({version})')
    target = ['--target', board['target']]
    result = subprocess.run(['cargo', 'build', '--locked', '--release', *target, *features, *args.cargo],
                            cwd=flash.FIRMWARE, env=env)
    if result.returncode:
        sys.exit(result.returncode)
    elf = flash.target_dir() / board['target'] / 'release' / 'esp32-node'
    if subprocess.run([sys.executable, str(ROOT / 'scripts/firmware/firmware-size.py'), str(elf)]).returncode:
        sys.exit(1)
    image = app_image(elf, board['chip'])
    return sign_and_package(args, board, tool, now, release, version, commit, image)


def sign_and_package(args, board, tool, now, release, version, commit, image):
    """The signed manifest over the image, and the package file."""
    manifest = {
        'schema': 1, 'product': 'rhizo-node', 'version': f'rhizo-node-{version}', 'release': release,
        'security_epoch': args.security_epoch, 'board': args.board, 'chip': board['chip'],
        'layout': LAYOUT_TWO_SLOT, 'size': len(image), 'sha256': hashlib.sha256(image).hexdigest(),
        'min_hub_protocol': HUB_PROTOCOL, 'state_schema': STATE_SCHEMA,
        'signatures_required': list(ALGORITHMS), 'build_id': f'{now:%Y%m%dT%H%M%SZ}',
        'git_commit': commit, 'built_at': now.isoformat().replace('+00:00', 'Z'),
    }
    if args.notes:
        manifest['notes'] = args.notes[:500]
    if args.experimental:
        manifest['experimental'] = True
    manifest = {k: v for k, v in manifest.items() if v is not None}
    text = json.dumps(manifest, separators=(',', ':'))
    signed = json.dumps({'manifest': text, 'signatures': sign(tool, text)}, separators=(',', ':')).encode()
    OUT.mkdir(parents=True, exist_ok=True)
    package = OUT / f'{args.board}-r{release}.rhzfw'
    package.write_bytes(MAGIC + len(signed).to_bytes(4, 'little') + signed + image)
    print(f'{package.relative_to(ROOT)}: {len(image)} bytes, sha256 {manifest["sha256"]}, '
          f'commit {commit or "unknown"}')
    return package


def build_rp2350(args, board, tool):
    """The Pico 2 W image: the host toolchain pin, no ESP-IDF."""
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    release = int((now - EPOCH).total_seconds() // 60)
    built = [int(f.stem.rsplit('-r', 1)[1]) for f in OUT.glob(f'{args.board}-r*.rhzfw')
             if f.stem.rsplit('-r', 1)[1].isdigit()]
    release = max([release, *(r + 1 for r in built)])
    version = build_version()
    env = dict(os.environ)
    env['RHIZO_FIRMWARE_RELEASE'] = str(release)
    env['RHIZO_BUILD_VERSION'] = version
    commit = git_commit()
    if commit:
        env['RHIZO_FIRMWARE_COMMIT'] = commit
    env['RHIZO_FIRMWARE_BUILT_AT'] = now.isoformat().replace('+00:00', 'Z')
    crate = ROOT / 'firmware' / 'rp2350-node'
    features = list(board['features'])
    if args.features:
        features += ['--features', ','.join(args.features)]
    print(f'building {args.board} release {release} ({version})')
    result = subprocess.run(['cargo', 'build', '--locked', '--release', *features, *args.cargo], cwd=crate, env=env)
    if result.returncode:
        sys.exit(result.returncode)
    elf = crate / 'target' / board['target'] / 'release' / 'rp2350-node'
    image = rp2350_image(elf)
    return sign_and_package(args, board, tool, now, release, version, commit, image)


def api(hub, method, path, body=None, quiet=False):
    data = None if body is None else json.dumps(body).encode()
    request = urllib.request.Request(f'{hub.rstrip("/")}/api/v1{path}', data=data, method=method,
                                     headers={'Content-Type': 'application/json',
                                              'X-Rhizo-Client': 'firmware-release'})
    try:
        with urllib.request.urlopen(request, timeout=20) as answer:
            raw = answer.read()
            return json.loads(raw) if raw else None
    except urllib.error.HTTPError as e:
        if quiet:
            return None
        try:
            error = json.loads(e.read())['error']
            fail(f'{e.code} {error["code"]}: {error["message"]}')
        except (ValueError, KeyError):
            fail(f'the Hub answered {e.code}')
    except urllib.error.URLError as e:
        if quiet:
            return None
        fail(f'the Hub at {hub} cannot be reached: {e.reason}')
    except OSError as e:  # a timeout or a dropped connection
        if quiet:
            return None
        fail(f'the Hub at {hub} did not answer: {e}')


def line(u):
    done, total = u.get('bytes_done'), u.get('bytes_total')
    progress = f' {100 * done // total} %' if done is not None and total else ''
    reason = f' ({u["reason"]})' if u.get('reason') else ''
    return f'{u["action"]} {u.get("target_version") or ""} {u["state"]}{progress}{reason}'


def follow(hub, node, command_id, limit_s=600):
    """Prints every change of the update until it is final."""
    import time
    last, started = None, time.time()
    while time.time() - started < limit_s:
        view = api(hub, 'GET', f'/nodes/{node}/firmware', quiet=True)
        if view is None:
            # The Hub restarts or is stopped: the Node goes on alone; wait.
            if last != 'unreachable':
                print(f'{time.strftime("%H:%M:%S")} the Hub does not answer; waiting', flush=True)
                last = 'unreachable'
            time.sleep(5)
            continue
        row = next((u for u in view['history'] if u['command_id'] == command_id), None)
        if row:
            text = line(row)
            if text != last:
                print(f'{time.strftime("%H:%M:%S")} {text}', flush=True)
                last = text
            if row['final']:
                print(f'running {view["version"]} release {view["release"]} in {view["active_slot"]}')
                return row['state']
        time.sleep(2)
    fail('no final state within the time limit; see the Firmware page')


def status(hub, node):
    v = api(hub, 'GET', f'/nodes/{node}/firmware')
    print(f'{node}: {"online" if v["online"] else "offline"}{", experimental" if v["experimental"] else ""}')
    print(f'  {v["version"]} release {v["release"]} commit {v["git_commit"]} built {v["built_at"]}')
    print(f'  slot {v["active_slot"]}, update client {v["update_client"]}, on trial {v["pending_verify"]}')
    latest = (api(hub, 'GET', f'/nodes/{node}/measurements/latest', quiet=True) or {}).get('measurements', [])
    if latest:
        print('  readings: ' + ', '.join(f'{m["sensor_id"]} {m["kind"]} {m["value"]:.1f} ({m["age_seconds"]:.0f} s ago)'
                                       for m in latest))
    for u in v['history'][:5]:
        print(f'  {u["requested_at"]} {line(u)}')
    usable = [r for r in v['releases'] if not r['why_not']]
    print(f'  {len(usable)} release(s) can be installed' + (f', newest {usable[0]["release_id"]}' if usable else ''))


def diag(hub, node, logs):
    import time
    before = (api(hub, 'GET', f'/nodes/{node}/diagnostics', quiet=True) or {}).get('received_at')
    api(hub, 'POST', f'/nodes/{node}/diagnostics')
    for _ in range(15):
        time.sleep(1)
        answer = api(hub, 'GET', f'/nodes/{node}/diagnostics', quiet=True)
        if answer and answer['received_at'] != before:
            break
    else:
        fail('no answer within 15 s (at most one answer a minute)')
    d = answer['diagnostics']
    for key in ('firmware_version', 'release', 'git_commit', 'active_slot', 'uptime_ms', 'reset_reason',
                'last_panic', 'boot_generation', 'free_heap_bytes', 'min_free_heap_bytes', 'rssi_dbm',
                'mqtt_connects', 'clock_synced', 'log_level', 'components', 'update'):
        if d.get(key) not in (None, []):
            print(f'{key}: {d[key]}')
    print(f'log lines: {len(d.get("logs", []))}, dropped {d.get("logs_dropped", 0)}')
    if logs:
        for l in d.get('logs', []):
            print(f'{l["uptime_ms"] / 1000:9.1f} {l["level"]:<5} {l["text"]}')


def publish(path, hub):
    body = Path(path).read_bytes()
    request = urllib.request.Request(f'{hub.rstrip("/")}/api/v1/firmware', data=body, method='POST',
                                     headers={'Content-Type': 'application/octet-stream',
                                              'X-Rhizo-Client': 'firmware-release'})
    try:
        with urllib.request.urlopen(request, timeout=60) as answer:
            reply = json.loads(answer.read())
    except urllib.error.HTTPError as e:
        fail(f'the Hub refused the package: {e.code} {e.read().decode(errors="replace")[:500]}')
    except urllib.error.URLError as e:
        fail(f'the Hub at {hub} cannot be reached: {e.reason}')
    print(f"published {reply.get('version')} release {reply.get('release')} as {reply.get('release_id')}")
    return reply.get('release_id')


def show(path):
    data = Path(path).read_bytes()
    if not data.startswith(MAGIC):
        fail('not a firmware package')
    size = int.from_bytes(data[7:11], 'little')
    signed = json.loads(data[11:11 + size])
    manifest = json.loads(signed['manifest'])
    print(json.dumps(manifest, indent=1))
    print(f"signatures: {', '.join(s['alg'] + ' ' + s['key_id'] for s in signed['signatures'])}")
    image = data[11 + size:]
    ok = len(image) == manifest['size'] and hashlib.sha256(image).hexdigest() == manifest['sha256']
    print('image matches the manifest' if ok else 'IMAGE DOES NOT MATCH THE MANIFEST')


def main(argv):
    parser = argparse.ArgumentParser(description=__doc__.splitlines()[0])
    sub = parser.add_subparsers(dest='command', required=True)
    sub.add_parser('keygen')
    for name in ('build', 'release'):
        p = sub.add_parser(name)
        p.add_argument('--board', default='devkitm1')
        p.add_argument('--notes')
        p.add_argument('--experimental', action='store_true')
        p.add_argument('--security-epoch', type=int, default=1)
        p.add_argument('--features', action='append', default=[])
        if name == 'release':
            p.add_argument('--hub', default=os.environ.get('RHIZO_HUB_URL', 'http://127.0.0.1:8089'))
        p.add_argument('cargo', nargs='*')
    p = sub.add_parser('ota')
    p.add_argument('node')
    p.add_argument('--release-id')
    p.add_argument('--board', default='devkitm1')
    p.add_argument('--notes')
    p.add_argument('--experimental', action='store_true')
    p.add_argument('--security-epoch', type=int, default=1)
    p.add_argument('--features', action='append', default=[])
    p.add_argument('cargo', nargs='*')
    for name in ('status', 'diag', 'restart', 'rollback', 'cancel', 'log-level'):
        p = sub.add_parser(name)
        p.add_argument('node')
        if name == 'diag':
            p.add_argument('--logs', action='store_true')
        if name == 'log-level':
            p.add_argument('level', choices=['error', 'warn', 'info', 'debug', 'trace'])
            p.add_argument('minutes', type=int)
    for p in sub.choices.values():
        if not any(a.dest == 'hub' for a in p._actions):
            p.add_argument('--hub', default=os.environ.get('RHIZO_HUB_URL', 'http://127.0.0.1:8089'))
    p = sub.add_parser('publish')
    p.add_argument('file')
    p.add_argument('--hub', default=os.environ.get('RHIZO_HUB_URL', 'http://127.0.0.1:8089'))
    p = sub.add_parser('show')
    p.add_argument('file')
    args = parser.parse_args(argv)
    if args.command == 'keygen':
        keygen(args)
    elif args.command == 'build':
        build(args)
    elif args.command == 'release':
        publish(build(args), args.hub)
    elif args.command == 'publish':
        publish(args.file, args.hub)
    elif args.command == 'show':
        show(args.file)
    elif args.command == 'ota':
        release_id = args.release_id or publish(build(args), args.hub)
        sent = api(args.hub, 'POST', f'/nodes/{args.node}/firmware/update', {'release_id': release_id})
        print(f'update of {args.node} to {release_id} sent')
        if follow(args.hub, args.node, sent['command_id']) != 'confirmed':
            sys.exit(1)
    elif args.command == 'status':
        status(args.hub, args.node)
    elif args.command == 'diag':
        diag(args.hub, args.node, args.logs)
    elif args.command in ('restart', 'rollback', 'cancel'):
        path = {'restart': 'restart', 'rollback': 'firmware/rollback', 'cancel': 'firmware/cancel'}[args.command]
        sent = api(args.hub, 'POST', f'/nodes/{args.node}/{path}')
        print(f'{args.command} of {args.node} sent')
        if args.command != 'cancel':
            follow(args.hub, args.node, sent['command_id'], 300)
    elif args.command == 'log-level':
        api(args.hub, 'POST', f'/nodes/{args.node}/log-level', {'level': args.level, 'minutes': args.minutes})
        print(f'log level of {args.node}: {args.level} for {args.minutes} minutes')


if __name__ == '__main__':
    main(sys.argv[1:])
