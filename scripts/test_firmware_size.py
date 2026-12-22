#!/usr/bin/env python3
"""Checks the slot arithmetic of firmware-size.py against the real partition table."""
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location("size", os.path.join(HERE, "firmware-size.py"))
SIZE = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(SIZE)
TABLE = os.path.join(HERE, "..", "firmware", "esp32-node", "partitions.csv")


class Partitions(unittest.TestCase):
    def setUp(self):
        with open(TABLE, encoding="utf-8") as table:
            self.text = table.read()
        self.rows = {
            row[0].strip(): (int(row[3], 0), int(row[4], 0))
            for row in (line.split("#")[0].split(",") for line in self.text.splitlines())
            if len(row) >= 5
        }

    def test_two_equal_aligned_slots(self):
        self.assertEqual(SIZE.slots(self.text), [0x1E0000, 0x1E0000])
        for slot in ("ota_0", "ota_1"):
            self.assertEqual(self.rows[slot][0] % 0x10000, 0)

    def test_nothing_overlaps_and_everything_fits(self):
        end = 0x9000
        for offset, size in sorted(self.rows.values()):
            self.assertGreaterEqual(offset, end)
            end = offset + size
        self.assertLessEqual(end, 0x400000)

    def test_stored_settings_never_move(self):
        self.assertEqual(self.rows["nvs"], (0x3D0000, 0x30000))

    def test_limit(self):
        self.assertAlmostEqual(SIZE.free_percent(95, 100), 5)


if __name__ == "__main__":
    unittest.main()
