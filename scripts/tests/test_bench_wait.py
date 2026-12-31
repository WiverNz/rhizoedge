#!/usr/bin/env python3
"""Exercise durable run marks without a physical bench."""
import unittest
from unittest.mock import patch
from argparse import Namespace
from script_test import load_script

bw = load_script("bench/bench-wait.py")


def event(cursor=1, actor="person", completed=True):
    return dict(cursor=cursor, entity="r", actor=actor, type="run.mark", at="time",
                payload=dict(step="s", action="a", completed=completed))


class MarkTests(unittest.TestCase):
    def test_explicit_run_and_action(self):
        for filters in [("r", "s", "a"), ("r", "s", None), ("r", None, None)]:
            self.assertTrue(bw.matches(event(), *filters, False))
        for filters in [("r", "s", "b"), ("r", "t", None), ("other", None, None)]:
            self.assertFalse(bw.matches(event(), *filters, False))

    def test_reversals_and_agents(self):
        self.assertFalse(bw.matches(event(completed=False), "r", None, None, True))
        self.assertFalse(bw.matches(event(actor="agent"), "r", None, None, False))
        self.assertTrue(bw.matches(event(actor="agent"), "r", None, None, True))

    def test_resume_and_continue_pages(self):
        pages = [{"cursor": 30}, {"cursor": 5, "items": [event(5, "agent")]},
                 {"cursor": 7, "items": [event(6), event(7)]}]
        args = Namespace(run="r", step="s", action="a", timeout=5, after=0, include_agent=False)
        with patch.object(bw, "read", side_effect=pages) as read:
            self.assertEqual(bw.wait(args)["cursor"], 6)
            self.assertIn("after=0", read.call_args_list[1].args[0])
            self.assertIn("after=5", read.call_args_list[2].args[0])


if __name__ == "__main__":
    unittest.main()
