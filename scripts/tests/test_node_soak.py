#!/usr/bin/env python3
"""scripts/diagnostics/node-soak.py tells a timer wake from an unexpected restart."""
import unittest

from script_test import load_script

soak = load_script('diagnostics/node-soak.py')


def row(boot, reason='timer', heap=150_000, missed=0, alerts=(), state='online'):
    return {'at': 't', 'state': state, 'boot': boot, 'wake_reason': reason, 'heap': heap,
            'missed': missed, 'alerts': list(alerts), 'rssi': -60}


class Summary(unittest.TestCase):
    def test_timer_wakes_are_not_restarts_and_a_cold_boot_is(self):
        s = soak.summarise([row(1, 'cold_boot'), row(2), row(3), row(4, 'watchdog', heap=140_000)])
        self.assertEqual(s['unexpected_restarts'], 1)
        self.assertEqual(s['heap_min'], 140_000)
        self.assertEqual(s['boot_generations'], [1, 4])

    def test_alerts_missed_wakes_and_diagnostics_are_collected(self):
        s = soak.summarise([row(1), row(1, missed=2, alerts=['node.offline'], state='offline'),
                            {'diagnostics': {'reset_reason': 'deep_sleep'}}])
        self.assertEqual(s['max_missed_wakes'], 2)
        self.assertEqual(s['alerts_seen'], ['node.offline'])
        self.assertEqual(s['offline_samples'], 1)
        self.assertEqual(s['reset_reasons'], ['deep_sleep'])

    def test_no_samples(self):
        self.assertEqual(soak.summarise([]), {'samples': 0})


if __name__ == '__main__':
    unittest.main()
