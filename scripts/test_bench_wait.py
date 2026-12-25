"""bench-wait.py: which marks count as new, without a server."""
import importlib.util
from pathlib import Path
import unittest

spec = importlib.util.spec_from_file_location('bench_wait', Path(__file__).resolve().parent / 'bench-wait.py')
bw = importlib.util.module_from_spec(spec)
spec.loader.exec_module(bw)


def diagram(*steps):
    return {'steps': list(steps)}


class MarkTests(unittest.TestCase):
    def test_marks_counts_steps_and_actions_from_one(self):
        d = diagram({'completed': True}, {'actions': [{}, {'completed': True}]}, {'completed': False})
        self.assertEqual(bw.marks(d), {(1, None): True, (2, 2): True})

    def test_new_marks_ignores_old_and_removed_marks(self):
        before = bw.marks(diagram({'completed': True}, {}))
        after = bw.marks(diagram({}, {'completed': True}))
        self.assertEqual(bw.new_marks(before, after), [(2, None)])

    def test_filter_by_step_and_action(self):
        after = bw.marks(diagram({'completed': True}, {'actions': [{'completed': True}, {}]}))
        self.assertEqual(bw.new_marks({}, after, step=2), [(2, 1)])
        self.assertEqual(bw.new_marks({}, after, step=2, action=2), [])
        self.assertEqual(bw.new_marks({}, after, step=3), [])


    def test_long_poll_log_skips_agent_marks_and_unmarks(self):
        event = {'marksOnly': True, 'marks': [
            {'step': 5, 'action': None, 'completed': True, 'by': 'agent'},
            {'step': 5, 'action': None, 'completed': False, 'by': 'person'},
            {'step': 5, 'action': 2, 'completed': True, 'by': 'person'},
            {'step': 6, 'action': None, 'completed': True, 'by': 'person'},
        ]}
        self.assertEqual(bw.from_log(event, 5, None, False), [((5, 2), 'person')])
        self.assertEqual(bw.from_log(event, 5, None, True), [((5, None), 'agent'), ((5, 2), 'person')])
        self.assertEqual(bw.from_log(event, None, None, False), [((5, 2), 'person'), ((6, None), 'person')])


if __name__ == '__main__':
    unittest.main()
