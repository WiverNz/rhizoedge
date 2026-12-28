#!/usr/bin/env python3
"""How sleep_cycles.py tells a good cycle from a missed wake and a power loss."""
from datetime import datetime, timedelta, timezone
import unittest

from script_test import load_script

sleep_cycles = load_script('diagnostics/sleep_cycles.py')

START = datetime(2026, 1, 1, tzinfo=timezone.utc)


def at(seconds):
    return START + timedelta(seconds=seconds)


def event(seconds, kind, detail=None):
    return {'occurred_at': sleep_cycles.iso(at(seconds)), 'kind': kind, 'detail': detail}


def slept(seconds, count, reason='timer', **cycle):
    report = {'wake_count': count, 'telemetry_acked': True, 'sensor_errors': 0,
              'slept_ms': 30_100, 'wifi_ms': 2000, 'mqtt_ms': 2500, **cycle}
    return event(seconds, 'node_slept', {'boot_generation': 1, 'rssi_dbm': -60, 'power': {
        'mode': 'battery', 'wake_interval_seconds': 30, 'wake_reason': reason,
        'awake_ms': 5000, 'cycle': report}})


class Judge(unittest.TestCase):
    def test_good_cycles_pass_with_their_latency(self):
        result = sleep_cycles.judge(
            [slept(0, 0, 'cold_boot'), event(33, 'node_woke'), slept(35, 1),
             event(68, 'node_woke'), slept(70, 2)],
            [at(34), at(69)], at(71))
        self.assertEqual((result['passed'], result['failed'], result['missed']), (2, 0, 0))
        self.assertEqual(result['timer_cycles'][0]['wake_to_hub_ms'], 3000)

    def test_a_gap_in_the_wake_count_is_missed_wakes(self):
        result = sleep_cycles.judge(
            [slept(0, 4), event(230, 'node_woke'), slept(232, 7, last_failure='wifi')],
            [at(0), at(231)], at(233))
        self.assertEqual(result['missed'], 2)
        self.assertEqual(result['timer_cycles'][1]['last_failure'], 'wifi')
        self.assertEqual(result['resets'], [])

    def test_a_cold_boot_is_a_power_loss_and_not_a_missed_wake(self):
        result = sleep_cycles.judge(
            [slept(0, 9), event(500, 'node_woke'),
             event(500, 'node_restart', {'reason': 'cold_boot'}), slept(510, 0, 'cold_boot')],
            [at(0), at(505)], at(511))
        self.assertEqual(result['missed'], 0)
        self.assertEqual(result['resets'][0]['reason'], 'cold_boot')

    def test_a_lost_reading_or_sensor_error_fails_the_cycle(self):
        result = sleep_cycles.judge(
            [slept(0, 1), event(33, 'node_woke'), slept(35, 2),
             event(68, 'node_woke'), slept(70, 3, sensor_errors=1)],
            [at(0), at(69)], at(71))
        self.assertEqual(result['failed'], 2)

    def test_a_silent_node_is_reported_overdue(self):
        result = sleep_cycles.judge([slept(0, 1)], [at(0)], at(130))
        self.assertEqual(result['overdue_seconds'], 100)


if __name__ == '__main__':
    unittest.main()
