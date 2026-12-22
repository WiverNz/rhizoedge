#!/usr/bin/env python3
"""Checks how wiring-export.py follows a drawing, without Bench Wiring."""
import importlib.util
import os
import unittest

HERE = os.path.dirname(os.path.abspath(__file__))
SPEC = importlib.util.spec_from_file_location("wiring", os.path.join(HERE, "wiring-export.py"))
WIRING = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(WIRING)

PINS = {
    "board": ("controller", {"J1": ("IO4", "gpio"), "J2": ("IO5", "gpio"), "G1": ("GND", "ground"), "V": ("3V3", "supply")}),
    "converter": ("communication", {"T": ("T", "input"), "O": ("OUT", "output"), "-": ("-", "ground")}),
    "probe": ("sensor", {"S": ("S", "output"), "GND": ("GND", "ground"), "VCC": ("VCC", "supply-input")}),
    "lead": ("cable", {"1": ("1", "unspecified")}),
}


def catalog(kind):
    category, pins = PINS[kind]
    return {"name": kind.title(), "category": category,
            "pins": {"list": [{"id": i, "name": n, "role": r} for i, (n, r) in pins.items()]}}


def run(pairs, components, extra=()):
    devices = [{"id": "mcu", "type": "board"}, {"id": "conv", "type": "converter"}, {"id": "p1", "type": "probe"},
               {"id": "p2", "type": "probe"}, {"id": "w", "type": "lead"}, *extra]
    drawing = {"updatedAt": "2026-12-22T00:00:00Z", "devices": devices}
    return WIRING.export("node-01", "bench", "mcu", components, drawing, {"requiredNets": pairs}, catalog)


class Export(unittest.TestCase):
    def test_pairs_become_nets(self):
        nets = WIRING.nets_of([["a:1", "b:1"], ["c:1", "d:1"], ["b:1", "c:1"], ["x:1", "y:1"]])
        self.assertEqual(sorted(map(len, nets)), [2, 4])

    def test_a_shared_ground_does_not_hide_the_converter(self):
        result = run([["mcu:J1", "w:1"], ["w:1", "conv:T"], ["conv:O", "p1:S"],
                      ["mcu:G1", "conv:-"], ["mcu:G1", "p1:GND"], ["mcu:V", "p1:VCC"]], {"soil-0": "p1"})
        wired = result["wired"]["soil-0"]
        self.assertEqual([s["part"] for s in wired["steps"]], ["conv", "p1"])
        self.assertEqual(wired["steps"][0]["links"][0], {"from": "IO4 (J1)", "to": "T", "kind": "signal"})
        self.assertEqual([(x["from"], x["to"]) for x in wired["aside"]], [("3V3", "VCC"), ("GND", "GND")])
        self.assertNotIn("w", result["parts"])

    def test_two_components_on_one_contact_stay_apart(self):
        result = run([["mcu:J1", "p1:S"], ["mcu:J1", "p2:S"]], {"a": "p1", "b": "p2"})
        for name, part in (("a", "p1"), ("b", "p2")):
            self.assertEqual([s["part"] for s in result["wired"][name]["steps"]], [part])

    def test_what_is_not_joined_is_left_out_and_a_wrong_part_refused(self):
        self.assertEqual(run([["mcu:J1", "conv:T"]], {"a": "p1"})["wired"], {})
        with self.assertRaises(SystemExit):
            run([], {"a": "nothing"})


if __name__ == "__main__":
    unittest.main()
