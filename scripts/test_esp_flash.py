#!/usr/bin/env python3
"""esp-flash.py against a stub espflash: no board, no serial port.

The stub keeps a 4 MB flash in a file and prints a MAC address like the real
tool, so the tests also check that it never reaches the screen.
"""
import hashlib
import importlib.util
import os
import stat
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

HERE = Path(__file__).resolve().parent
SCRIPT = HERE / 'esp-flash.py'
SECRETS = HERE.parent / 'local' / 'secrets'
MAC = '12:34:56:78:9a:bc'
FLASH_SIZE, NVS_AT, NVS_SIZE = 0x400000, 0x3D0000, 0x30000
VALUED = {'--after', '-B', '--max-in-flight', '--chip', '--flash-size', '--bootloader', '--partition-table',
          '--partition-table-offset', '--target-app-partition', '--erase-parts'}


def fake(args):
    """The stub: espflash's commands that esp-flash.py uses, on FAKE_FLASH."""
    flash = os.environ['FAKE_FLASH']
    with open(flash + '.calls', 'a') as calls:
        calls.write(' '.join(args) + '\n')
    print(f'Serial port: {os.environ.get("ESPFLASH_PORT")}\nMAC address: {MAC}')
    command, rest = args[0], iter(args[1:])
    if command == os.environ.get('FAKE_FAIL'):
        print('Error: simulated failure')
        return 1
    values = [a for a in rest if not (a in VALUED and next(rest)) and not a.startswith('-')]
    data = bytearray(Path(flash).read_bytes())
    if command == 'read-flash':
        at, size, out = int(values[0], 0), int(values[1], 0), values[2]
        drops = Path(flash + '.drops')
        left = int(drops.read_text()) if drops.exists() else 0
        piece = data[at:at + size]
        if left:  # the serial bridge lost a few bytes
            drops.write_text(str(left - 1))
            piece = piece[:-7]
        Path(out).write_bytes(piece)
    elif command == 'checksum-md5':
        at, size = int(values[0], 0), int(values[1], 0)
        print('0x' + hashlib.md5(data[at:at + size]).hexdigest())
    elif command == 'write-bin':
        at, blob = int(values[0], 0), Path(values[1]).read_bytes()
        data[at:at + len(blob)] = blob
    elif command == 'flash':
        app = hashlib.sha256(Path(values[0]).read_bytes()).digest() * 4096
        data[0xD000:0xF000] = b'\xff' * 0x2000  # --erase-parts otadata
        data[0x10000:0x10000 + len(app)] = app
        if os.environ.get('FAKE_TOUCH_NVS'):
            data[NVS_AT] ^= 0xFF
    elif command != 'reset':
        print('stub: unsupported', command)
        return 2
    Path(flash).write_bytes(data)
    return 0


class EspFlash(unittest.TestCase):
    def setUp(self):
        self.temp = Path(tempfile.mkdtemp())
        self.addCleanup(self.cleanup)
        self.flash = self.temp / 'flash.bin'
        self.image = os.urandom(FLASH_SIZE)
        self.flash.write_bytes(self.image)
        if os.name == 'nt':
            stub = self.temp / 'espflash.cmd'
            stub.write_text(f'@"{sys.executable}" "{__file__}" --fake %*\n')
        else:
            stub = self.temp / 'espflash'
            stub.write_text(f'#!/bin/sh\nexec "{sys.executable}" "{__file__}" --fake "$@"\n')
            stub.chmod(0o755)
        self.env = dict(os.environ, ESPFLASH=str(stub), ESPFLASH_PORT='stub-port', FAKE_FLASH=str(self.flash))
        self.name = f'test-esp-flash-{os.getpid()}'
        self.backup = SECRETS / f'{self.name}.bin'

    def cleanup(self):
        self.backup.unlink(missing_ok=True)
        for path in self.temp.iterdir():
            path.unlink()
        self.temp.rmdir()

    def run_script(self, *args, **env):
        result = subprocess.run([sys.executable, str(SCRIPT), *args], capture_output=True, text=True,
                                env=dict(self.env, **env))
        self.assertNotIn(MAC, result.stdout + result.stderr)
        return result

    def calls(self):
        return Path(f'{self.flash}.calls').read_text().splitlines()

    def test_backup_repeats_a_short_piece_and_compares_the_chip(self):
        Path(f'{self.flash}.drops').write_text('2')
        result = self.run_script('backup', self.name)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('OK: backup equals the chip', result.stdout)
        self.assertEqual(self.backup.read_bytes(), self.image)
        self.assertEqual(self.calls()[-1], 'reset')
        self.assertEqual(sorted(p.name for p in SECRETS.glob(f'{self.name}*')), [self.backup.name])
        if os.name == 'nt':
            acl = subprocess.run(['icacls', str(self.backup)], capture_output=True, text=True).stdout
            entries = [line for line in acl.splitlines() if ':(' in line]
            self.assertEqual(len(entries), 1, acl)
            self.assertIn(os.environ['USERNAME'], entries[0])
        elif stat.S_IMODE(SECRETS.stat().st_mode) != 0o777:  # /mnt/d in WSL keeps no modes
            self.assertEqual(stat.S_IMODE(self.backup.stat().st_mode), 0o600)

    def test_backup_refuses_a_bad_name_and_an_existing_file(self):
        self.assertEqual(self.run_script('backup', '../x').returncode, 2)
        self.backup.parent.mkdir(parents=True, exist_ok=True)
        self.backup.write_bytes(b'keep')
        result = self.run_script('backup', self.name)
        self.assertEqual(result.returncode, 1)
        self.assertIn('exists', result.stderr)
        self.assertEqual(self.backup.read_bytes(), b'keep')

    def flash_args(self):
        # A real build: firmware-size.py checks the image with the esptool of that build.
        spec = importlib.util.spec_from_file_location('esp_flash', SCRIPT)
        module = importlib.util.module_from_spec(spec)
        spec.loader.exec_module(module)
        elf = module.target_dir() / 'riscv32imc-esp-espidf' / 'release' / 'esp32-node'
        if not (elf.is_file() and (elf.parent / 'build' / 'bootloader.bin').is_file()):
            self.skipTest('no ESP32-C3 release build')
        return 'flash', str(elf)

    def test_flash_writes_the_slot_and_keeps_the_settings(self):
        args = self.flash_args()
        result = self.run_script(*args)
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('OK: stored settings are unchanged', result.stdout)
        data = self.flash.read_bytes()
        self.assertEqual(data[NVS_AT:], self.image[NVS_AT:])
        self.assertEqual(data[0xD000:0xF000], b'\xff' * 0x2000)
        flash = next(c for c in self.calls() if c.startswith('flash '))
        for part in ('--target-app-partition ota_0', '--erase-parts otadata', '--chip esp32c3',
                     '--partition-table-offset 0x8000', 'bootloader.bin'):
            self.assertIn(part, flash)
        self.assertEqual(self.calls()[-1], 'reset')

    def test_flash_fails_when_the_settings_change(self):
        result = self.run_script(*self.flash_args(), FAKE_TOUCH_NVS='1')
        self.assertEqual(result.returncode, 1)
        self.assertIn('FAILED: stored settings are unchanged', result.stderr)

    def test_restore_nvs_writes_only_the_settings(self):
        backup = self.temp / 'old.bin'
        backup.write_bytes(self.image)
        changed = bytearray(os.urandom(FLASH_SIZE))
        self.flash.write_bytes(changed)
        result = self.run_script('restore-nvs', str(backup))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('OK: settings equal the backup', result.stdout)
        changed[NVS_AT:NVS_AT + NVS_SIZE] = self.image[NVS_AT:NVS_AT + NVS_SIZE]
        self.assertEqual(self.flash.read_bytes(), bytes(changed))
        self.assertFalse(list(SECRETS.glob('.nvs-*.part')))

    def test_restore_writes_the_whole_chip(self):
        backup = self.temp / 'old.bin'
        backup.write_bytes(self.image)
        self.flash.write_bytes(os.urandom(FLASH_SIZE))
        result = self.run_script('restore', str(backup))
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn('OK: chip equals the backup', result.stdout)
        self.assertEqual(self.flash.read_bytes(), self.image)

    def test_restore_refuses_a_file_that_is_not_a_whole_backup(self):
        short = self.temp / 'short.bin'
        short.write_bytes(b'\0' * 1024)
        result = self.run_script('restore', str(short))
        self.assertEqual(result.returncode, 1)
        self.assertEqual(self.flash.read_bytes(), self.image)

    def test_a_failure_hides_the_mac_address_and_resets_the_board(self):
        backup = self.temp / 'old.bin'
        backup.write_bytes(self.image)
        result = self.run_script('restore', str(backup), FAKE_FAIL='write-bin')
        self.assertEqual(result.returncode, 1)
        self.assertIn('simulated failure', result.stderr)
        self.assertEqual(self.calls()[-1], 'reset')


if __name__ == '__main__':
    if sys.argv[1:2] == ['--fake']:
        sys.exit(fake(sys.argv[2:]))
    unittest.main()
