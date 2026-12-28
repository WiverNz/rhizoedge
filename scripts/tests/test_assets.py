#!/usr/bin/env python3
"""The licence check must refuse what the policy forbids."""
import copy
import json
import pathlib
import tempfile
import unittest

from script_test import ROOT, load_script

assets = load_script('ui/assets.py')

REGISTRY = json.loads((ROOT / assets.REGISTRY).read_text(encoding="utf-8"))


class Policy(unittest.TestCase):
    def setUp(self):
        self.registry = copy.deepcopy(REGISTRY)
        self.photo = next(a for a in self.registry["assets"] if a["kind"] == "plant_photo")

    def problems(self, names=()):
        return " / ".join(assets.check(ROOT, self.registry, names=list(names)))

    def test_the_registry_is_fine(self):
        self.assertEqual(self.problems(), "")

    def test_unknown_and_forbidden_licences(self):
        self.registry["licenses"]["CC-BY-NC-4.0"] = {"name": "CC BY-NC 4.0", "url": "https://example.org"}
        for code in ("CC-BY-NC-4.0", "CC-BY-ND-4.0", "unknown", "", None):
            self.photo["license"] = code
            self.assertIn(self.photo["id"], self.problems(), code)

    def test_share_alike_needs_a_decision_before_it_enters_the_product(self):
        self.photo["license"] = "CC-BY-SA-4.0"
        self.assertIn("may not enter the product", self.problems())

    def test_every_field_is_required(self):
        for key in ("author", "verification", *assets.THIRD_PARTY):
            saved = self.photo.pop(key)
            self.assertIn(f"'{key}' is missing", self.problems())
            self.photo[key] = saved

    def test_unconfirmed_rights(self):
        for status in ("unconfirmed", "owner_to_confirm", "maybe"):
            self.photo["verification"]["status"] = status
            self.assertNotEqual(self.problems(), "", status)

    def test_attribution_names_author_and_licence(self):
        self.photo = next(a for a in self.registry["assets"] if a["license"] == "CC-BY-2.0")
        self.photo["attribution"] = "a nice photo"
        self.assertIn("must name the author", self.problems())

    def test_a_changed_or_new_file(self):
        self.photo["sha256"] = "0" * 64
        self.assertIn("was changed", self.problems())
        self.assertIn("ui/x.PNG: not registered", self.problems(["ui/x.PNG"]))

    def test_pictures_and_fonts_from_outside(self):
        for text in ('<img src="https://example.org/a.jpg">', "@font-face { src: url(a) }",
                     "url(data:image/png;base64," + "A" * 60 + ")"):
            self.assertTrue(assets.EMBEDDED.search(text), text)
        self.assertFalse(assets.EMBEDDED.search('<a href="https://example.org">'))

    def test_a_build_with_a_foreign_picture(self):
        with tempfile.TemporaryDirectory() as folder:
            dist = pathlib.Path(folder)
            (dist / "ok.jpg").write_bytes((ROOT / self.photo["path"]).read_bytes())
            self.assertEqual(assets.check(ROOT, self.registry, dist, []), [])
            (dist / "other.jpg").write_bytes(b"x")
            self.assertIn("other.jpg", " ".join(assets.check(ROOT, self.registry, dist, [])))


if __name__ == "__main__":
    unittest.main()
