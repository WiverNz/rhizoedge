#!/usr/bin/env python3
"""Build, backup, flash and recovery of an ESP32 Node over USB, on Windows and Linux.

    esp-flash.py build [ARGS]       release image of firmware/esp32-node
    esp-flash.py cargo ARGS         any cargo command there, with the same environment
    esp-flash.py backup NAME        whole flash to local/secrets/NAME.bin, compared with the chip
    esp-flash.py flash [ELF]        this build with its own bootloader; stored settings stay
    esp-flash.py restore FILE       whole flash back from a backup, including settings
    esp-flash.py restore-nvs FILE   only the stored settings from a backup

The same steps and checks as esp-flash.sh (M13-026). Never prints flash
contents, and hides the MAC address that espflash prints. A backup holds Wi-Fi
and MQTT passwords: on Linux only the owner may read it, on Windows its ACL
grants only the current user.

Port: ESPFLASH_PORT, never a known non-ESP bridge such as the multimeter cable.
Default: /dev/ttyUSB0 on Linux and on Windows the one COM port, if it is an
ESP32 bridge (CP2102N descriptor or a serial in ESP_USB_SERIAL). On Windows the firmware builds in a target folder of at
most 15 characters (CARGO_TARGET_DIR, default D:\\rzt-fw on the repository's
drive) and keeps its ESP-IDF tools in %USERPROFILE%\\.espressif, apart from the
Linux tools in firmware/esp32-node/.embuild.
"""
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
FIRMWARE = ROOT / 'firmware' / 'esp32-node'
WINDOWS = os.name == 'nt'
NVS_AT, NVS_SIZE, FLASH_SIZE = 0x3D0000, 0x30000, 0x400000
STEP = 0x20000
STAY = ['--after', 'no-reset', '--non-interactive']
USAGE = __doc__.split('\n\n')[1]

temporary = []


def fail(message, code=1):
    print(message, file=sys.stderr)
    sys.exit(code)


def target_dir():
    """Where cargo puts the image: the same rule for build and flash."""
    if os.environ.get('CARGO_TARGET_DIR'):
        return Path(os.environ['CARGO_TARGET_DIR'])
    if WINDOWS:
        return Path(ROOT.drive + '\\rzt-fw')
    return FIRMWARE / 'target'


def build_env():
    env = dict(os.environ)
    if not WINDOWS:
        return env
    target = str(target_dir())
    # esp-idf-sys refuses an output directory over 88 characters (ADR-007).
    if len(target) > 15:
        fail(f'CARGO_TARGET_DIR must have at most 15 characters on Windows: {target}')
    env['CARGO_TARGET_DIR'] = target
    # The workspace default, firmware/esp32-node/.embuild, holds the Linux tools.
    env.setdefault('ESP_IDF_TOOLS_INSTALL_DIR', 'global')
    if 'LIBCLANG_PATH' not in env:
        # What espup's export-esp.ps1 sets: LIBCLANG_PATH and a PATH entry.
        script = Path.home() / 'export-esp.ps1'
        if not script.is_file():
            fail(f'{script} not found: run espup install --targets all --std')
        for line in script.read_text(encoding='utf-8-sig').splitlines():
            match = re.match(r'\s*\$Env:(\w+)\s*=\s*"([^"]*)"(\s*\+\s*\$Env:PATH)?', line, re.I)
            if match and match[1].upper() == 'PATH':
                env['PATH'] = match[2] + env['PATH']
            elif match:
                env[match[1]] = match[2]
    return env


def cargo(args):
    sys.exit(subprocess.run(['cargo', *args], cwd=FIRMWARE, env=build_env()).returncode)


def bridges():
    """CP210x bridges with their role, from the same rule the shell scripts use
    (esp-wsl-common.ps1 on Windows, esp-usb.sh on Linux): VID:PID alone is not
    a board, the P 4390 multimeter cable shares it."""
    if WINDOWS:
        here = Path(__file__).resolve().parent / 'esp-wsl-common.ps1'
        cmd = ['pwsh', '-NoProfile', '-Command',
               f". '{here}'; @(Get-Cp210xBridges) | ConvertTo-Json -Compress"]
        try:
            out = subprocess.run(cmd, capture_output=True, text=True, timeout=60, check=True).stdout.strip()
        except (OSError, subprocess.SubprocessError):
            fail('cannot list the CP210x bridges; set ESPFLASH_PORT=COMn')
        rows = json.loads(out) if out else []
        rows = rows if isinstance(rows, list) else [rows]
        return [(r.get('Port'), r.get('Role'), r.get('Reason')) for r in rows]
    return []


def port_role(port):
    """(role, reason) of one port."""
    if WINDOWS:
        for p, role, reason in bridges():
            if p == port:
                return role, reason
        return 'unknown', 'not a CP210x bridge'
    script = Path(__file__).resolve().parent / 'esp-usb.sh'
    out = subprocess.run(['bash', '-c', '. "$0"; esp_port_role "$1"', str(script), port],
                         capture_output=True, text=True, check=False).stdout.strip().split('\t')
    return (out[0], out[1]) if len(out) >= 2 else ('unknown', 'no USB information')


def find_port():
    named = os.environ.get('ESPFLASH_PORT')
    if named:
        # An explicit port may be unknown, never a known non-ESP bridge.
        role, reason = port_role(named)
        if role == 'excluded':
            fail(f'{named} is not an ESP32 bridge: {reason}')
        return named
    if not WINDOWS:
        role, reason = port_role('/dev/ttyUSB0')
        if role != 'esp':
            fail(f'/dev/ttyUSB0 is not an ESP32 bridge: {reason}; set ESPFLASH_PORT or ESP_USB_SERIAL')
        return '/dev/ttyUSB0'
    ports = [p for p, role, _ in bridges() if role == 'esp' and p]
    if len(ports) != 1:
        fail(f'{len(ports)} ESP32 bridges found ({", ".join(ports) or "none"}); '
             'set ESPFLASH_PORT=COMn or ESP_USB_SERIAL')
    return ports[0]


def espflash():
    return shutil.which(os.environ.get('ESPFLASH', 'espflash')) or fail('espflash not found')


def run(args):
    """espflash with its output in a temporary file, never on the screen."""
    with tempfile.TemporaryFile() as log:
        ok = subprocess.run([espflash(), *args], stdout=log, stderr=subprocess.STDOUT).returncode == 0
        log.seek(0)
        return ok, log.read().decode('utf-8', 'replace')


def tool(*args):
    ok, out = run(list(args))
    if ok:
        return out
    # The tool's own output names the board's MAC address.
    shown = [line for line in out.splitlines() if 'mac address' not in line.lower()]
    print('\n'.join(shown[-15:]), file=sys.stderr)
    # Leave the board running, not in its serial bootloader.
    run(['reset'])
    sys.exit(1)


def private_file(path):
    """An empty file that only its owner may read."""
    path.unlink(missing_ok=True)
    os.close(os.open(path, os.O_CREAT | os.O_EXCL | os.O_WRONLY, 0o600))
    temporary.append(path)
    restrict(path)
    return path


def restrict(path):
    """Windows: access for the current user only, also for files made in a folder."""
    if not WINDOWS:
        return
    user = f"{os.environ['USERDOMAIN']}\\{os.environ['USERNAME']}"
    rights = '(OI)(CI)F' if path.is_dir() else 'F'
    result = subprocess.run(['icacls', str(path), '/inheritance:r', '/grant:r', f'{user}:{rights}'],
                            capture_output=True, text=True)
    if result.returncode:
        fail(f'could not restrict access to {path}: {result.stdout.strip()} {result.stderr.strip()}')


def secrets_dir():
    folder = ROOT / 'local' / 'secrets'
    folder.mkdir(parents=True, exist_ok=True, mode=0o700)
    restrict(folder)


def read_all(path):
    """The serial bridge drops a few bytes now and then, so read in pieces and repeat
    a bad one. The checksum of the whole chip decides afterwards."""
    piece = private_file(path.with_name(path.name + '.piece'))
    with path.open('ab') as whole:
        for at in range(0, FLASH_SIZE, STEP):
            args = ['read-flash', *STAY, str(at), str(STEP), str(piece)]
            for _ in range(5):
                ok, _out = run(['read-flash', *STAY, '-B', '460800', '--max-in-flight', '1',
                                str(at), str(STEP), str(piece)])
                if ok and piece.stat().st_size == STEP:
                    break
            else:
                tool(*args)
            whole.write(piece.read_bytes())


def chip_md5(at, size):
    out = tool('checksum-md5', *STAY, str(at), str(size))
    found = re.findall(r'\b(?:0x)?([0-9a-fA-F]{32})\b', out)
    return found[-1].lower() if found else ''


def file_md5(path, at, size):
    with open(path, 'rb') as f:
        f.seek(at)
        return hashlib.md5(f.read(size)).hexdigest()


def same(a, b, what):
    if not a or a != b:
        fail(f'FAILED: {what}')
    print(f'OK: {what}')


def whole(path):
    path = Path(path) if path else None
    if not path or not path.is_file() or path.stat().st_size != FLASH_SIZE:
        fail(f'not a 4 MB backup: {path or ""}')
    return path


def backup(name):
    if not re.fullmatch(r'[A-Za-z0-9._-]+', name or ''):
        fail(USAGE, 2)
    relative = f'local/secrets/{name}.bin'
    file = ROOT / relative
    if subprocess.run(['git', 'check-ignore', '-q', relative], cwd=ROOT).returncode:
        fail(f'{relative} is not ignored by Git')
    if file.exists():
        fail(f'{relative} exists')
    secrets_dir()
    part = private_file(file.with_name(file.name + '.part'))
    read_all(part)
    whole(part)
    same(chip_md5(0, FLASH_SIZE), file_md5(part, 0, FLASH_SIZE), f'backup equals the chip: {relative}')
    part.replace(file)
    tool('reset')


def flash(elf, here):
    elf = Path(elf) if elf else target_dir() / 'riscv32imc-esp-espidf' / 'release' / 'esp32-node'
    if not elf.is_absolute() and not (ROOT / elf).is_file():
        elf = here / elf
    elf = ROOT / elf
    if 'riscv32imc-esp-espidf' in str(elf):
        chip = 'esp32c3'
    elif 'riscv32imac-esp-espidf' in str(elf):
        chip = 'esp32c6'
    else:
        fail('the ELF path must contain the Rust target', 2)
    boot = elf.parent / 'build' / 'bootloader.bin'
    if not elf.is_file() or not boot.is_file():
        fail(f'build first: {elf}')
    if subprocess.run([sys.executable, str(ROOT / 'scripts/firmware/firmware-size.py'), str(elf)]).returncode:
        sys.exit(1)
    before = chip_md5(NVS_AT, NVS_SIZE)
    # An erased otadata selects ota_0, the slot written here.
    tool('flash', *STAY, '--chip', chip, '--flash-size', '4mb', '--bootloader', str(boot),
         '--partition-table', str(FIRMWARE / 'partitions.csv'), '--partition-table-offset', '0x8000',
         '--target-app-partition', 'ota_0', '--erase-parts', 'otadata', str(elf))
    same(chip_md5(NVS_AT, NVS_SIZE), before, 'stored settings are unchanged')
    tool('reset')


def restore(file):
    file = whole(file)
    tool('write-bin', *STAY, '0', str(file))
    same(chip_md5(0, FLASH_SIZE), file_md5(file, 0, FLASH_SIZE), 'chip equals the backup')
    tool('reset')


def restore_nvs(file):
    file = whole(file)
    secrets_dir()
    part = private_file(ROOT / 'local' / 'secrets' / f'.nvs-{os.getpid()}.part')
    with open(file, 'rb') as source, part.open('wb') as target:
        source.seek(NVS_AT)
        target.write(source.read(NVS_SIZE))
    tool('write-bin', *STAY, hex(NVS_AT), str(part))
    same(chip_md5(NVS_AT, NVS_SIZE), file_md5(part, 0, NVS_SIZE), 'settings equal the backup')
    tool('reset')


def main(argv):
    here = Path.cwd()
    command, args = (argv[0], argv[1:]) if argv else ('', [])
    if command == 'build':
        cargo(['build', '--locked', '--release', *args])
    if command == 'cargo' and args:
        cargo(args)
    actions = {'backup': backup, 'restore': restore, 'restore-nvs': restore_nvs}
    if not (command in actions and len(args) == 1 or command == 'flash' and len(args) <= 1):
        fail(USAGE, 2)
    os.chdir(ROOT)
    os.environ['ESPFLASH_PORT'] = find_port()
    os.environ['ESPFLASH_SKIP_UPDATE_CHECK'] = 'true'
    if command == 'flash':
        flash(args[0] if args else None, here)
    else:
        actions[command](args[0])


if __name__ == '__main__':
    try:
        main(sys.argv[1:])
    finally:
        for path in temporary:
            path.unlink(missing_ok=True)
