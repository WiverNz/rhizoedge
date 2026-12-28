#!/usr/bin/env python3
"""exec-bit.py reads `git ls-files -s` correctly."""
import unittest

from script_test import load_script

exec_bit = load_script('ci/exec-bit.py')


class WithoutBit(unittest.TestCase):
    def test_lists_only_scripts_without_the_bit(self):
        out = ('100755 1111111111111111111111111111111111111111 0\tscripts/ci/check.py\n'
               '100644 2222222222222222222222222222222222222222 0\tscripts/dev/new tool.py\n'
               '100644 3333333333333333333333333333333333333333 0\tscripts/ci/run-scenarios.sh\n')
        self.assertEqual(exec_bit.without_bit(out),
                         ['scripts/dev/new tool.py', 'scripts/ci/run-scenarios.sh'])

    def test_empty_index_passes(self):
        self.assertEqual(exec_bit.without_bit(''), [])


if __name__ == '__main__':
    unittest.main()
