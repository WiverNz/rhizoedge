#!/usr/bin/env python3
"""exec-bit.py reads `git ls-files -s` correctly."""
import importlib.util
import unittest
from pathlib import Path

spec = importlib.util.spec_from_file_location('exec_bit', Path(__file__).with_name('exec-bit.py'))
exec_bit = importlib.util.module_from_spec(spec)
spec.loader.exec_module(exec_bit)


class WithoutBit(unittest.TestCase):
    def test_lists_only_scripts_without_the_bit(self):
        out = ('100755 1111111111111111111111111111111111111111 0\tscripts/ok.py\n'
               '100644 2222222222222222222222222222222222222222 0\tscripts/new tool.py\n'
               '100644 3333333333333333333333333333333333333333 0\tscripts/run.sh\n')
        self.assertEqual(exec_bit.without_bit(out), ['scripts/new tool.py', 'scripts/run.sh'])

    def test_empty_index_passes(self):
        self.assertEqual(exec_bit.without_bit(''), [])


if __name__ == '__main__':
    unittest.main()
