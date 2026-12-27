"""bench-cutoff.py: what counts as a stable load and a switch-off, without a server."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('bench_cutoff', Path(__file__).resolve().parent / 'bench-cutoff.py')
bc = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bc)


def run(samples):
    d = bc.Detector()
    for t, ma in samples:
        d.feed(t, ma)
    return d.result()


class DetectorTests(unittest.TestCase):
    def test_a_stable_load_that_drops_to_zero_is_a_switch_off(self):
        samples = [(i * 0.5, 30.0) for i in range(80)] + [(40 + i * 0.5, 0.0) for i in range(4)]
        r = run(samples)
        self.assertEqual(r['outcome'], 'switched_off')
        self.assertAlmostEqual(r['load_ma'], 30.0)
        self.assertEqual(r['off_after_s'], 39.5)
        self.assertFalse(r['gap'])

    def test_a_load_that_stays_is_stayed_on(self):
        self.assertEqual(run([(i * 0.5, 15.0) for i in range(100)])['outcome'], 'stayed_on')

    def test_one_low_frame_is_not_an_off(self):
        samples = [(i * 0.5, 20.0) for i in range(10)] + [(5.0, 0.0)] + [(5.5 + i * 0.5, 20.0) for i in range(10)]
        self.assertEqual(run(samples)['outcome'], 'stayed_on')

    def test_zero_before_a_stable_load_is_no_load(self):
        r = run([(i * 0.5, 0.0) for i in range(20)])
        self.assertEqual(r['outcome'], 'no_stable_load')

    def test_a_gap_in_the_frames_is_reported(self):
        samples = [(i * 0.5, 40.0) for i in range(10)] + [(20.0, 40.0)]
        self.assertTrue(run(samples)['gap'])

    def test_unusable_readings_are_refused(self):
        self.assertIsNone(bc.milliamps({'state': 'stale'})[0])
        live = {'state': 'live', 'qualifiers': [], 'reading': {'function': 'dc_voltage', 'base_value': 5.0}}
        self.assertEqual(bc.milliamps(live)[1], 'function dc_voltage')
        live['reading'] = {'function': 'dc_current', 'base_value': 0.0301}
        self.assertAlmostEqual(bc.milliamps(live)[0], 30.1)
        live['qualifiers'] = ['HOLD']
        self.assertIsNone(bc.milliamps(live)[0])


if __name__ == '__main__':
    unittest.main()
