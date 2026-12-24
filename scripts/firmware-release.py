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

Build options: --board devkitm1, --notes TEXT, --experimental, --security-epoch N,
and cargo arguments after "--". The Hub defaults to http://127.0.0.1:8089, the bench.

Signing is offline with OpenSSL 3.5 or later: Ed25519 and SLH-DSA-SHA2-128s, both
required (ADR-028), SLH-DSA with the context rhizo-edge/firmware-manifest/v1. The
private keys stay in local/secrets/firmware/ (ignored by Git) and are never printed,
sent to the Hub or put on a Node. Firmware and packages are built on this computer,
not in a Docker image. Images and packages hold no secret: Wi-Fi and MQTT
credentials are in the Node's NVS.

The release number is the build time in minutes since 2026-01-01 UTC, so every
build is newer than the last one and a Node accepts it (only newer releases are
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

ROOT = Path(__file__).resolve().parent.parent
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
}
LAYOUT_TWO_SLOT = 2
STATE_SCHEMA = 1
HUB_PROTOCOL = 1
MAGIC = b'RHZFW1\n'
EPOCH = dt.datetime(2026, 1, 1, tzinfo=dt.timezone.utc)


def fail(message, code=1):
    print(message, file=sys.stderr)
    sys.exit(code)


def esp_flash():
    """scripts/esp-flash.py as a module: its build environment and file rules."""
    spec = importlib.util.spec_from_file_location('esp_flash', ROOT / 'scripts' / 'esp-flash.py')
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
    commit = subprocess.run(['git', 'rev-parse', '--short=12', 'HEAD'], cwd=ROOT,
                            capture_output=True, text=True).stdout.strip()
    dirty = subprocess.run(['git', 'status', '--porcelain', '--', 'crates', 'firmware', 'Cargo.lock'],
                           cwd=ROOT, capture_output=True, text=True).stdout.strip()
    return commit + ('-dirty' if dirty else '') if commit else None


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


def build(args):
    board = BOARDS.get(args.board) or fail(f'unknown board {args.board}; known: {", ".join(BOARDS)}')
    tool = openssl()
    flash = esp_flash()
    now = dt.datetime.now(dt.timezone.utc).replace(microsecond=0)
    release = int((now - EPOCH).total_seconds() // 60)
    version = build_version()
    env = flash.build_env()
    env['RHIZO_FIRMWARE_RELEASE'] = str(release)
    env['RHIZO_BUILD_VERSION'] = version
    commit = git_commit()
    if commit:
        env['RHIZO_FIRMWARE_COMMIT'] = commit
    env['RHIZO_FIRMWARE_BUILT_AT'] = now.isoformat().replace('+00:00', 'Z')
    features = board['features'] + (['--features', ','.join(args.features)] if args.features else [])
    print(f'building {args.board} release {release} ({version})')
    result = subprocess.run(['cargo', 'build', '--locked', '--release', *features, *args.cargo],
                            cwd=flash.FIRMWARE, env=env)
    if result.returncode:
        sys.exit(result.returncode)
    elf = flash.target_dir() / board['target'] / 'release' / 'esp32-node'
    if subprocess.run([sys.executable, str(ROOT / 'scripts' / 'firmware-size.py'), str(elf)]).returncode:
        sys.exit(1)
    image = app_image(elf, board['chip'])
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
    print(f'{package.relative_to(ROOT)}: {len(image)} bytes, sha256 {manifest["sha256"]}')
    return package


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


if __name__ == '__main__':
    main(sys.argv[1:])
