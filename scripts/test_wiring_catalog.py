#!/usr/bin/env python3
"""Walkthroughs against the hardware catalog (MOD-18).

Every device a Bench Wiring walkthrough in `docs/wiring/` draws is either a
part the catalog describes (by its `bench_type`) or one of the generic bench
items below, named with what it is. A walkthrough that draws a part the
catalog does not know, or a catalog entry renamed under a walkthrough, fails
here instead of drifting. Physical evidence stays in the walkthroughs and the
catalog's `support`; this checks names only.
"""
import json
import pathlib
import unittest

ROOT = pathlib.Path(__file__).resolve().parent.parent

# Bench items that are no product the catalog lists.
GENERIC = {
    'battery': 'a cell or pack used as a source on the bench',
    'fuse': 'an inline fuse',
    'gravityCable': 'a DFRobot Gravity cable',
    'leverSplice': 'a lever wire connector',
    'post': 'a binding post or terminal',
}


def catalog_types() -> set[str]:
    catalog = json.loads((ROOT / 'docs/hardware/catalog.json').read_text(encoding='utf-8'))
    return {e['bench_type'] for k in ('boards', 'components', 'parts')
            for e in catalog[k] if e.get('bench_type')}


def walkthroughs():
    for path in sorted((ROOT / 'docs/wiring').glob('*.json')):
        yield path, json.loads(path.read_text(encoding='utf-8'))


class WiringCatalog(unittest.TestCase):
    def test_every_drawn_device_is_a_catalog_part_or_named_generic(self):
        known = catalog_types()
        seen = 0
        for path, w in walkthroughs():
            for device in w.get('devices', []):
                kind = device.get('type')
                if not kind:
                    continue
                seen += 1
                self.assertTrue(kind in known or kind in GENERIC,
                                f'{path.name}: {kind} is neither in the catalog nor generic')
        self.assertGreater(seen, 0, 'no walkthrough device was read')

    def test_generic_items_are_not_catalog_parts(self):
        self.assertFalse(set(GENERIC) & catalog_types(),
                         'a generic item is now in the catalog: drop it from GENERIC')


if __name__ == '__main__':
    unittest.main()
