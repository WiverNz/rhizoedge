#!/usr/bin/env python3
"""The browser tests' catalog helper against the dashboard build (MOD-09).

`ui/rhizo-ui/build.rs` merges the four language files with every feature
file; the browser tests read texts through `ui/rhizo-ui/tests/catalog.py`.
Both must read the same sources, or a test looks a moved text up in vain.
This checks that the helper reads every place `build.rs` names, and that every
key of every source is in all four languages it returns.
"""
import importlib.util
import json
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent
UI = ROOT / 'ui/rhizo-ui'
spec = importlib.util.spec_from_file_location('catalog', UI / 'tests/catalog.py')
catalog = importlib.util.module_from_spec(spec)
spec.loader.exec_module(catalog)


class Catalog(unittest.TestCase):
    def test_the_helper_reads_what_the_build_reads(self):
        build = (UI / 'build.rs').read_text(encoding='utf-8')
        # The places build.rs reads feature words from.
        self.assertIn('dir.join("features")', build)
        self.assertIn('Path::new("src/features")', build)
        self.assertIn('messages.json', build)
        found = {p.relative_to(UI).as_posix() for p in catalog.sources()}
        wanted = {p.relative_to(UI).as_posix()
                  for p in [*(UI / 'src/locales/features').glob('*.json'),
                            *(UI / 'src/features').glob('*/messages.json')]}
        self.assertEqual(found, wanted)
        self.assertTrue(any(f.startswith('src/features/') for f in found))

    def test_every_key_is_in_all_four_languages(self):
        keys = set()
        for path in catalog.sources():
            keys |= set(json.loads(path.read_text(encoding='utf-8')))
        for code in ('en', 'ru', 'de', 'es'):
            base = set(json.loads((UI / f'src/locales/{code}.json').read_text(encoding='utf-8')))
            words = catalog.words(code)
            self.assertFalse((keys | base) - set(words), code)
            self.assertIn('en_title', words, code)
            self.assertIn('rain_title', words, code)


if __name__ == '__main__':
    unittest.main()
