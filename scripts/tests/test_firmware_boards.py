#!/usr/bin/env python3
"""Releasable boards against the shared board table (MOD-18).

`scripts/firmware/firmware-release.py` builds the boards in its `BOARDS`; the boards a
Hub plans for are `boards::ALL` in `crates/board-resources/src/boards/mod.rs`.
Every release board must be in that table with the same chip and a Cargo
feature of its platform, and every table board that is not released is named
here with the reason, so a new board is a decision, not an omission. Physical
verification stays with the board documentation; this checks lists only.
"""
import re
import tomllib
import unittest

from script_test import ROOT, load_script

release = load_script('firmware/firmware-release.py')

# Boards of the table without a release image, and why.
NOT_RELEASED = {
    'xiao-esp32s3': 'M13-046: the ESP32-S3 image cannot be built yet',
    'xiao-esp32s3-sense': 'M13-046: the ESP32-S3 image cannot be built yet',
    'firebeetle2-esp32s3': 'M13-046: the ESP32-S3 image cannot be built yet',
}
CHIPS = {'Esp32c3': 'esp32c3', 'Esp32c6': 'esp32c6', 'Esp32s3': 'esp32s3', 'Rp2350': 'rp2350'}
PLATFORM = {'rp2350': 'firmware/rp2350-node/Cargo.toml'}


def table() -> dict[str, str]:
    """Board id to chip, as `boards::ALL` declares them."""
    text = (ROOT / 'crates/board-resources/src/boards/mod.rs').read_text(encoding='utf-8')
    body = text[text.index('pub const ALL'):]
    body = body[:body.index('];')]
    pairs = re.findall(r'id:\s*"([^"]+)",\s*chip:\s*Chip::(\w+)', body)
    return {board: CHIPS[chip] for board, chip in pairs}


def features(manifest: str) -> set[str]:
    text = (ROOT / manifest).read_text(encoding='utf-8')
    section = text[text.index('[features]'):]
    section = section[:section.find('\n[', 1)] if '\n[' in section[1:] else section
    return set(re.findall(r'^([a-z0-9-]+)\s*=', section, re.M))


class Boards(unittest.TestCase):
    def test_build_and_flash_tools_use_the_same_checkout(self):
        self.assertEqual(release.ROOT, ROOT)
        self.assertEqual(release.esp_flash().FIRMWARE, ROOT / 'firmware/esp32-node')
        config = ROOT / 'firmware/esp32-node/.cargo/config.toml'
        targets = tomllib.loads(config.read_text(encoding='utf-8'))['target']
        runners = [t['runner'] for t in targets.values() if 'runner' in t]
        self.assertTrue(runners)
        for runner in runners:
            program, command = runner.split()
            self.assertEqual(command, 'flash')
            self.assertTrue((config.parents[1] / program).is_file(), program)

    def test_every_release_board_is_in_the_table_with_its_chip(self):
        boards = table()
        self.assertEqual(len(boards), 8, 'the parser lost a board')
        for name, b in release.BOARDS.items():
            self.assertIn(name, boards, name)
            self.assertEqual(b['chip'], boards[name], name)

    def test_every_table_board_is_released_or_explained(self):
        boards = table()
        self.assertEqual(sorted(set(boards) - set(release.BOARDS)), sorted(NOT_RELEASED))
        self.assertFalse(set(NOT_RELEASED) & set(release.BOARDS))

    def test_release_features_exist(self):
        for name, b in release.BOARDS.items():
            manifest = PLATFORM.get(b['chip'], 'firmware/esp32-node/Cargo.toml')
            wanted = [f for f in b['features'] if f.startswith('board-')]
            known = features(manifest)
            for f in wanted:
                self.assertIn(f, known, f'{name}: {f} in {manifest}')
            if not wanted:
                self.assertIn(f'board-{name}', known, name)


    def test_ci_builds_every_release_board_with_its_target(self):
        """MOD-18: the firmware image jobs of CI cover exactly the release
        boards, each with its release target; a board added to the release
        list without a CI image, or a CI profile for no release board, fails."""
        ci = (ROOT / '.github/workflows/ci.yml').read_text(encoding='utf-8')
        matrix = dict(re.findall(r'- profile: (board-[a-z0-9-]+)\n\s+target: ([a-z0-9_.-]+)', ci))
        # The RP2350 image has its own job, built in firmware/rp2350-node with
        # the target its .cargo/config.toml sets.
        rp = set(re.findall(r'cargo build --locked --release --features (board-[a-z0-9-]+)', ci))
        config = (ROOT / 'firmware/rp2350-node/.cargo/config.toml').read_text(encoding='utf-8')
        rp_target = re.search(r'^\[build\]\s*\ntarget\s*=\s*"([^"]+)"', config, re.M)
        self.assertIsNotNone(rp_target, 'firmware/rp2350-node/.cargo/config.toml sets no target')
        self.assertIn('working-directory: firmware/rp2350-node', ci)
        built = dict(matrix)
        for f in rp:
            built.setdefault(f, rp_target.group(1))
        for name, b in release.BOARDS.items():
            feature = next((f for f in b['features'] if f.startswith('board-')), f'board-{name}')
            self.assertIn(feature, built, f'{name}: no CI image')
            self.assertEqual(built[feature], b['target'], f'{name}: CI target')
        released = {next((f for f in b['features'] if f.startswith('board-')), f'board-{n}')
                    for n, b in release.BOARDS.items()}
        self.assertFalse(set(built) - released, 'a CI image for no release board')


if __name__ == '__main__':
    unittest.main()
